//! What a native C# program wrote down about its own end.
//!
//! Before it stops, .NET puts the error, what it said and every call on the
//! way to it into 8 KB of its own memory, as JSON. The names in it are the
//! ones it prints, so none has to be worked out from those of the compiler.
//! Whatever does not fit is left off at the end, wherever that is.

use crate::trace::readable;
use serde::Deserialize;

const BEGINS: &[u8] = b"{\"version\":\"";
/// All the room .NET keeps for it.
const MOST: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// What was said to `Environment.FailFast`, or by the error.
    pub message: Option<String>,
    /// Whether the program asked for its end.
    pub asked: bool,
    pub error: Option<Failed>,
    /// Whether all of it had room.
    pub whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub kind: String,
    pub message: Option<String>,
    /// Innermost first.
    pub calls: Vec<Call>,
    pub cause: Option<Box<Failed>>,
    /// Whether it can be the processor that found it, and not a `throw`.
    pub trapped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// Where it returns to, or where it stopped.
    pub address: u64,
    pub name: String,
}

#[derive(Deserialize)]
struct Written {
    runtime_base: String,
    #[serde(default)]
    reason: String,
    message: Option<String>,
    exception: Option<Error>,
}

#[derive(Deserialize)]
struct Error {
    #[serde(default)]
    hr: String,
    message: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    stack: Vec<Frame>,
    #[serde(default)]
    inner: Vec<Error>,
}

#[derive(Deserialize)]
struct Frame {
    ip: String,
    name: Option<String>,
}

/// The record in a core dump, of the program that began at this address.
pub fn find(core: &[u8], base: u64) -> Option<Record> {
    let mut from = 0;
    loop {
        let at = from + core.get(from..)?.windows(BEGINS.len()).position(|is| is == BEGINS)?;
        from = at + BEGINS.len();
        let room = &core[at..core.len().min(at + MOST)];
        let text = room.split(|byte| *byte == 0).next().unwrap_or_default();
        if let Some((written, whole)) = read(text)
            && number(&written.runtime_base) == Some(base)
        {
            return Some(Record {
                asked: written.reason == "2",
                message: written.message,
                error: written.exception.map(failed),
                whole,
            });
        }
    }
}

fn number(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x")?, 16).ok()
}

fn read(text: &[u8]) -> Option<(Written, bool)> {
    if let Ok(written) = serde_json::from_slice(text) {
        return Some((written, true));
    }
    let (text, whole) = mended(text)?;
    Some((serde_json::from_slice(&text).ok()?, whole))
}

/// What there is of one that was cut off, up to the last thing that is whole,
/// or up to where it was cut where that was in what an error said.
///
/// Where it has no room, .NET writes a shorter one over it, with the first ten
/// calls of each error. It leaves out a comma then, and what is behind the end
/// is still of the longer one.
fn mended(text: &[u8]) -> Option<(Vec<u8>, bool)> {
    const SAID: &[u8] = b"\"message\":";
    let mut out = Vec::new();
    let mut open = Vec::new();
    // Where what is being quoted began, and where the last thing ended.
    let mut quoted = None;
    let mut escaped = false;
    let mut last = None;
    for (at, byte) in text.iter().enumerate() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if quoted.is_some() => escaped = true,
            b'"' if quoted.is_some() => quoted = None,
            b'"' => {
                if out.last() == Some(&b'"') {
                    last = Some((out.len(), open.clone()));
                    out.push(b',');
                }
                quoted = Some(out.len());
            }
            _ if quoted.is_some() => {}
            b'{' => open.push(b'}'),
            b'[' => open.push(b']'),
            b'}' | b']' => {
                open.pop()?;
                if open.is_empty() {
                    out.push(*byte);
                    return Some((out, at + 1 == text.len()));
                }
                last = Some((out.len() + 1, open.clone()));
            }
            b',' => last = Some((out.len(), open.clone())),
            _ => {}
        }
        out.push(*byte);
    }
    if let Some(began) = quoted.filter(|began| out[..*began].ends_with(SAID)) {
        // The longest way to write one letter is `\u0001`.
        let tail = out.len().saturating_sub(6).max(began + 1);
        if let Some(cut) = out[tail..].iter().position(|byte| *byte == b'\\') {
            out.truncate(tail + cut);
        }
        if let Err(error) = std::str::from_utf8(&out) {
            out.truncate(error.valid_up_to());
        }
        out.extend("…\"".as_bytes());
    } else {
        let (end, then) = last?;
        out.truncate(end);
        open = then;
    }
    out.extend(open.into_iter().rev());
    Some((out, false))
}

fn failed(error: Error) -> Failed {
    // Nothing was there, a division by zero, and one that has no room.
    const TRAPS: [&str; 3] = ["0x80004003", "0x80020012", "0x80131516"];
    let calls = error
        .stack
        .into_iter()
        .filter_map(|frame| Some(Call { address: number(&frame.ip)?, name: called(&frame.name?) }));
    Failed {
        trapped: TRAPS.contains(&error.hr.to_ascii_lowercase().as_str()),
        kind: error.kind,
        message: error.message,
        calls: calls.collect(),
        cause: error.inner.into_iter().next().map(|inner| Box::new(failed(inner))),
    }
}

/// A method as .NET prints it, `Fall.Desk.<Later>d__4.MoveNext()`, the way the
/// rest of Binmap names it.
fn called(printed: &str) -> String {
    let name = printed.split('(').next().unwrap_or(printed);
    // What it was made for, as in `Start[TStateMachine]`.
    let name = name.split('[').next().unwrap_or(name);
    // The last dot that is not within a name the compiler made.
    let mut depth = 0;
    let mut dots = Vec::new();
    for (at, letter) in name.char_indices() {
        match letter {
            '<' => depth += 1,
            '>' => depth -= 1,
            '.' if depth == 0 => dots.push(at),
            _ => {}
        }
    }
    // `Shelf..ctor` has two of them.
    let last = match dots[..] {
        [.., before, last] if before + 1 == last => Some(before),
        [.., last] => Some(last),
        [] => None,
    };
    let Some(last) = last else { return readable("", name) };
    readable(&name[..last].replace(".<", "+<"), &name[last + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRAPPED: &str = r#"{"version":"1.0.0","runtime_base":"0x1000","runtime_type":"4","runtime_version":"10.0.16","reason":"1","thread":"0x15C45B","message":"a \"b\", {c","exception":{"address":"0x7704F6405560","hr":"0x80131509","message":"a \"b\", {c","type":"System.InvalidOperationException","stack":[{"ip":"0x16B9","module":"0x1000","offset":"0x59","name":"Fall.Desk.Open(String)"},{"ip":"0x1AEA","module":"0x1000","offset":"0xBA"}],"inner":[{"address":"0x7704F6403F88","hr":"0x80004003","message":"Nothing","type":"System.NullReferenceException","stack":[{"ip":"0x16F6","module":"0x1000","offset":"0x36","name":"Fall.Desk.<Later>d__4.MoveNext()"}]}]}}"#;

    fn core(text: &str) -> Vec<u8> {
        [b"\0\0{\"version\":\"2\"}\0", text.as_bytes(), b"\0\0\0"].concat()
    }

    #[test]
    fn an_error_and_what_caused_it_are_read() {
        let record = find(&core(WRAPPED), 0x1000).unwrap();
        assert!(record.whole && !record.asked);
        let error = record.error.unwrap();
        assert_eq!(error.message.as_deref(), Some("a \"b\", {c"));
        assert_eq!(error.calls, [Call { address: 0x16b9, name: "Fall.Desk.Open".into() }]);
        let cause = error.cause.unwrap();
        assert!(cause.trapped && !error.trapped);
        assert_eq!(cause.calls[0].name, "Fall.Desk.Later");
        // Another program's, that this one was reading.
        assert_eq!(find(&core(WRAPPED), 0x2000), None);
    }

    #[test]
    fn one_that_was_cut_off_anywhere_gives_what_is_whole() {
        let inner = WRAPPED.find(",\"inner\"").unwrap();
        for end in 60..WRAPPED.len() {
            let record = find(&core(&WRAPPED[..end]), 0x1000).unwrap();
            assert!(!record.whole, "{end}");
            if end > inner {
                let error = record.error.unwrap();
                assert_eq!(error.calls.len(), 1, "{end}");
                assert_eq!(error.kind, "System.InvalidOperationException");
            }
        }
    }

    #[test]
    fn what_net_leaves_out_when_there_is_no_room_is_put_back() {
        let cut = WRAPPED.replacen(",\"exception\"", "\"exception\"", 1);
        let end = cut.find(",\"inner\"").unwrap();
        let record = find(&core(&cut[..end]), 0x1000).unwrap();
        assert_eq!(record.error.unwrap().calls.len(), 1);

        let over = format!("{cut}ip\":\"0x16F6\",\"name\":\"Fall.Desk.Open(String)\"}}]}}}}");
        let record = find(&core(&over), 0x1000).unwrap();
        assert!(!record.whole && record.error.unwrap().cause.is_some());

        let long = format!("{}{}", &WRAPPED[..WRAPPED.find("a \\").unwrap()], "é\\n".repeat(9000));
        for end in 200..210 {
            let core = [&long.as_bytes()[..end], b"\0"].concat();
            let record = find(&core, 0x1000).unwrap();
            let message = record.message.unwrap();
            assert!(message.starts_with("é\né") && message.ends_with('…'), "{message}");
            assert!(!record.whole && record.error.is_none());
        }
    }

    #[test]
    fn a_method_is_named_like_anywhere_else() {
        for (printed, wanted) in [
            ("Fall.Desk.Total(List`1)", "Fall.Desk.Total"),
            ("Fall.Program.<Main>(String[] args)", "Fall.Program.Main"),
            ("Fall.Desk.<>c.<Elsewhere>b__6_0()", "Fall.Desk.Elsewhere (lambda)"),
            ("Fall.Shelf`1..ctor()", "Fall.Shelf.constructor"),
            (
                "System.Runtime.CompilerServices.AsyncMethodBuilderCore.Start[TStateMachine]\
                 (TStateMachine&)",
                "System.Runtime.CompilerServices.AsyncMethodBuilderCore.Start",
            ),
        ] {
            assert_eq!(called(printed), wanted);
        }
    }
}
