//! Working round a move gdb does not record.
//!
//! `mov r14, rdi` can be written in two ways, and compilers write it the first
//! way. gdb 17.1 records nothing for it when the register written is one of
//! r8 to r15. Going back past one leaves the later value in the register, and
//! an address worked out from it is then wrong, or nowhere at all. The second
//! way is recorded.
//!
//! Both are the same length and do the same thing, so before recording starts
//! the first is replaced by the second, in the memory of the one process and
//! in no file.
//!
//! Not everything gdb misses can be written another way. `bsf`, `bsr`,
//! `tzcnt`, `popcnt`, `xadd`, `shld`, `pmovmskb` and `cvttsd2si` are missed
//! too, some for any register, and stay so.

use crate::session::Session;
use binmap_core::error::{Error, Result};
use std::io::Write as _;
use std::path::Path;
use std::process::Command;

/// One mapped piece of a file.
#[derive(Debug, PartialEq, Eq)]
struct Mapped {
    start: u64,
    size: u64,
    offset: u64,
    file: String,
}

/// Replace every such move the program has loaded. Returns how many.
pub fn use_recorded_moves(session: &mut Session) -> Result<usize> {
    let mapped = mappings(&session.say("info proc mappings")?);
    let mut replaced = 0;
    for piece in &mapped {
        let Some(text) = Text::of(Path::new(&piece.file))? else { continue };
        if !(piece.offset..piece.offset + piece.size).contains(&text.offset) {
            continue;
        }
        let to = piece.start + (text.offset - piece.offset);
        let (bytes, changed) = text.rewritten()?;
        if changed == 0 {
            continue;
        }
        // A name nobody else has or can guess. This goes into the program as
        // its code, and another recording's would be run just the same.
        let unwritten = |source| Error::io(std::env::temp_dir(), source);
        let mut file =
            tempfile::Builder::new().prefix("binmap-code-").tempfile().map_err(unwritten)?;
        file.write_all(&bytes).map_err(unwritten)?;
        session.say(&format!("restore {} binary {to:#x}", file.path().display()))?;
        replaced += changed;
    }
    Ok(replaced)
}

/// The code of one file, as it is on disk.
struct Text {
    address: u64,
    offset: u64,
    bytes: Vec<u8>,
    listing: String,
}

impl Text {
    /// `None` for a file that is not code.
    fn of(file: &Path) -> Result<Option<Self>> {
        let output = Command::new("objdump")
            .args(["--section-headers", "--disassemble", "--section=.text", "--wide"])
            .arg(file)
            .output()
            .map_err(|error| Error::ToolUnavailable {
                tool: "objdump".into(),
                reason: format!("it would not start ({error})"),
            })?;
        let listing = String::from_utf8_lossy(&output.stdout).into_owned();
        let Some((address, offset, size)) = listing.lines().find_map(section) else {
            return Ok(None);
        };
        let whole = std::fs::read(file).map_err(|source| Error::io(file, source))?;
        let bytes = usize::try_from(offset)
            .ok()
            .zip(usize::try_from(size).ok())
            .and_then(|(offset, size)| whole.get(offset..offset.checked_add(size)?));
        Ok(bytes.map(|bytes| Self { address, offset, bytes: bytes.to_vec(), listing }))
    }

    fn rewritten(mut self) -> Result<(Vec<u8>, usize)> {
        let mut changed = 0;
        for line in self.listing.lines() {
            let Some((address, old)) = instruction(line) else { continue };
            let Some(new) = other_way(&old) else { continue };
            let at = address.checked_sub(self.address).and_then(|at| usize::try_from(at).ok());
            let place = at.and_then(|at| self.bytes.get_mut(at..at + old.len()));
            // What was read and what is there are one file, or nothing is done.
            match place {
                Some(place) if *place == *old => place.copy_from_slice(&new),
                _ => return Err(Error::Other("objdump and the file disagree".into())),
            }
            changed += 1;
        }
        Ok((self.bytes, changed))
    }
}

/// ` 14 .text  0003c0d1  0000000000014a00  0000000000014a00  00013a00  2**4`
fn section(line: &str) -> Option<(u64, u64, u64)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.get(1) != Some(&".text") {
        return None;
    }
    let number = |at: usize| u64::from_str_radix(words.get(at)?, 16).ok();
    Some((number(3)?, number(5)?, number(2)?))
}

/// An address, a colon, a tab, the bytes, a tab and the words.
fn instruction(line: &str) -> Option<(u64, Vec<u8>)> {
    let (address, rest) = line.split_once(":\t")?;
    let (bytes, _) = rest.split_once('\t')?;
    let address = u64::from_str_radix(address.trim(), 16).ok()?;
    let bytes: Option<Vec<u8>> =
        bytes.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).ok()).collect();
    Some((address, bytes?))
}

/// The same move written the way gdb records, where this is one it does not.
fn other_way(bytes: &[u8]) -> Option<Vec<u8>> {
    /// What the prefix says: 64 bits, and which of the two are r8 to r15.
    const WIDE: u8 = 8;
    const FROM_HIGH: u8 = 4;
    const TO_HIGH: u8 = 1;

    let (narrow, rest) = match bytes {
        [0x66, rest @ ..] => (true, rest),
        _ => (false, bytes),
    };
    let &[prefix, code, operands] = rest else { return None };
    let between_registers = operands >= 0xc0;
    if prefix & 0xf0 != 0x40
        || prefix & TO_HIGH == 0
        || !matches!(code, 0x88 | 0x89)
        || !between_registers
    {
        return None;
    }
    let mut swapped = 0x40 | (prefix & WIDE) | FROM_HIGH;
    if prefix & FROM_HIGH != 0 {
        swapped |= TO_HIGH;
    }
    let operands = 0xc0 | ((operands & 7) << 3) | ((operands >> 3) & 7);
    let new = [swapped, code + 2, operands];
    Some(if narrow { [&[0x66], &new[..]].concat() } else { new.to_vec() })
}

/// Start, end, size, offset, what is allowed, and the file. An older gdb does
/// not say what is allowed.
fn mappings(said: &str) -> Vec<Mapped> {
    said.lines()
        .filter_map(|line| {
            let file = line[line.find('/')?..].trim().to_string();
            let words: Vec<&str> = line.split_whitespace().collect();
            let number =
                |at: usize| u64::from_str_radix(words.get(at)?.strip_prefix("0x")?, 16).ok();
            let mapped = Mapped { start: number(0)?, size: number(2)?, offset: number(3)?, file };
            let runs = !words.get(4)?.starts_with('r') || words[4].contains('x');
            runs.then_some(mapped)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_is_written_the_other_way_and_nothing_else_is() {
        // As the assembler writes each of the two.
        for (missed, recorded) in [
            (&[0x49, 0x89, 0xf1][..], &[0x4c, 0x8b, 0xce][..]), // mov r9, rsi
            (&[0x4d, 0x89, 0xce], &[0x4d, 0x8b, 0xf1]),         // mov r14, r9
            (&[0x41, 0x89, 0xf1], &[0x44, 0x8b, 0xce]),         // mov r9d, esi
            (&[0x66, 0x41, 0x89, 0xf1], &[0x66, 0x44, 0x8b, 0xce]), // mov r9w, si
            (&[0x41, 0x88, 0xf1], &[0x44, 0x8a, 0xce]),         // mov r9b, sil
        ] {
            assert_eq!(other_way(missed).as_deref(), Some(recorded));
            assert_eq!(other_way(recorded), None, "it is recorded already");
        }
        assert_eq!(other_way(&[0x48, 0x89, 0xf1]), None, "mov rcx, rsi is recorded");
        assert_eq!(other_way(&[0x4c, 0x89, 0xce]), None, "mov rsi, r9 is recorded");
        assert_eq!(other_way(&[0x4d, 0x89, 0x0e]), None, "mov [r14], r9 is a store");
        assert_eq!(other_way(&[0x49, 0x01, 0xf1]), None, "add r9, rsi");
    }

    #[test]
    fn what_is_mapped_is_read_whichever_gdb_says_it() {
        let new = "0x0000555555568000 0x00005555555a1000 0x39000 0x13000 r-xp /tmp/my app/wat \n\
                   0x00005555555a1000 0x00005555555a5000 0x4000 0x4b000 r--p /tmp/my app/wat \n\
                   0x00007ffff7fbe000 0x00007ffff7fc0000 0x2000 0x0 r-xp [vdso] \n";
        let piece = Mapped {
            start: 0x5555_5556_8000,
            size: 0x39000,
            offset: 0x13000,
            file: "/tmp/my app/wat".into(),
        };
        assert_eq!(mappings(new), [piece]);
        let old = "  0x555555568000 0x5555555a1000 0x39000 0x13000 /tmp/wat\n";
        assert_eq!(mappings(old).len(), 1);
    }
}
