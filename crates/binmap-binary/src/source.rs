//! Mapping an address back to a source line (`F1.6`).
//!
//! `addr2line` does this, and TOOLING §2.3 is emphatic that it is the thing
//! not to reimplement: its `find_frames` returns the inlined frames as well as
//! the physical one, inline reconstruction is subtle, and this crate is what
//! Rust's own backtrace machinery uses. Phase 2 depends on the same call, so
//! getting it wrong here would be wrong twice.
//!
//! **The load-bias trap, noted before it bites.** Every address in a core dump
//! is a runtime address and every address in DWARF is a link-time one, so
//! Phase 2 will have to subtract a bias before any lookup. It does not arise
//! here — a symbol table read from the file on disk is already in link-time
//! addresses — and it is written down because getting it wrong produces
//! plausible-looking, entirely wrong symbolization, which is the worst failure
//! mode available.

use crate::symbols::Symbol;
use binmap_core::error::{Error, Result};
use binmap_core::location::SourceSpan;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Where a symbol's code came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceOrigin {
    pub file: PathBuf,
    pub line: u32,
    /// The function this physically is, where the debug information names it.
    pub function: Option<String>,
    /// Frames the compiler inlined into this one, outermost first. This one is
    /// not among them.
    ///
    /// A physical frame in an optimized Rust binary routinely represents
    /// several logical ones, and "this function did not physically exist" is
    /// exactly the confusion the product exists to resolve.
    pub inlined: Vec<InlinedFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlinedFrame {
    pub function: String,
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
}

impl SourceOrigin {
    pub fn span(&self) -> SourceSpan {
        SourceSpan { file: self.file.clone(), line: self.line, column: None }
    }
}

/// A DWARF context for one artifact.
///
/// Construction parses and indexes the debug info and is expensive; lookups
/// are cheap. TOOLING §2.3 says to build one per binary and reuse it, so this
/// owns the mapped file and hands out lookups.
#[derive(Debug)]
pub struct SourceMap {
    /// Resolved spans by address, built eagerly for the symbols asked about.
    ///
    /// Holding the `addr2line::Context` itself would mean holding a borrow of
    /// the file bytes, which makes the type self-referential. The symbols are
    /// known up front, so resolving them all at once and keeping the answers
    /// is simpler and no slower.
    by_address: BTreeMap<u64, SourceOrigin>,
    /// Whether the artifact carried debug info at all.
    pub has_debug_info: bool,
}

impl SourceMap {
    /// Resolve every symbol's address in one pass.
    ///
    /// A binary with no debug info is not an error — it is the normal result
    /// of a release build, and `strip` or `debug = 0` produces it. The caller
    /// gets an empty map and `has_debug_info: false`, which is a fact to
    /// report rather than a failure to raise.
    pub fn resolve(artifact: &Path, symbols: &[Symbol]) -> Result<Self> {
        let bytes = std::fs::read(artifact).map_err(|source| Error::io(artifact, source))?;
        let object = object::File::parse(&*bytes).map_err(|error| {
            Error::Other(format!("{} is not an object file: {error}", artifact.display()))
        })?;

        let sections = debug_sections(&object);
        let context = match addr2line::Context::from_dwarf(
            sections.borrow(|section| addr2line::gimli::EndianSlice::new(section, endian(&object))),
        ) {
            Ok(context) => context,
            // No debug info, or none we can read. Either way the answer is
            // "nothing to map", not "the read failed".
            Err(_) => return Ok(Self { by_address: BTreeMap::new(), has_debug_info: false }),
        };

        let mut by_address = BTreeMap::new();
        for symbol in symbols {
            if let Some(origin) = lookup(&context, symbol.address) {
                by_address.insert(symbol.address, origin);
            }
        }

        let has_debug_info = !by_address.is_empty();
        Ok(Self { by_address, has_debug_info })
    }

    /// Resolve a specific set of addresses rather than every symbol's start.
    ///
    /// Crash analysis needs this: a faulting program counter is somewhere in
    /// the *middle* of a function, and `resolve` only keys on the addresses
    /// symbols begin at, so every stack frame missed and reported "no line
    /// information" while the binary had full debug info. The addresses are
    /// known up front once the stack has been walked, so this keeps the same
    /// resolve-eagerly shape and the same reason for it.
    pub fn for_addresses(artifact: &Path, addresses: &[u64]) -> Result<Self> {
        let bytes = std::fs::read(artifact).map_err(|source| Error::io(artifact, source))?;
        let object = object::File::parse(&*bytes).map_err(|error| {
            Error::Other(format!("{} is not an object file: {error}", artifact.display()))
        })?;

        let sections = debug_sections(&object);
        let context = match addr2line::Context::from_dwarf(
            sections.borrow(|section| addr2line::gimli::EndianSlice::new(section, endian(&object))),
        ) {
            Ok(context) => context,
            Err(_) => return Ok(Self { by_address: BTreeMap::new(), has_debug_info: false }),
        };

        let mut by_address = BTreeMap::new();
        for address in addresses {
            if let Some(origin) = lookup(&context, *address) {
                by_address.insert(*address, origin);
            }
        }
        let has_debug_info = !by_address.is_empty();
        Ok(Self { by_address, has_debug_info })
    }

    pub fn of(&self, symbol: &Symbol) -> Option<&SourceOrigin> {
        self.by_address.get(&symbol.address)
    }

    pub fn at(&self, address: u64) -> Option<&SourceOrigin> {
        self.by_address.get(&address)
    }

    pub fn len(&self) -> usize {
        self.by_address.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_address.is_empty()
    }

    /// What fraction of the symbols asked about were mapped.
    ///
    /// Reported rather than assumed: an attribution that maps a tenth of its
    /// symbols to source is a much weaker thing than one that maps all of
    /// them, and the difference is invisible unless it is carried.
    pub fn coverage(&self, symbols: &[Symbol]) -> f64 {
        if symbols.is_empty() {
            return 0.0;
        }
        self.by_address.len() as f64 / symbols.len() as f64
    }
}

/// One address, with its inlined frames.
fn lookup<R>(context: &addr2line::Context<R>, address: u64) -> Option<SourceOrigin>
where
    R: addr2line::gimli::Reader,
{
    let mut frames = context.find_frames(address).skip_all_loads().ok()?;

    // addr2line yields the innermost call first and ends with the function
    // whose code this physically is.
    let mut calls = Vec::new();
    while let Ok(Some(frame)) = frames.next() {
        let function = frame
            .function
            .as_ref()
            .and_then(|name| name.demangle().ok().map(|name| name.into_owned()))
            .unwrap_or_default();
        let file = frame.location.as_ref().and_then(|l| l.file).map(PathBuf::from);
        let line = frame.location.as_ref().and_then(|l| l.line);
        calls.push(InlinedFrame { function, file, line });
    }

    let physical = calls.pop()?;
    // The place nearest the outside that has one.
    let file = physical.file.or_else(|| calls.iter().rev().find_map(|call| call.file.clone()))?;
    let line = physical.line.or_else(|| calls.iter().rev().find_map(|call| call.line));
    calls.retain(|call| !call.function.is_empty());
    calls.reverse();
    Some(SourceOrigin {
        file,
        line: line.unwrap_or(0),
        function: Some(physical.function).filter(|function| !function.is_empty()),
        inlined: calls,
    })
}

/// Where an address in a function is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub file: PathBuf,
    pub line: Option<u32>,
    /// From which address on that is said.
    pub since: u64,
}

/// The file each function is from, and the line at an address in it, where the
/// function itself says so.
///
/// The native compiler of .NET gives the code that sets a function up no line,
/// and writes one table for all of them. Whoever reads that as it stands is
/// given the last line of the function before.
pub fn within(artifact: &Path, places: &[(u64, Range<u64>)]) -> Result<Vec<Option<Place>>> {
    let bytes = std::fs::read(artifact).map_err(|source| Error::io(artifact, source))?;
    let object = object::File::parse(&*bytes).map_err(|error| {
        Error::Other(format!("{} is not an object file: {error}", artifact.display()))
    })?;
    let sections = debug_sections(&object);
    let dwarf =
        sections.borrow(|section| addr2line::gimli::EndianSlice::new(section, endian(&object)));
    let Ok(context) = addr2line::Context::from_dwarf(dwarf) else {
        return Ok(vec![None; places.len()]);
    };
    let place = |(address, function): &(u64, Range<u64>)| {
        let rows = context.find_location_range(function.start, function.end).ok()?;
        let mut found: Option<Place> = None;
        for (begin, length, row) in rows.filter(|(begin, ..)| function.contains(begin)) {
            let here = (begin..begin + length).contains(address);
            if let Some(file) = row.file.filter(|_| here || found.is_none()) {
                let line = row.line.filter(|line| here && *line > 0);
                found = Some(Place { file: file.into(), line, since: begin });
            }
        }
        found
    };
    Ok(places.iter().map(place).collect())
}

/// What is in a section, whether or not it is compressed in the file.
///
/// Only what `zlib` packs is unpacked, which is what compilers and linkers do
/// unless asked for `zstd`.
pub fn contents<'a>(section: &object::Section<'a, '_>) -> Option<Cow<'a, [u8]>> {
    use object::CompressionFormat;
    use object::read::ObjectSection;
    use std::io::Read;

    let packed = section.compressed_data().ok()?;
    match packed.format {
        CompressionFormat::None => Some(Cow::Borrowed(packed.data)),
        CompressionFormat::Zlib => {
            let mut data = Vec::new();
            let stream = flate2::read::ZlibDecoder::new(packed.data);
            stream.take(packed.uncompressed_size).read_to_end(&mut data).ok()?;
            (data.len() as u64 == packed.uncompressed_size).then_some(Cow::Owned(data))
        }
        _ => None,
    }
}

/// The debug information of a file, as `gimli` wants it.
///
/// A section that is absent is empty, not an error: a binary built without
/// `.debug_loclists` simply has none, and refusing to read the rest because of
/// it would make partial debug info useless. One that is compressed is there.
fn debug_sections<'a>(object: &object::File<'a>) -> addr2line::gimli::DwarfSections<Cow<'a, [u8]>> {
    use object::read::Object;
    let loaded = addr2line::gimli::DwarfSections::load(|id| {
        let section = object.section_by_name(id.name());
        let data = section.and_then(|section| contents(&section));
        Ok::<_, std::convert::Infallible>(data.unwrap_or_default())
    });
    match loaded {
        Ok(sections) => sections,
        Err(never) => match never {},
    }
}

fn endian(object: &object::File<'_>) -> addr2line::gimli::RunTimeEndian {
    use object::read::Object;
    match object.is_little_endian() {
        true => addr2line::gimli::RunTimeEndian::Little,
        false => addr2line::gimli::RunTimeEndian::Big,
    }
}
