//! Code that was compiled when its assembly was made, with ReadyToRun.
//!
//! .NET says where the code came from that it compiles as it runs. For code
//! that was already there it says nothing, because the assembly does: a table
//! in the file has the same notes, packed the same way.

use crate::assembly::{Image, u16_at, u32_at};

/// The first version of the format that packs the notes as .NET 10 does, and
/// the only one that was seen.
const VERSION: u16 = 16;
const FUNCTIONS: u32 = 102;
const METHODS: u32 = 103;
const NOTES: u32 = 105;
/// Where a function begins and ends, and how to walk out of it.
const FUNCTION: usize = 12;

/// Where the code in one assembly came from. Places in it are counted from
/// where the assembly begins in memory.
pub struct Compiled<'a> {
    data: &'a [u8],
    functions: usize,
    count: u32,
    methods: usize,
    notes: usize,
}

impl<'a> Compiled<'a> {
    /// Nothing, for an assembly with no such code or of another version.
    pub fn read(data: &'a [u8]) -> Option<Self> {
        let image = Image::read(data)?;
        let header = image.place(image.native)?;
        if data.get(header..header + 4)? != b"RTR\0" || u16_at(data, header + 4)? != VERSION {
            return None;
        }
        let section = |wanted| {
            let mut all = (0..u32_at(data, header + 12)?.min(1_000) as usize).map(|index| {
                let at = header + 16 + index * 12;
                Some((u32_at(data, at)?, u32_at(data, at + 4)?, u32_at(data, at + 8)?))
            });
            let (_, at, size) = all.find_map(|one| one.filter(|one| one.0 == wanted))?;
            Some((image.place(at)?, size))
        };
        let (functions, size) = section(FUNCTIONS)?;
        Some(Self {
            data,
            functions,
            count: size / FUNCTION as u32,
            methods: section(METHODS)?.0,
            notes: section(NOTES)?.0,
        })
    }

    fn begins(&self, function: u32) -> Option<u32> {
        let at = self.functions + function as usize * FUNCTION;
        (function < self.count).then(|| u32_at(self.data, at))?
    }

    /// Where a method begins. One that is generic has no one place.
    pub fn method(&self, token: u32) -> Option<u32> {
        let row = token.checked_sub(0x0600_0001)?;
        let (entry, _) = self.number(self.entry(self.methods, row)?)?;
        self.begins(if entry & 1 == 0 { entry >> 1 } else { entry >> 2 })
    }

    /// The offset in what a method was compiled from, for a place in it.
    /// `start` is where the method begins.
    pub fn origin(&self, start: u32, at: u32) -> Option<u32> {
        let (mut low, mut high) = (0, self.count);
        while low < high {
            let middle = low + (high - low) / 2;
            match self.begins(middle)? < start {
                true => low = middle + 1,
                false => high = middle,
            }
        }
        if self.begins(low)? != start {
            return None;
        }
        let entry = self.entry(self.notes, low)?;
        // Methods with the same notes share them: this is how far back.
        let notes = match self.number(entry)? {
            (0, after) => after,
            (back, _) => entry.checked_sub(back as usize)?,
        };
        let places = crate::runtime::places(self.data.get(notes..)?)?;
        crate::trace::origin(&places, at.checked_sub(start)?)
    }

    /// Where one entry of a table is. Each 16 have a tree of their own, with
    /// the branches that hold nothing left out.
    fn entry(&self, table: usize, index: u32) -> Option<usize> {
        let (header, first) = self.number(table)?;
        if index >= header >> 2 {
            return None;
        }
        let part = index as usize / 16;
        let offset = match header & 3 {
            0 => u32::from(*self.data.get(first + part)?),
            1 => u32::from(u16_at(self.data, first + part * 2)?),
            _ => u32_at(self.data, first + part * 4)?,
        };
        let mut at = first + offset as usize;
        for bit in [8, 4, 2, 1] {
            let (branch, after) = self.number(at)?;
            at = match index & bit != 0 {
                true if branch & 2 != 0 => at + (branch >> 2) as usize,
                false if branch & 1 != 0 => after,
                // The only one there is under here, and which that is.
                _ if branch & 3 == 0 && branch >> 2 == index & 15 => return Some(after),
                _ => return None,
            };
        }
        Some(at)
    }

    /// A number of one to five bytes, and where it ends. The low bits of the
    /// first byte say how many.
    fn number(&self, at: usize) -> Option<(u32, usize)> {
        let first = *self.data.get(at)?;
        let more = first.trailing_ones() as usize;
        if more > 3 {
            return Some((u32_at(self.data, at + 1)?, at + 5));
        }
        let bytes = self.data.get(at..=at + more)?;
        let all = bytes.iter().rev().fold(0u32, |all, byte| all << 8 | u32::from(*byte));
        Some((all >> (more + 1), at + more + 1))
    }
}
