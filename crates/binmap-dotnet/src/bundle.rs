//! A program published as a single file: the .NET host, with the files it would
//! otherwise ship beside it put behind it, and a list of them at the end.

use std::borrow::Cow;
use std::io::Read;
use std::ops::Range;

/// Comes right after the place of the list, in every host.
const MARK: [u8; 32] = [
    0x8b, 0x12, 0x02, 0xb9, 0x6a, 0x61, 0x20, 0x38, 0x72, 0x7b, 0x93, 0x02, 0x14, 0xd7, 0xa0, 0x32,
    0x13, 0xf5, 0xb9, 0xe6, 0xef, 0xae, 0x33, 0x18, 0xee, 0x3b, 0x2d, 0xce, 0x24, 0xb3, 0x6a, 0xae,
];

/// One file inside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inside {
    pub path: String,
    pub place: Range<usize>,
    pub compressed: bool,
    /// How long it is when it is not compressed.
    pub size: usize,
}

impl Inside {
    /// What is in it, out of the program it is in.
    pub fn open<'a>(&self, program: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        let data = program.get(self.place.clone())?;
        if !self.compressed {
            return Some(Cow::Borrowed(data));
        }
        let mut whole = Vec::new();
        let most = self.size as u64 + 1;
        flate2::read::DeflateDecoder::new(data).take(most).read_to_end(&mut whole).ok()?;
        (whole.len() == self.size).then_some(Cow::Owned(whole))
    }
}

/// Whether this is the .NET host, which only starts something else.
pub fn is_a_host(program: &[u8]) -> bool {
    program.windows(MARK.len()).any(|bytes| bytes == MARK)
}

/// The files in a program, or nothing if it is not one of these.
pub fn read(program: &[u8]) -> Option<Vec<Inside>> {
    let mark = program.windows(MARK.len()).position(|bytes| bytes == MARK)?;
    let at = program.get(mark.checked_sub(8)?..mark)?;
    let at = usize::try_from(u64::from_le_bytes(at.try_into().ok()?)).ok()?;
    // A host with nothing behind it says zero.
    let mut list = List(program.get(at..).filter(|_| at > 0)?);
    let version = list.number(4)?;
    list.number(4)?;
    let count = list.number(4)?;
    list.text()?;
    // Where its settings are, which are files of the list as well.
    if version >= 2 {
        list.take(40)?;
    }
    let mut files = Vec::new();
    for _ in 0..count {
        let start = usize::try_from(list.number(8)?).ok()?;
        let size = usize::try_from(list.number(8)?).ok()?;
        let packed = if version >= 6 { usize::try_from(list.number(8)?).ok()? } else { 0 };
        list.take(1)?;
        let path = list.text()?.replace('\\', "/");
        let place = start..start.checked_add(if packed > 0 { packed } else { size })?;
        program.get(place.clone())?;
        files.push(Inside { path, place, compressed: packed > 0, size });
    }
    // Every byte is in one of them at most.
    let mut places: Vec<_> = files.iter().map(|file| file.place.clone()).collect();
    places.sort_by_key(|place| (place.start, place.end));
    places.windows(2).all(|two| two[0].end <= two[1].start).then_some(files)
}

struct List<'a>(&'a [u8]);

impl<'a> List<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn number(&mut self, bytes: usize) -> Option<u64> {
        let mut number = [0; 8];
        number[..bytes].copy_from_slice(self.take(bytes)?);
        Some(u64::from_le_bytes(number))
    }

    fn text(&mut self) -> Option<String> {
        let mut length = 0;
        for shift in [0, 7] {
            let byte = self.take(1)?[0] as usize;
            length |= (byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return String::from_utf8(self.take(length)?.to_vec()).ok();
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(end: u64) -> Vec<u8> {
        let mut data = b"hosthello".to_vec();
        let list = (data.len() + 8 + MARK.len()) as u64;
        data.extend(list.to_le_bytes());
        data.extend(MARK);
        for number in [6u32, 0, 1] {
            data.extend(number.to_le_bytes());
        }
        data.extend(b"\x02id");
        data.extend([0; 40]);
        for number in [4, end, 0] {
            data.extend(number.to_le_bytes());
        }
        data.extend(b"\x01\x05a.dll");
        data
    }

    #[test]
    fn the_files_in_a_program_are_found() {
        let found = read(&program(5)).unwrap();
        assert_eq!(
            found,
            [Inside { path: "a.dll".into(), place: 4..9, compressed: false, size: 5 }]
        );
    }

    #[test]
    fn one_that_says_more_than_there_is_is_not_believed() {
        assert_eq!(read(&program(5000)), None);
        assert_eq!(read(&program(5)[..80]), None);
        assert_eq!(read(b"an ordinary program"), None);
    }
}
