//! One gdb, spoken to in its machine interface.

use crate::gdbmi::{Record, RecordKind, items, parse};
use binmap_core::error::{Error, Result};
use binmap_core::event::Cancellation;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// A reply to a question, as opposed to running the program, is immediate.
const REPLY: Duration = Duration::from_secs(20);

/// Instructions kept. Each takes gdb about 300 bytes, so this is 1.5 GB.
const KEPT: u32 = 5_000_000;

/// System calls gdb cannot record. Programs that use them already cope with a
/// kernel from before they existed, by doing the same thing an older way:
/// `copy_file_range`, `statx`, `clone3`, `close_range`, `openat2`,
/// `faccessat2` and `epoll_pwait2`.
const TOO_NEW: [&str; 7] = ["326", "332", "435", "436", "437", "439", "441"];
/// What such a kernel answers: there is no such call.
const NO_SUCH_CALL: i32 = -38;

/// Every instruction set the C library chooses by that the recorder cannot
/// follow. A name the library does not know is passed over, so the list is for
/// every processor and every version: a machine with AVX-512 picks its versions
/// without asking for AVX2.
const PLAIN: &str = "glibc.cpu.hwcaps=-AVX512F,-AVX512VL,-AVX512BW,-AVX512DQ,-AVX512CD,-AVX2,-AVX,\
                     -AVX_Fast_Unaligned_Load,-BMI1,-BMI2,-LZCNT,-MOVBE,-ERMS,-FSRM,-RTM,-XSAVEC,\
                     -XSAVE";

pub struct Session {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    token: u32,
    /// What gdb said in words since the last command.
    console: String,
    cancellation: Cancellation,
    deadline: Instant,
}

/// One call on the stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub function: String,
    /// Absolute, where gdb could work it out.
    pub file: Option<String>,
    pub line: Option<u32>,
}

impl Session {
    pub fn start(
        program: &Path,
        arguments: &[String],
        directory: &Path,
        limit: Duration,
        cancellation: Cancellation,
    ) -> Result<Self> {
        let mut child = Command::new("gdb")
            // Not the user's own start-up file, which may change anything.
            .args(["-nx", "-q", "--interpreter=mi3", "--args"])
            .arg(program)
            .args(arguments)
            .current_dir(directory)
            // The recorder steps over each instruction itself, and does not
            // know the newest ones. The C library has plain versions of
            // everything it uses them for.
            .env("GLIBC_TUNABLES", PLAIN)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| Error::ToolUnavailable {
                tool: "gdb".into(),
                reason: format!("it would not start ({error})"),
            })?;
        let stdin = child.stdin.take().expect("gdb was started with a pipe to it");
        let stdout = child.stdout.take().expect("gdb was started with a pipe from it");
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
                if sender.send(text(&line)).is_err() {
                    break;
                }
                line.clear();
            }
        });
        let mut session = Self {
            child,
            stdin,
            lines,
            token: 0,
            console: String::new(),
            cancellation,
            deadline: Instant::now() + limit,
        };
        for setting in [
            // Off, or it would send this machine's build ids to a server.
            "debuginfod enabled off",
            "confirm off",
            "disassembly-flavor intel",
            // For the expressions below. Rust's own has no pointer casts.
            "language c",
            "print elements 40",
            // Full, it forgets the oldest: the end is what is asked about.
            "record full stop-at-limit off",
        ] {
            session.ask(&format!("-gdb-set {setting}"))?;
        }
        session.ask(&format!("-gdb-set record full insn-number-max {KEPT}"))?;
        // Its output is not ours to show, and its input ends at once.
        session.ask("-inferior-tty-set /dev/null")?;
        Ok(session)
    }

    fn next(&mut self, until: Instant) -> Result<String> {
        loop {
            self.cancellation.check()?;
            // Asked every time and not only when gdb is quiet: it can talk
            // without a pause for as long as the program runs.
            if Instant::now() > until {
                return Err(Error::Other(
                    "the recording took too long. Recording runs a program thousands of times \
                     slower, so give it a short run that still crashes, with [replay] \
                     arguments in binmap.toml"
                        .into(),
                ));
            }
            match self.lines.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => return Ok(line),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::Other(format!("gdb ended early. {}", self.console.trim())));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn send(&mut self, command: &str) -> Result<u32> {
        self.token += 1;
        self.console.clear();
        writeln!(self.stdin, "{}{command}", self.token)
            .and_then(|()| self.stdin.flush())
            .map_err(|error| Error::Other(format!("gdb stopped listening ({error})")))?;
        Ok(self.token)
    }

    /// Wait for the reply to `token`, keeping whatever is said meanwhile.
    fn reply(&mut self, token: u32) -> Result<Record> {
        let until = Instant::now() + REPLY;
        loop {
            let line = self.next(until.min(self.deadline))?;
            match parse(&line) {
                Some(record) if record.kind == RecordKind::Stream => self.note(&record),
                Some(record)
                    if record.kind == RecordKind::Result && record.token == Some(token) =>
                {
                    return match record.error() {
                        Some(error) => Err(Error::Other(format!("gdb: {error}"))),
                        None => Ok(record),
                    };
                }
                _ => {}
            }
        }
    }

    fn note(&mut self, record: &Record) {
        self.console += record.fields.get("text").map_or("", String::as_str);
    }

    pub fn ask(&mut self, command: &str) -> Result<Record> {
        let token = self.send(command)?;
        self.reply(token)
    }

    /// A command gdb has no structured form of. Its answer is text.
    pub fn say(&mut self, command: &str) -> Result<String> {
        self.ask(&format!("-interpreter-exec console \"{command}\""))?;
        Ok(std::mem::take(&mut self.console))
    }

    /// Run the program, either way, until it stops.
    pub fn run(&mut self, command: &str) -> Result<Record> {
        let token = self.send(command)?;
        self.reply(token)?;
        loop {
            let line = self.next(self.deadline)?;
            match parse(&line) {
                Some(record) if record.kind == RecordKind::Stream => self.note(&record),
                Some(record) if record.is_stop() => {
                    // Said in words only: the stop itself gives no reason.
                    let said = self.console.lines().find(|line| {
                        line.starts_with("Process record") && line.contains("support")
                    });
                    let number = said.and_then(|said| {
                        said.split_once("syscall number ")?.1.split_whitespace().next()
                    });
                    if number.is_some_and(|number| TOO_NEW.contains(&number)) {
                        // Answer for the kernel, and go on after the call.
                        self.ask(&format!("-gdb-set $rax = {NO_SUCH_CALL}"))?;
                        self.ask("-gdb-set $pc = $pc + 2")?;
                        // Not by calling this again: a program can make
                        // thousands of these.
                        let token = self.send(command)?;
                        self.reply(token)?;
                        continue;
                    }
                    if let Some(said) = said {
                        let why = if said.contains("VEX instruction") {
                            " The program, or the C library it runs on, was built for newer \
                             processors than gdb can record. Some systems ship every library that \
                             way: on Ubuntu those are the amd64v3 packages. If it is the program, \
                             build it without `target-cpu`."
                        } else {
                            ""
                        };
                        return Err(Error::Other(format!(
                            "gdb could not record the whole run. {said}{why}"
                        )));
                    }
                    return Ok(record);
                }
                _ => {}
            }
        }
    }

    /// The value of an expression, as a whole number.
    pub fn number(&mut self, expression: &str) -> Result<u64> {
        let record =
            self.ask(&format!("-data-evaluate-expression \"(unsigned long long)({expression})\""))?;
        record
            .fields
            .get("value")
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| Error::Other(format!("gdb could not work out {expression}")))
    }

    /// The text of the instruction about to run, and the function it is in.
    pub fn instruction(&mut self) -> Result<(String, String)> {
        let record = self.ask("-data-disassemble -s $pc -e \"$pc+1\" -- 0")?;
        let first = record.fields.get("asm_insns").and_then(|raw| items(raw).into_iter().next());
        let first = first.ok_or_else(|| Error::Other("there is no code here".into()))?;
        let field = |name: &str| first.get(name).cloned().unwrap_or_default();
        Ok((field("inst"), field("func-name")))
    }

    /// Where the function of the selected call starts.
    ///
    /// A caller is standing after its call, which for one that never returns
    /// may be past the function's end.
    pub fn function_start(&mut self, is_a_caller: bool) -> Result<u64> {
        let at = self.number("$pc")? - u64::from(is_a_caller);
        let record = self.ask(&format!("-data-disassemble -s {at:#x} -e {:#x} -- 0", at + 1))?;
        let first = record.fields.get("asm_insns").and_then(|raw| items(raw).into_iter().next());
        first
            .and_then(|first| first.get("offset")?.parse::<u64>().ok())
            .map(|offset| at - offset)
            .ok_or_else(|| Error::Other("gdb does not know where this function begins".into()))
    }

    /// How many instructions into the recording this is.
    pub fn position(&mut self) -> Result<u64> {
        let said = self.say("info record")?;
        let after = |label: &str| {
            let rest = &said[said.find(label)? + label.len()..];
            rest.split(|c: char| !c.is_ascii_digit()).find(|word| !word.is_empty())?.parse().ok()
        };
        // Standing at the end, it gives no current one.
        after("Current instruction number is")
            .or_else(|| after("Highest recorded instruction number is"))
            .ok_or_else(|| Error::Other("nothing was recorded".into()))
    }

    /// What to give `return_to` to be back here.
    pub fn bookmark(&mut self) -> Result<String> {
        let said = self.say("info record")?;
        let current = said.split_once("Current instruction number is ").map(|(_, rest)| rest);
        let digits = |rest: &str| rest.chars().take_while(char::is_ascii_digit).collect();
        // Standing at the end, it gives no current one.
        Ok(current.map(digits).filter(|at: &String| !at.is_empty()).unwrap_or("end".into()))
    }

    pub fn return_to(&mut self, bookmark: &str) -> Result<()> {
        self.say(&format!("record goto {bookmark}")).map(|_| ())
    }

    pub fn frames(&mut self, most: usize) -> Result<Vec<Frame>> {
        let record = self.ask(&format!("-stack-list-frames 0 {}", most.saturating_sub(1)))?;
        let raw = record.fields.get("stack").map_or("", String::as_str);
        Ok(items(raw)
            .into_iter()
            .map(|frame| Frame {
                function: frame.get("func").cloned().unwrap_or_default(),
                file: frame.get("fullname").cloned(),
                line: frame.get("line").and_then(|line| line.parse().ok()),
            })
            .collect())
    }

    /// The variables of one call that have a value small enough to say.
    pub fn variables(&mut self, frame: usize) -> Result<Vec<(String, String)>> {
        self.ask(&format!("-stack-select-frame {frame}"))?;
        let record = self.ask("-stack-list-variables --simple-values");
        // Registers are read relative to the selected call.
        self.ask("-stack-select-frame 0")?;
        let record = record?;
        let raw = record.fields.get("variables").map_or("", String::as_str);
        Ok(items(raw)
            .into_iter()
            .filter_map(|variable: BTreeMap<String, String>| {
                let value = variable.get("value")?;
                (value != "<optimized out>")
                    .then(|| (variable.get("name").cloned().unwrap_or_default(), value.clone()))
            })
            .collect())
    }
}

/// A line of gdb's as text.
///
/// It writes some bytes of a name outside ASCII as `\ooo` and the rest as they
/// are, so the line is not text until those are put back.
fn text(line: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(line.len());
    let mut at = 0;
    while at < line.len() {
        let octal = line.get(at + 1..at + 4).filter(|digits| {
            line[at] == b'\\'
                && (b'2'..=b'3').contains(&digits[0])
                && digits[1..].iter().all(|digit| (b'0'..=b'7').contains(digit))
        });
        if let Some(digits) = octal {
            bytes.push(digits.iter().fold(0, |byte, digit| (byte << 3) | (digit - b'0')));
            at += 4;
        } else {
            // An escaped backslash is not the start of the next escape.
            let width = if line[at] == b'\\' { 2 } else { 1 };
            bytes.extend(line.iter().skip(at).take(width));
            at += width;
        }
    }
    String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']).to_string()
}

impl Drop for Session {
    fn drop(&mut self) {
        // The program being recorded is gdb's child and ends with it.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `GNU gdb (Ubuntu 17.1) 17.1` as `gdb 17.1`, or `None` without one.
pub fn version() -> Option<String> {
    let output = Command::new("gdb").args(["-nx", "--version"]).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text.lines().next()?.split_whitespace().last()?.to_string();
    Some(format!("gdb {version}"))
}

#[cfg(test)]
mod tests {
    use super::text;

    #[test]
    fn a_folder_named_in_arabic_comes_through_whole() {
        let name = "/tmp/مشروع/main.rs";
        // As gdb does: the bytes from 0x80 to 0x9f escaped, the others not.
        let mut said = Vec::new();
        for byte in name.bytes() {
            match byte {
                0x80..=0x9f => said.extend(format!("\\{byte:03o}").bytes()),
                _ => said.push(byte),
            }
        }
        said.push(b'\n');
        assert_eq!(text(&said), name);
        assert_eq!(text(br"a \\200 b"), r"a \\200 b", "a backslash, then 200");
    }
}
