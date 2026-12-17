//! Which line each part of a method came from, out of a portable PDB.
//!
//! It is written the way an assembly's own tables are, and only the first two
//! of its tables matter here: the source files, and where each method's
//! statements begin.

use crate::assembly::{compressed, u16_at, u32_at};

const FILES: u32 = 0x30;
const METHODS: u32 = 0x31;
/// The line a statement has when it came from no line.
const HIDDEN: u32 = 0xfeefee;

/// Where statements begin: the offset in the method, its file and its line.
type Statements = Vec<(u32, u32, u32)>;

#[derive(Debug, Clone, Default)]
pub struct Lines {
    files: Vec<String>,
    /// In the order the assembly has its methods in.
    methods: Vec<Statements>,
}

impl Lines {
    /// The file and line an offset in a method came from.
    pub fn at(&self, token: u32, offset: u32) -> Option<(&str, u32)> {
        if token >> 24 != 6 {
            return None;
        }
        let statements = self.methods.get((token as usize & 0xff_ffff).checked_sub(1)?)?;
        let seen = |line: &u32| *line != 0 && *line != HIDDEN;
        let before = statements.partition_point(|(start, ..)| *start <= offset);
        let (_, file, line) = statements[..before]
            .iter()
            .rev()
            .find(|(.., line)| seen(line))
            .or_else(|| statements.iter().find(|(.., line)| seen(line)))?;
        Some((self.files.get((*file as usize).checked_sub(1)?)?, *line))
    }
}

/// Read one. `None` for the older kind that only Windows reads, and for one
/// that does not hold together.
pub fn read(data: &[u8]) -> Option<Lines> {
    if u32_at(data, 0)? != 0x424A_5342 {
        return None;
    }
    let mut at = 16 + u32_at(data, 12)? as usize;
    let count = u16_at(data, at.checked_add(2)?)?;
    at += 4;
    let (mut tables, mut blobs) = (&[][..], &[][..]);
    for _ in 0..count {
        let (start, size) = (u32_at(data, at)? as usize, u32_at(data, at + 4)? as usize);
        let name = data.get(at + 8..)?;
        let name = &name[..name.iter().take(32).position(|byte| *byte == 0)?];
        let stream = data.get(start..start.checked_add(size)?)?;
        match name {
            b"#~" => tables = stream,
            b"#Blob" => blobs = stream,
            _ => {}
        }
        at += 8 + (name.len() + 1).next_multiple_of(4);
    }

    let wide = *tables.get(6)?;
    let has = u32_at(tables, 8)? as u64 | (u32_at(tables, 12)? as u64) << 32;
    let mut at = 24;
    let (mut files, mut methods) = (0, 0);
    for table in 0..64 {
        if has >> table & 1 == 1 {
            match table {
                FILES => files = u32_at(tables, at)?,
                METHODS => methods = u32_at(tables, at)?,
                // One with other tables before these is not a separate PDB.
                0..FILES => return None,
                _ => {}
            }
            at += 4;
        }
    }
    let mut cell = |wide: bool| {
        let value = match wide {
            true => u32_at(tables, at),
            false => u16_at(tables, at).map(u32::from),
        };
        at += if wide { 4 } else { 2 };
        value
    };
    let (wide_id, wide_blob) = (wide & 2 != 0, wide & 4 != 0);

    let mut lines = Lines::default();
    for _ in 0..files {
        let name = cell(wide_blob)?;
        for wide in [wide_id, wide_blob, wide_id] {
            cell(wide)?;
        }
        lines.files.push(file_name(blobs, name)?);
    }
    for _ in 0..methods {
        let file = cell(files >= 1 << 16)?;
        let statements = match cell(wide_blob)? {
            0 => Vec::new(),
            at => statements(blob(blobs, at)?, file).unwrap_or_default(),
        };
        lines.methods.push(statements);
    }
    Some(lines)
}

fn blob(blobs: &[u8], at: u32) -> Option<&[u8]> {
    let mut numbers = Numbers(blobs.get(at as usize..)?);
    let length = numbers.next()? as usize;
    numbers.0.get(..length)
}

/// A path is kept as its parts, each of which is there once.
fn file_name(blobs: &[u8], at: u32) -> Option<String> {
    let (between, parts) = blob(blobs, at)?.split_first()?;
    let between = if *between == 0 { String::new() } else { char::from(*between).to_string() };
    let mut numbers = Numbers(parts);
    let mut names = Vec::new();
    while !numbers.0.is_empty() {
        names.push(String::from_utf8_lossy(blob(blobs, numbers.next()?)?));
    }
    Some(names.join(&between))
}

fn statements(blob: &[u8], file: u32) -> Option<Statements> {
    let mut numbers = Numbers(blob);
    numbers.next()?;
    let mut file = if file == 0 { numbers.next()? } else { file };
    let mut found = Vec::new();
    let (mut offset, mut line) = (0u32, None::<u32>);
    while !numbers.0.is_empty() {
        let further = numbers.next()?;
        // A method can go on in another file, as one with `#line` does.
        if further == 0 && !found.is_empty() {
            file = numbers.next()?;
            continue;
        }
        offset = offset.checked_add(further)?;
        let lines = numbers.next()?;
        let columns = if lines == 0 { numbers.next()? as i32 } else { numbers.signed()? };
        if lines == 0 && columns == 0 {
            found.push((offset, file, HIDDEN));
            continue;
        }
        line = match line {
            None => {
                let first = numbers.next()?;
                numbers.next()?;
                Some(first)
            }
            Some(line) => {
                let next = line.checked_add_signed(numbers.signed()?)?;
                numbers.signed()?;
                Some(next)
            }
        };
        found.push((offset, file, line?));
    }
    Some(found)
}

struct Numbers<'a>(&'a [u8]);

impl Numbers<'_> {
    fn next(&mut self) -> Option<u32> {
        self.with_size().map(|(number, _)| number)
    }

    fn with_size(&mut self) -> Option<(u32, u32)> {
        let number = compressed(self.0)?;
        let size = match self.0.first()? {
            byte if byte & 0x80 == 0 => 1,
            byte if byte & 0xc0 == 0x80 => 2,
            _ => 4,
        };
        self.0 = &self.0[size..];
        Some((number, [7, 14, 29][size / 2]))
    }

    /// The sign is the lowest bit, whatever the number is wide (II.23.2).
    fn signed(&mut self) -> Option<i32> {
        let (number, bits) = self.with_size()?;
        let half = (number >> 1) as i32;
        Some(if number & 1 == 0 { half } else { half - (1 << (bits - 1)) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_the_ones_the_standard_gives() {
        // ECMA-335 II.23.2 has these as its examples.
        for (bytes, wanted) in [
            (&[0x06][..], 3),
            (&[0x7b], -3),
            (&[0x80, 0x80], 64),
            (&[0x01], -64),
            (&[0xc0, 0x00, 0x40, 0x00], 8192),
            (&[0x80, 0x01], -8192),
            (&[0xdf, 0xff, 0xff, 0xfe], 268_435_455),
            (&[0xc0, 0x00, 0x00, 0x01], -268_435_456),
        ] {
            assert_eq!(Numbers(bytes).signed(), Some(wanted));
        }
    }
}
