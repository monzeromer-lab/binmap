//! What a C# program that was compiled to a native one stopped on.
//!
//! No .NET is there to be read: the program is like any other, with its stack
//! described the way the system does it and its lines in a file beside it.
//! What is its own is that it wrote down why it stopped (`recorded`), and
//! that is believed before anything that is worked out from the stack.

use super::dotnet_crash::{Told, say, short};
use super::dotnet_speed::here;
use binmap_binary::source::within;
use binmap_binary::symbols::SymbolTable;
use binmap_core::crash::{CrashReport, FrameConfidence, Grounding, StackEntry};
use binmap_core::error::{Error, Result};
use binmap_crash::classify::{self, Crash};
use binmap_crash::correspondence::{self, Correspondence};
use binmap_crash::dump::CoreDump;
use binmap_crash::memory::{CoreAndFiles, CoreMemory};
use binmap_crash::modules::Modules;
use binmap_crash::unwind::walk;
use binmap_dotnet::native::{follows_a_call, lines_of, managed, moved};
use binmap_dotnet::recorded::{self, Call, Failed, Record};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const LEFT_OFF: &str = "a native program has 8 KB to write down what stopped it, and this was \
                        more, so calls are missing";

/// One call, before it is known where in the source it is.
struct At {
    /// As it ran, and as the file numbers it.
    address: u64,
    linked: u64,
    /// As .NET calls it. The compiler has a name for the others.
    name: Option<String>,
}

pub(super) fn read(
    program: &Path,
    root: &Path,
    core: &[u8],
    dump: &CoreDump,
) -> Result<CrashReport> {
    let (path, binary) = the_one_that_crashed(program, core, dump)?;
    let bias = binmap_crash::bias::derive(dump, &binary)?;
    let own = managed(&binary).ok_or_else(|| {
        Error::Other(format!("{} has no C# in it that Binmap can tell apart", path.display()))
    })?;
    let stopped = dump.threads.iter().find(|thread| thread.signal != 0);
    let thread = stopped.unwrap_or_else(|| dump.crashing_thread());
    let base = dump.executable_mapping().map_or(bias.bias, |mapping| mapping.start);
    let record = recorded::find(core, base);

    // What it wrote down itself.
    let mut calls = Vec::new();
    let told = record.as_ref().and_then(|record| record.error.as_ref()).map(|error| {
        let returns = |address| follows_a_call(&binary, address);
        add(&mut calls, error, &|address| bias.to_link_time(address), &returns);
        Told::from(error)
    });

    // And where it did not, what the stack says.
    let mut incomplete =
        record.as_ref().filter(|record| !record.whole).map(|_| LEFT_OFF.to_string());
    let mut overflowed = false;
    if calls.is_empty() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let modules = Modules::load(dump, Some((&name, &binary)));
        let memory = CoreAndFiles { core: CoreMemory { dump, data: core }, modules: &modules };
        let stack = walk(&memory, &modules, &thread.registers)?;
        // What .NET has of its own below is how it ended and not why.
        calls.extend(stack.frames.iter().filter_map(|frame| {
            let linked = frame.link_time_address.filter(|at| own.contains(at))?;
            let module = modules.containing(frame.runtime_address)?;
            (module.base == base).then_some(At {
                address: frame.runtime_address,
                linked,
                name: None,
            })
        }));
        overflowed = matches!(classify::classify(dump, thread, &[]), Crash::StackOverflow);
        if !stack.stopped_because.is_complete() {
            incomplete = Some(stack.stopped_because.describe());
        }
    }

    let (title, mut look) = match (&told, &record) {
        (Some(told), _) => say(told),
        (None, Some(record)) if record.asked => (
            match &record.message {
                Some(message) => format!("Environment.FailFast: {}", short(message)),
                None => "The program stopped itself, with Environment.FailFast".into(),
            },
            "The program asked for this. Look at the call below that did.".into(),
        ),
        (None, Some(Record { message: Some(message), .. })) => (
            format!("An error that nothing caught: {}", short(message)),
            "What kind of error it was had no room where the program writes that down. Look at \
             the first call of yours below."
                .into(),
        ),
        _ if overflowed => (
            "Stack overflow".into(),
            "Something calls itself and does not stop. Look at which calls repeat below, and at \
             what was meant to end them."
                .into(),
        ),
        _ if calls.is_empty() => {
            return Err(Error::Other(format!(
                "The thread that stopped with signal {} was not running C#, and the program \
                 wrote nothing down about an error",
                thread.signal
            )));
        }
        _ => (
            format!("Stopped by signal {}", thread.signal),
            "The program wrote nothing down about an error, so the stack is all there is.".into(),
        ),
    };

    let (symbols, no_lines_because) = match lines_of(&path, &binary) {
        Ok(symbols) => (Some(symbols), None),
        Err(why) => (None, Some(why)),
    };
    // Which function each is in, and where that is from.
    let table = symbols.as_deref().and_then(|path| SymbolTable::read(path).ok());
    let functions: Vec<_> = calls
        .iter()
        .map(|call| {
            let symbol = table.as_ref()?.containing(call.linked)?;
            Some((symbol.name.clone(), symbol.address..symbol.address + symbol.size))
        })
        .collect();
    let asked = calls.iter().zip(&functions).map(|(call, function)| {
        (call.linked, function.as_ref().map_or(0..0, |(_, range)| range.clone()))
    });
    let asked: Vec<_> = asked.collect();
    let placed = |asked: &[_]| symbols.as_deref().and_then(|path| within(path, asked).ok());
    // .NET's own and that of packages was compiled somewhere else.
    let in_project = |file: &Path| {
        let file = here(&file.display().to_string(), root);
        root.join(&file).is_file().then_some(file)
    };
    let mut places = placed(&asked).unwrap_or_else(|| vec![None; calls.len()]);
    // What fails can be put behind the rest of a method, and the line it seems
    // to be on is then of something else. Where it is jumped to from says no
    // more than where to begin looking: not every line is written down.
    let mut leads = None;
    for ((address, function), place) in asked.iter().zip(&mut places) {
        let Some(place) = place.as_mut().filter(|place| place.line.is_some()) else { continue };
        let Some(jumps) = moved(&binary, function.clone(), place.since, *address) else { continue };
        place.line = None;
        let jumps: Vec<_> = jumps.into_iter().map(|jump| (jump, function.clone())).collect();
        let lines = placed(&jumps).unwrap_or_default();
        let lines: BTreeSet<u32> = lines.into_iter().filter_map(|place| place?.line).collect();
        if !lines.is_empty() && leads.is_none() && in_project(&place.file).is_some() {
            leads = Some(lines.iter().map(u32::to_string).collect::<Vec<_>>());
        }
    }
    if let Some(lines) = leads {
        let lines = match &lines[..] {
            [line] => format!("line {line}"),
            lines => format!("lines {}", lines.join(", ")),
        };
        look.push_str(&format!(
            " The compiler moved what failed to the end of its method and did not write down its \
             line. What leads there is at {lines}, or a little after."
        ));
    }

    let module = path.file_name().map(|name| name.to_string_lossy().into_owned());
    let calls = calls.into_iter().zip(functions).zip(places).enumerate();
    let entries: Vec<_> = calls
        .map(|(frame, ((call, function), place))| {
            let place = place.and_then(|place| Some((in_project(&place.file)?, place.line)));
            let yours = table.as_ref().map(|_| place.is_some());
            let (file, line) = place.unzip();
            StackEntry {
                frame,
                function: call.name.or(function.map(|(name, _)| name)),
                file,
                line: line.flatten(),
                inlined: false,
                confidence: FrameConfidence::Certain,
                module: module.clone(),
                address: call.address,
                yours,
                variables: Vec::new(),
            }
        })
        .collect();
    let unsaid = entries.iter().any(|entry| entry.file.is_some() && entry.line.is_none());
    let no_lines_because = no_lines_because.or(unsaid.then(|| {
        "Some calls have no line, because the native compiler did not write down where that part \
         of them came from."
            .into()
    }));

    Ok(CrashReport {
        title,
        what_to_look_at: look,
        provenance: Grounding {
            binary_matches: true,
            correspondence: format!(
                "{} is the build that crashed: the core dump has the same build id",
                path.display()
            ),
            bias_corroborated: !bias.derivation.needs_a_caveat(),
            resolved: entries.iter().filter(|entry| entry.line.is_some()).count(),
            total: entries.iter().filter(|entry| entry.yours != Some(false)).count(),
            incomplete_because: incomplete,
            no_lines_because,
        },
        entries,
        pid: thread.pid,
        signal: thread.signal,
        ran: dump.arguments.clone(),
        said: None,
        records_variables: None,
        code: Vec::new(),
        no_code: None,
    })
}

/// The build that crashed, where it was or where it is published to.
fn the_one_that_crashed(
    program: &Path,
    core: &[u8],
    dump: &CoreDump,
) -> Result<(PathBuf, Vec<u8>)> {
    let name = program.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let ran = dump.executable_mapping().map(|mapping| PathBuf::from(&mapping.path));
    if let Some(ran) = ran.as_ref().filter(|ran| ran.file_name() != program.file_name()) {
        return Err(Error::Other(format!(
            "This core dump is of {}, and not of {name}",
            ran.display()
        )));
    }
    let mut both = ran.into_iter().chain([program.to_path_buf()]);
    let found = both.find_map(|path| {
        let binary = std::fs::read(&path).ok()?;
        let same = correspondence::verify(dump, core, &binary, &path.display().to_string());
        matches!(same, Ok(Correspondence::Certain { .. })).then_some((path, binary))
    });
    found.ok_or_else(|| {
        Error::Other(format!(
            "{name} is not the build that crashed, or the core dump does not say which that was. \
             Binmap would name the wrong lines, so it reads nothing. Put the build that crashed \
             back, or let this one crash"
        ))
    })
}

/// From the first error out to the last: each was made where the one before
/// it was caught.
fn add(
    calls: &mut Vec<At>,
    error: &Failed,
    linked: &dyn Fn(u64) -> Option<u64>,
    returns: &dyn Fn(u64) -> bool,
) {
    if let Some(cause) = &error.cause {
        add(calls, cause, linked, returns);
    }
    calls.extend(error.calls.iter().enumerate().filter_map(|(index, Call { address, name })| {
        let at = linked(*address)?;
        // What returns there is just before it. What the processor stopped at
        // is it, and may be the first of its line.
        let stopped = index == 0 && error.trapped && !returns(at);
        Some(At { address: *address, linked: at - u64::from(!stopped), name: Some(name.clone()) })
    }));
}

impl From<&Failed> for Told {
    fn from(error: &Failed) -> Self {
        Self {
            kind: error.kind.clone(),
            message: error.message.clone(),
            cause: error.cause.as_deref().map(|cause| Box::new(Self::from(cause))),
        }
    }
}
