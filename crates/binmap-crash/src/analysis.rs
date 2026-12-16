//! One core dump read from end to end.
//!
//! The order matters and is the reason this is one function: a binary that did
//! not produce the core, or a load bias whose two derivations disagree, gives
//! a stack of real-looking names at real-looking lines, every one of them
//! wrong. So nothing is named before both have been checked.

use crate::classify::{self, Crash};
use crate::dump::CoreDump;
use crate::memory::{CoreAndFiles, CoreMemory};
use crate::modules::{Modules, Unavailable};
use crate::past::Past;
use crate::symbolize::{Resolved, Symbolizer};
use crate::unwind::{self, Recovered, Stack};
use crate::{bias, correspondence, panic, values};
use binmap_core::crash::{CrashReport, Variable};
use binmap_core::{Error, Result};
use std::collections::BTreeMap;
use std::path::Path;

/// How many frames have their variables read. A runaway recursion has
/// hundreds, all holding the same few names.
const FRAMES_READ: usize = 64;

/// Everything read out of one core.
pub struct Analysis {
    pub dump: CoreDump,
    pub correspondence: correspondence::Correspondence,
    pub bias: bias::LoadBias,
    pub stack: Stack,
    /// What each frame of the stack is, in the same order.
    pub resolved: Vec<Resolved>,
    /// The variables of each call, by frame and then by how deeply it was
    /// inlined, innermost first. The same shape as `resolved`.
    pub variables: Vec<Vec<Vec<Variable>>>,
    pub crash: Crash,
    /// Where a panic's message was read from.
    pub said: Option<&'static str>,
    /// Whether the program's debug information describes variables at all.
    /// `line-tables-only` does not, and then their absence says nothing.
    pub records_variables: bool,
    /// Files that were mapped and could not be read here.
    pub unavailable: Vec<Unavailable>,
}

impl Analysis {
    pub fn report(&self) -> CrashReport {
        crate::report::assemble(self)
    }
}

/// Read a core against the binary that produced it, or refuse.
pub fn analyse(core: &[u8], binary: &[u8], binary_path: &Path) -> Result<Analysis> {
    let dump = CoreDump::parse(core)?;
    let correspondence =
        correspondence::verify(&dump, core, binary, &binary_path.display().to_string())?;
    if !correspondence.permits_symbolization() {
        return Err(Error::Other(correspondence.describe()));
    }
    let bias = bias::derive(&dump, binary)?;

    let name =
        binary_path.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default();
    let modules = Modules::load(&dump, Some((&name, binary)));
    let memory = CoreAndFiles { core: CoreMemory { dump: &dump, data: core }, modules: &modules };

    let thread = dump.crashing_thread();
    let mut registers = Vec::new();
    let stack =
        unwind::walk_with(&memory.core, &modules, &thread.registers, &mut |current, known| {
            let vectors = registers.is_empty().then(|| thread.vectors.clone()).flatten();
            registers.push(Recovered::new(current, known).with_vectors(vectors));
        })?;

    // One reader per file, over every frame that landed in it.
    let mut by_module: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for frame in &stack.frames {
        if let Some((module, address)) = frame.module.as_deref().zip(frame.link_time_address) {
            by_module.entry(module).or_default().push(address);
        }
    }
    // For the program, the copy we were given and not whatever is at that path
    // now.
    let on_disk = |module: &str| {
        let module = Path::new(module);
        if module.file_name() == binary_path.file_name() { binary_path } else { module }.to_owned()
    };
    let symbolizers: BTreeMap<&str, Symbolizer> = by_module
        .iter()
        .filter_map(|(module, addresses)| {
            Some((*module, Symbolizer::load(&on_disk(module), addresses).ok()?))
        })
        .collect();
    let readers: BTreeMap<&str, values::Reader<'_>> = modules
        .loaded
        .iter()
        .filter(|module| by_module.contains_key(module.path.as_str()))
        .filter_map(|module| Some((module.path.as_str(), values::Reader::new(module)?)))
        .collect();

    let place = |frame: &unwind::Frame| -> Option<(String, u64)> {
        frame.module.clone().zip(frame.link_time_address)
    };
    let resolved: Vec<Resolved> = stack
        .frames
        .iter()
        .map(|frame| {
            place(frame)
                .and_then(|(module, at)| Some(symbolizers.get(module.as_str())?.resolve(at)))
                .unwrap_or_default()
        })
        .collect();
    let read = stack.frames.iter().take(FRAMES_READ).map(|frame| {
        place(frame).is_some_and(|(module, at)| {
            readers.get(module.as_str()).is_some_and(|reader| reader.is_rust(at))
        })
    });
    let past = Past::new(&modules, &memory, &stack.frames, &registers, read.collect());
    let mut variables = Vec::new();
    for (index, (frame, registers)) in stack.frames.iter().zip(&registers).enumerate() {
        let at = frame.module.as_deref().zip(frame.link_time_address);
        let names = &resolved[index];
        let caller = resolved
            .get(index + 1)
            .and_then(|names| names.locations.last()?.function.as_deref())
            .unwrap_or("its caller");
        let held = at
            .filter(|_| index < FRAMES_READ)
            .and_then(|(module, address)| {
                let reader = readers.get(module)?;
                let before = values::Before { past: &past, frame: index, caller };
                let cfa = frame.canonical_frame_address;
                Some(reader.variables(address, registers, cfa, &memory, Some(before)))
            })
            // Read and named by two readers of the same records. If they count
            // the inlined calls differently, whose variables are whose is not
            // known.
            .filter(|calls| calls.len() == names.locations.len())
            .unwrap_or_default();
        variables.push(held);
    }

    let records_variables = modules
        .loaded
        .iter()
        .filter(|module| Path::new(&module.path).file_name() == binary_path.file_name())
        .filter_map(|module| readers.get(module.path.as_str()))
        .any(values::Reader::describes_variables);
    let mut crash = classify::classify(&dump, thread, &resolved);
    let mut said = None;
    if let Crash::Panic { message } = &mut crash
        && let Some(text) = panic::message(&memory, &stack, &resolved)
    {
        *message = Some(text);
        said = Some(panic::SOURCE);
    }

    let unavailable = modules.unavailable;
    Ok(Analysis {
        correspondence,
        bias,
        stack,
        resolved,
        variables,
        crash,
        said,
        records_variables,
        unavailable,
        dump,
    })
}
