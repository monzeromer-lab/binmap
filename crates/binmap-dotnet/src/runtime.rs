//! Reading .NET's own memory, in the core dump of a program it ran.
//!
//! Where .NET keeps a thread's error, and which method some code belongs to,
//! is different in every version. Since .NET 9 the runtime carries a
//! description of that for debuggers: the place of each field, by name. All
//! offsets here come from it. What it leaves out is how an error's stack is
//! laid out and how code offsets are packed, and both are checked against
//! something else before they are believed.
//!
//! Every read can fail. A small dump leaves most of the memory out.

use crate::assembly::u16_at;
use object::{Object, ObjectSegment, ObjectSymbol};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Reads the memory that was saved.
pub type Saved<'a> = &'a dyn Fn(u64, usize) -> Option<Vec<u8>>;

const DESCRIPTION: &str = "DotNetRuntimeContractDescriptor";
const MAGIC: u64 = 0x0043_4144_4343_4e44;
/// `R_X86_64_RELATIVE`: an address in the file that moves with it.
const MOVES: u32 = 8;
/// No error is wrapped in more others, and a damaged list may go around.
const WRAPPED: usize = 16;
const LONGEST_TEXT: usize = 16 * 1024;
const MOST_CALLS: u64 = 10_000;

#[derive(Deserialize)]
struct Description {
    contracts: BTreeMap<String, u32>,
    types: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    globals: BTreeMap<String, serde_json::Value>,
}

/// The runtime as it was when the program stopped.
pub struct Runtime<'a> {
    saved: Saved<'a>,
    base: u64,
    /// Its library as the loader left it. What a dump leaves out of that was
    /// not changed, and is the same here.
    image: Vec<u8>,
    description: Description,
    pointers: Vec<u64>,
}

/// An error the program did not catch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thrown {
    /// What type it is, as a method of nothing.
    pub kind: Member,
    pub message: Option<String>,
    /// Innermost first.
    pub calls: Vec<Call>,
    /// The error it was made for.
    pub cause: Option<Box<Thrown>>,
}

impl Thrown {
    /// The error that all the others were made for.
    pub fn deepest(&self) -> &Thrown {
        self.cause.as_deref().map_or(self, Thrown::deepest)
    }
}

/// Something an assembly has in its tables.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Member {
    /// The file of the assembly, as the program had it.
    pub assembly: String,
    /// 0 for one made while running.
    pub token: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// Inside the instruction that was running, or that made the call.
    pub address: u64,
    pub method: Member,
}

impl<'a> Runtime<'a> {
    /// `file` is the runtime's library, which was loaded at `base`.
    pub fn open(saved: Saved<'a>, file: &[u8], base: u64) -> Result<Self, String> {
        let first = saved(base, 64);
        if first.is_some_and(|first| !file.starts_with(&first)) {
            return Err(".NET was updated since".into());
        }
        let library = object::File::parse(file).map_err(|error| error.to_string())?;
        let image = loaded(&library, base).ok_or(".NET's library does not hold together")?;
        let place = library
            .dynamic_symbols()
            .find(|symbol| symbol.name() == Ok(DESCRIPTION))
            .ok_or("only .NET 9 and later say how their memory is laid out")?
            .address();
        let mut runtime = Self {
            saved,
            base,
            image,
            description: Description {
                contracts: BTreeMap::new(),
                types: BTreeMap::new(),
                globals: BTreeMap::new(),
            },
            pointers: Vec::new(),
        };
        runtime.describe(base + place).ok_or("what .NET says about its memory was not read")??;
        Ok(runtime)
    }

    fn describe(&mut self, at: u64) -> Option<Result<(), String>> {
        if self.pointer(at)? != MAGIC {
            return None;
        }
        let length = self.number(at + 12)? as usize;
        let text = self.read(self.pointer(at + 16)?, length)?;
        let text = text.strip_suffix(&[0]).unwrap_or(&text);
        self.description = serde_json::from_slice(text).ok()?;
        let pointers = self.pointer(at + 32)?;
        self.pointers = (0..u64::from(self.number(at + 24)?.min(4096)))
            .map(|index| self.pointer(pointers + index * 8))
            .collect::<Option<_>>()?;
        let known = [("Exception", 1), ("Loader", 1), ("RuntimeTypeSystem", 1), ("Thread", 1)];
        for (contract, version) in known.into_iter().chain([("ExecutionManager", 2)]) {
            if self.description.contracts.get(contract) != Some(&version) {
                return Some(Err("this version of .NET is laid out in a way Binmap does not \
                                 know. It was written for .NET 10"
                    .into()));
            }
        }
        Some(Ok(()))
    }

    fn read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        (self.saved)(address, length).or_else(|| {
            let at = usize::try_from(address.checked_sub(self.base)?).ok()?;
            self.image.get(at..at.checked_add(length)?).map(<[u8]>::to_vec)
        })
    }

    fn pointer(&self, address: u64) -> Option<u64> {
        Some(u64::from_le_bytes(self.read(address, 8)?.try_into().ok()?))
    }

    fn number(&self, address: u64) -> Option<u32> {
        Some(u32::from_le_bytes(self.read(address, 4)?.try_into().ok()?))
    }

    fn short(&self, address: u64) -> Option<u16> {
        u16_at(&self.read(address, 2)?, 0)
    }

    /// Where a field is in its type.
    fn field(&self, of: &str, name: &str) -> Option<u64> {
        let field = self.description.types.get(of)?.get(name)?;
        field.as_u64().or_else(|| field.get(0)?.as_u64())
    }

    fn follow(&self, address: u64, of: &str, name: &str) -> Option<u64> {
        self.pointer(address.checked_add(self.field(of, name)?)?)
    }

    fn global(&self, name: &str) -> Option<u64> {
        let global = self.description.globals.get(name)?;
        // [[index], type] is kept elsewhere, and [value, type] or value is it.
        if let Some(index) = global.get(0).and_then(|one| one.get(0)) {
            return self.pointers.get(index.as_u64()? as usize).copied();
        }
        let value = global.get(0).unwrap_or(global);
        match value.as_str() {
            Some(text) => match text.strip_prefix("0x") {
                Some(digits) => u64::from_str_radix(digits, 16).ok(),
                None => text.parse().ok(),
            },
            None => value.as_u64(),
        }
    }

    /// The error a thread stopped with, and whether .NET had started to look
    /// for who catches it. Without that it may be an old one.
    pub fn thrown(&self, thread: u32) -> Option<(Thrown, bool)> {
        let store = self.pointer(self.global("ThreadStore")?)?;
        let link = self.field("Thread", "LinkNext")?;
        let mut next = self.follow(store, "ThreadStore", "FirstThreadLink")?;
        for _ in 0..100_000 {
            let one = next.checked_sub(link)?;
            if self.follow(one, "Thread", "OSId")? == u64::from(thread) {
                let looking = self.follow(one, "Thread", "ExceptionTracker")?;
                let handle = match looking {
                    0 => self.follow(one, "Thread", "LastThrownObject")?,
                    looking => self.follow(looking, "ExceptionInfo", "ThrownObject")?,
                };
                let error = self.error(self.pointer(handle)?, 0)?;
                return Some((error, looking != 0));
            }
            next = self.pointer(next)?;
        }
        None
    }

    fn type_of(&self, object: u64) -> Option<u64> {
        Some(self.pointer(object)? & !self.global("ObjectToMethodTableUnmask")?)
    }

    fn error(&self, object: u64, depth: usize) -> Option<Thrown> {
        let kind = self.type_of(object)?;
        let message = self.follow(object, "Exception", "_message").and_then(|text| {
            let length = self.number(text.checked_add(self.field("String", "m_StringLength")?)?)?;
            let first = text + self.field("String", "m_FirstChar")?;
            let units = self.read(first, (length as usize).min(LONGEST_TEXT) * 2)?;
            let units: Vec<u16> =
                units.as_chunks::<2>().0.iter().map(|u| u16::from_le_bytes(*u)).collect();
            Some(String::from_utf16_lossy(&units))
        });
        let cause = self
            .follow(object, "Exception", "_innerException")
            .filter(|cause| *cause != 0 && depth < WRAPPED)
            .and_then(|cause| self.error(cause, depth + 1));
        Some(Thrown {
            kind: self.type_in_its_assembly(kind)?,
            message: message.filter(|message| !message.is_empty()),
            calls: self.calls(object).unwrap_or_default(),
            cause: cause.map(Box::new),
        })
    }

    /// The calls .NET wrote into an error while it looked for who catches it.
    fn calls(&self, object: u64) -> Option<Vec<Call>> {
        let mut list = self.follow(object, "Exception", "_stackTrace").filter(|list| *list != 0)?;
        // With methods made while running, the list is the first of several
        // things that are kept together.
        if self.type_of(list)? == self.pointer(self.global("ObjectArrayMethodTable")?)? {
            list = self.pointer(list + self.global("PtrArrayOffsetToDataArray")?)?;
        }
        let bytes = u64::from(self.number(list + self.field("Array", "m_NumComponents")?)?);
        let first = list + 16;
        let count = self.pointer(first)?;
        if count > MOST_CALLS || count * 32 + 16 > bytes {
            return None;
        }
        (0..count)
            .map(|index| {
                let at = first + 16 + index * 32;
                let (address, handle) = (self.pointer(at)?, self.pointer(at + 16)?);
                // The method beside an address is the one that is there. That
                // it is so for each is how this is known to be the layout.
                let there = self.code_at(address).is_none_or(|(_, there)| there == handle);
                let method = self.method(handle).filter(|_| there)?;
                Some(Call { address, method })
            })
            .collect()
    }

    /// One that is in the program's own file has a name and no path.
    fn file_of_module(&self, module: u64) -> Option<String> {
        ["Path", "FileName"].into_iter().find_map(|field| {
            let at = self.follow(module, "Module", field).filter(|text| *text != 0)?;
            self.text(at).filter(|text| !text.is_empty())
        })
    }

    fn text(&self, mut at: u64) -> Option<String> {
        let mut units = Vec::new();
        while units.len() < LONGEST_TEXT {
            match self.short(at)? {
                0 => return Some(String::from_utf16_lossy(&units)),
                unit => units.push(unit),
            }
            at += 2;
        }
        None
    }

    fn type_in_its_assembly(&self, table: u64) -> Option<Member> {
        let module = self.follow(table, "MethodTable", "Module")?;
        let flags = self.number(table + self.field("MethodTable", "MTFlags2")?)?;
        Some(Member { assembly: self.file_of_module(module)?, token: 0x0200_0000 | flags >> 8 })
    }

    /// What a method of the runtime's is called in its assembly.
    fn method(&self, handle: u64) -> Option<Member> {
        let index = self.read(handle + self.field("MethodDesc", "ChunkIndex")?, 1)?[0];
        let before = u64::from(index) * self.global("MethodDescAlignment")?
            + self.field("MethodDescChunk", "!")?;
        let chunk = handle.checked_sub(before)?;
        let bits = self.global("MethodDescTokenRemainderBitCount")?;
        let part = |address, bits: u64| {
            Some(u32::from(self.short(address)?) & 1u32.checked_shl(bits as u32)?.checked_sub(1)?)
        };
        let high = part(
            chunk + self.field("MethodDescChunk", "FlagsAndTokenRange")?,
            24u64.checked_sub(bits)?,
        )?;
        let low = part(handle + self.field("MethodDesc", "Flags3AndTokenRemainder")?, bits)?;
        let row = high << bits | low;
        let table = self.follow(chunk, "MethodDescChunk", "MethodTable")?;
        let module = self.follow(table, "MethodTable", "Module")?;
        let token = if row == 0 { 0 } else { 0x0600_0000 | row };
        Some(Member { assembly: self.file_of_module(module)?, token })
    }

    /// The method an address is in: where it begins, and which it is.
    pub fn at(&self, address: u64) -> Option<(u64, Member)> {
        let (start, handle) = self.code_at(address)?;
        Some((start, self.method(handle)?))
    }

    fn code_at(&self, address: u64) -> Option<(u64, u64)> {
        let section = self.section(address)?;
        if self.follow(section, "RangeSection", "R2RModule")? != 0 {
            return self.compiled_before(section, address);
        }
        let start = self.compiled_here(section, address)?;
        let header = self.pointer(start.checked_sub(8)?)?;
        Some((start, self.follow(header, "RealCodeHeader", "MethodDesc")?))
    }

    /// The part of memory an address is in, out of .NET's table of them. Each
    /// level is picked by the next eight bits.
    fn section(&self, address: u64) -> Option<u64> {
        let mut table = self.global("ExecutionManagerCodeRangeMapAddress")?
            + self.field("RangeSectionMap", "TopLevelData")?;
        for level in (0..5).rev() {
            let index = address >> (17 + 8 * level) & 0xff;
            table = self.pointer(table + index * 8)? & !1;
            if table == 0 {
                return None;
            }
        }
        let mut part = table;
        for _ in 0..10_000 {
            if part == 0 {
                return None;
            }
            let of = "RangeSectionFragment";
            let begins = self.follow(part, of, "RangeBegin")?;
            if (begins..self.follow(part, of, "RangeEndOpen")?).contains(&address) {
                return self.follow(part, of, "RangeSection");
            }
            part = self.follow(part, of, "Next")? & !1;
        }
        None
    }

    /// Where the method begins that was compiled while the program ran.
    ///
    /// .NET has four bits for every 32 bytes of code, which say whether a
    /// method begins there and at which 4 of them. 32 of those bits that are
    /// all inside one method say where it begins instead.
    fn compiled_here(&self, section: u64, address: u64) -> Option<u64> {
        const HEAP: &str = "CodeHeapListNode";
        let mut heap = self.follow(section, "RangeSection", "HeapList")?;
        for _ in 0..100_000 {
            if heap == 0 {
                return None;
            }
            let end = self.follow(heap, HEAP, "EndAddress")?;
            if (self.follow(heap, HEAP, "StartAddress")?..end).contains(&address) {
                break;
            }
            heap = self.follow(heap, HEAP, "Next")?;
        }
        let base = self.follow(heap, HEAP, "MapBase")?;
        let map = self.follow(heap, HEAP, "HeaderMap")?;
        let offset = address.checked_sub(base)?;
        let begins = |piece: u64, four: u32| base + piece * 32 + u64::from(four - 1) * 4;

        let mut word = offset >> 8;
        // The pieces after this one say nothing about it.
        let mut value = self.number(map + word * 4)?;
        let mut last = offset >> 5 & 7;
        let mut first_look = true;
        loop {
            if value & 15 > 8 {
                return Some(base + u64::from(value & !15) + u64::from((value & 15) - 9) * 4);
            }
            for piece in (0..=last).rev() {
                let four = value >> (28 - 4 * piece) & 15;
                let start = (four != 0).then(|| begins(word * 8 + piece, four));
                if let Some(start) = start.filter(|start| *start <= address) {
                    return Some(start);
                }
            }
            // A long method is written down as such, so it is never far.
            if !first_look && value != 0 {
                return None;
            }
            first_look = false;
            word = word.checked_sub(1)?;
            value = self.number(map + word * 4)?;
            last = 7;
        }
    }

    /// The method that was compiled when its assembly was made.
    fn compiled_before(&self, section: u64, address: u64) -> Option<(u64, u64)> {
        const INFO: &str = "ReadyToRunInfo";
        let module = self.follow(section, "RangeSection", "R2RModule")?;
        let base = self.follow(section, "RangeSection", "RangeBegin")?;
        let own = self.follow(module, "Module", "ReadyToRunInfo")?;
        let info = match self.follow(own, INFO, "CompositeInfo")? {
            0 => own,
            together => together,
        };
        let count = self.number(info + self.field(INFO, "NumRuntimeFunctions")?)?;
        let table = self.follow(info, INFO, "RuntimeFunctions")?;
        let size = self.field("RuntimeFunction", "!")?;
        let begins = |index: u32| {
            let begins = self.number(table + u64::from(index) * size)?;
            Some(base + u64::from(begins))
        };
        let (mut low, mut high) = (0, count);
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            match begins(middle)? <= address {
                true => low = middle,
                false => high = middle,
            }
        }
        // A `catch` is a function of its own, after the method it is in.
        (low.saturating_sub(1_000)..=low).rev().find_map(|index| {
            let start = begins(index).filter(|start| *start <= address)?;
            Some((
                start,
                self.handle_of(info + self.field(INFO, "EntryPointToMethodDescMap")?, start)?,
            ))
        })
    }

    /// Look an address up in one of .NET's own tables.
    fn handle_of(&self, map: u64, key: u64) -> Option<u64> {
        let buckets = self.follow(map, "HashMap", "Buckets")?;
        let count = self.number(buckets)?;
        let size = self.field("Bucket", "!")?;
        let (keys, values) = (self.field("Bucket", "Keys")?, self.field("Bucket", "Values")?);
        let slots = self.global("HashMapSlotsPerBucket")?;
        let step =
            1 + ((key >> 5) as u32).wrapping_add(1) % count.checked_sub(1).filter(|n| *n > 0)?;
        let mut seed = (key >> 2) as u32;
        for _ in 0..count {
            let bucket = buckets + size * (1 + u64::from(seed % count));
            for slot in 0..slots {
                if self.pointer(bucket + keys + slot * 8)? == key {
                    let value = self.pointer(bucket + values + slot * 8)?;
                    return Some((value & self.global("HashMapValueMask")?) << 1);
                }
            }
            // The top bit says that some did not fit and are further on.
            if self.pointer(bucket + values)? >> 63 == 0 {
                return None;
            }
            seed = seed.wrapping_add(step);
        }
        None
    }

    /// For code that was compiled when its assembly was made: the file that
    /// has it, where in that the method begins and where the address is.
    pub fn in_its_file(&self, address: u64) -> Option<(String, u32, u32)> {
        let section = self.section(address)?;
        let module =
            self.follow(section, "RangeSection", "R2RModule").filter(|module| *module != 0)?;
        let base = self.follow(section, "RangeSection", "RangeBegin")?;
        let (start, _) = self.compiled_before(section, address)?;
        let inside = |address: u64| u32::try_from(address.checked_sub(base)?).ok();
        Some((self.file_of_module(module)?, inside(start)?, inside(address)?))
    }

    /// The offset in what a method was compiled from, for an address in it.
    /// Only for one compiled while the program ran.
    pub fn origin(&self, address: u64) -> Option<u32> {
        let section = self.section(address)?;
        if self.follow(section, "RangeSection", "R2RModule")? != 0 {
            return None;
        }
        let start = self.compiled_here(section, address)?;
        // The first thing in the header, which the description leaves out.
        let notes = self.pointer(self.pointer(start.checked_sub(8)?)?)?;
        crate::trace::origin(&self.places(notes, start)?, (address - start) as u32)
    }

    fn places(&self, notes: u64, start: u64) -> Option<Vec<(u32, i32)>> {
        let mut at = notes + 1;
        match self.read(notes, 1)?[0] {
            0 => {}
            // One that a faster version can take over from says how, first:
            // where it begins itself, and 4 bytes for each of its variables.
            1 if self.pointer(at + 8)? == start => {
                at += 40 + 4 * u64::from(self.number(at + 16)?);
            }
            _ => return None,
        }
        // It ends somewhere before the page does that is after it.
        let bytes = (1..=16)
            .rev()
            .find_map(|parts| self.read(at, parts * 64))
            .or_else(|| (1..64).rev().find_map(|length| self.read(at, length)))?;
        places(&bytes)
    }
}

/// Which instruction came from what, as .NET 10 packs it.
pub(crate) fn places(bytes: &[u8]) -> Option<Vec<(u32, i32)>> {
    let mut halves = Halves { bytes, at: 0 };
    let length = halves.number()? as usize;
    let _variables = halves.number()?;
    let first = halves.at.div_ceil(2);
    if length == 0 {
        return None;
    }
    let bytes = bytes.get(first..first.checked_add(length)?)?;
    let mut halves = Halves { bytes, at: 0 };
    let count = halves.number()? as usize;
    let (code, from) = (halves.number()? as usize + 1, halves.number()? as usize + 1);
    let first = halves.at.div_ceil(2);
    // It says how long it is too, and the two have to agree.
    let bits = count.checked_mul(2 + code + from)?;
    if code > 32 || from > 32 || first + bits.div_ceil(8) != length {
        return None;
    }
    let bit = |at: usize| u64::from(bytes[first + at / 8] >> (at % 8) & 1);
    let take = |at: usize, count: usize| (0..count).fold(0, |all, one| all | bit(at + one) << one);
    let mut offset = 0u32;
    (0..count)
        .map(|index| {
            let at = index * (2 + code + from);
            offset = offset.checked_add(take(at + 2, code) as u32)?;
            // The three places that are nowhere are the numbers below zero.
            let from = i32::try_from(take(at + 2 + code, from)).ok()? - 3;
            Some((offset, from))
        })
        .collect()
}

/// Numbers in pieces of four bits, three of which count.
struct Halves<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Halves<'_> {
    fn number(&mut self) -> Option<u32> {
        let mut number = 0u32;
        loop {
            let half = *self.bytes.get(self.at / 2)? >> (4 * (self.at % 2)) & 15;
            self.at += 1;
            number = number.checked_mul(8)? | u32::from(half & 7);
            if half & 8 == 0 {
                return Some(number);
            }
        }
    }
}

/// A library as the loader puts it in memory.
fn loaded(library: &object::File, base: u64) -> Option<Vec<u8>> {
    let end = library.segments().map(|one| one.address() + one.size()).max()?;
    let mut image = vec![0; usize::try_from(end).ok().filter(|end| *end < 1 << 30)?];
    for segment in library.segments() {
        let (at, data) = (segment.address() as usize, segment.data().ok()?);
        image.get_mut(at..at + data.len())?.copy_from_slice(data);
    }
    for (at, moved) in library.dynamic_relocations()? {
        if moved.flags()
            == (object::RelocationFlags::Elf { r_type: object::elf::RelocationType(MOVES) })
        {
            let at = at as usize;
            let address = base.wrapping_add(moved.addend() as u64);
            image.get_mut(at..at + 8)?.copy_from_slice(&address.to_le_bytes());
        }
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_net_10_packed_is_unpacked() {
        // Of a method in `corpus/dotnet/fall`, byte for byte.
        let packed = [0x96, 0x00, 0x53, 0x01, 0x02, 0xe9, 0x6c, 0x08, 0x02, 0x69];
        assert_eq!(places(&packed), Some(vec![(0, -2), (14, 0), (47, -3)]));
        // With one more place than there is room for.
        let packed = [0x96, 0x00, 0x54, 0x01, 0x02, 0xe9, 0x6c, 0x08, 0x02, 0x69];
        assert_eq!(places(&packed), None);
        for end in 0..8 {
            assert_eq!(places(&packed[..end]), None);
        }
    }
}
