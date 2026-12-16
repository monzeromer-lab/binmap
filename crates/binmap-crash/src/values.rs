//! What each call was holding (`F2.4`, `U2.3`).
//!
//! The debug information says, for every variable and every instruction, where
//! the value is: a register, a place in the frame, several pieces in several
//! of those, a constant, or nowhere. In a release build "nowhere" is common
//! and it is an answer. It is reported as `OptimisedAway` and never filled in
//! from what the register or the slot happens to hold.
//!
//! The same care goes into registers. Only the innermost frame has all of
//! them; see [`Recovered`].

use crate::memory::Memory;
use crate::modules::Module;
use crate::past::{Known, Moment, Past};
use crate::registers::DwarfRegister;
use crate::unwind::Recovered;
use binmap_core::crash::{Held, Variable};
use gimli::{
    AttributeValue, Dwarf, EndianSlice, EvaluationResult, LittleEndian, Location, Reader as _,
    Unit, UnitOffset, constants as dw,
};
use object::{Object, ObjectSection};
use std::borrow::Cow;
use std::cell::RefCell;

/// How far into nested structures a value is written out.
const DEPTH: usize = 3;
/// How many items of a list, and characters of a text, are written out.
const ITEMS: u64 = 8;
const CHARACTERS: usize = 160;
/// The longest whole value.
const LONGEST: usize = 240;
/// The largest value copied out of the core.
const LARGEST: u64 = 64 * 1024;

type Slice<'a> = EndianSlice<'a, LittleEndian>;
type Entry<'a> = gimli::DebuggingInformationEntry<Slice<'a>>;

/// The debug information of one file.
pub struct Reader<'a> {
    dwarf: Dwarf<Slice<'a>>,
    units: Vec<Unit<Slice<'a>>>,
    bias: u64,
}

/// An entry in the debug information, wherever it is.
#[derive(Clone, Copy, PartialEq, Eq)]
struct At {
    unit: usize,
    offset: UnitOffset,
}

/// Bytes of a value. `None` is a byte the compiler did not keep.
type Bytes = Vec<Option<u8>>;

/// A value as text, or why there is none.
type Shown = Result<String, Held>;

/// Where an evaluation reads from.
struct Frame<'m> {
    registers: Registers<'m>,
    memory: &'m dyn Memory,
    cfa: Option<u64>,
    base: Option<u64>,
    /// The link-time address it stopped at.
    address: u64,
    /// What was passed to it, and what its registers were.
    past: Option<Before<'m>>,
    /// What had to be worked out on the way to the value being read.
    worked_out: RefCell<Vec<(String, Known)>>,
}

#[derive(Clone, Copy)]
enum Registers<'m> {
    /// As they were saved.
    Saved(&'m Recovered),
    /// As they were at some point before.
    Then(Moment<'m>),
}

/// One frame of a stack whose instructions can be read.
#[derive(Clone, Copy)]
pub struct Before<'m> {
    pub past: &'m Past<'m>,
    pub frame: usize,
    /// The function that called it, as it is shown.
    pub caller: &'m str,
}

/// One call while its variables are being collected.
struct Call {
    /// The entry the compiler described the function in, when this is a copy.
    origin: Option<At>,
    variables: Vec<(At, Variable)>,
}

impl<'a> Reader<'a> {
    /// `None` when the file has no debug information to read.
    pub fn new(module: &'a Module) -> Option<Self> {
        let file = object::File::parse(&*module.data).ok()?;
        let dwarf = Dwarf::load(|id| {
            let data = file.section_by_name(id.name()).and_then(|section| section.data().ok());
            Ok::<_, gimli::Error>(EndianSlice::new(data.unwrap_or(&[]), LittleEndian))
        })
        .ok()?;
        let mut units = Vec::new();
        let mut headers = dwarf.units();
        while let Ok(Some(header)) = headers.next() {
            units.extend(dwarf.unit(header));
        }
        (!units.is_empty()).then_some(Self { dwarf, units, bias: module.bias })
    }

    /// Whether anything here says where a variable is.
    pub fn describes_variables(&self) -> bool {
        self.units.iter().any(|unit| {
            let mut entries = unit.entries();
            while let Ok(Some(entry)) = entries.next_dfs() {
                if entry.tag() == dw::DW_TAG_formal_parameter {
                    return true;
                }
            }
            false
        })
    }

    /// The variables of every call at an address, innermost first.
    pub fn variables(
        &self,
        address: u64,
        registers: &Recovered,
        cfa: Option<u64>,
        memory: &dyn Memory,
        past: Option<Before<'_>>,
    ) -> Vec<Vec<Variable>> {
        let frame = Frame {
            registers: Registers::Saved(registers),
            memory,
            cfa,
            base: None,
            address,
            past,
            worked_out: RefCell::default(),
        };
        let mut calls = self
            .units
            .iter()
            .position(|unit| self.unit_covers(unit, address))
            .and_then(|unit| self.calls(unit, frame).ok())
            .unwrap_or_default();
        calls.reverse();
        calls.into_iter().map(|call| self.complete(call)).collect()
    }

    /// Whether rustc compiled the code at an address.
    pub fn is_rust(&self, address: u64) -> bool {
        self.units.iter().find(|unit| self.unit_covers(unit, address)).is_some_and(|unit| {
            let mut entries = unit.entries();
            let language = match entries.next_dfs() {
                Ok(Some(entry)) => entry.attr_value(dw::DW_AT_language),
                _ => None,
            };
            language == Some(AttributeValue::Language(dw::DW_LANG_Rust))
        })
    }

    fn unit_covers(&self, unit: &Unit<Slice<'a>>, address: u64) -> bool {
        let Ok(mut ranges) = self.dwarf.unit_ranges(unit) else { return false };
        while let Ok(Some(range)) = ranges.next() {
            if (range.begin..range.end).contains(&address) {
                return true;
            }
        }
        false
    }

    fn covers(&self, unit: usize, entry: &Entry<'a>, address: u64) -> gimli::Result<bool> {
        let mut ranges = self.dwarf.die_ranges(&self.units[unit], entry)?;
        while let Some(range) = ranges.next()? {
            if (range.begin..range.end).contains(&address) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Walk down from the function to the innermost call it was in, gathering
    /// the variables of every scope that is open at the address.
    fn calls(&self, unit: usize, mut frame: Frame<'_>) -> gimli::Result<Vec<Call>> {
        let mut calls: Vec<Call> = Vec::new();
        let mut function = None;
        // The scopes open at this point in the reading: how deep each is and
        // whose variables are in it.
        let mut open: Vec<(isize, usize)> = Vec::new();
        let mut entries = self.units[unit].entries();
        while let Some(entry) = entries.next_dfs()? {
            let depth = entry.depth();
            // An entry no deeper than a scope is past the end of it.
            while open.last().is_some_and(|(scope, _)| depth <= *scope) {
                open.pop();
            }
            if open.is_empty() && !calls.is_empty() {
                break;
            }
            if open.last().is_some_and(|(scope, _)| *scope != depth - 1) {
                continue;
            }
            match entry.tag() {
                dw::DW_TAG_subprogram if open.is_empty() => {
                    if self.covers(unit, entry, frame.address)? {
                        frame.base = self.frame_base(unit, entry, &frame);
                        frame.worked_out.take();
                        function = Some(entry.clone());
                        open.push((depth, calls.len()));
                        calls.push(self.call(unit, entry));
                    }
                }
                dw::DW_TAG_inlined_subroutine if !open.is_empty() => {
                    if self.covers(unit, entry, frame.address)? {
                        open.push((depth, calls.len()));
                        calls.push(self.call(unit, entry));
                    }
                }
                dw::DW_TAG_lexical_block => {
                    if let Some((_, call)) = open.last().copied()
                        && self.covers(unit, entry, frame.address)?
                    {
                        open.push((depth, call));
                    }
                }
                dw::DW_TAG_variable | dw::DW_TAG_formal_parameter => {
                    let at = At { unit, offset: entry.offset() };
                    let call = open.last().and_then(|(_, call)| calls.get_mut(*call));
                    if let Some(call) = call
                        && let Some(found) = self.variable(at, entry, function.as_ref(), &frame)
                    {
                        // A later scope may reuse a name. The later one is the
                        // one the source means.
                        call.variables.retain(|(_, known)| known.name != found.1.name);
                        call.variables.push(found);
                    }
                }
                _ => {}
            }
        }
        Ok(calls)
    }

    fn call(&self, unit: usize, entry: &Entry<'a>) -> Call {
        let origin = self.refers(unit, entry, dw::DW_AT_abstract_origin);
        Call { origin, variables: Vec::new() }
    }

    /// Add the arguments the compiler dropped so thoroughly that the copy of
    /// the function does not mention them.
    fn complete(&self, call: Call) -> Vec<Variable> {
        let mut dropped = Vec::new();
        if let Some(origin) = call.origin {
            let _ = self.each_child(origin, |at, entry| {
                let mentioned = call.variables.iter().any(|(known, _)| *known == at);
                if entry.tag() == dw::DW_TAG_formal_parameter
                    && !mentioned
                    && let Some((name, kind)) = self.declared(at, entry)
                    && !call.variables.iter().any(|(_, known)| known.name == name)
                {
                    let kind = self.type_name(kind);
                    dropped.push(Variable {
                        name,
                        kind,
                        argument: true,
                        held: Held::OptimisedAway,
                    });
                }
            });
        }
        let mut all: Vec<Variable> =
            call.variables.into_iter().map(|(_, variable)| variable).chain(dropped).collect();
        all.sort_by_key(|variable| !variable.argument);
        all
    }

    /// Call `visit` with each direct child of an entry.
    fn each_child(&self, parent: At, mut visit: impl FnMut(At, &Entry<'a>)) -> gimli::Result<()> {
        let mut tree = self.units[parent.unit].entries_tree(Some(parent.offset))?;
        let mut children = tree.root()?.children();
        while let Some(child) = children.next()? {
            let entry = child.entry();
            visit(At { unit: parent.unit, offset: entry.offset() }, entry);
        }
        Ok(())
    }

    fn entry(&self, at: At) -> Option<Entry<'a>> {
        self.units[at.unit].entry(at.offset).ok()
    }

    /// Follow an attribute that points at another entry.
    fn refers(&self, unit: usize, entry: &Entry<'a>, name: gimli::DwAt) -> Option<At> {
        match entry.attr_value(name)? {
            AttributeValue::UnitRef(offset) => Some(At { unit, offset }),
            AttributeValue::DebugInfoRef(offset) => {
                self.units.iter().enumerate().find_map(|(unit, candidate)| {
                    let offset = offset.to_unit_offset(&candidate.header)?;
                    Some(At { unit, offset })
                })
            }
            _ => None,
        }
    }

    fn text(&self, unit: usize, entry: &Entry<'a>, name: gimli::DwAt) -> Option<String> {
        let value = entry.attr_value(name)?;
        let text = self.dwarf.attr_string(&self.units[unit], value).ok()?;
        Some(text.to_string_lossy().into_owned())
    }

    fn number(entry: &Entry<'a>, name: gimli::DwAt) -> Option<u64> {
        entry.attr_value(name)?.udata_value()
    }

    /// A variable's name and type, from itself or from what it is a copy of.
    fn declared(&self, at: At, entry: &Entry<'a>) -> Option<(String, At)> {
        let own = self.text(at.unit, entry, dw::DW_AT_name).zip(self.refers(
            at.unit,
            entry,
            dw::DW_AT_type,
        ));
        own.or_else(|| {
            let origin = self.refers(at.unit, entry, dw::DW_AT_abstract_origin)?;
            let entry = self.entry(origin)?;
            self.text(origin.unit, &entry, dw::DW_AT_name).zip(self.refers(
                origin.unit,
                &entry,
                dw::DW_AT_type,
            ))
        })
    }

    /// One variable, keyed by the entry that declared it.
    fn variable(
        &self,
        at: At,
        entry: &Entry<'a>,
        function: Option<&Entry<'a>>,
        frame: &Frame<'_>,
    ) -> Option<(At, Variable)> {
        let (name, kind) = self.declared(at, entry)?;
        frame.worked_out.take();
        let shown = self
            .bytes_of(at.unit, entry, kind, frame)
            .and_then(|bytes| self.show(kind, &bytes, frame.memory, DEPTH))
            .map(|text| cut(text, LONGEST));
        let held = match (shown, frame.past, frame.worked_out.take()) {
            (Ok(text), _, steps) if steps.is_empty() => Held::Value(text),
            (Ok(value), Some(before), steps) => worked_out(before.past, value, steps),
            (Ok(_), None, _) => Held::OptimisedAway,
            (Err(why), ..) => self
                .as_it_last_was(at.unit, entry, kind, function, frame)
                .filter(|_| why == Held::OptimisedAway)
                .unwrap_or(why),
        };
        let declared_at = self.refers(at.unit, entry, dw::DW_AT_abstract_origin).unwrap_or(at);
        let argument = entry.tag() == dw::DW_TAG_formal_parameter;
        let kind = self.type_name(kind);
        Some((declared_at, Variable { name, kind, argument, held }))
    }

    /// What a variable was at the last point before this one at which the
    /// debug information says where it was.
    fn as_it_last_was(
        &self,
        unit: usize,
        entry: &Entry<'a>,
        kind: At,
        function: Option<&Entry<'a>>,
        frame: &Frame<'_>,
    ) -> Option<Held> {
        let before = frame.past?;
        let mut rows = Vec::new();
        let location = entry.attr_value(dw::DW_AT_location)?;
        let mut list = self.dwarf.attr_locations(&self.units[unit], location).ok()??;
        while let Some(row) = list.next().ok()? {
            if !row.data.0.is_empty() {
                rows.push(row.range);
            }
        }
        let then = before.past.last(before.frame, |address| {
            rows.iter().any(|row| (row.begin..row.end).contains(&address))
        })?;
        let mut frame = Frame {
            registers: Registers::Then(then),
            memory: &then,
            cfa: frame.cfa,
            base: None,
            address: then.address()?,
            past: Some(before),
            worked_out: RefCell::default(),
        };
        frame.base = self.frame_base(unit, function?, &frame);
        frame.worked_out.take();
        let bytes = self.bytes_of(unit, entry, kind, &frame).ok()?;
        if bytes.iter().any(Option::is_none) {
            return None;
        }
        let value = cut(self.show(kind, &bytes, frame.memory, DEPTH).ok()?, LONGEST);
        let mut steps = frame.worked_out.take();
        let ago = match then.ago {
            1 => "as it was one instruction before, where it was last kept".to_string(),
            ago => format!("as it was {ago} instructions before, where it was last kept"),
        };
        steps.iter_mut().for_each(|(how, _)| how.clone_from(&ago));
        if steps.is_empty() {
            steps.push((ago, Known::default()));
        }
        Some(worked_out(before.past, value, steps))
    }

    fn frame_base(&self, unit: usize, entry: &Entry<'a>, frame: &Frame<'_>) -> Option<u64> {
        let expression = entry.attr_value(dw::DW_AT_frame_base)?.exprloc_value()?;
        let pieces = self.evaluate(unit, expression, frame).ok()?;
        match pieces.first()?.location {
            Location::Register { register } => register_in(frame, register).ok(),
            Location::Address { address } => Some(address),
            _ => None,
        }
    }

    /// The bytes of a variable at the address the frame stopped at.
    fn bytes_of(
        &self,
        unit: usize,
        entry: &Entry<'a>,
        kind: At,
        frame: &Frame<'_>,
    ) -> Result<Bytes, Held> {
        let size =
            self.size(kind).ok_or_else(|| Held::Unreadable("its size is not known".into()))?;
        if size == 0 {
            return Ok(Vec::new());
        }
        if size > LARGEST {
            return Err(Held::Unreadable(format!("it is {size} bytes")));
        }
        let size = size as usize;
        if let Some(constant) = entry.attr_value(dw::DW_AT_const_value) {
            let mut bytes = match constant {
                AttributeValue::Block(block) => block.slice().to_vec(),
                other => {
                    let signed = other.sdata_value().map(|value| value as u64);
                    let value = signed.or(other.udata_value());
                    value.ok_or(Held::OptimisedAway)?.to_le_bytes().to_vec()
                }
            };
            bytes.resize(size, 0);
            return Ok(bytes.into_iter().map(Some).collect());
        }

        let location = entry.attr_value(dw::DW_AT_location).ok_or(Held::OptimisedAway)?;
        let malformed = |_| Held::Unreadable("its location is malformed".into());
        let expression = match location.exprloc_value() {
            Some(expression) => expression,
            None => {
                let mut list = self
                    .dwarf
                    .attr_locations(&self.units[unit], location)
                    .map_err(malformed)?
                    .ok_or(Held::OptimisedAway)?;
                loop {
                    match list.next().map_err(malformed)? {
                        Some(row) if (row.range.begin..row.range.end).contains(&frame.address) => {
                            break row.data;
                        }
                        Some(_) => {}
                        None => return Err(Held::OptimisedAway),
                    }
                }
            }
        };
        if expression.0.is_empty() {
            return Err(Held::OptimisedAway);
        }

        let mut bytes = Bytes::new();
        for piece in self.evaluate(unit, expression, frame)? {
            if piece.size_in_bits.is_some_and(|bits| bits % 8 != 0)
                || piece.bit_offset.is_some_and(|offset| offset != 0)
            {
                return Err(Held::Unreadable("it is split inside a byte".into()));
            }
            let rest = size.saturating_sub(bytes.len());
            let wanted = piece.size_in_bits.map_or(rest, |bits| (bits / 8) as usize).min(rest);
            let first = |bytes: &[u8]| -> Result<Vec<u8>, Held> {
                let kept = bytes.get(..wanted);
                Ok(kept.ok_or(Held::Unreadable("it is wider than a register".into()))?.to_vec())
            };
            let read = match piece.location {
                Location::Empty | Location::ImplicitPointer { .. } => {
                    bytes.extend(std::iter::repeat_n(None, wanted));
                    continue;
                }
                Location::Register { register } if DwarfRegister(register.0).vector().is_some() => {
                    first(&vector_in(frame, DwarfRegister(register.0), wanted)?)?
                }
                Location::Register { register } => {
                    first(&part_in(frame, register, wanted.min(8))?)?
                }
                Location::Address { address } => read(frame.memory, address, wanted)?,
                Location::Value { value } => {
                    let value = value.to_u64(u64::MAX).map_err(malformed)?;
                    let mut bytes = value.to_le_bytes().to_vec();
                    bytes.resize(wanted, 0);
                    bytes
                }
                Location::Bytes { value } => {
                    let mut bytes = value.slice().to_vec();
                    bytes.resize(wanted, 0);
                    bytes
                }
            };
            bytes.extend(read.into_iter().map(Some));
        }
        // Described only in part: the rest was not kept.
        bytes.resize(size, None);
        Ok(bytes)
    }

    fn evaluate(
        &self,
        unit: usize,
        expression: gimli::Expression<Slice<'a>>,
        frame: &Frame<'_>,
    ) -> Result<Vec<gimli::Piece<Slice<'a>>>, Held> {
        let malformed = |_| Held::Unreadable("its location is malformed".into());
        let unsupported = |what: &str| Held::Unreadable(format!("it is found through {what}"));
        let generic = gimli::Value::Generic;
        let mut evaluation = expression.evaluation(self.units[unit].encoding());
        let mut state = evaluation.evaluate().map_err(malformed)?;
        loop {
            state = match state {
                EvaluationResult::Complete => return Ok(evaluation.result()),
                EvaluationResult::RequiresRegister { register, .. } => {
                    evaluation.resume_with_register(generic(register_in(frame, register)?))
                }
                EvaluationResult::RequiresFrameBase => {
                    let base = frame
                        .base
                        .ok_or_else(|| Held::NotSaved("where the call's frame starts".into()))?;
                    evaluation.resume_with_frame_base(base)
                }
                EvaluationResult::RequiresCallFrameCfa => {
                    let cfa = frame
                        .cfa
                        .ok_or_else(|| Held::NotSaved("where the call's frame starts".into()))?;
                    evaluation.resume_with_call_frame_cfa(cfa)
                }
                EvaluationResult::RequiresMemory { address, size, .. } => {
                    let mut word = read(frame.memory, address, usize::from(size))?;
                    word.resize(8, 0);
                    let word = u64::from_le_bytes(word.try_into().expect("resized to eight"));
                    evaluation.resume_with_memory(generic(word))
                }
                EvaluationResult::RequiresRelocatedAddress(address) => {
                    evaluation.resume_with_relocated_address(address.wrapping_add(self.bias))
                }
                EvaluationResult::RequiresIndexedAddress { index, relocate } => {
                    let address =
                        self.dwarf.address(&self.units[unit], index).map_err(malformed)?;
                    let bias = if relocate { self.bias } else { 0 };
                    evaluation.resume_with_indexed_address(address.wrapping_add(bias))
                }
                // What it was when the function was entered. rustc does not
                // record what a caller passed, and its instructions may say.
                EvaluationResult::RequiresEntryValue(expression) => {
                    let register = self.only_register(unit, expression);
                    let value = register.and_then(|register| passed_in(frame, register));
                    evaluation.resume_with_entry_value(generic(value.ok_or(Held::OptimisedAway)?))
                }
                EvaluationResult::RequiresTls(_) => {
                    return Err(unsupported("thread-local storage"));
                }
                _ => return Err(unsupported("a rule Binmap does not follow")),
            }
            .map_err(malformed)?;
        }
    }

    /// The register an expression is, when it is nothing else.
    fn only_register(
        &self,
        unit: usize,
        mut expression: gimli::Expression<Slice<'a>>,
    ) -> Option<DwarfRegister> {
        let encoding = self.units[unit].encoding();
        match gimli::Operation::parse(&mut expression.0, encoding).ok()? {
            gimli::Operation::Register { register } if expression.0.is_empty() => {
                Some(DwarfRegister(register.0))
            }
            _ => None,
        }
    }

    // --- types --------------------------------------------------------------

    fn type_name(&self, at: At) -> String {
        let Some(entry) = self.entry(at) else { return "unnamed".into() };
        if let Some(name) = self.text(at.unit, &entry, dw::DW_AT_name) {
            return name;
        }
        let item = self.refers(at.unit, &entry, dw::DW_AT_type).map(|item| self.type_name(item));
        match (entry.tag(), item, self.count(at)) {
            (dw::DW_TAG_array_type, Some(item), Some(count)) => format!("[{item}; {count}]"),
            _ => "unnamed".into(),
        }
    }

    fn size(&self, at: At) -> Option<u64> {
        let entry = self.entry(at)?;
        if let Some(size) = Self::number(&entry, dw::DW_AT_byte_size) {
            return Some(size);
        }
        match entry.tag() {
            dw::DW_TAG_pointer_type | dw::DW_TAG_subroutine_type => Some(8),
            dw::DW_TAG_array_type => {
                let item = self.refers(at.unit, &entry, dw::DW_AT_type)?;
                self.size(item)?.checked_mul(self.count(at)?)
            }
            _ => self.size(self.refers(at.unit, &entry, dw::DW_AT_type)?),
        }
    }

    /// How many items an array type has.
    fn count(&self, array: At) -> Option<u64> {
        let mut count = None;
        let _ = self.each_child(array, |_, entry| {
            if entry.tag() == dw::DW_TAG_subrange_type {
                count = Self::number(entry, dw::DW_AT_count)
                    .or_else(|| Self::number(entry, dw::DW_AT_upper_bound).map(|last| last + 1));
            }
        });
        count
    }

    /// The fields of a structure: name, type and offset.
    fn fields(&self, at: At) -> Vec<(String, At, usize)> {
        let mut fields = Vec::new();
        let _ = self.each_child(at, |at, entry| {
            if entry.tag() == dw::DW_TAG_member
                && let Some(kind) = self.refers(at.unit, entry, dw::DW_AT_type)
            {
                let name = self.text(at.unit, entry, dw::DW_AT_name).unwrap_or_default();
                let offset = Self::number(entry, dw::DW_AT_data_member_location).unwrap_or(0);
                fields.push((name, kind, offset as usize));
            }
        });
        fields
    }

    /// The first field of this name or kind, however deeply it is wrapped.
    fn find(
        &self,
        at: At,
        offset: usize,
        want: &dyn Fn(&str, &Entry<'a>) -> bool,
    ) -> Option<usize> {
        let fields = self.fields(at);
        let here = fields
            .iter()
            .find(|(name, kind, _)| self.entry(*kind).is_some_and(|entry| want(name, &entry)));
        if let Some((_, _, at)) = here {
            return Some(offset + at);
        }
        fields.iter().find_map(|(_, kind, at)| self.find(*kind, offset + at, want))
    }

    /// Where a list begins and how many items it has, for the types that are
    /// an address and a length.
    fn extent(&self, at: At, bytes: &Bytes) -> Option<Result<(u64, u64), Held>> {
        let pointer = self.find(at, 0, &|_, entry| entry.tag() == dw::DW_TAG_pointer_type)?;
        let length = self.find(at, 0, &|name, entry| {
            matches!(name, "len" | "length") && entry.tag() == dw::DW_TAG_base_type
        })?;
        Some(word(bytes, pointer, 8).and_then(|start| Ok((start, word(bytes, length, 8)?))))
    }

    /// Write a value out.
    fn show(&self, at: At, bytes: &Bytes, memory: &dyn Memory, depth: usize) -> Shown {
        let unknown = || Held::Unreadable("Binmap does not know this kind of type".into());
        let entry = self.entry(at).ok_or_else(unknown)?;
        let name = self.type_name(at);
        match entry.tag() {
            dw::DW_TAG_base_type => {
                let encoding = match entry.attr_value(dw::DW_AT_encoding) {
                    Some(AttributeValue::Encoding(encoding)) => encoding,
                    _ => return Err(unknown()),
                };
                scalar(encoding, bytes)
            }
            dw::DW_TAG_pointer_type => {
                let address = word(bytes, 0, 8)?;
                if address == 0 {
                    return Ok("null".into());
                }
                let target = self.refers(at.unit, &entry, dw::DW_AT_type);
                // A reference always points at something. A raw pointer may
                // not, and following one is a guess.
                let safe = name.starts_with('&') || name.starts_with("Box<");
                let followed = target.filter(|_| safe && depth > 0).and_then(|target| {
                    let size = self.size(target).filter(|size| *size <= LARGEST)?;
                    let there = memory.read(address, size as usize)?;
                    let there = there.into_iter().map(Some).collect();
                    self.show(target, &there, memory, depth - 1).ok()
                });
                Ok(followed.map_or_else(
                    || format!("{address:#x}"),
                    |value| if name.starts_with('&') { format!("&{value}") } else { value },
                ))
            }
            dw::DW_TAG_enumeration_type => {
                let value = word(bytes, 0, bytes.len())?;
                let mut named = None;
                let _ = self.each_child(at, |child, entry| {
                    let constant = entry.attr_value(dw::DW_AT_const_value);
                    if constant.is_some_and(|c| same(&c, value, bytes.len())) {
                        named = self.text(child.unit, entry, dw::DW_AT_name);
                    }
                });
                Ok(named.unwrap_or_else(|| format!("{value}, which is none of its names")))
            }
            dw::DW_TAG_array_type => {
                let item = self.refers(at.unit, &entry, dw::DW_AT_type).ok_or_else(unknown)?;
                let count = self.count(at).ok_or_else(unknown)?;
                let size = self.size(item).ok_or_else(unknown)? as usize;
                let items = (0..count.min(ITEMS)).map(|index| {
                    let start = index as usize * size;
                    let part = bytes.get(start..start + size).ok_or_else(unknown)?;
                    self.show(item, &part.to_vec(), memory, depth.saturating_sub(1))
                });
                list(items, count)
            }
            dw::DW_TAG_structure_type => self.structure(at, &name, bytes, memory, depth),
            dw::DW_TAG_union_type => Err(Held::Unreadable("it is a union".into())),
            _ => match self.refers(at.unit, &entry, dw::DW_AT_type) {
                Some(target) => self.show(target, bytes, memory, depth),
                None => Err(unknown()),
            },
        }
    }

    fn structure(
        &self,
        at: At,
        name: &str,
        bytes: &Bytes,
        memory: &dyn Memory,
        depth: usize,
    ) -> Shown {
        if (matches!(name, "&str" | "&mut str") || self.is_std_string(at, name))
            && let Some(extent) = self.extent(at, bytes)
        {
            let (start, length) = extent?;
            let there = read(memory, start, length.min(4 * CHARACTERS as u64) as usize)?;
            let text = match std::str::from_utf8(&there) {
                Ok(text) => Cow::Borrowed(text),
                // Cut inside a character, when there was more.
                Err(error) if length > there.len() as u64 && error.error_len().is_none() => {
                    String::from_utf8_lossy(&there[..error.valid_up_to()])
                }
                Err(_) => return Err(Held::Unreadable("it is not valid text".into())),
            };
            return Ok(format!("{:?}", cut(text.into_owned(), CHARACTERS)));
        }
        // Which type it is would take reading its table. Where it is does not.
        if ["&dyn ", "&mut dyn ", "Box<dyn "].iter().any(|start| name.starts_with(start))
            && let Some(at) = self.find(at, 0, &|_, entry| entry.tag() == dw::DW_TAG_pointer_type)
        {
            return Ok(format!("{:#x}", word(bytes, at, 8)?));
        }
        let is_slice = name.starts_with("&[") || name.starts_with("&mut [");
        if (is_slice || self.is_std_vec(at, name))
            && let Some(extent) = self.extent(at, bytes)
        {
            let (start, count) = extent?;
            let item = if is_slice { self.pointee(at) } else { self.parameter(at) };
            let Some(item) = item.filter(|_| depth > 0) else {
                return Ok(format!("{count} items"));
            };
            let size = self.size(item).unwrap_or(0);
            if size > LARGEST / ITEMS {
                return Ok(format!("{count} items"));
            }
            let items = (0..count.min(ITEMS)).map(|index| {
                let there = read(memory, start.wrapping_add(index * size), size as usize)?;
                self.show(item, &there.into_iter().map(Some).collect(), memory, depth - 1)
            });
            return list(items, count);
        }
        if let Some(variant) = self.variant(at, bytes) {
            let (name, kind, offset) = variant?;
            let size = self.size(kind).unwrap_or(0) as usize;
            let part = bytes.get(offset..offset + size).unwrap_or_default().to_vec();
            return self.written(&name, kind, &part, memory, depth);
        }
        self.written(&last_part(name), at, bytes, memory, depth)
    }

    /// Types are named without their path, so one called `Vec` may be anybody's.
    /// The standard one is told by what it is made of.
    fn is_std_vec(&self, at: At, name: &str) -> bool {
        name.starts_with("Vec<")
            && matches!(self.fields(at).as_slice(), [(buffer, kind, _), (length, ..)]
                if buffer == "buf" && length == "len"
                    && self.type_name(*kind).starts_with("RawVec<"))
    }

    fn is_std_string(&self, at: At, name: &str) -> bool {
        name == "String"
            && matches!(self.fields(at).as_slice(), [(only, kind, _)]
                if only == "vec" && self.is_std_vec(*kind, &self.type_name(*kind)))
    }

    /// `Name { a: 1 }`, `Name(1)`, `(1, 2)` or `Name`.
    fn written(
        &self,
        name: &str,
        at: At,
        bytes: &Bytes,
        memory: &dyn Memory,
        depth: usize,
    ) -> Shown {
        let fields = self.fields(at);
        let tuple = name.starts_with('(');
        if fields.is_empty() {
            return Ok(if tuple { "()".into() } else { name.to_string() });
        }
        if depth == 0 {
            return Ok(format!("{name} {{ … }}"));
        }
        let numbered = fields.iter().all(|(name, ..)| name.starts_with("__"));
        let mut written = Vec::new();
        let mut kept = false;
        for (field, kind, offset) in &fields {
            let size = self.size(*kind).unwrap_or(0) as usize;
            // Markers, which hold nothing.
            if size == 0 && !numbered {
                continue;
            }
            let part = bytes.get(*offset..offset + size).unwrap_or_default().to_vec();
            let value = match self.show(*kind, &part, memory, depth - 1) {
                Ok(value) => {
                    kept = true;
                    value
                }
                Err(why) => why.describe(),
            };
            written.push(if numbered { value } else { format!("{field}: {value}") });
        }
        if !kept && !written.is_empty() && bytes.iter().all(Option::is_none) {
            return Err(Held::OptimisedAway);
        }
        let inside = written.join(", ");
        Ok(match (tuple, numbered) {
            (true, _) => format!("({inside})"),
            (false, true) => format!("{name}({inside})"),
            (false, false) => format!("{name} {{ {inside} }}"),
        })
    }

    /// What a slice's address points at.
    fn pointee(&self, at: At) -> Option<At> {
        self.fields(at).into_iter().find_map(|(_, kind, _)| {
            let entry = self.entry(kind)?;
            (entry.tag() == dw::DW_TAG_pointer_type)
                .then(|| self.refers(kind.unit, &entry, dw::DW_AT_type))?
        })
    }

    /// The first type a generic type was given.
    fn parameter(&self, at: At) -> Option<At> {
        let mut first = None;
        let _ = self.each_child(at, |child, entry| {
            if entry.tag() == dw::DW_TAG_template_type_parameter && first.is_none() {
                first = self.refers(child.unit, entry, dw::DW_AT_type);
            }
        });
        first
    }

    /// Which variant an enum is: its name, the type of its fields and where
    /// they start. `None` when the type is not an enum.
    fn variant(&self, at: At, bytes: &Bytes) -> Option<Result<(String, At, usize), Held>> {
        let mut part = None;
        let _ = self.each_child(at, |child, entry| {
            if entry.tag() == dw::DW_TAG_variant_part {
                part = Some((child, self.refers(child.unit, entry, dw::DW_AT_discr)));
            }
        });
        let (part, discriminant) = part?;

        let mut chosen = None;
        let mut otherwise = None;
        // An enum of one variant has nothing that says which.
        let value = match discriminant.and_then(|at| Some((at, self.entry(at)?))) {
            Some((at, entry)) => {
                let offset = Self::number(&entry, dw::DW_AT_data_member_location).unwrap_or(0);
                let kind = self.refers(at.unit, &entry, dw::DW_AT_type)?;
                let size = self.size(kind)? as usize;
                if size > 8 {
                    return Some(Err(Held::Unreadable("its variant is kept in 16 bytes".into())));
                }
                match word(bytes, offset as usize, size) {
                    Ok(value) => Some((value, size)),
                    Err(why) => return Some(Err(why)),
                }
            }
            None => None,
        };
        let _ = self.each_child(part, |child, entry| {
            if entry.tag() != dw::DW_TAG_variant {
                return;
            }
            match (entry.attr_value(dw::DW_AT_discr_value), value) {
                (Some(named), Some((value, size))) if same(&named, value, size) => {
                    chosen = Some(child);
                }
                (None, _) => otherwise = Some(child),
                _ => {}
            }
        });
        let Some(chosen) = chosen.or(otherwise) else {
            return Some(Err(Held::Unreadable("it is none of its variants".into())));
        };
        self.fields(chosen).into_iter().next().map(Ok)
    }
}

/// The first bytes of a register, saved or worked out.
fn part_in(frame: &Frame<'_>, register: gimli::Register, size: usize) -> Result<Vec<u8>, Held> {
    let register = DwarfRegister(register.0);
    let saved = match frame.registers {
        Registers::Saved(registers) => registers.get(register),
        Registers::Then(_) => None,
    };
    let saved = saved.and_then(|value| Some(value.to_le_bytes().get(..size)?.to_vec()));
    saved.or_else(|| was_in(frame, register, size)).ok_or_else(|| {
        Held::NotSaved(match register.ptrace_slot() {
            Some(_) => format!("it was in {}, which a later call reused", register.name()),
            None => format!("it was in {}, which is not read", register.name()),
        })
    })
}

fn register_in(frame: &Frame<'_>, register: gimli::Register) -> Result<u64, Held> {
    let bytes = part_in(frame, register, 8)?;
    Ok(u64::from_le_bytes(bytes.try_into().expect("eight were asked for")))
}

fn vector_in(frame: &Frame<'_>, register: DwarfRegister, size: usize) -> Result<Vec<u8>, Held> {
    let saved = match frame.registers {
        Registers::Saved(registers) => registers.vector(register).map(|bytes| bytes.to_vec()),
        Registers::Then(_) => None,
    };
    saved.or_else(|| was_in(frame, register, size.min(16))).ok_or_else(|| {
        Held::NotSaved(format!("it was in {}, which any later call may reuse", register.name()))
    })
}

/// What a register that was not saved held, from the instructions.
fn was_in(frame: &Frame<'_>, register: DwarfRegister, size: usize) -> Option<Vec<u8>> {
    let known = match frame.registers {
        Registers::Saved(_) => {
            let before = frame.past?;
            before.past.at_the_end(before.frame, register)?
        }
        Registers::Then(then) => then.register(register)?,
    };
    let bytes = known.first(size)?.to_vec();
    let how = format!("it was in {} when this call was made", register.name());
    frame.worked_out.borrow_mut().push((how, known));
    Some(bytes)
}

/// What a register held when the function was called.
fn passed_in(frame: &Frame<'_>, register: DwarfRegister) -> Option<u64> {
    let before = frame.past?;
    let known = before.past.at_the_start(before.frame, register)?;
    let mut whole = [0; 8];
    // A narrow one is passed in the low bytes, and the rest can be anything.
    let size = (1..=8).rev().find(|size| known.first(*size).is_some())?;
    whole[..size].copy_from_slice(known.first(size)?);
    let how = format!("{} passed it in {}", before.caller, register.name());
    frame.worked_out.borrow_mut().push((how, known));
    Some(u64::from_le_bytes(whole))
}

fn worked_out(past: &Past<'_>, value: String, steps: Vec<(String, Known)>) -> Held {
    let mut said: Vec<String> = Vec::new();
    let mut from = Vec::new();
    for (how, known) in steps {
        if !said.contains(&how) {
            said.push(how);
        }
        for step in past.because(&known) {
            if !from.contains(&step) {
                from.push(step);
            }
        }
    }
    Held::WorkedOut { value, how: said.join(", and "), from }
}

fn read(memory: &dyn Memory, address: u64, length: usize) -> Result<Vec<u8>, Held> {
    if length == 0 {
        return Ok(Vec::new());
    }
    memory
        .read(address, length)
        .ok_or_else(|| Held::NotSaved(format!("{length} bytes at {address:#x}")))
}

/// A number out of a value's bytes.
fn word(bytes: &Bytes, offset: usize, size: usize) -> Result<u64, Held> {
    let mut whole = [0u8; 8];
    let part = bytes.get(offset..offset + size).filter(|part| part.len() <= 8);
    let part = part.ok_or_else(|| Held::Unreadable("it is shorter than its type".into()))?;
    for (whole, byte) in whole.iter_mut().zip(part) {
        *whole = byte.ok_or(Held::OptimisedAway)?;
    }
    Ok(u64::from_le_bytes(whole))
}

/// Whether a constant in the debug information is this value. A negative one
/// is written wider than the value is.
fn same(constant: &AttributeValue<Slice<'_>>, value: u64, size: usize) -> bool {
    let mask = if size >= 8 { u64::MAX } else { (1 << (size * 8)) - 1 };
    let constant = constant.sdata_value().map(|v| v as u64).or(constant.udata_value());
    constant.is_some_and(|constant| constant & mask == value & mask)
}

fn scalar(encoding: gimli::DwAte, bytes: &Bytes) -> Shown {
    if bytes.is_empty() {
        return Ok("()".into());
    }
    let whole: Vec<u8> = bytes.iter().copied().collect::<Option<_>>().ok_or(Held::OptimisedAway)?;
    let wide = |fill: u8| {
        let mut wide = [fill; 16];
        wide.iter_mut().zip(&whole).for_each(|(to, from)| *to = *from);
        u128::from_le_bytes(wide)
    };
    let unsigned = wide(0);
    let negative = whole.last().is_some_and(|last| last & 0x80 != 0);
    Ok(match encoding {
        dw::DW_ATE_boolean => match unsigned {
            0 => "false".into(),
            1 => "true".into(),
            other => format!("{other}, which is not a bool"),
        },
        dw::DW_ATE_signed | dw::DW_ATE_signed_char => {
            (wide(if negative { 0xff } else { 0 }) as i128).to_string()
        }
        dw::DW_ATE_unsigned | dw::DW_ATE_unsigned_char => unsigned.to_string(),
        dw::DW_ATE_UTF => match char::from_u32(unsigned as u32) {
            Some(character) => format!("{character:?}"),
            None => format!("{unsigned:#x}, which is not a character"),
        },
        dw::DW_ATE_float if whole.len() == 4 => {
            format!("{:?}", f32::from_bits(unsigned as u32))
        }
        dw::DW_ATE_float if whole.len() == 8 => {
            format!("{:?}", f64::from_bits(unsigned as u64))
        }
        _ => return Err(Held::Unreadable("Binmap does not know this kind of number".into())),
    })
}

/// `[1, 2, 3 and 5 more]`.
fn list(items: impl Iterator<Item = Shown>, count: u64) -> Shown {
    let mut written = Vec::new();
    for item in items {
        written.push(item?);
    }
    let rest = count - written.len() as u64;
    let more = if rest > 0 { format!(" and {rest} more") } else { String::new() };
    Ok(format!("[{}{more}]", written.join(", ")))
}

/// `core::option::Option<alloc::string::String>` as `Option`.
fn last_part(name: &str) -> String {
    let plain = match name.find('<') {
        Some(generic) if generic > 0 => &name[..generic],
        _ => name,
    };
    plain.rsplit("::").next().unwrap_or(plain).to_string()
}

fn cut(text: String, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}
