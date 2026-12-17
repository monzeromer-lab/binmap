//! What a C# program stopped on, out of its core dump.
//!
//! Orchestration only: the dump and the native half of the stack are
//! `binmap-crash`'s, .NET's memory and its names are `binmap-dotnet`'s, and
//! stepping over what .NET compiled is `binmap-perf`'s.

use super::Inner;
use super::dotnet_speed::here;
use binmap_core::crash::{CrashReport, FrameConfidence, Grounding, StackEntry};
use binmap_core::error::{Error, Result};
use binmap_core::traits::Target;
use binmap_crash::dump::CoreDump;
use binmap_crash::memory::{CoreAndFiles, CoreMemory, Memory, Undone};
use binmap_crash::modules::Modules;
use binmap_crash::registers::{PtraceSlot, Registers};
use binmap_crash::unwind::{StoppedBecause, walk};
use binmap_dotnet::assembly::Names;
use binmap_dotnet::bundle::{self, Inside};
use binmap_dotnet::compiled::Compiled;
use binmap_dotnet::pdb::{self, Lines};
use binmap_dotnet::project::discover;
use binmap_dotnet::published::{native, runs};
use binmap_dotnet::runtime::{Member, Runtime, Thrown};
use binmap_perf::managed::{Code, undo};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const RUNTIME: &str = "libcoreclr.so";
/// What .NET leaves behind with a thread that has no room left.
const NO_ROOM: &str = "System.StackOverflowException";
const ITSELF: &str = "System.Environment.FailFast";

impl Inner {
    pub(super) fn published_crash(
        &self,
        target: &Target,
        core: &[u8],
        dump: &CoreDump,
    ) -> Result<CrashReport> {
        let root = self.config.read().expect("config poisoned").root.clone();
        let absolute = |path: &Path| path.canonicalize().map_err(|source| Error::io(path, source));
        let root = absolute(&root)?;
        let project = discover(&root)
            .into_iter()
            .find(|project| absolute(&target.manifest).is_ok_and(|it| project.manifest == it))
            .ok_or_else(|| Error::Other(format!("{} is no longer here", target.name)))?;
        if let Some(program) = native(&project) {
            return super::dotnet_native_crash::read(&program, &root, core, dump);
        }
        let started = runs(&project)?;
        let first = |file: &str| {
            let mut first = dump.mappings.iter().filter(|mapping| mapping.file_offset == 0);
            first.find(|mapping| mapping.path.rsplit('/').next() == Some(file))
        };

        // Before anything is read from it: is this the program in this folder?
        let own = format!("{}.dll", project.assembly);
        let (files, proven) = match first(&own) {
            Some(mapped) => {
                let folder = match started.arguments.first() {
                    Some(assembly) => Path::new(assembly).parent(),
                    None => started.program.parent(),
                };
                let beside = folder.unwrap_or(Path::new("")).join(&own);
                Files::folder(&[PathBuf::from(&mapped.path), beside], &mapped.path, core, dump)
            }
            None => {
                let mapped = first(&project.assembly).ok_or_else(|| {
                    let ran = dump.executable.as_deref().unwrap_or("another program");
                    Error::Other(format!("This core dump is of {ran}, and {own} is not in it"))
                })?;
                let both = [PathBuf::from(&mapped.path), started.program.clone()];
                Files::one(&both, &own, core)
            }
        }
        .ok_or_else(|| {
            Error::Other(format!(
                "{own} is not the build that crashed. Binmap would name the wrong lines, so it \
                 reads nothing. Put the build that crashed back, or let this one crash"
            ))
        })?;

        let runtime = first(RUNTIME).or_else(|| first(&project.assembly)).ok_or_else(|| {
            Error::Other("There is no .NET in this core dump, so it says nothing of C#".into())
        })?;
        let library = std::fs::read(&runtime.path)
            .map_err(|source| Error::io(Path::new(&runtime.path), source))?;
        let saved = |address, length| dump.read(core, address, length).map(<[u8]>::to_vec);
        let runtime = Runtime::open(&saved, &library, runtime.start)
            .map_err(|why| Error::Other(format!("The memory of .NET cannot be read: {why}")))?;

        let mut source = Source {
            root: &root,
            files,
            yours: &started.yours,
            runtime: &runtime,
            read: BTreeMap::new(),
            no_lines: None,
        };
        let thread = dump
            .threads
            .iter()
            .find(|thread| thread.signal != 0)
            .unwrap_or_else(|| dump.crashing_thread());
        let thrown = runtime.thrown(thread.pid as u32);

        let (title, look, entries, stopped) = match thrown {
            Some((error, true)) if !error.deepest().calls.is_empty() => {
                let (title, look) = source.say(&error);
                (title, look, source.calls(&error), None)
            }
            left => {
                let modules = Modules::load(dump, None);
                let memory = Walked {
                    files: CoreAndFiles {
                        core: CoreMemory { dump, data: core },
                        modules: &modules,
                    },
                    runtime: &runtime,
                    modules: &modules,
                    stopped_at: Cell::new(None),
                };
                let stack = walk(&memory, &modules, &thread.registers)?;
                let mut entries = Vec::new();
                for frame in &stack.frames {
                    let address = frame.runtime_address;
                    // What returns there is just before it. What stopped there
                    // is it, and may be the first of its method.
                    let returns = memory.stopped_at.get() != Some(address);
                    let inside = address.saturating_sub(u64::from(returns));
                    // .NET's own library names nothing, and it is how the
                    // program was stopped and not why.
                    if let Some((_, method)) = runtime.at(inside) {
                        entries.push(source.entry(entries.len(), inside, &method));
                    }
                }
                let on_its_way = left.as_ref().filter(|(_, looking)| *looking);
                let on_its_way = on_its_way.map(|(error, _)| source.say(error));
                let left = left.map(|(error, _)| source.name(&error.kind));
                let (title, look) = match entries.first().and_then(|one| one.function.as_deref()) {
                    // Its own list of calls was not in the dump.
                    _ if on_its_way.is_some() => on_its_way.unwrap_or_default(),
                    _ if left.as_deref() == Some(NO_ROOM) => (
                        "Stack overflow".into(),
                        "Something calls itself and does not stop. Look at which calls repeat \
                         below, and at what was meant to end them."
                            .into(),
                    ),
                    Some(ITSELF) => (
                        "The program stopped itself, with Environment.FailFast".into(),
                        "The message it gave is in what the program printed. Look at the call \
                         below that asked for it."
                            .into(),
                    ),
                    Some(_) => (
                        format!("Stopped by signal {}", thread.signal),
                        "No error of .NET's was on its way, so the stack is all there is.".into(),
                    ),
                    None => {
                        return Err(Error::Other(format!(
                            "The thread that stopped with signal {} was not running C#, and no \
                             error of .NET's was on its way",
                            thread.signal
                        )));
                    }
                };
                let stopped = (!matches!(stack.stopped_because, StoppedBecause::ReachedTheBottom))
                    .then(|| stack.stopped_because.describe());
                (title, look, entries, stopped)
            }
        };

        let of_yours = |entry: &&StackEntry| entry.yours == Some(true);
        Ok(CrashReport {
            title,
            what_to_look_at: look,
            provenance: Grounding {
                binary_matches: proven,
                correspondence: match proven {
                    true => format!(
                        "{own} is the build that crashed: what names it, and no other build, is \
                         in the core dump"
                    ),
                    false => format!(
                        "The core dump does not say which build of {own} crashed. If this is \
                         another, the lines are wrong"
                    ),
                },
                bias_corroborated: true,
                // Those of .NET's own are not anybody's to look up.
                resolved: entries.iter().filter(of_yours).filter(|one| one.line.is_some()).count(),
                total: entries.iter().filter(of_yours).count(),
                incomplete_because: stopped,
                no_lines_because: source.no_lines.take(),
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
}

/// The files of the program that crashed.
struct Files {
    folder: PathBuf,
    /// A program that has the others in it, and which those are.
    one: Option<(Vec<u8>, Vec<Inside>)>,
}

impl Files {
    /// Those of a program that ships as a folder, and whether the dump says
    /// that it is the same build. One that it says is another is none.
    fn folder(all: &[PathBuf], mapped: &str, core: &[u8], dump: &CoreDump) -> Option<(Self, bool)> {
        let here = all.iter().filter_map(|path| {
            let same = is_the_one(&std::fs::read(path).ok()?, mapped, core, dump);
            (same != Some(false)).then_some((path, same.is_some()))
        });
        let (file, proven) = here.max_by_key(|(_, proven)| *proven)?;
        Some((Self { folder: file.parent()?.to_path_buf(), one: None }, proven))
    }

    /// Those in a program that ships as one file. What names the build was in
    /// memory somewhere, whether or not it is compressed in the file.
    fn one(all: &[PathBuf], own: &str, core: &[u8]) -> Option<(Self, bool)> {
        all.iter().find_map(|path| {
            let data = std::fs::read(path).ok()?;
            let inside = bundle::read(&data)?;
            let program = inside.iter().find(|file| file.path == own)?.open(&data)?;
            let build = Names::read(&program)?.build;
            let build = program.get(build..build + 16)?;
            core.windows(16).any(|bytes| bytes == build).then_some(())?;
            Some((Self { folder: path.parent()?.to_path_buf(), one: Some((data, inside)) }, true))
        })
    }

    /// An assembly, and what says which lines it was made from.
    fn read(&self, name: &str, path: &str) -> (Vec<u8>, Option<Vec<u8>>) {
        // Those beside it were checked by what they are beside.
        let beside = self.folder.join(name);
        let path = if beside.is_file() { beside.clone() } else { path.into() };
        let lines = |path: &Path| std::fs::read(path.with_extension("pdb")).ok();
        if let Some((program, inside)) = &self.one
            && let Some(file) = inside.iter().find(|file| file.path == name)
        {
            let data = file.open(program).map(|data| data.into_owned()).unwrap_or_default();
            return (data, lines(&beside));
        }
        (std::fs::read(&path).unwrap_or_default(), lines(&path))
    }
}

/// Whether a file is the one that was mapped, where the dump can say. Every
/// build has 16 bytes of its own. A file is mapped more than once, and not all
/// of those are saved.
fn is_the_one(file: &[u8], path: &str, core: &[u8], dump: &CoreDump) -> Option<bool> {
    let Some(names) = Names::read(file) else { return Some(false) };
    let (at, own) = (names.build as u64, file.get(names.build..names.build + 16)?);
    let saved = dump.mappings.iter().filter(|mapping| mapping.path == path).filter_map(|mapping| {
        let address = mapping.start + at.checked_sub(mapping.file_offset)?;
        let there = mapping.contains(address).then(|| dump.read(core, address, 16));
        there.flatten()
    });
    saved.map(|saved| saved == own).reduce(|one, other| one || other)
}

/// Memory with .NET's methods in it.
struct Walked<'a> {
    files: CoreAndFiles<'a>,
    runtime: &'a Runtime<'a>,
    modules: &'a Modules,
    /// Where the program was when a signal came that .NET dealt with.
    stopped_at: Cell<Option<u64>>,
}

impl Walked<'_> {
    /// Code is not saved where it is in a file as well.
    fn code(&self, address: u64, length: usize) -> Vec<u8> {
        let saved = (1..=length).rev().find_map(|length| self.files.read(address, length));
        saved.or_else(|| self.in_its_file(address, length)).unwrap_or_default()
    }

    /// The registers as they were when a signal came, if .NET dealt with it on
    /// a stack of its own.
    ///
    /// It does with one that has no room left. The frame it makes there for
    /// the program is right about where that was and its frame pointer, and
    /// not about its stack. What was saved is near, in the order of Windows,
    /// and is believed where it agrees on the two.
    fn when_it_stopped(&self, registers: &Registers) -> Option<Registers> {
        const MOST: usize = 1 << 20;
        const PAGE: u64 = 4096;
        let (at, stack, frame) = (
            registers.instruction_pointer()?,
            registers.stack_pointer()?,
            registers.frame_pointer()?,
        );
        let core = &self.files.core;
        let spare = core.dump.segments.iter().find(|segment| {
            // The frame is the last thing on it, so this may be where it ends.
            segment.contains(stack) || segment.contains(stack.wrapping_sub(PAGE))
        })?;
        let length = usize::try_from(spare.file_size).ok().filter(|length| *length <= MOST)?;
        let saved = core.read(spare.virtual_address, length)?;
        let words: Vec<u64> =
            saved.as_chunks::<8>().0.iter().map(|word| u64::from_le_bytes(*word)).collect();
        // rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8 to r15, rip
        let stack = words.windows(17).find_map(|saved| {
            let same = saved[16] == at && saved[5] == frame;
            (same && !spare.contains(saved[4]) && self.is_mapped(saved[4])).then_some(saved[4])
        })?;
        let mut slots = vec![0; PtraceSlot::COUNT];
        slots[PtraceSlot::RIP.0] = at;
        slots[PtraceSlot::RSP.0] = stack;
        slots[PtraceSlot::RBP.0] = frame;
        Some(Registers::from_slots(slots))
    }

    fn in_its_file(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mapping = self.files.core.dump.mappings.iter().find(|one| one.contains(address))?;
        let mut file = std::fs::File::open(&mapping.path).ok()?;
        file.seek(SeekFrom::Start(address - mapping.start + mapping.file_offset)).ok()?;
        let mut code = Vec::new();
        file.take(length as u64).read_to_end(&mut code).ok()?;
        Some(code)
    }
}

impl Memory for Walked<'_> {
    fn read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        self.files.read(address, length)
    }

    fn is_mapped(&self, address: u64) -> bool {
        self.files.is_mapped(address)
    }

    fn undo(&self, registers: &Registers, interrupted: bool) -> Option<Undone> {
        let code = Code {
            read: &|address, length| self.code(address, length),
            method: &|address| Some((self.runtime.at(address)?.0, u32::MAX)),
            made: &|address| self.is_mapped(address) && self.modules.containing(address).is_none(),
        };
        if !interrupted
            && self.stopped_at.get().is_none()
            && self.runtime.at(registers.instruction_pointer()?).is_some()
            && let Some(registers) = self.when_it_stopped(registers)
        {
            self.stopped_at.set(registers.instruction_pointer());
            return undo(self, &code, &registers, true);
        }
        undo(self, &code, registers, interrupted)
    }
}

/// What the methods and types in a dump are called, and where they are from.
struct Source<'a> {
    root: &'a Path,
    files: Files,
    yours: &'a std::collections::BTreeSet<String>,
    runtime: &'a Runtime<'a>,
    read: BTreeMap<String, (Vec<u8>, Option<Lines>)>,
    /// Why a call of the reader's own has no line.
    no_lines: Option<String>,
}

impl Source<'_> {
    fn file<'m>(&'m mut self, member: &'m Member) -> (&'m str, &'m (Vec<u8>, Option<Lines>)) {
        let name = member.assembly.rsplit(['/', '\\']).next().unwrap_or_default();
        let Self { files, read, .. } = self;
        let read = read.entry(member.assembly.clone()).or_insert_with(|| {
            let (data, lines) = files.read(name, &member.assembly);
            (data, lines.and_then(|lines| pdb::read(&lines)))
        });
        (name, read)
    }

    fn name(&mut self, member: &Member) -> String {
        let (file, (data, _)) = self.file(member);
        if member.token == 0 {
            return format!("code made while running, for {file}");
        }
        let name = Names::read(data).and_then(|names| names.of(member.token));
        name.unwrap_or_else(|| format!("unnamed code [{file}]"))
    }

    /// The offset in what it was compiled from, wherever that is written.
    fn origin(&mut self, address: u64) -> Option<u32> {
        let runtime = self.runtime;
        runtime.origin(address).or_else(|| {
            let (assembly, start, at) = runtime.in_its_file(address)?;
            let member = Member { assembly, token: 0 };
            let (_, (data, _)) = self.file(&member);
            Compiled::read(data)?.origin(start, at)
        })
    }

    fn entry(&mut self, frame: usize, address: u64, method: &Member) -> StackEntry {
        let function = self.name(method);
        let origin = self.origin(address);
        let root = self.root;
        let (file, (_, lines)) = self.file(method);
        let module = file.to_string();
        let place = lines.as_ref().and_then(|lines| {
            let (file, line) = lines.at(method.token, origin?)?;
            Some((here(file, root), line))
        });
        // With the lines of the rest of it there, one with none is what the
        // compiler wrote around the reader's own.
        let (told, known) = (lines.is_some(), origin.is_some());
        let yours = self.yours.contains(&module) && (place.is_some() || !told || !known);
        if yours && place.is_none() {
            self.no_lines = Some(match told {
                false => {
                    format!("Some calls have no line, because {module} has no .pdb beside it.")
                }
                true => "Some calls have no line, because neither the dump nor the program's \
                         files say in a way Binmap reads where their code came from."
                    .into(),
            });
        }
        let (file, line) = place.filter(|_| yours).unzip();
        StackEntry {
            frame,
            function: Some(function),
            file,
            line,
            inlined: false,
            confidence: FrameConfidence::Certain,
            module: Some(module),
            address,
            yours: Some(yours),
            variables: Vec::new(),
        }
    }

    /// From the first error out to the last: each was made where the one
    /// before it was caught.
    fn calls(&mut self, error: &Thrown) -> Vec<StackEntry> {
        let mut entries = match &error.cause {
            Some(cause) => self.calls(cause),
            None => Vec::new(),
        };
        for call in &error.calls {
            entries.push(self.entry(entries.len(), call.address, &call.method));
        }
        entries
    }

    /// An error and those it was made from, by name.
    fn told(&mut self, error: &Thrown) -> Told {
        Told {
            kind: self.name(&error.kind),
            message: error.message.clone(),
            cause: error.cause.as_deref().map(|cause| Box::new(self.told(cause))),
        }
    }

    fn say(&mut self, error: &Thrown) -> (String, String) {
        say(&self.told(error))
    }
}

/// An error, as it was printed.
pub(super) struct Told {
    pub kind: String,
    pub message: Option<String>,
    pub cause: Option<Box<Told>>,
}

/// As much of what an error said as a title has room for.
pub(super) fn short(message: &str) -> String {
    const MOST: usize = 300;
    match message.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", message[..end].trim_end_matches('…')),
        None => message.into(),
    }
}

/// What it stopped on, and what to ask about it. The first error is what went
/// wrong, and those around it say what was being done.
pub(super) fn say(error: &Told) -> (String, String) {
    let mut around = Vec::new();
    let mut first = error;
    while let Some(cause) = &first.cause {
        let kind = first.kind.rsplit('.').next().unwrap_or(&first.kind).to_string();
        around.push(match &first.message {
            Some(message) => format!("{kind}: {}", short(message).trim_end_matches('.')),
            None => kind,
        });
        first = cause;
    }
    let kind = &first.kind;
    let title = match &first.message {
        Some(message) => {
            format!("{}: {}", kind.rsplit('.').next().unwrap_or(kind), short(message))
        }
        None => kind.clone(),
    };
    let mut look = match kind.as_str() {
        "System.NullReferenceException" => {
            "Something on that line was null and was used. Which of them, .NET does not say."
        }
        "System.ArgumentOutOfRangeException" | "System.IndexOutOfRangeException" => {
            "An index was past the end. Look at where it came from, and how long the list was."
        }
        "System.Collections.Generic.KeyNotFoundException" => {
            "Something was looked up that was never put in."
        }
        "System.InvalidCastException" => "Something was of another type than the code says.",
        _ => "Nothing caught this error. Look at the first call of yours below.",
    }
    .to_string();
    if !around.is_empty() {
        look.push_str(&format!(" It was passed on inside {}.", around.join(", inside ")));
    }
    (title, look)
}
