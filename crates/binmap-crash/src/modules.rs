//! Every module the process had mapped (`F2.3`).
//!
//! A crash rarely happens in one binary. A Rust panic goes through `abort` in
//! libc, so the innermost frames are libc's, and an unwinder that only knows
//! the executable's `.eh_frame` stops at the first of them — which for an
//! aborting process is frame zero, leaving the entire Rust stack unreachable.
//! That is precisely what happened here before this module existed.
//!
//! So unwinding is per module: for each frame, find which mapped file the
//! program counter is in, and use *that* file's CFI and *that* file's load
//! bias. Each module gets its own bias because each is mapped independently.
//!
//! Libraries are read from the paths `NT_FILE` recorded. When one is missing —
//! a container, a different machine, an upgraded package — that module is
//! simply unavailable, and a frame in it says so instead of being unwound with
//! another module's tables.

use crate::dump::CoreDump;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One mapped file we could load.
pub struct Module {
    pub path: String,
    /// Where its first mapping starts at runtime.
    pub base: u64,
    /// Runtime bias: add to a link-time address to get a runtime one.
    pub bias: u64,
    /// The file's bytes.
    pub data: Vec<u8>,
    /// Its `.eh_frame`, extracted once.
    pub eh_frame: Vec<u8>,
    /// The link-time address of `.eh_frame`, which its pointer encodings are
    /// relative to. An unwinder given the wrong base decodes garbage without
    /// ever failing.
    pub eh_frame_address: u64,
    /// Where the mapping ends, so a lookup can tell which module owns an
    /// address.
    pub end: u64,
    /// Where each function's unwind entry is, by link-time address. Built on
    /// first use. Without it every frame of every sample reads the table from
    /// the start, and a profile of a program with fifty thousand functions
    /// managed two samples a second.
    index: std::sync::OnceLock<Vec<(u64, u64, usize)>>,
    /// The sections that are compressed in the file, as they are when not.
    unpacked: std::sync::OnceLock<BTreeMap<String, Vec<u8>>>,
}

impl Module {
    pub fn contains(&self, address: u64) -> bool {
        (self.base..self.end).contains(&address)
    }

    /// A runtime address as this module's DWARF numbers it.
    pub fn to_link_time(&self, runtime: u64) -> Option<u64> {
        runtime.checked_sub(self.bias)
    }

    /// Bytes of a section the program could not have written to.
    pub fn read_only(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        use object::{Object, ObjectSection, SectionFlags, elf};

        let file = object::File::parse(&*self.data).ok()?;
        let section = file.sections().find(|section| {
            // Debug information is not loaded, and says it is at zero. Asked
            // only whether it is writable, it answers for any low address.
            let fixed = match section.flags() {
                SectionFlags::Elf { sh_flags, .. } => {
                    sh_flags.0 & (elf::SHF_WRITE.0 | elf::SHF_ALLOC.0) == elf::SHF_ALLOC.0
                }
                _ => false,
            };
            fixed && (section.address()..section.address() + section.size()).contains(&address)
        })?;
        let start = (address - section.address()) as usize;
        section.data().ok()?.get(start..start.checked_add(length)?).map(<[u8]>::to_vec)
    }

    /// What is in a section, whether or not it is compressed in the file.
    /// Nothing, where there is no such section.
    pub fn section(&self, name: &str) -> &[u8] {
        use object::{Object, ObjectSection};
        let unpacked = self.unpacked.get_or_init(|| {
            let Ok(file) = object::File::parse(&*self.data) else { return BTreeMap::new() };
            let packed = file.sections().filter(|section| {
                use object::CompressionFormat::None as Plain;
                section.compressed_file_range().is_ok_and(|range| range.format != Plain)
            });
            packed
                .filter_map(|section| {
                    let data = binmap_binary::source::contents(&section)?.into_owned();
                    Some((section.name().ok()?.to_string(), data))
                })
                .collect()
        });
        if let Some(data) = unpacked.get(name) {
            return data;
        }
        let file = object::File::parse(&*self.data).ok();
        let section = file.as_ref().and_then(|file| file.section_by_name(name));
        section.and_then(|section| section.data().ok()).unwrap_or_default()
    }

    /// The offset in `.eh_frame` of the entry covering a link-time address.
    pub fn unwind_entry(&self, address: u64) -> Option<usize> {
        let index = self.index.get_or_init(|| self.build_index());
        let after = index.partition_point(|(start, ..)| *start <= address);
        let (_, end, offset) = index[..after].last()?;
        (address < *end).then_some(*offset)
    }

    /// Where the function at a link-time address starts and ends.
    pub fn function(&self, address: u64) -> Option<(u64, u64)> {
        let index = self.index.get_or_init(|| self.build_index());
        let after = index.partition_point(|(start, ..)| *start <= address);
        let (start, end, _) = index[..after].last()?;
        (address < *end).then_some((*start, *end))
    }

    /// Whether unwinding a panic can continue inside the function at an
    /// address, which is a way into it that no jump shows.
    pub fn is_landed_in(&self, address: u64) -> bool {
        use gimli::{BaseAddresses, EhFrame, LittleEndian, UnwindSection};
        let table = EhFrame::new(&self.eh_frame, LittleEndian);
        let bases = BaseAddresses::default().set_eh_frame(self.eh_frame_address);
        self.unwind_entry(address)
            .and_then(|at| table.fde_from_offset(&bases, at.into(), EhFrame::cie_from_offset).ok())
            .is_none_or(|entry| entry.lsda().is_some())
    }

    fn build_index(&self) -> Vec<(u64, u64, usize)> {
        use gimli::{BaseAddresses, CieOrFde, EhFrame, LittleEndian, UnwindSection};
        let table = EhFrame::new(&self.eh_frame, LittleEndian);
        let bases = BaseAddresses::default().set_eh_frame(self.eh_frame_address);
        let mut entries = table.entries(&bases);
        let mut index = Vec::new();
        // A table damaged part-way still describes everything before that.
        while let Ok(Some(entry)) = entries.next() {
            let CieOrFde::Fde(partial) = entry else { continue };
            if let Ok(entry) = partial.parse(EhFrame::cie_from_offset)
                && entry.len() > 0
            {
                let start = entry.initial_address();
                index.push((start, start + entry.len(), entry.offset()));
            }
        }
        index.sort_unstable();
        index
    }
}

#[cfg(test)]
impl Module {
    /// One with nothing in it, at its own link-time addresses.
    pub fn empty() -> Self {
        Self {
            path: String::new(),
            base: 0,
            bias: 0,
            data: Vec::new(),
            eh_frame: Vec::new(),
            eh_frame_address: 0,
            end: 0,
            index: std::sync::OnceLock::new(),
            unpacked: std::sync::OnceLock::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::{Object, ObjectSection};

    #[test]
    fn parts_of_a_program_that_are_mapped_elsewhere_do_not_say_where_it_is() {
        use crate::dump::Mapping;
        let data = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let mapping = |start: u64, length: u64, file_offset| Mapping {
            path: "/program".into(),
            start,
            end: start + length,
            file_offset,
        };
        let dump = CoreDump {
            threads: Vec::new(),
            mappings: vec![
                // Two files behind it, and the first page of the program again.
                mapping(0x1000_0000, 0x2000, 0x22_7a00),
                mapping(0x2000_0000, 0x1000, 0),
                mapping(0x7000_0000, 0x1000, 0),
                mapping(0x7000_1000, 0x3000, 0x1000),
                mapping(0xf000_0000_0000, 0x2000, 0x30_0000),
            ],
            segments: Vec::new(),
            executable: None,
            arguments: Vec::new(),
            auxv_phdr: None,
            auxv_entry: None,
        };
        assert_eq!(as_a_program(&data, "/program", &dump), Some((0x7000_0000, 0x7000_4000)));
        assert_eq!(as_a_program(&data, "/another", &dump), None);
    }

    #[test]
    fn what_could_be_written_to_is_not_read_from_the_file() {
        let data = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let place = |name: &str| {
            let file = object::File::parse(&*data).unwrap();
            file.section_by_name(name).map(|section| section.address())
        };
        let constant = place(".rodata").expect("a program has constants");
        let variable = place(".data").expect("a program has variables");
        let module = Module { data: data.clone(), ..Module::empty() };
        assert!(module.read_only(constant, 8).is_some());
        // The debug information says it is at zero and is longer than this
        // address, so it was read as if it were the variable.
        assert_eq!(module.read_only(variable, 8), None);
        assert_eq!(module.read_only(0x40, 8), None);
    }
}

impl std::fmt::Debug for Module {
    /// Without this the `data` field prints megabytes of bytes.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Module")
            .field("path", &self.path)
            .field("base", &format_args!("{:#x}", self.base))
            .field("bias", &format_args!("{:#x}", self.bias))
            .field("eh_frame", &format_args!("{} bytes", self.eh_frame.len()))
            .finish()
    }
}

/// A module that could not be loaded, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unavailable {
    pub path: String,
    pub base: u64,
    pub because: String,
}

/// Where a file was mapped to be run, when other parts of it were mapped too.
///
/// A program can carry files behind its own end and map each of them from
/// itself, as a C# program published in one file does. Those may well be below
/// it. The beginning with the most of its parts around it is the one that runs.
fn as_a_program(data: &[u8], path: &str, dump: &CoreDump) -> Option<(u64, u64)> {
    use object::{Object, ObjectSegment};

    let all: Vec<_> = dump.mappings.iter().filter(|mapping| mapping.path == path).collect();
    let file = object::File::parse(data).ok()?;
    let length = file.segments().map(|one| one.address() + one.size()).max()?;
    let first = file.segments().map(|one| one.address()).min()?;
    let within = |start: u64| {
        let end = start + (length - first);
        all.iter().filter(move |mapping| (start..end).contains(&mapping.start))
    };
    let begins = all.iter().filter(|mapping| mapping.file_offset == 0);
    let begin = begins.max_by_key(|mapping| within(mapping.start).count())?;
    Some((begin.start, within(begin.start).map(|mapping| mapping.end).max()?))
}

/// Everything mapped, loaded where possible.
#[derive(Debug, Default)]
pub struct Modules {
    pub loaded: Vec<Module>,
    /// Recorded rather than dropped: a frame in an unavailable module is a
    /// frame we cannot symbolize, and the reader should be told which library
    /// is missing rather than shown a gap.
    pub unavailable: Vec<Unavailable>,
}

impl Modules {
    /// Load every mapped file the core names.
    ///
    /// `substitute` lets a caller point at a copy of the executable — the
    /// usual case, where the core is being read on a different machine or the
    /// binary has moved.
    pub fn load(dump: &CoreDump, substitute: Option<(&str, &[u8])>) -> Self {
        let mut modules = Self::default();

        // The lowest mapping of each path is where that file was loaded. A
        // library is mapped several times, once per segment, and only the
        // first is at file offset zero.
        let mut lowest: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
        for mapping in &dump.mappings {
            let entry = lowest.entry(mapping.path.as_str()).or_insert((mapping.start, mapping.end));
            entry.0 = entry.0.min(mapping.start);
            entry.1 = entry.1.max(mapping.end);
        }

        for (path, (base, end)) in lowest {
            // Anonymous and special mappings are not files.
            if path.is_empty() || path.starts_with('[') {
                continue;
            }

            let data = match substitute {
                Some((name, bytes)) if path.ends_with(name) || name.ends_with(path) => {
                    bytes.to_vec()
                }
                _ => match std::fs::read(path) {
                    Ok(data) => data,
                    Err(error) => {
                        modules.unavailable.push(Unavailable {
                            path: path.to_string(),
                            base,
                            because: format!("could not be read: {error}"),
                        });
                        continue;
                    }
                },
            };

            let (base, end) = as_a_program(&data, path, dump).unwrap_or((base, end));
            match Self::describe(path, base, end, data) {
                Ok(module) => modules.loaded.push(module),
                Err(because) => {
                    modules.unavailable.push(Unavailable { path: path.to_string(), base, because })
                }
            }
        }

        modules
    }

    /// Extract what unwinding needs from one file.
    fn describe(
        path: &str,
        base: u64,
        end: u64,
        data: Vec<u8>,
    ) -> std::result::Result<Module, String> {
        use object::{Object, ObjectSection, ObjectSegment};

        let file = object::File::parse(&*data)
            .map_err(|error| format!("is not an object file: {error}"))?;

        // Each module's bias is its own: base minus the link-time address of
        // its first loadable segment. Using the executable's bias for a
        // library would place every library frame in the wrong function.
        // The lowest loadable address, with no filtering. An earlier version
        // discarded a zero vaddr — which is exactly what a shared library has —
        // so every library's bias was computed from its *second* segment and
        // every library frame unwound to the wrong place.
        let first_load = file.segments().map(|segment| segment.address()).min().unwrap_or(0);
        let bias = base.saturating_sub(first_load);

        let section = file.section_by_name(".eh_frame");
        let eh_frame = section
            .as_ref()
            .and_then(|section| section.uncompressed_data().ok())
            .map(|data| data.to_vec())
            .unwrap_or_default();
        let eh_frame_address = section.as_ref().map(|section| section.address()).unwrap_or(0);

        if eh_frame.is_empty() {
            return Err("carries no .eh_frame, so frames in it cannot be unwound".into());
        }

        Ok(Module {
            path: path.to_string(),
            base,
            bias,
            data,
            eh_frame,
            eh_frame_address,
            end,
            index: std::sync::OnceLock::new(),
            unpacked: std::sync::OnceLock::new(),
        })
    }

    /// Which module a runtime address belongs to.
    pub fn containing(&self, address: u64) -> Option<&Module> {
        self.loaded.iter().find(|module| module.contains(address))
    }

    /// Why an address could not be handled, when it is in a module we could
    /// not load.
    pub fn why_unavailable(&self, address: u64) -> Option<&Unavailable> {
        self.unavailable.iter().find(|module| module.base <= address)
    }
}
