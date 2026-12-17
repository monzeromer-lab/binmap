//! Walking the stack of a program that .NET compiles while it runs.
//!
//! That code is in no file, so no unwind table describes it, and .NET says
//! where each method is only as it goes. So nothing is walked while the
//! program runs: each look copies the registers, the stack and the code around
//! what is on it. The walk is done afterwards, when every method is known.
//!
//! .NET's code keeps a frame pointer, and following that alone was wrong in
//! two ways that look right. A function that has not set its own up yet, or
//! has put the old one back, hides who called it: for one three instructions
//! long that was two samples in three. And where a loop was swapped for a
//! faster version while it ran, the old version's frame stays below the new
//! one, and the caller of both went missing. How a method begins says which
//! of these it is, so that is read.

use crate::sample::Stack;
use crate::sampler::Capture;
use binmap_crash::memory::{Memory, Undone};
use binmap_crash::registers::Registers;
use std::collections::{BTreeMap, BTreeSet};

/// The most of a stack that one look copies.
const DEEPEST: u64 = 256 * 1024;
/// How far before an address the method it is in is expected to begin.
const BEFORE: u64 = 16 * 1024;
const AFTER: u64 = 64;
const PAGE: u64 = 4096;

/// Where a method is. Which one is the caller's to know.
pub type Range = (u64, u32);

/// One thread, as it was.
#[derive(Debug)]
struct Look {
    registers: Registers,
    /// From the stack pointer up.
    stack: Vec<u8>,
}

/// What was copied while the program ran.
#[derive(Debug, Default)]
pub struct Looks {
    looks: Vec<Look>,
    code: BTreeMap<u64, Vec<u8>>,
    /// Addresses the code around is already there for.
    seen: BTreeSet<u64>,
    mapped: Vec<(u64, u64)>,
    /// Code that is in no library.
    made: Vec<(u64, u64)>,
    files: Files,
}

/// Which file each part of a program's memory came from.
#[derive(Debug, Clone, Default)]
pub struct Files(Vec<((u64, u64), String)>);

impl Files {
    /// The name of the file an address is from. Memory that the program wrote
    /// its own code into is from none.
    pub fn at(&self, address: u64) -> Option<&str> {
        let (_, file) =
            self.0.iter().find(|((start, end), _)| (*start..*end).contains(&address))?;
        Some(file)
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(_, file)| file == name)
    }
}

fn within(ranges: &[(u64, u64)], address: u64) -> Option<(u64, u64)> {
    ranges.iter().copied().find(|(start, end)| (*start..*end).contains(&address))
}

impl Looks {
    pub fn len(&self) -> usize {
        self.looks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.looks.is_empty()
    }

    /// What is mapped now, from `/proc/PID/maps`.
    pub(crate) fn refresh(&mut self, maps: &str) {
        // One that has just ended has nothing mapped. Where things were while
        // it ran is still what the looks at it mean.
        if maps.is_empty() {
            return;
        }
        self.mapped.clear();
        self.made.clear();
        self.files.0.clear();
        for line in maps.lines() {
            let mut fields = line.split_whitespace();
            let range = fields.next().and_then(|range| range.split_once('-'));
            let Some((start, end)) = range else { continue };
            let number = |text| u64::from_str_radix(text, 16);
            let (Ok(start), Ok(end)) = (number(start), number(end)) else { continue };
            self.mapped.push((start, end));
            let file = line.find(['/', '[']).map_or("", |at| &line[at..]);
            if let Some((_, name)) = file.rsplit_once('/').filter(|_| !file.starts_with("/memfd:"))
            {
                self.files.0.push(((start, end), name.to_string()));
            }
            let library = file.contains(".so") || file.starts_with('[');
            if fields.next().is_some_and(|may| may.contains('x')) && !library {
                self.made.push((start, end));
            }
        }
    }

    /// Whether an address is in something that was there at the last refresh.
    pub(crate) fn knows(&self, address: u64) -> bool {
        within(&self.mapped, address).is_some()
    }

    /// Copy what is needed to walk a stopped thread later.
    pub(crate) fn take(&mut self, registers: Registers, memory: &dyn Memory) {
        let (Some(at), Some(stack)) = (registers.instruction_pointer(), registers.stack_pointer())
        else {
            return;
        };
        let Some((_, end)) = within(&self.mapped, stack) else { return };
        let length = (end - stack).min(DEEPEST) as usize;
        let Some(stack) = memory.read(stack, length) else { return };
        // Anything that could be a return address. What is not one costs a
        // copy and is never asked for.
        let words = stack.as_chunks::<8>().0.iter().map(|word| u64::from_le_bytes(*word));
        for address in std::iter::once(at).chain(words) {
            if let Some((start, end)) = within(&self.made, address)
                && self.seen.insert(address)
            {
                let first = address.saturating_sub(BEFORE).max(start) & !(PAGE - 1);
                let last = (address + AFTER).min(end);
                // Again even where it was copied before: more methods may have
                // been put on the same page since.
                for page in (first..last).step_by(PAGE as usize) {
                    if let Some(code) = memory.read(page, PAGE as usize) {
                        self.code.insert(page, code);
                    }
                }
            }
        }
        self.looks.push(Look { registers, stack });
    }

    fn code_at(&self, address: u64, length: usize) -> Vec<u8> {
        let mut code = Vec::with_capacity(length);
        while code.len() < length {
            let at = address + code.len() as u64;
            let Some(page) = self.code.get(&(at & !(PAGE - 1))) else { break };
            let rest = &page[(at % PAGE) as usize..];
            code.extend_from_slice(&rest[..rest.len().min(length - code.len())]);
        }
        code
    }
}

/// Walk every look, and put the stacks in the capture's profile. `methods`
/// are by address. Nothing happens to a capture that was walked as it ran.
/// Returns where the program's files were.
pub fn walk(capture: &mut Capture, methods: &[Range]) -> Files {
    let Some(looks) = capture.looks.take() else { return Files::default() };
    for look in &looks.looks {
        let Some(stack) = look.registers.stack_pointer() else { continue };
        let then = Then { looks: &looks, methods, at: stack, stack: &look.stack };
        let Ok(walked) = binmap_crash::unwind::walk(&then, &capture.modules, &look.registers)
        else {
            continue;
        };
        let addresses = crate::sampler::addresses(&walked);
        if !addresses.is_empty() {
            capture.profile.record(Stack { addresses }, 1);
        }
    }
    looks.files
}

/// The program as one look saw it.
struct Then<'a> {
    looks: &'a Looks,
    methods: &'a [Range],
    at: u64,
    stack: &'a [u8],
}

impl Memory for Then<'_> {
    fn read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        let start = usize::try_from(address.checked_sub(self.at)?).ok()?;
        self.stack.get(start..start.checked_add(length)?).map(<[u8]>::to_vec)
    }

    fn is_mapped(&self, address: u64) -> bool {
        self.looks.knows(address)
    }

    fn undo(&self, registers: &Registers, interrupted: bool) -> Option<Undone> {
        let code = Code {
            read: &|address, length| self.looks.code_at(address, length),
            method: &|address| self.method(address),
            made: &|address| within(&self.looks.made, address).is_some(),
        };
        undo(self, &code, registers, interrupted)
    }
}

impl Then<'_> {
    fn method(&self, address: u64) -> Option<Range> {
        let after = self.methods.partition_point(|(start, _)| *start <= address);
        let (start, size) = *self.methods[..after].last()?;
        (address - start < u64::from(size)).then_some((start, size))
    }
}

/// What .NET compiled, for walking over it.
pub struct Code<'a> {
    /// As much of so many bytes as there is.
    pub read: &'a dyn Fn(u64, usize) -> Vec<u8>,
    /// The method an address is in.
    pub method: &'a dyn Fn(u64) -> Option<Range>,
    /// Whether an address is in memory that no library is in.
    pub made: &'a dyn Fn(u64) -> bool,
}

impl Code<'_> {
    fn opening(&self, address: u64) -> Option<Opening> {
        let (start, size) = (self.method)(address)?;
        Some(Opening::read(&(self.read)(start, size.min(128) as usize)))
    }
}

/// Undo one frame of a method.
pub fn undo(
    memory: &dyn Memory,
    code: &Code,
    registers: &Registers,
    interrupted: bool,
) -> Option<Undone> {
    let at = registers.instruction_pointer()?;
    let (stack, frame) = (registers.stack_pointer()?, registers.frame_pointer()?);
    // Where the return address is, and the caller's frame pointer.
    let back = |slot: u64, frame: u64| {
        Some(Undone {
            return_address: memory.read_u64(slot)?,
            stack_pointer: slot.wrapping_add(8),
            frame_pointer: frame,
        })
    };
    let by_frame = || {
        (frame >= stack && frame.is_multiple_of(8)).then_some(())?;
        back(frame.wrapping_add(8), memory.read_u64(frame)?)
    };

    let lookup = at.wrapping_sub(u64::from(!interrupted));
    let Some(opening) = code.opening(lookup) else {
        (code.made)(lookup).then_some(())?;
        // A few instructions that .NET put between two methods. They set
        // up no frame, so who called is on top.
        return match memory.read_u64(stack).filter(|_| interrupted) {
            Some(caller) if (code.method)(caller.wrapping_sub(1)).is_some() => back(stack, frame),
            _ => by_frame(),
        };
    };
    let (start, _) = (code.method)(lookup)?;
    let offset = (lookup - start) as usize;

    if interrupted {
        if let Some((up, saved)) = closing(&(code.read)(at, 48)) {
            let saved = match saved {
                Some(at) => memory.read_u64(stack.wrapping_add(at))?,
                None => frame,
            };
            return back(stack.wrapping_add(up), saved);
        }
        if opening.framed.is_none_or(|framed| offset < framed) {
            // The version this took over from is whole, and its frame
            // pointer is the one that is still set.
            return match opening.took_over {
                true => by_frame(),
                false => back(stack.wrapping_add(opening.depth_at(offset)), frame),
            };
        }
    } else if opening.framed.is_none() && !opening.unclear {
        return back(stack.wrapping_add(opening.depth()), frame);
    }

    if opening.took_over {
        // Above this frame is an address nothing returns to, and above
        // that the frame of the version it took over from.
        let before = memory.read_u64(frame.wrapping_add(8))?;
        if let Some(opening) = code.opening(before.wrapping_sub(1))
            && !opening.unclear
        {
            let slot = frame.wrapping_add(16).wrapping_add(opening.depth());
            return back(slot, memory.read_u64(frame)?);
        }
    }
    by_frame()
}

/// How a method begins.
#[derive(Debug, Default, PartialEq, Eq)]
struct Opening {
    /// After each instruction, how much it has put on the stack.
    steps: Vec<(usize, u64)>,
    /// Where its own frame pointer is set from. One with none never sets it.
    framed: Option<usize>,
    /// Whether it took over from a slower version of itself in mid-loop.
    took_over: bool,
    /// Whether there is something in it that is not understood.
    unclear: bool,
}

impl Opening {
    fn read(code: &[u8]) -> Self {
        // mov rax, [rbp]; push rax: it saves its caller's frame pointer out
        // of the frame it found.
        let took_over = code.starts_with(&[0x48, 0x8b, 0x45, 0x00, 0x50]);
        let mut opening = Self { took_over, ..Self::default() };
        let (mut at, mut depth) = (if took_over { 4 } else { 0 }, 0);
        let mut saved = took_over;
        while let Some(rest) = code.get(at..).filter(|rest| !rest.is_empty()) {
            let (length, more) = match rest {
                [0x55, ..] => {
                    saved = true;
                    (1, 8)
                }
                [0x50..=0x57, ..] => (1, 8),
                [0x41, 0x50..=0x57, ..] => (2, 8),
                [0x48, 0x83, 0xec, by, ..] => (4, u64::from(*by)),
                [0x48, 0x81, 0xec, a, b, c, d, ..] => {
                    (7, u64::from(u32::from_le_bytes([*a, *b, *c, *d])))
                }
                // vzeroupper
                [0xc5, 0xf8, 0x77, ..] => (3, 0),
                // It keeps what it has to give back, in room that is there.
                [0x48 | 0x4c, 0x89, to, 0x24, ..] if to & 0xc7 == 0x44 => (5, 0),
                [0x48 | 0x4c, 0x89, to, 0x24, ..] if to & 0xc7 == 0x84 => (8, 0),
                // mov rbp, rsp, and lea rbp, [rsp + so much]
                [0x48, 0x8b, 0xec, ..] | [0x48, 0x89, 0xe5, ..] if saved => {
                    opening.framed = Some(at + 3);
                    break;
                }
                [0x48, 0x8d, 0x6c, 0x24, ..] if saved => {
                    opening.framed = Some(at + 5);
                    break;
                }
                [0x48, 0x8d, 0xac, 0x24, ..] if saved => {
                    opening.framed = Some(at + 8);
                    break;
                }
                // One with no frame begins with whatever it is for.
                _ => {
                    opening.unclear = saved;
                    break;
                }
            };
            at += length;
            depth += more;
            opening.steps.push((at, depth));
        }
        if opening.unclear {
            // It saved the old one, so it sets its own somewhere after this.
            opening.framed = Some(at);
        }
        opening
    }

    /// How much is on the stack before the instruction at an offset.
    fn depth_at(&self, offset: usize) -> u64 {
        let done = self.steps.iter().take_while(|(end, _)| *end <= offset);
        done.last().map_or(0, |(_, depth)| *depth)
    }

    fn depth(&self) -> u64 {
        self.steps.last().map_or(0, |(_, depth)| *depth)
    }
}

/// Where a method is on its way out: how far up the return address is, and
/// the caller's frame pointer, if that is still to be put back.
fn closing(code: &[u8]) -> Option<(u64, Option<u64>)> {
    let (mut at, mut up, mut saved) = (0, 0u64, None);
    loop {
        let length = match code.get(at..)? {
            [0xc3, ..] => return Some((up, saved)),
            [0x5d, ..] => {
                saved = Some(up);
                up += 8;
                1
            }
            [0x58..=0x5f, ..] => {
                up += 8;
                1
            }
            [0x41, 0x58..=0x5f, ..] => {
                up += 8;
                2
            }
            [0x48, 0x83, 0xc4, by, ..] => {
                up += u64::from(*by);
                4
            }
            [0x48, 0x81, 0xc4, a, b, c, d, ..] => {
                up += u64::from(u32::from_le_bytes([*a, *b, *c, *d]));
                7
            }
            [0xc5, 0xf8, 0x77, ..] => 3,
            // It ends by going on to another method, which returns for it.
            [0xff, 0x25, ..] | [0x48, 0xff, 0xe0, ..] | [0xe9, ..] if saved.is_some() => {
                return Some((up, saved));
            }
            _ => return None,
        };
        at += length;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_the_files_were_is_kept_when_the_program_ends() {
        let mut looks = Looks::default();
        looks.refresh("7f0000000000-7f0000001000 r-xp 00000000 08:01 42   /net/libcoreclr.so\n");
        // What Linux gives for one that has ended and was not waited for.
        looks.refresh("");
        assert_eq!(looks.files.at(0x7f00_0000_0010), Some("libcoreclr.so"));
        assert!(looks.knows(0x7f00_0000_0010));
    }

    /// What .NET 10.0.16 compiled, byte for byte.
    const FIRST: [u8; 10] = [0x55, 0x48, 0x83, 0xec, 0x50, 0x48, 0x8d, 0x6c, 0x24, 0x50];
    const TAKES_OVER: [u8; 24] = [
        0x48, 0x8b, 0x45, 0x00, 0x50, 0x48, 0x83, 0xec, 0x10, 0x4c, 0x89, 0x7c, 0x24, 0x68, 0x48,
        0x89, 0x5c, 0x24, 0x60, 0x48, 0x8d, 0x6c, 0x24, 0x10,
    ];
    const KEEPS_FOUR: [u8; 13] =
        [0x55, 0x41, 0x57, 0x41, 0x56, 0x53, 0x50, 0x48, 0x8d, 0x6c, 0x24, 0x20, 0xc3];
    const NO_FRAME: [u8; 8] = [0x48, 0x8b, 0xd7, 0x48, 0xc1, 0xe2, 0x05, 0xc3];

    #[test]
    fn how_a_method_begins_is_read() {
        let first = Opening::read(&FIRST);
        assert_eq!((first.depth_at(0), first.depth_at(1), first.depth_at(5)), (0, 8, 0x58));
        assert_eq!((first.framed, first.took_over), (Some(10), false));

        let takes_over = Opening::read(&TAKES_OVER);
        assert_eq!((takes_over.framed, takes_over.took_over), (Some(24), true));

        let keeps = Opening::read(&KEEPS_FOUR);
        assert_eq!((keeps.depth(), keeps.framed), (40, Some(12)));

        let none = Opening::read(&NO_FRAME);
        assert_eq!((none.depth(), none.framed, none.unclear), (0, None, false));
    }

    #[test]
    fn how_a_method_ends_is_read() {
        // add rsp, 0x60; pop rbx; pop r15; pop rbp; ret
        let code = [0x48, 0x83, 0xc4, 0x60, 0x5b, 0x41, 0x5f, 0x5d, 0xc3];
        assert_eq!(closing(&code), Some((0x78, Some(0x70))));
        assert_eq!(closing(&code[7..]), Some((8, Some(0))));
        assert_eq!(closing(&code[8..]), Some((0, None)));
        // In the middle of something, and cut off.
        assert_eq!(closing(&[0x48, 0x8b, 0xd7, 0xc3]), None);
        assert_eq!(closing(&code[..7]), None);
    }
}
