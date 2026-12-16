//! Following a bad value back to the line that set it (`A4.1`).
//!
//! gdb records every instruction, so the search is mechanical: find what wrote
//! the value, see where that got it from, and repeat. Registers are followed
//! by stepping back one instruction at a time, memory by a watchpoint on the
//! exact bytes. Nothing is guessed, so where the trail forks the search ends
//! and says so.

use crate::asm::{Instruction, Memory, Operand, Register, survives_a_call};
use crate::session::{Frame, Session, version};
use binmap_core::error::{Error, Result};
use binmap_core::event::Cancellation;
use binmap_core::replay::{Moment, MomentKind, Origin, ReplayReport};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The plan's own limit for a search.
pub const STEPS: usize = 40;
/// Instructions stepped over in search of one register's writer.
const WALK: usize = 50_000;
/// Below this, an address is a null pointer with an offset added.
const NULL_PAGE: u64 = 0x1_0000;

/// What to record.
#[derive(Debug, Clone)]
pub struct Run {
    pub target: String,
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub directory: PathBuf,
    /// Where the source the reader owns is.
    pub root: PathBuf,
    pub limit: Duration,
    /// List every change to this variable, instead of following the bad value.
    pub watch: Option<String>,
}

/// Why a variable cannot be watched in this build, where another may do.
pub const NO_PLACE: &str = "is not kept in memory by the optimised program";

/// Where the value being followed is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Place {
    Register(Register),
    Memory { address: u64, size: u8 },
}

/// What one writer says about where its value came from.
enum From {
    Place(Place),
    End(Origin),
    /// It did not set the part being followed after all.
    Unchanged,
}

/// Run the program to its crash and follow the value that caused it.
pub fn explain(
    run: &Run,
    cancellation: Cancellation,
    say: &mut dyn FnMut(&str),
) -> Result<ReplayReport> {
    let recorder = version().ok_or_else(|| Error::ToolUnavailable {
        tool: "gdb".into(),
        reason: "it records the run. Install it with your package manager".into(),
    })?;
    say("Recording a run until it crashes");
    let mut session =
        Session::start(&run.program, &run.arguments, &run.directory, run.limit, cancellation)?;
    // The program's own main, past the start-up calls gdb cannot record.
    let main = format!("{}::main", run.target.replace('-', "_"));
    if session.ask(&format!("-break-insert {main}")).is_err() {
        session.ask("-break-insert main")?;
    }
    let started = session.run("-exec-run")?;
    if started.stop_reason() != Some("breakpoint-hit") {
        return Err(Error::Other("the program ended before reaching its main".into()));
    }
    session.ask("-break-delete")?;
    // Every Rust panic passes through here. Absent from other programs.
    if session.ask("-break-insert __rustc::rust_panic").is_err() {
        let _ = session.ask("-break-insert rust_panic");
    }
    // Without it most searches still end well, so it is said and not fatal.
    let unrecorded = match crate::encoding::use_recorded_moves(&mut session) {
        Ok(_) => None,
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(error) => Some(format!("some moves between registers were not recorded: {error}")),
    };
    session.say("record full")?;
    let mut stopped = session.run("-exec-continue")?;
    while stopped.stop_reason() == Some("breakpoint-hit") && will_be_caught(&mut session, &main)? {
        stopped = session.run("-exec-continue")?;
    }
    let panicked = stopped.stop_reason() == Some("breakpoint-hit");
    // It stops the same way, with a signal numbered 0, before the program exits
    // and before a write it cannot record.
    let exiting = session.instruction().is_ok_and(|(text, _)| text.starts_with("syscall"));
    let ended = match stopped.stop_reason() {
        Some("breakpoint-hit") => "a panic".to_string(),
        // Sent somewhere with no code, which gdb reports without a signal.
        None | Some("signal-received") if session.instruction().is_err() => {
            "a jump to an address with no code".into()
        }
        Some("signal-received") if !exiting => {
            let name = stopped.fields.get("signal-name").cloned().unwrap_or_default();
            let meaning = stopped.fields.get("signal-meaning").cloned().unwrap_or_default();
            match name.as_str() {
                // Recording a write means reading what was there first, and
                // gdb finds there is nothing before the program can.
                "0" => "a write to memory that is not there".into(),
                _ => format!("{name}, {}", meaning.to_lowercase()),
            }
        }
        _ => {
            return Err(Error::Other(
                "the program ran to its end without crashing this time, so there is nothing to \
                 follow. Give it what it crashes on with [replay] arguments in binmap.toml"
                    .into(),
            ));
        }
    };
    session.ask("-break-delete")?;
    let instructions = session.position()?;

    let mut search = Search {
        session,
        root: &run.root,
        moments: Vec::new(),
        steps: Vec::new(),
        pointer: false,
        fence: None,
    };
    let origin = match &run.watch {
        Some(variable) => {
            say("Looking for each change to it");
            search.changes(variable)?
        }
        None => {
            say("Following the value back");
            let first = if panicked { Some(search.at_panic()?) } else { search.at_fault()? };
            match first {
                Some(place) => search.follow(place)?,
                None => Origin::Constant,
            }
        }
    };
    let Search { mut moments, mut steps, .. } = search;
    steps.extend(unrecorded);
    moments.reverse();
    Ok(ReplayReport {
        target: run.target.clone(),
        command: std::iter::once(run.program.display().to_string())
            .chain(run.arguments.iter().cloned())
            .collect::<Vec<_>>()
            .join(" "),
        recorder,
        ended,
        instructions,
        moments,
        origin,
        steps,
        watched: run
            .watch
            .clone()
            .map(|name| binmap_core::replay::Watched { name, unoptimised: false }),
    })
}

/// Whether the program catches the panic it is in, and so goes on.
///
/// Read from the calls that led here: a catch between its main and the panic.
/// The one further out, around main itself, is how every panic ends a program.
fn will_be_caught(session: &mut Session, main: &str) -> Result<bool> {
    for frame in session.frames(2_000)? {
        if frame.function == main {
            return Ok(false);
        }
        if frame.function.contains("catch_unwind") || frame.function.contains("__rust_try") {
            // On another thread there is no main, and the catch is the one
            // every thread is started in.
            return Ok(session.frames(2_000)?.iter().any(|frame| frame.function == main));
        }
    }
    Ok(false)
}

pub(crate) struct Search<'a> {
    pub(crate) session: Session,
    root: &'a Path,
    /// Latest first, until the end.
    moments: Vec<Moment>,
    pub(crate) steps: Vec<String>,
    /// What is followed is an address that was bad when it was used.
    pointer: bool,
    /// Where a call began, as its first instruction and the stack pointer
    /// there. What was in its part of the stack before was another call's.
    pub(crate) fence: Option<(u64, u64)>,
}

impl Search<'_> {
    fn back(&mut self) -> Result<bool> {
        let stop = self.session.run("-exec-step-instruction --reverse")?;
        Ok(stop.stop_reason() != Some("no-history"))
    }

    fn instruction(&mut self) -> Result<(Instruction, String)> {
        let (text, _) = self.session.instruction()?;
        let parsed = Instruction::parse(&text)
            .ok_or_else(|| Error::Other(format!("cannot read the instruction `{text}`")))?;
        Ok((parsed, text))
    }

    /// Go back to whatever last wrote these bytes. False where nothing did.
    pub(crate) fn back_to_write(&mut self, address: u64, size: u8) -> Result<bool> {
        let kind = match size {
            1 => "char",
            2 => "short",
            4 => "int",
            _ => "long",
        };
        // A change, not any write: gdb's other watchpoints never fire on a
        // recording. A line that set it to what it already was is passed by.
        self.session.ask(&format!("-break-watch \"*(unsigned {kind} *){address:#x}\""))?;
        if let Some((start, stack)) = self.fence {
            self.session.ask(&format!("-break-insert -c \"$rsp == {stack:#x}\" *{start:#x}"))?;
        }
        let stop = self.session.run("-exec-continue --reverse");
        self.session.ask("-break-delete")?;
        if matches!(stop?.stop_reason(), Some("no-history" | "breakpoint-hit")) {
            return Ok(false);
        }
        // gdb stops on one side of the write or the other.
        for _ in 0..3 {
            let (here, _) = self.instruction()?;
            if self.written_at(&here, address)?.is_some() {
                return Ok(true);
            }
            if !self.back()? {
                return Ok(false);
            }
        }
        Err(Error::Other(format!("could not find what wrote to {address:#x}")))
    }

    /// Go back to where the call `index` places out made the call it is in.
    /// Returns its place in the calls there.
    ///
    /// A call's registers are its own only until it calls something. Asked
    /// later about a value it kept in one, gdb gives what has been put there
    /// since, and does not say so.
    fn back_to_call(&mut self, index: usize) -> Result<usize> {
        let mut stack_of = |index: usize| {
            self.session.ask(&format!("-stack-select-frame {index}"))?;
            self.session.number("$sp")
        };
        let stack = stack_of(index)?;
        // Calls the compiler folded into one function share its stack.
        let mut called = None;
        for inner in (0..index).rev() {
            if stack_of(inner)? != stack {
                called = Some(inner);
                break;
            }
        }
        let Some(called) = called else {
            self.session.ask("-stack-select-frame 0")?;
            return Ok(index);
        };
        let start = self.session.function_start(called > 0)?;
        self.session.ask("-stack-select-frame 0")?;
        let entry = stack.wrapping_sub(8);
        self.session.ask(&format!("-break-insert -c \"$rsp == {entry:#x}\" *{start:#x}"))?;
        let stop = self.session.run("-exec-continue --reverse");
        self.session.ask("-break-delete")?;
        if stop?.stop_reason() != Some("breakpoint-hit") {
            return Err(Error::Other("the call was made before the recording began".into()));
        }
        // It may have come by way of a jump or two.
        for _ in 0..4 {
            if !self.back()? {
                break;
            }
            if self.instruction()?.0.is_call() {
                return Ok(index - called - 1);
            }
        }
        Err(Error::Other("could not find where the call was made".into()))
    }

    /// Ask something of the call `index` places out, as it was when it made
    /// the call it is in, and come back.
    pub(crate) fn in_call<T>(
        &mut self,
        index: usize,
        ask: impl FnOnce(&mut Self, usize) -> Result<T>,
    ) -> Result<T> {
        if index == 0 {
            return ask(self, 0);
        }
        let here = self.session.bookmark()?;
        let answer = self.back_to_call(index).and_then(|index| ask(self, index));
        self.session.return_to(&here)?;
        answer
    }

    fn address(&mut self, memory: &Memory) -> Result<u64> {
        let mut total = memory.absolute.unwrap_or(memory.displacement as u64);
        if let Some(segment) = &memory.segment {
            total = total.wrapping_add(self.session.number(&format!("${segment}_base"))?);
        }
        if let Some(base) = &memory.base {
            total = total.wrapping_add(self.session.number(&format!("${base}"))?);
        }
        if let Some((index, scale)) = &memory.index {
            let index = self.session.number(&format!("${index}"))?;
            total = total.wrapping_add(index.wrapping_mul(u64::from(*scale)));
        }
        Ok(total)
    }

    /// How far into this instruction's write `address` is, if it writes there.
    fn written_at(&mut self, here: &Instruction, address: u64) -> Result<Option<u64>> {
        let (start, size) = match here.name.as_str() {
            "push" | "call" => (self.session.number("$rsp")?.wrapping_sub(8), 8),
            // What the system fills in is not in the instruction.
            "syscall" => return Ok(Some(0)),
            _ => match here.operands.first() {
                Some(Operand::Memory(memory)) if here.name != "cmp" && here.name != "test" => {
                    (self.address(memory)?, u64::from(memory.size.max(1)))
                }
                _ => return Ok(None),
            },
        };
        let offset = address.wrapping_sub(start);
        Ok((offset < size).then_some(offset))
    }

    pub(crate) fn value(&mut self, place: &Place) -> Result<u64> {
        let (raw, size) = match place {
            Place::Register(register) if register.whole.starts_with("xmm") => {
                let half = (register.offset / 8).min(1);
                let raw = self.session.number(&format!("${}.v2_int64[{half}]", register.whole))?;
                (raw >> (8 * u32::from(register.offset % 8)), register.size)
            }
            Place::Register(register) => {
                let raw = self.session.number(&format!("${}", register.whole))?;
                (raw >> (8 * u32::from(register.offset)), register.size)
            }
            Place::Memory { address, size } => {
                let kind = match size {
                    1 => "char",
                    2 => "short",
                    4 => "int",
                    _ => "long",
                };
                (self.session.number(&format!("*(unsigned {kind} *){address:#x}"))?, *size)
            }
        };
        Ok(if size >= 8 { raw } else { raw & ((1 << (8 * u32::from(size))) - 1) })
    }

    /// The calls in the reader's own code, as their place in `frames`.
    pub(crate) fn own(&self, frames: &[Frame]) -> Vec<(usize, String, u32)> {
        let own = frames.iter().enumerate().filter_map(|(index, frame)| {
            let file = Path::new(frame.file.as_deref()?).strip_prefix(self.root).ok()?;
            let yours = !file.starts_with("target") && !file.starts_with("vendor");
            yours.then(|| (index, file.display().to_string(), frame.line.unwrap_or(0)))
        });
        own.collect()
    }

    /// Keep this moment, where it is in the reader's own code.
    fn note(&mut self, kind: MomentKind, value: u64) -> Result<()> {
        self.note_as(kind, shown(value))
    }

    pub(crate) fn note_as(&mut self, kind: MomentKind, value: String) -> Result<()> {
        let frames = self.session.frames(40)?;
        let Some((index, file, line)) = self.own(&frames).into_iter().next() else {
            return Ok(());
        };
        // One line often takes several instructions, and is one moment. A line
        // in a loop that changes a variable each time round is several.
        if kind != MomentKind::Changed
            && self.moments.last().is_some_and(|last| last.file == file && last.line == line)
        {
            return Ok(());
        }
        let variables = match self.in_call(index, |search, index| search.session.variables(index)) {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            found => found.unwrap_or_default(),
        };
        self.moments.push(Moment {
            at: self.session.position()?,
            kind,
            value,
            function: frames[index].function.clone(),
            file,
            line,
            variables,
        });
        Ok(())
    }

    /// The register that made the faulting address wrong. `None` where the
    /// address is written into the instruction itself.
    fn at_fault(&mut self) -> Result<Option<Place>> {
        let (here, text) = match self.instruction() {
            Ok(found) => found,
            // It jumped somewhere with no code, so the jump is what to ask.
            Err(Error::Other(_)) => {
                for _ in 0..3 {
                    self.back()?;
                    if self
                        .instruction()
                        .is_ok_and(|(here, _)| here.is_call() || here.name == "jmp")
                    {
                        break;
                    }
                }
                self.instruction()?
            }
            Err(error) => return Err(error),
        };
        let on_stack = here.operands.iter().any(|operand| {
            matches!(operand, Operand::Memory(Memory { base: Some(base), index: None, .. })
                if base == "rsp")
        });
        let to_known = matches!(here.operands.first(), Some(Operand::Constant(_)));
        if on_stack || here.name == "push" || (here.is_call() && to_known) {
            return Err(Error::Other(
                "it ran out of stack, usually from calling itself too deeply. No one value caused \
                 that, so there is nothing to follow"
                    .into(),
            ));
        }
        let place = if here.is_call() || here.name == "jmp" {
            match here.operands.first() {
                Some(Operand::Register(register)) => Some(Place::Register(register.clone())),
                Some(Operand::Memory(memory)) => {
                    let address = self.address(memory)?;
                    Some(Place::Memory { address, size: 8 })
                }
                _ => None,
            }
        } else {
            let mut worst = None;
            for operand in &here.operands {
                let Operand::Memory(memory) = operand else { continue };
                let mut registers = Vec::new();
                if memory.registers().next().is_none() {
                    let address = self.address(memory)?;
                    self.note(MomentKind::Crashed, address)?;
                    self.steps.push(format!("crashed at `{text}`, whose address is fixed"));
                    return Ok(None);
                }
                for name in memory.registers() {
                    registers.push((name, self.session.number(&format!("${name}"))?));
                }
                // A null or impossible pointer is the bad one. With a good
                // pointer it is the last, the index, that went too far.
                let bad = registers
                    .iter()
                    .find(|(_, value)| bad_pointer(*value))
                    .filter(|(name, _)| memory.base.as_deref() == Some(*name))
                    .or(registers.last());
                if let Some((name, _)) = bad {
                    worst.get_or_insert(Place::Register(Register {
                        whole: name.to_string(),
                        offset: 0,
                        size: 8,
                    }));
                }
            }
            worst
        };
        match place {
            Some(place) => {
                let value = self.value(&place)?;
                self.note(MomentKind::Crashed, value)?;
                self.steps.push(format!("crashed at `{text}` with {}", shown(value)));
                self.pointer = bad_pointer(value);
                // The first step back from a fault only undoes the fault. The
                // instruction is still to be run, and is not what to look at.
                let at = self.session.number("$pc")?;
                self.back()?;
                if self.session.number("$pc")? != at {
                    self.session.run("-exec-step-instruction")?;
                }
                Ok(Some(place))
            }
            None => self.at_decision().map(Some),
        }
    }

    /// What the check that panicked was looking at.
    fn at_panic(&mut self) -> Result<Place> {
        let frames = self.session.frames(60)?;
        let own = frames
            .iter()
            .position(|frame| {
                frame.file.as_deref().is_some_and(|file| Path::new(file).starts_with(self.root))
            })
            .ok_or_else(|| Error::Other("none of the calls that panicked are yours".into()))?;
        self.back_to_call(own)?;
        let (_, text) = self.instruction()?;
        // From the stack: the call itself often goes through a table.
        let to = own.checked_sub(1).map(|at| frames[at].function.clone()).unwrap_or_default();
        let argument =
            |name: &str| Place::Register(Register { whole: name.to_string(), offset: 0, size: 8 });
        let place = if to.contains("panic_bounds_check") || to.contains("len_fail") {
            argument("rdi")
        } else if to.contains("slice_index_fail") {
            let (end, length) = (self.session.number("$rsi")?, self.session.number("$rdx")?);
            argument(if end > length { "rsi" } else { "rdi" })
        } else {
            return self.at_decision();
        };
        let value = self.value(&place)?;
        self.note(MomentKind::Crashed, value)?;
        self.steps.push(format!("panicked at `{text}` with {}", shown(value)));
        Ok(place)
    }

    /// Nothing at the crash names a value, so ask what led to it.
    fn at_decision(&mut self) -> Result<Place> {
        self.note(MomentKind::Crashed, 0)?;
        let place = self.at_branch()?;
        let value = self.value(&place)?;
        if let Some(crash) = self.moments.first_mut() {
            crash.value = shown(value);
        }
        Ok(place)
    }

    /// The value the last decision before here was made on.
    fn at_branch(&mut self) -> Result<Place> {
        let mut branched = false;
        for _ in 0..WALK {
            if !self.back()? {
                break;
            }
            let (here, text) = self.instruction()?;
            if here.name == "ret" {
                self.over_call()?;
            } else if here.is_conditional_jump() {
                branched = true;
            } else if branched && !here.name.starts_with("mov") && here.name != "lea" {
                for operand in &here.operands {
                    let place = match operand {
                        Operand::Register(register) => Place::Register(register.clone()),
                        Operand::Memory(memory) => Place::Memory {
                            address: self.address(memory)?,
                            size: memory.size.clamp(1, 8),
                        },
                        Operand::Constant(_) => continue,
                    };
                    let value = self.value(&place)?;
                    self.steps.push(format!("decided by `{text}` on {}", shown(value)));
                    return Ok(place);
                }
                branched = false;
            }
        }
        Err(Error::Other("could not find the check that led to this crash".into()))
    }

    /// From a call's last instruction to the call.
    fn over_call(&mut self) -> Result<bool> {
        let slot = self.session.number("$rsp")?;
        self.back_to_write(slot, 8)
    }

    fn follow(&mut self, mut place: Place) -> Result<Origin> {
        while self.steps.len() < STEPS {
            let found = match &place {
                Place::Memory { address, size } => self.back_to_write(*address, *size)?,
                Place::Register(register) => match self.back_to_register(register)? {
                    Some(found) => found,
                    None => return Ok(Origin::OutOfSteps),
                },
            };
            if !found {
                return Ok(Origin::BeforeRecording);
            }
            let (here, text) = self.instruction()?;
            let from = self.source(&here, &place)?;
            let (kind, value) = match (&from, &place) {
                (From::Unchanged, _) => continue,
                (From::Place(next @ Place::Memory { .. }), _) => {
                    (MomentKind::Read, self.value(next)?)
                }
                (From::Place(next), _) => (MomentKind::Written, self.value(next)?),
                (From::End(_), _) => (MomentKind::Written, self.after(&place)?),
            };
            // A register copied to another is not a moment anyone asks about.
            if matches!(place, Place::Memory { .. })
                || !matches!(from, From::Place(Place::Register(_)))
            {
                self.note(kind, value)?;
            }
            let at = self.session.position()?;
            self.steps.push(format!("instruction {at}: `{text}` gave {}", shown(value)));
            match from {
                From::Place(next) => place = next,
                From::End(origin) => return Ok(origin),
                From::Unchanged => {}
            }
        }
        Ok(Origin::OutOfSteps)
    }

    /// The value just after this instruction, coming back to where it was.
    fn after(&mut self, place: &Place) -> Result<u64> {
        self.session.run("-exec-step-instruction")?;
        let value = self.value(place);
        self.back()?;
        value
    }

    /// Go back to the instruction that set a register.
    ///
    /// `None` where the walk was too long, false where the recording began.
    fn back_to_register(&mut self, register: &Register) -> Result<Option<bool>> {
        for _ in 0..WALK {
            if !self.back()? {
                return Ok(Some(false));
            }
            let (here, _) = self.instruction()?;
            if here.name == "ret" && survives_a_call(&register.whole) {
                if !self.over_call()? {
                    return Ok(Some(false));
                }
            } else if here.writes(register) {
                return Ok(Some(true));
            }
        }
        Ok(None)
    }

    /// Where this instruction got what it put in `place`.
    fn source(&mut self, here: &Instruction, place: &Place) -> Result<From> {
        let (offset, size) = match place {
            Place::Register(register) => {
                // Relative to the part of it that this instruction names.
                let start = match here.operands.first() {
                    Some(Operand::Register(written)) if written.whole == register.whole => {
                        written.offset
                    }
                    _ => 0,
                };
                (register.offset.saturating_sub(start), register.size)
            }
            Place::Memory { address, size } => {
                (self.written_at(here, *address)?.unwrap_or(0) as u8, *size)
            }
        };
        if here.name == "syscall" {
            let call = match self.session.number("$rax")? {
                0 | 17 | 19 => "read",
                45 | 47 => "recv",
                318 => "getrandom",
                228 => "clock_gettime",
                4 | 5 | 6 | 262 => "stat",
                _ => "a system call",
            };
            return Ok(From::End(Origin::Outside { call: call.into() }));
        }
        if here.name == "call" {
            return Ok(From::End(Origin::Computed));
        }
        let source = match here.name.as_str() {
            "push" => here.operands.first().cloned(),
            "pop" => Some(Operand::Memory(Memory {
                size: 8,
                base: Some("rsp".into()),
                ..Memory::default()
            })),
            name if name.starts_with("stos") => {
                Some(Operand::Register(Register { whole: "rax".into(), offset: 0, size: 8 }))
            }
            _ if here.has_string_operands() && !matches!(place, Place::Memory { .. }) => None,
            _ if here.is_copy() => here.operands.get(1).cloned(),
            "xchg" => here
                .operands
                .iter()
                .find(|operand| match (operand, place) {
                    (Operand::Register(one), Place::Register(other)) => one.whole != other.whole,
                    (Operand::Memory(_), Place::Memory { .. }) => false,
                    _ => true,
                })
                .cloned(),
            name if name.starts_with("cmov") => {
                let Some(source) = here.operands.get(1) else {
                    return Ok(From::End(Origin::Computed));
                };
                let place_of = self.part(source, offset, size)?;
                let after = self.after(place)?;
                return Ok(match place_of {
                    Some(next) if self.value(&next)? == after => From::Place(next),
                    _ => From::Unchanged,
                });
            }
            "xor" | "sub" | "pxor" | "xorps" | "xorpd"
                if here.operands.len() == 2 && here.operands[0] == here.operands[1] =>
            {
                return Ok(From::End(Origin::Constant));
            }
            // A field of a null pointer is null plus a little. Elsewhere, adding
            // to a value is what made it what it is, and the search ends.
            "lea" if self.pointer => match here.operands.get(1) {
                Some(Operand::Memory(Memory { base: Some(base), index: None, .. })) => {
                    Some(Operand::Register(Register { whole: base.clone(), offset: 0, size: 8 }))
                }
                _ => None,
            },
            "add" if self.pointer && matches!(here.operands.get(1), Some(Operand::Constant(_))) => {
                here.operands.first().cloned()
            }
            _ => None,
        };
        let Some(source) = source else { return Ok(From::End(Origin::Computed)) };
        if matches!(source, Operand::Constant(_)) {
            return Ok(From::End(Origin::Constant));
        }
        Ok(match self.part(&source, offset, size)? {
            // The pointer was good until this was added to it.
            Some(next)
                if matches!(here.name.as_str(), "lea" | "add")
                    && !bad_pointer(self.value(&next)?) =>
            {
                From::End(Origin::Computed)
            }
            Some(next) => From::Place(next),
            // A narrower value was widened, and these bytes were filled in.
            None => From::End(Origin::Constant),
        })
    }

    /// The bytes of an operand that became the ones being followed.
    fn part(&mut self, operand: &Operand, offset: u8, size: u8) -> Result<Option<Place>> {
        Ok(match operand {
            Operand::Register(register) => (offset < register.size).then(|| {
                Place::Register(Register {
                    whole: register.whole.clone(),
                    offset: register.offset + offset,
                    size: size.min(register.size - offset),
                })
            }),
            Operand::Memory(memory) => {
                let whole = if memory.size == 0 { 8 } else { memory.size };
                if offset >= whole {
                    return Ok(None);
                }
                let address = self.address(memory)?.wrapping_add(u64::from(offset));
                Some(Place::Memory { address, size: size.min(whole - offset).min(8) })
            }
            Operand::Constant(_) => None,
        })
    }
}

/// Null, or an address no program on this processor can have.
fn bad_pointer(value: u64) -> bool {
    value < NULL_PAGE || value >> 47 != 0
}

/// Small numbers as numbers, and addresses as addresses.
fn shown(value: u64) -> String {
    match value as i64 {
        small @ -65_536..=0xffff_ffff => small.to_string(),
        _ => format!("{value:#x}"),
    }
}
