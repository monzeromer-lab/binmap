//! What a panic said (`F2.6`).
//!
//! The payload a panic carries is in the frame of whoever called
//! `panic_with_hook`, formatted by the time the hook runs. That frame carries
//! no labels and its layout is the compiler's business, so a text is believed
//! only when it is the one thing there that could be a text.
//!
//! The line the standard library prints is sometimes still on the stack too.
//! It is not used: in twenty cores written by the kernel, later calls had
//! always reached into it.

use crate::memory::Memory;
use crate::symbolize::Resolved;
use crate::unwind::Stack;

/// Where a message was read from, for whoever has to decide how far to trust it.
pub const SOURCE: &str = "the only text held by the call that raised the panic";

/// The longest payload believed. Nobody writes a longer one, and a length read
/// out of something that is not a length is usually enormous.
const LONGEST: u64 = 64 * 1024;

/// How much of a message is kept.
const KEPT: usize = 2000;

/// The message of the panic on this stack, if the core still has it.
pub fn message(memory: &dyn Memory, stack: &Stack, resolved: &[Resolved]) -> Option<String> {
    let raised = resolved.iter().position(|frame| {
        let named = |function: &String| function.contains("panic_with_hook");
        frame.locations.iter().filter_map(|location| location.function.as_ref()).any(named)
    })?;
    let from = stack.frames.get(raised)?.canonical_frame_address?;
    let until = stack.frames.get(raised + 1)?.canonical_frame_address?;

    payload(memory, from, until).map(shortened)
}

/// The only text a frame holds, as an address and a length side by side.
fn payload(memory: &dyn Memory, from: u64, until: u64) -> Option<String> {
    let frame = memory.read(from, usize::try_from(until.checked_sub(from)?).ok()?)?;
    let words: Vec<u64> =
        frame.as_chunks::<8>().0.iter().map(|word| u64::from_le_bytes(*word)).collect();
    let mut found: Vec<String> = words
        .windows(2)
        .filter(|pair| (1..=LONGEST).contains(&pair[1]) && pair[0] > 4096)
        .filter_map(|pair| String::from_utf8(memory.read(pair[0], pair[1] as usize)?).ok())
        .filter(|text| !text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')))
        .collect();
    found.dedup();
    match found.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    }
}

fn shortened(text: String) -> String {
    match text.char_indices().nth(KEPT) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}
