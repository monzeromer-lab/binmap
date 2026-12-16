//! What registers held before they were overwritten (`F2.5`).
//!
//! The debug information of an optimised build often says that a value was in
//! a register which has since been used for something else, or that it is
//! whatever the caller passed. Neither is in the core. Both can follow from
//! the instructions: if the only way to where a call stopped is through
//! `mov [rsp+8], rdi`, and nothing wrote there since, `rdi` was what is there.
//!
//! Only what follows is given. The path is read backwards from where the call
//! stopped and ends where a second one joins it, so nothing on it depends on
//! which way the program went. An instruction whose effect is not known here
//! makes what it writes unknown. A write to an address that is not known makes
//! all memory unknown, and so does a call. Where two ways of reaching a value
//! disagree, something here is wrong, and nothing from that path is used.

use crate::memory::Memory;
use crate::modules::{Module, Modules};
use crate::registers::DwarfRegister;
use crate::unwind::{Frame, Method, Recovered};
use binmap_core::crash::Instruction as Shown;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::rc::Rc;
use yaxpeax_arch::LengthedInstruction;
use yaxpeax_x86::Access;
use yaxpeax_x86::long_mode::{
    InstDecoder, Instruction, Opcode, Operand, RegSpec, Segment, register_class as class,
};

/// How far back a path is read.
const FARTHEST: usize = 400;
/// The largest function read. One path through it needs all of it.
const LARGEST: u64 = 256 * 1024;
/// How many times facts are carried along a path and back.
const ROUNDS: usize = 6;
/// Below the stack pointer, what a function may still use.
const RED_ZONE: u64 = 128;
/// The sixteen general registers and then xmm0 to xmm15, each as DWARF
/// numbers it.
const REGISTERS: usize = 33;
const RSP: usize = 7;
/// Those a call hands back as it found them.
const KEPT_BY_A_CALL: [usize; 7] = [3, 6, RSP, 12, 13, 14, 15];

/// Why a value is known: the instruction, and what that one depended on.
#[derive(Debug)]
struct Why {
    frame: usize,
    step: usize,
    before: Vec<Rc<Why>>,
}

/// As much of a register as is known.
#[derive(Debug, Clone, Default)]
pub struct Known {
    bytes: [u8; 16],
    which: u16,
    why: Option<Rc<Why>>,
}

impl Known {
    fn whole(value: u64) -> Self {
        Self::of(&value.to_le_bytes())
    }

    fn of(bytes: &[u8]) -> Self {
        let mut known = Self { which: mask(bytes.len()), ..Self::default() };
        known.bytes[..bytes.len()].copy_from_slice(bytes);
        known
    }

    /// The first bytes of it, when all of those are known.
    pub fn first(&self, count: usize) -> Option<&[u8]> {
        (self.which & mask(count) == mask(count)).then(|| &self.bytes[..count])
    }

    pub fn word(&self) -> Option<u64> {
        Some(u64::from_le_bytes(self.first(8)?.try_into().ok()?))
    }

    fn cut(mut self, count: usize) -> Self {
        self.which &= mask(count);
        self
    }

    /// Known through one more instruction.
    fn through(mut self, why: Why) -> Self {
        self.why = Some(Rc::new(why));
        self
    }
}

fn mask(count: usize) -> u16 {
    if count >= 16 { u16::MAX } else { (1 << count) - 1 }
}

/// Two ways to the same value gave different ones.
struct Disagree;

/// Every register at one point of a path.
#[derive(Clone)]
struct State(Vec<Known>);

impl State {
    fn nothing() -> Self {
        Self(vec![Known::default(); REGISTERS])
    }

    /// Add what is newly known. `true` when anything was.
    fn learn(&mut self, register: usize, new: &Known) -> Result<bool, Disagree> {
        let old = &mut self.0[register];
        let mut learned = false;
        for at in (0..16).filter(|at| new.which & (1 << at) != 0) {
            if old.which & (1 << at) == 0 {
                old.bytes[at] = new.bytes[at];
                learned = true;
            } else if old.bytes[at] != new.bytes[at] {
                return Err(Disagree);
            }
        }
        if learned {
            old.which |= new.which;
            old.why = new.why.clone().or(old.why.take());
        }
        Ok(learned)
    }

    fn learn_all(&mut self, other: &State) -> Result<bool, Disagree> {
        let mut learned = false;
        for (register, known) in other.0.iter().enumerate() {
            learned |= self.learn(register, known)?;
        }
        Ok(learned)
    }
}

/// An address an instruction works out.
#[derive(Debug, Clone, Copy, Default)]
struct Address {
    /// Already worked out, for one relative to the instruction.
    fixed: u64,
    base: Option<usize>,
    index: Option<(usize, u8)>,
    offset: i64,
}

#[derive(Debug, Clone, Copy)]
enum Source {
    Register(usize),
    Constant(u64),
    Memory(Address),
}

/// What the rest of a register becomes when part of it is written.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Rest {
    Zero,
    Signed(usize),
    Kept,
}

/// What an instruction does, where that is understood.
#[derive(Debug, Clone, Copy)]
enum Does {
    Move { to: usize, from: Source, size: usize, rest: Rest },
    Store { to: Address, from: Source, size: usize },
    Work { to: usize, out: Address },
    Add { to: usize, by: i64 },
    Push(Option<Source>),
    Pop(usize),
    Call,
    Other,
}

#[derive(Debug, Clone, Copy)]
enum Writes {
    Nothing,
    At(Address, u64),
    Anywhere,
}

struct Step {
    address: u64,
    end: u64,
    text: String,
    does: Does,
    /// Registers it writes, understood or not.
    changes: Vec<usize>,
    writes: Writes,
    goes: Goes,
    /// For a call: where to, when it says.
    target: Option<Source>,
}

/// Where the program goes after an instruction.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Goes {
    On,
    /// On, or to the address.
    Maybe(u64),
    To(u64),
    /// Through a register or a table.
    Somewhere,
    /// Out of the function.
    Away,
}

/// One function, and what can come before each of its instructions.
struct Function {
    start: u64,
    steps: Vec<Step>,
    /// Steps that jump to an address.
    jumps: BTreeMap<u64, Vec<usize>>,
    /// Whether the unwinder can come into the middle of it.
    lands: bool,
}

/// The instructions that led to where a call stopped, in the order they ran,
/// and what was in every register before each of them and at the end.
struct Path {
    function: Function,
    steps: Vec<usize>,
    states: Vec<State>,
    /// What this path stored, as it stood before each of them.
    stored: Vec<BTreeMap<u64, Known>>,
    /// What was written after each point, and so is not there to be read now.
    written: Vec<Written>,
}

#[derive(Debug, Clone, Default)]
struct Written {
    everything: bool,
    ranges: Vec<Range<u64>>,
}

/// The calls of one stack, and what can be worked out about each.
pub struct Past<'a> {
    modules: &'a Modules,
    memory: &'a dyn Memory,
    frames: &'a [Frame],
    registers: &'a [Recovered],
    /// Frames of functions rustc compiled. A C compiler may keep the unlikely
    /// half of a function elsewhere, with jumps back that are not seen here.
    read: Vec<bool>,
    paths: Vec<OnceCell<Option<Path>>>,
}

impl<'a> Past<'a> {
    pub fn new(
        modules: &'a Modules,
        memory: &'a dyn Memory,
        frames: &'a [Frame],
        registers: &'a [Recovered],
        read: Vec<bool>,
    ) -> Self {
        let paths = frames.iter().map(|_| OnceCell::new()).collect();
        Self { modules, memory, frames, registers, read, paths }
    }

    /// What a register held where a frame stopped: at the instruction, or
    /// before the call it was making.
    pub fn at_the_end(&self, frame: usize, register: DwarfRegister) -> Option<Known> {
        let state = self.path(frame)?.states.last()?;
        state.0.get(usize::from(register.0)).filter(|known| known.which != 0).cloned()
    }

    /// What a register held when a frame's function was called.
    pub fn at_the_start(&self, frame: usize, register: DwarfRegister) -> Option<Known> {
        self.called(frame)?.0.get(usize::from(register.0)).filter(|known| known.which != 0).cloned()
    }

    /// The last point of the path to where a frame stopped at which `covers`
    /// is true of the address, and how many instructions ago that was.
    pub fn last(&self, frame: usize, covers: impl Fn(u64) -> bool) -> Option<Moment<'_>> {
        let path = self.path(frame)?;
        let at = path.steps.iter().rposition(|step| covers(path.function.steps[*step].address))?;
        Some(Moment { past: self, frame, at, ago: path.steps.len() - at })
    }

    /// The instructions a value was worked out from, in the order they ran.
    pub fn because(&self, known: &Known) -> Vec<Shown> {
        fn gather(why: &Rc<Why>, into: &mut Vec<(usize, usize)>) {
            if into.contains(&(why.frame, why.step)) {
                return;
            }
            for before in &why.before {
                gather(before, into);
            }
            into.push((why.frame, why.step));
        }
        let mut steps = Vec::new();
        if let Some(why) = &known.why {
            gather(why, &mut steps);
        }
        steps
            .into_iter()
            .filter_map(|(frame, step)| {
                let step = self.path(frame)?.function.steps.get(step)?;
                Some(Shown { address: step.address, text: step.text.clone(), here: false })
            })
            .collect()
    }

    fn path(&self, frame: usize) -> Option<&Path> {
        self.paths.get(frame)?.get_or_init(|| self.walk(frame)).as_ref()
    }

    /// The registers as the caller left them, when it can be shown that it was
    /// this function it called.
    fn called(&self, frame: usize) -> Option<State> {
        let this = self.frames.get(frame)?;
        let caller = self.frames.get(frame + 1)?;
        let (module, address) = self.place(this)?;
        let (start, _) = module.function(address)?;
        if !*self.read.get(frame)? || starts_again(module, start) {
            return None;
        }
        let start = start.wrapping_add(module.bias);

        let path = self.path(frame + 1)?;
        let (_, call) = self.place(caller)?;
        let call = path.function.steps.iter().find(|step| step.end == call + 1)?;
        let state = path.states.last()?;
        let target = match call.target? {
            Source::Constant(target) => target,
            Source::Register(register) => state.0[register].word()?,
            // The slot is read as it is now. It holds the function that is
            // running, which it would not if that had been reached through
            // another.
            Source::Memory(address) => self.memory.read_u64(resolve(&address, state)?)?,
        };
        if target != start {
            return None;
        }
        let mut state = state.clone();
        let below = state.0[RSP].word()?.wrapping_sub(8);
        state.0[RSP] = Known::whole(below);
        Some(state)
    }

    fn place(&self, frame: &Frame) -> Option<(&'a Module, u64)> {
        Some((self.modules.containing(frame.runtime_address)?, frame.link_time_address?))
    }

    /// Read the path to where a frame stopped and everything known along it.
    fn walk(&self, frame: usize) -> Option<Path> {
        let stopped = self.frames.get(frame)?;
        if stopped.method == Method::FramePointer || !*self.read.get(frame)? {
            return None;
        }
        let (module, address) = self.place(stopped)?;
        let function = Function::read(module, address)?;
        // The innermost frame is at an instruction that has not run. The rest
        // are inside a call, at its last byte. One a signal interrupted is
        // neither, and is left alone.
        let last = function.steps.iter().position(|step| match frame {
            0 => step.address == address,
            _ => step.end == address + 1 && matches!(step.does, Does::Call),
        })?;
        let registers = self.registers.get(frame)?;
        let mut end = State::nothing();
        for (number, known) in end.0.iter_mut().enumerate() {
            let register = DwarfRegister(number as u16);
            if register == DwarfRegister::RETURN_ADDRESS {
                continue;
            }
            if let Some(value) = registers.get(register) {
                *known = Known::whole(value);
            } else if let Some(bytes) = registers.vector(register) {
                *known = Known::of(bytes);
            }
        }
        self.follow(frame, function, last, end)
    }

    /// Everything that follows from what the registers were before one step.
    fn follow(&self, frame: usize, function: Function, last: usize, end: State) -> Option<Path> {
        let (steps, from_the_start) = function.back(last);
        let mut states = vec![State::nothing(); steps.len()];
        states.push(end);
        let count = states.len();
        let mut path = Path {
            function,
            steps,
            states,
            stored: vec![BTreeMap::new(); count],
            written: vec![Written::default(); count],
        };
        if from_the_start && let Some(called) = self.called(frame) {
            path.states[0].learn_all(&called).ok()?;
        }
        for _ in 0..ROUNDS {
            if !self.round(frame, &mut path).ok()? {
                break;
            }
        }
        Some(path)
    }

    /// Carry what is known back along the path and then forward again.
    fn round(&self, frame: usize, path: &mut Path) -> Result<bool, Disagree> {
        let mut learned = false;
        for at in (0..path.steps.len()).rev() {
            let step = &path.function.steps[path.steps[at]];
            let mut written = path.written[at + 1].clone();
            match step.writes {
                Writes::Nothing => {}
                Writes::Anywhere => written.everything = true,
                Writes::At(address, size) => match resolve(&address, &path.states[at]) {
                    Some(start) => written.ranges.push(start..start.saturating_add(size)),
                    None => written.everything = true,
                },
            }
            path.written[at] = written;
            let before = self.undo(frame, path, at)?;
            learned |= path.states[at].learn_all(&before)?;
        }
        for at in 0..path.steps.len() {
            let (after, stored) = self.run(frame, path, at)?;
            path.stored[at + 1] = stored;
            learned |= path.states[at + 1].learn_all(&after)?;
        }
        Ok(learned)
    }

    /// What the registers were before an instruction, from what they were
    /// after it.
    fn undo(&self, frame: usize, path: &Path, at: usize) -> Result<State, Disagree> {
        let step = &path.function.steps[path.steps[at]];
        let after = &path.states[at + 1];
        let mut before = after.clone();
        for register in &step.changes {
            before.0[*register] = Known::default();
        }
        let why = |before: &[&Known]| why(frame, path.steps[at], before);
        let mut found = |register: usize, known: Known| before.learn(register, &known);
        match step.does {
            Does::Move { to, from: Source::Register(from), size, .. } if to != from => {
                let known = &after.0[to];
                found(from, known.clone().cut(size).through(why(&[known])))?;
            }
            Does::Store { to, from: Source::Register(from), size } => {
                if let Some(address) = resolve(&to, &path.states[at])
                    && let Some(known) = self.there(frame, path, at + 1, address, size)?
                {
                    found(from, known.through(why(&[])))?;
                }
            }
            Does::Work { to, out } if out.index.is_none() => {
                if let (Some(base), Some(value)) = (out.base, after.0[to].word()) {
                    let value = value.wrapping_sub(out.offset as u64);
                    found(base, Known::whole(value).through(why(&[&after.0[to]])))?;
                }
            }
            Does::Add { to, by } => {
                if let Some(value) = after.0[to].word() {
                    let value = value.wrapping_sub(by as u64);
                    found(to, Known::whole(value).through(why(&[&after.0[to]])))?;
                }
            }
            Does::Push(from) => {
                if let Some(top) = after.0[RSP].word() {
                    if let Some(Source::Register(from)) = from
                        && from != RSP
                        && let Some(known) = self.there(frame, path, at + 1, top, 8)?
                    {
                        found(from, known.through(why(&[])))?;
                    }
                    found(RSP, Known::whole(top.wrapping_add(8)))?;
                }
            }
            Does::Pop(to) if to != RSP => {
                if let Some(top) = after.0[RSP].word() {
                    found(RSP, Known::whole(top.wrapping_sub(8)))?;
                }
            }
            _ => {}
        }
        Ok(before)
    }

    /// What the registers and the memory this path wrote are after an
    /// instruction.
    fn run(
        &self,
        frame: usize,
        path: &Path,
        at: usize,
    ) -> Result<(State, BTreeMap<u64, Known>), Disagree> {
        let step = &path.function.steps[path.steps[at]];
        let before = &path.states[at];
        let mut after = before.clone();
        for register in &step.changes {
            after.0[*register] = Known::default();
        }
        let mut stored = path.stored[at].clone();
        match step.writes {
            Writes::Nothing => {}
            Writes::Anywhere => stored.clear(),
            Writes::At(address, size) => match resolve(&address, before) {
                Some(start) => {
                    let end = start.saturating_add(size);
                    stored.retain(|at, _| !(start..end).contains(at));
                }
                None => stored.clear(),
            },
        }

        let why = |before: &[&Known]| why(frame, path.steps[at], before);
        let value = |source: Source, size: usize| -> Result<Option<Known>, Disagree> {
            Ok(match source {
                Source::Constant(value) => Some(Known::whole(value).cut(size).through(why(&[]))),
                Source::Register(from) => {
                    let known = &before.0[from];
                    Some(known.clone().cut(size).through(why(&[known])))
                }
                Source::Memory(address) => {
                    let Some(address) = resolve(&address, before) else { return Ok(None) };
                    self.there(frame, path, at, address, size)?.map(|known| {
                        let because = why(&[&known]);
                        known.through(because)
                    })
                }
            })
        };
        let mut store = |address: u64, known: &Known, size: usize| {
            for (offset, at) in (address..address.saturating_add(size as u64)).enumerate() {
                if known.which & (1 << offset) != 0 {
                    let mut byte = Known::of(&known.bytes[offset..=offset]);
                    byte.why = known.why.clone();
                    stored.insert(at, byte);
                }
            }
        };
        match step.does {
            Does::Move { to, from, size, rest } => {
                let mut known = value(from, size)?.unwrap_or_default();
                match rest {
                    Rest::Zero => known.which |= !mask(size),
                    Rest::Kept => {
                        let old = &before.0[to];
                        for at in (size..16).filter(|at| old.which & (1 << at) != 0) {
                            known.bytes[at] = old.bytes[at];
                            known.which |= 1 << at;
                        }
                    }
                    Rest::Signed(wide) => {
                        if let Some(last) = known.first(size).and_then(|bytes| bytes.last()) {
                            let fill = if last & 0x80 != 0 { 0xff } else { 0 };
                            known.bytes[size..wide].fill(fill);
                            known.which |= !mask(size);
                        }
                    }
                }
                after.0[to] = known;
            }
            Does::Store { to, from, size } => {
                if let Some((address, known)) = resolve(&to, before).zip(value(from, size)?) {
                    store(address, &known, size);
                }
            }
            Does::Work { to, out } => {
                if let Some(address) = resolve(&out, before) {
                    let parts: Vec<&Known> = [out.base, out.index.map(|(index, _)| index)]
                        .into_iter()
                        .flatten()
                        .map(|register| &before.0[register])
                        .collect();
                    after.0[to] = Known::whole(address).through(why(&parts));
                }
            }
            Does::Add { to, by } => {
                if let Some(value) = before.0[to].word() {
                    let because = why(&[&before.0[to]]);
                    after.0[to] = Known::whole(value.wrapping_add(by as u64)).through(because);
                }
            }
            Does::Push(from) => {
                if let Some(top) = before.0[RSP].word() {
                    let top = top.wrapping_sub(8);
                    after.0[RSP] = Known::whole(top);
                    if let Some(from) = from
                        && let Some(known) = value(from, 8)?
                    {
                        store(top, &known, 8);
                    }
                }
            }
            Does::Pop(to) => {
                if let Some(top) = before.0[RSP].word() {
                    after.0[RSP] = Known::whole(top.wrapping_add(8));
                    let top = Address { fixed: top, ..Address::default() };
                    after.0[to] = value(Source::Memory(top), 8)?.unwrap_or_default();
                }
            }
            Does::Call | Does::Other => {}
        }
        Ok((after, stored))
    }

    /// Memory as it was at a point of a path: what the path had stored there,
    /// what is still there and was not written since, or what nothing can
    /// write to.
    fn there(
        &self,
        frame: usize,
        path: &Path,
        at: usize,
        address: u64,
        size: usize,
    ) -> Result<Option<Known>, Disagree> {
        let Some(end) = address.checked_add(size as u64).filter(|_| (1..=16).contains(&size))
        else {
            return Ok(None);
        };
        let range = address..end;
        let written = &path.written[at];
        let untouched = !written.everything
            && !written.ranges.iter().any(|other| other.start < end && address < other.end);
        // Whatever the innermost call left is what the core has. The calls a
        // frame made since may have changed what it could see, so for the rest
        // only constants are read. Another thread may write anywhere but here.
        let now = if frame == 0 && untouched && self.on_the_stack(&range) {
            self.memory.read(address, size)
        } else {
            self.modules
                .containing(address)
                .and_then(|module| module.read_only(module.to_link_time(address)?, size))
        };
        let now = now.map(|bytes| Known::of(&bytes));

        let stored = range.map(|at_byte| path.stored[at].get(&at_byte));
        let Some(stored) = stored.collect::<Option<Vec<_>>>() else { return Ok(now) };
        let mut known = Known { which: mask(size), ..Known::default() };
        for (to, byte) in known.bytes.iter_mut().zip(&stored) {
            *to = byte.bytes[0];
        }
        if now.is_some_and(|now| now.bytes != known.bytes) {
            return Err(Disagree);
        }
        known.why = stored.first().and_then(|byte| byte.why.clone());
        Ok(Some(known))
    }

    fn on_the_stack(&self, range: &Range<u64>) -> bool {
        let top = self.registers.first().and_then(|known| known.get(DwarfRegister::RSP));
        let bottom = self.frames.iter().rev().find_map(|frame| frame.canonical_frame_address);
        top.zip(bottom).is_some_and(|(top, bottom)| {
            top.saturating_sub(RED_ZONE) <= range.start && range.end <= bottom
        })
    }
}

/// A point on the path to where a frame stopped.
#[derive(Clone, Copy)]
pub struct Moment<'p> {
    past: &'p Past<'p>,
    frame: usize,
    at: usize,
    /// How many instructions ran between it and where the frame stopped.
    pub ago: usize,
}

impl Moment<'_> {
    /// The link-time address of the instruction about to run.
    pub fn address(&self) -> Option<u64> {
        let path = self.past.path(self.frame)?;
        Some(path.function.steps[path.steps[self.at]].address)
    }

    pub fn register(&self, register: DwarfRegister) -> Option<Known> {
        let path = self.past.path(self.frame)?;
        path.states[self.at]
            .0
            .get(usize::from(register.0))
            .filter(|known| known.which != 0)
            .cloned()
    }
}

impl Memory for Moment<'_> {
    fn read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        let path = self.past.path(self.frame)?;
        let mut bytes = Vec::new();
        for at in (address..address.checked_add(length as u64)?).step_by(8) {
            let size = (length - bytes.len()).min(8);
            let known = self.past.there(self.frame, path, self.at, at, size).ok()??;
            bytes.extend_from_slice(known.first(size)?);
        }
        Some(bytes)
    }

    fn is_mapped(&self, address: u64) -> bool {
        self.past.memory.is_mapped(address)
    }
}

/// Whether a function can come to its own start without being called, by a
/// jump there or through others that jump on. It then no longer holds what its
/// caller passed. A jump into another library is taken not to come back.
fn starts_again(module: &Module, start: u64) -> bool {
    /// More than this, and it is taken that it can.
    const LOOKED_AT: usize = 24;
    let mut seen = BTreeSet::from([start]);
    let mut left = vec![start];
    while let Some(at) = left.pop() {
        let Some(function) = Function::read(module, at) else { return true };
        if at == start && function.jumps.contains_key(&start) {
            return true;
        }
        let end = function.steps.last().map_or(at, |step| step.end);
        for to in function.jumps.keys().filter(|to| !(function.start..end).contains(to)) {
            if *to == start || seen.len() > LOOKED_AT {
                return true;
            }
            if seen.insert(*to) {
                left.push(*to);
            }
        }
    }
    false
}

fn why(frame: usize, step: usize, before: &[&Known]) -> Why {
    Why { frame, step, before: before.iter().filter_map(|known| known.why.clone()).collect() }
}

fn resolve(address: &Address, state: &State) -> Option<u64> {
    let mut at = address.fixed.wrapping_add(address.offset as u64);
    if let Some(base) = address.base {
        at = at.wrapping_add(state.0[base].word()?);
    }
    if let Some((index, scale)) = address.index {
        at = at.wrapping_add(state.0[index].word()?.wrapping_mul(scale.into()));
    }
    Some(at)
}

impl Function {
    fn read(module: &Module, address: u64) -> Option<Self> {
        let (start, end) = module.function(address)?;
        if end - start > LARGEST {
            return None;
        }
        let code = module.read_only(start, (end - start) as usize)?;
        Self::decode(module, start, &code, module.is_landed_in(address))
    }

    fn decode(module: &Module, start: u64, code: &[u8], lands: bool) -> Option<Self> {
        let decoder = InstDecoder::default();
        let mut steps = Vec::new();
        let mut at = 0;
        while at < code.len() {
            let instruction = decoder.decode_slice(&code[at..]).ok()?;
            let address = start + at as u64;
            at += usize::try_from(instruction.len().to_const()).ok()?;
            steps.push(Step::new(&instruction, address, start + at as u64, module.bias)?);
        }

        let mut jumps: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for (index, step) in steps.iter().enumerate() {
            match step.goes {
                Goes::Maybe(to) | Goes::To(to) => jumps.entry(to).or_default().push(index),
                Goes::Somewhere => {
                    for to in table(module, &steps, index, start..start + at as u64)? {
                        jumps.entry(to).or_default().push(index);
                    }
                }
                Goes::On | Goes::Away => {}
            }
        }
        Some(Self { start, steps, jumps, lands })
    }

    /// The steps that must have run just before one, oldest first, and whether
    /// they begin where the function does.
    fn back(&self, last: usize) -> (Vec<usize>, bool) {
        let mut path = Vec::new();
        let mut seen = BTreeSet::from([last]);
        let mut at = last;
        let mut from_the_start = false;
        while path.len() < FARTHEST {
            let address = self.steps[at].address;
            let above = at
                .checked_sub(1)
                .filter(|above| matches!(self.steps[*above].goes, Goes::On | Goes::Maybe(_)));
            let jumps = self.jumps.get(&address).map(Vec::as_slice).unwrap_or_default();
            let before = match (above, jumps) {
                (None, []) => {
                    from_the_start = address == self.start;
                    break;
                }
                // Into the start of the function, from inside it.
                (None, [one]) if address != self.start => *one,
                (Some(above), []) => above,
                _ => break,
            };
            // What follows a call may be where the unwinder comes in, after a
            // call that does not return.
            if self.lands && matches!(self.steps[before].does, Does::Call) {
                break;
            }
            if !seen.insert(before) {
                break;
            }
            path.push(before);
            at = before;
        }
        path.reverse();
        (path, from_the_start)
    }
}

/// Where a jump through a table can go. `None` when it is not one of the two
/// shapes rustc writes, and then nothing about the function is certain.
fn table(module: &Module, steps: &[Step], jump: usize, function: Range<u64>) -> Option<Vec<u64>> {
    let Some(Source::Register(through)) = steps[jump].target else { return None };
    // movsxd r, [table + i*4]; add r, table; jmp r
    let mut base = None;
    for step in steps[..jump].iter().rev().take(8) {
        if let Does::Move { to, from: Source::Memory(from), size: 4, rest: Rest::Signed(8) } =
            step.does
            && to == through
        {
            base = from.base;
            break;
        }
    }
    let base = base?;
    let mut targets = Vec::new();
    for step in steps {
        let Does::Work { to, out: Address { fixed, base: None, index: None, offset } } = step.does
        else {
            continue;
        };
        if to != base {
            continue;
        }
        let table = fixed.wrapping_add(offset as u64).wrapping_sub(module.bias);
        // To its end and past it, as long as it goes on looking like one.
        // Too many ways in only makes a path shorter.
        let mut at = table;
        while let Some(entry) = module.read_only(at, 4) {
            let entry = i32::from_le_bytes(entry.try_into().ok()?);
            let target = table.wrapping_add(entry as i64 as u64);
            if !function.contains(&target) {
                break;
            }
            targets.push(target);
            at += 4;
        }
    }
    targets.sort_unstable();
    targets.dedup();
    (!targets.is_empty()).then_some(targets)
}

/// A general or xmm register by its DWARF number, and how many bytes of it
/// are named. `None` for any other, and for the second byte of one.
fn number(register: RegSpec) -> Option<(usize, usize)> {
    /// The order instructions number them in.
    const GENERAL: [usize; 16] = [0, 2, 1, 3, 7, 6, 4, 5, 8, 9, 10, 11, 12, 13, 14, 15];
    let number = usize::from(register.num());
    let general = |size| Some((*GENERAL.get(number)?, size));
    match register.class() {
        class::Q => general(8),
        class::D => general(4),
        class::W => general(2),
        class::RB => general(1),
        class::B if number < 4 => general(1),
        class::X if number < 16 => Some((17 + number, 16)),
        _ => None,
    }
}

/// Every register of ours an operand names when it is written to, however
/// little of it.
fn touched(register: RegSpec) -> Option<usize> {
    let vector = 17 + usize::from(register.num());
    match register.class() {
        // ah, ch, dh and bh.
        class::B if register.num() >= 4 => number(RegSpec::q(register.num() - 4)).map(|(r, _)| r),
        class::X | class::Y | class::Z if vector < REGISTERS => Some(vector),
        _ => number(register).map(|(register, _)| register),
    }
}

fn constant(operand: &Operand) -> Option<u64> {
    Some(match operand {
        Operand::ImmediateI8 { imm } => *imm as i64 as u64,
        Operand::ImmediateU8 { imm } => u64::from(*imm),
        Operand::ImmediateI16 { imm } => *imm as i64 as u64,
        Operand::ImmediateU16 { imm } => u64::from(*imm),
        Operand::ImmediateI32 { imm } => *imm as i64 as u64,
        Operand::ImmediateU32 { imm } => u64::from(*imm),
        Operand::ImmediateI64 { imm } => *imm as u64,
        Operand::ImmediateU64 { imm } => *imm,
        _ => return None,
    })
}

/// The address an operand names. `None` when it is not of a kind read here.
fn address(operand: &Operand, next: u64) -> Option<Address> {
    let mut address = Address::default();
    let (base, index, offset) = match operand {
        Operand::MemDeref { base } => (Some(*base), None, 0),
        Operand::Disp { base, disp } => (Some(*base), None, *disp),
        Operand::MemIndexScale { index, scale } => (None, Some((*index, *scale)), 0),
        Operand::MemIndexScaleDisp { index, scale, disp } => (None, Some((*index, *scale)), *disp),
        Operand::MemBaseIndexScale { base, index, scale } => {
            (Some(*base), Some((*index, *scale)), 0)
        }
        Operand::MemBaseIndexScaleDisp { base, index, scale, disp } => {
            (Some(*base), Some((*index, *scale)), *disp)
        }
        _ => return None,
    };
    address.offset = offset.into();
    if let Some(base) = base {
        if base.class() == class::RIP {
            address.fixed = next;
        } else {
            address.base = Some(number(base).filter(|(_, size)| *size == 8)?.0);
        }
    }
    if let Some((index, scale)) = index {
        address.index = Some((number(index).filter(|(_, size)| *size == 8)?.0, scale));
    }
    Some(address)
}

impl Step {
    /// `None` for an instruction that could do anything.
    fn new(instruction: &Instruction, at: u64, end: u64, bias: u64) -> Option<Self> {
        let opcode = instruction.opcode();
        let operand = |index| instruction.operand(index);
        let next = end.wrapping_add(bias);
        let size = instruction.mem_size().and_then(|size| size.bytes_size()).map(u64::from);
        let in_a_segment = (0..instruction.operand_count()).any(|index| {
            matches!(instruction.segment_override_for_op(index), Some(Segment::FS | Segment::GS))
        });

        let mut changes = Vec::new();
        let mut writes = Writes::Nothing;
        // One repeated writes more than it names.
        let repeats = matches!(
            opcode,
            Opcode::MOVS | Opcode::STOS | Opcode::LODS | Opcode::CMPS | Opcode::SCAS | Opcode::INS
        );
        if repeats {
            changes.extend([0, 2, 4, 5]);
            writes = Writes::Anywhere;
        } else {
            for (operand, access) in instruction.behavior().all_operands().ok()?.iter() {
                if !matches!(access, Access::Write | Access::ReadWrite) {
                    continue;
                }
                match operand {
                    Operand::Register { reg } => changes.extend(touched(reg)),
                    Operand::RegisterMaskMerge { reg, .. }
                    | Operand::RegisterMaskMergeSae { reg, .. }
                    | Operand::RegisterMaskMergeSaeNoround { reg, .. } => {
                        changes.extend(touched(reg));
                    }
                    _ => {
                        writes = match (address(&operand, next), size, &writes) {
                            (Some(address), Some(size), Writes::Nothing) if !in_a_segment => {
                                Writes::At(address, size)
                            }
                            _ => Writes::Anywhere,
                        };
                    }
                }
            }
        }

        let source = |index: u8| -> Option<(Source, Option<usize>)> {
            let operand = operand(index);
            if let Operand::Register { reg } = operand {
                return number(reg)
                    .map(|(register, size)| (Source::Register(register), Some(size)));
            }
            if let Some(value) = constant(&operand) {
                return Some((Source::Constant(value), None));
            }
            let address = address(&operand, next).filter(|_| !in_a_segment)?;
            Some((Source::Memory(address), size.map(|size| size as usize)))
        };
        let two = || source(0).zip(source(1));
        let same = matches!((operand(0), operand(1)),
            (Operand::Register { reg: a }, Operand::Register { reg: b }) if a == b);
        let does = match opcode {
            Opcode::MOV => match two() {
                Some(((Source::Register(to), Some(size)), (from, _))) => {
                    let rest = if size >= 4 { Rest::Zero } else { Rest::Kept };
                    Does::Move { to, from, size, rest }
                }
                Some(((Source::Memory(to), Some(size)), (from, _))) => {
                    Does::Store { to, from, size }
                }
                _ => Does::Other,
            },
            Opcode::MOVZX | Opcode::MOVSX | Opcode::MOVSXD => match two() {
                Some(((Source::Register(to), Some(wide)), (from, Some(size)))) if wide >= 4 => {
                    let signed = opcode != Opcode::MOVZX;
                    let rest = if signed { Rest::Signed(wide) } else { Rest::Zero };
                    Does::Move { to, from, size, rest }
                }
                _ => Does::Other,
            },
            // Moves of a whole vector register, or of the start of one.
            Opcode::MOVAPS
            | Opcode::MOVUPS
            | Opcode::MOVAPD
            | Opcode::MOVUPD
            | Opcode::MOVDQA
            | Opcode::MOVDQU => match two() {
                Some(((Source::Register(to), _), (from, _))) => {
                    Does::Move { to, from, size: 16, rest: Rest::Zero }
                }
                Some(((Source::Memory(to), _), (from, _))) => Does::Store { to, from, size: 16 },
                _ => Does::Other,
            },
            Opcode::MOVSD | Opcode::MOVSS | Opcode::MOVQ | Opcode::MOVD => {
                let size = if matches!(opcode, Opcode::MOVSD | Opcode::MOVQ) { 8 } else { 4 };
                let scalar = matches!(opcode, Opcode::MOVSD | Opcode::MOVSS);
                match two() {
                    Some(((Source::Register(to), _), (from, _))) => {
                        let merges = scalar && matches!(from, Source::Register(_));
                        let rest = if merges { Rest::Kept } else { Rest::Zero };
                        Does::Move { to, from, size, rest }
                    }
                    Some(((Source::Memory(to), _), (from, _))) => Does::Store { to, from, size },
                    _ => Does::Other,
                }
            }
            Opcode::XOR | Opcode::SUB | Opcode::PXOR | Opcode::XORPS | Opcode::XORPD if same => {
                match source(0) {
                    Some((Source::Register(to), Some(size))) if size >= 4 => {
                        Does::Move { to, from: Source::Constant(0), size: 8, rest: Rest::Zero }
                    }
                    _ => Does::Other,
                }
            }
            Opcode::LEA => match (source(0), address(&operand(1), next)) {
                (Some((Source::Register(to), Some(8))), Some(out)) => Does::Work { to, out },
                _ => Does::Other,
            },
            Opcode::ADD | Opcode::SUB => match (source(0), constant(&operand(1))) {
                (Some((Source::Register(to), Some(8))), Some(by)) => {
                    let by = by as i64;
                    Does::Add { to, by: if opcode == Opcode::SUB { by.wrapping_neg() } else { by } }
                }
                _ => Does::Other,
            },
            Opcode::INC | Opcode::DEC => match source(0) {
                Some((Source::Register(to), Some(8))) => {
                    Does::Add { to, by: if opcode == Opcode::INC { 1 } else { -1 } }
                }
                _ => Does::Other,
            },
            Opcode::PUSH => {
                changes.push(RSP);
                let top = Address { base: Some(RSP), offset: -8, ..Address::default() };
                writes = Writes::At(top, 8);
                match source(0) {
                    Some((Source::Register(_), Some(size))) if size != 8 => return None,
                    from => Does::Push(from.map(|(from, _)| from)),
                }
            }
            Opcode::POP => {
                changes.push(RSP);
                match source(0) {
                    Some((Source::Register(to), Some(8))) => Does::Pop(to),
                    _ => return None,
                }
            }
            Opcode::CALL => {
                changes = (0..REGISTERS).filter(|r| !KEPT_BY_A_CALL.contains(r)).collect();
                writes = Writes::Anywhere;
                Does::Call
            }
            // These change more than is listed, or bring a state back.
            Opcode::VZEROALL | Opcode::SYSCALL | Opcode::LEAVE | Opcode::ENTER => return None,
            _ => Does::Other,
        };

        let relative = || {
            let by = constant(&operand(0))?;
            Some(end.wrapping_add(by))
        };
        let goes = match opcode {
            Opcode::JMP => match relative() {
                Some(to) => Goes::To(to),
                // Through the table of imported functions, and so out.
                None => match source(0) {
                    Some((Source::Memory(Address { base: None, index: None, .. }), _)) => {
                        Goes::Away
                    }
                    _ => Goes::Somewhere,
                },
            },
            _ if opcode.is_jcc() => Goes::Maybe(relative()?),
            Opcode::JRCXZ | Opcode::LOOP | Opcode::LOOPZ | Opcode::LOOPNZ => {
                Goes::Maybe(relative()?)
            }
            Opcode::RETURN
            | Opcode::RETF
            | Opcode::IRET
            | Opcode::IRETD
            | Opcode::IRETQ
            | Opcode::UD2
            | Opcode::INT
            | Opcode::HLT => Goes::Away,
            _ => Goes::On,
        };
        let target = match opcode {
            Opcode::CALL | Opcode::JMP => relative()
                .map(|to| Source::Constant(to.wrapping_add(bias)))
                .or_else(|| source(0).map(|(source, _)| source)),
            _ => None,
        };
        changes.sort_unstable();
        changes.dedup();
        let text = instruction.to_string();
        Some(Self { address: at, end, text, does, changes, writes, goes, target })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registers::Registers;

    const RDI: usize = 5;
    const TOP: u64 = 0x7000;

    /// A stack that holds one word, and zero everywhere else.
    struct Stack(u64, u64);

    impl Memory for Stack {
        fn read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
            let byte = |at: u64| match at.checked_sub(self.0) {
                Some(offset @ 0..8) => self.1.to_le_bytes()[offset as usize],
                _ => 0,
            };
            Some((address..address + length as u64).map(byte).collect())
        }

        fn is_mapped(&self, _: u64) -> bool {
            true
        }
    }

    /// What `rdi` held before the first of some instructions, when it stopped
    /// before the last of them with `rsp` at the top of the stack.
    fn first(code: &[u8], memory: &Stack, known: &[(usize, u64)]) -> Option<u64> {
        let module = Module::empty();
        let function = Function::decode(&module, 0x100, code, false).expect("it is code");
        let modules = Modules::default();
        let frames = [Frame {
            runtime_address: 0,
            link_time_address: None,
            module: None,
            method: Method::Registers,
            canonical_frame_address: Some(TOP + 0x100),
        }];
        let mut slots = vec![0; 27];
        slots[19] = TOP;
        let registers = [Recovered::new(&Registers::from_slots(slots), &[true; 17])];
        let past = Past::new(&modules, memory, &frames, &registers, vec![true]);
        let mut end = State::nothing();
        end.0[RSP] = Known::whole(TOP);
        for (register, value) in known {
            end.0[*register] = Known::whole(*value);
        }
        let last = function.steps.len() - 1;
        let path = past.follow(0, function, last, end)?;
        path.states[0].0[RDI].word()
    }

    #[test]
    fn a_copy_that_is_still_on_the_stack_says_what_the_register_was() {
        // mov [rsp-8], rdi; xor edi, edi; nop
        let code = [0x48, 0x89, 0x7c, 0x24, 0xf8, 0x31, 0xff, 0x90];
        assert_eq!(first(&code, &Stack(TOP - 8, 4711), &[]), Some(4711));
    }

    #[test]
    fn a_write_that_could_have_gone_anywhere_ends_what_is_known() {
        // mov [rsp-8], rdi; mov [rax], rcx; xor eax, eax; xor edi, edi; nop
        let code = [0x48, 0x89, 0x7c, 0x24, 0xf8, 0x48, 0x89, 0x08, 0x31, 0xc0, 0x31, 0xff, 0x90];
        assert_eq!(first(&code, &Stack(TOP - 8, 4711), &[]), None);
        // Without clearing rax it is known where it went, and it was not there.
        let code = [0x48, 0x89, 0x7c, 0x24, 0xf8, 0x48, 0x89, 0x08, 0x31, 0xff, 0x90];
        assert_eq!(first(&code, &Stack(TOP - 8, 4711), &[(0, 0x20)]), Some(4711));
        assert_eq!(first(&code, &Stack(TOP - 8, 4711), &[(0, TOP - 4)]), None);
    }

    #[test]
    fn a_path_ends_where_another_joins_it() {
        // mov [rsp-8], rdi; b: xor edi, edi; nop; jne b; nop
        let code = [0x48, 0x89, 0x7c, 0x24, 0xf8, 0x31, 0xff, 0x90, 0x75, 0xfb, 0x90];
        let function = Function::decode(&Module::empty(), 0x100, &code, false).unwrap();
        // From before the jump it is either the first time round or not.
        let (path, from_the_start) = function.back(3);
        assert_eq!((path, from_the_start), (vec![1, 2], false));
    }

    #[test]
    fn a_call_keeps_some_registers_and_no_memory() {
        // mov rbx, rdi; mov [rsp+8], rsi; call [rip]; nop
        let code = [0x48, 0x89, 0xfb, 0x48, 0x89, 0x74, 0x24, 0x08, 0xff, 0x15, 0, 0, 0, 0, 0x90];
        assert_eq!(first(&code, &Stack(0, 0), &[(3, 42)]), Some(42), "rbx is handed back");
        assert_eq!(first(&code, &Stack(0, 0), &[(RDI, 42)]), None, "rdi is not");
        // Where the unwinder can come in, the call may not be what came before.
        let function = Function::decode(&Module::empty(), 0x100, &code, true).unwrap();
        assert!(function.back(3).0.is_empty());
    }

    #[test]
    fn sums_are_undone() {
        // push rbx; sub rsp, 16; add rdi, 5; lea rsi, [rdi+3]; xor edi, edi; nop
        let code = [
            0x53, 0x48, 0x83, 0xec, 0x10, 0x48, 0x83, 0xc7, 0x05, 0x48, 0x8d, 0x77, 0x03, 0x31,
            0xff, 0x90,
        ];
        assert_eq!(first(&code, &Stack(0, 0), &[(4, 108)]), Some(100));
    }

    #[test]
    fn two_answers_are_no_answer() {
        // mov [rsp-8], rdi; nop
        let code = [0x48, 0x89, 0x7c, 0x24, 0xf8, 0x90];
        assert_eq!(first(&code, &Stack(TOP - 8, 7), &[(RDI, 7)]), Some(7));
        assert_eq!(first(&code, &Stack(TOP - 8, 8), &[(RDI, 7)]), None);
    }
}
