//! The instructions each call was at (`U2.1`).
//!
//! The source says which line. Where one line is several loads and calls, the
//! instruction says which of them it was, and the registers it read say what
//! was wrong with it.
//!
//! An x86 instruction can only be found by reading from the one before it, so
//! reading starts at the function's own first byte. Where the symbol table
//! does not say where that is, nothing is shown: starting anywhere else gives
//! instructions that were never there.

use crate::analysis::Analysis;
use crate::registers::DwarfRegister;
use binmap_binary::symbols::SymbolTable;
use binmap_core::crash::{CodeAt, Instruction};
use binmap_core::evidence::ToolInvocation;
use binmap_core::tool::ToolRunner;
use binmap_core::{Error, Result};
use std::path::Path;

/// How many are shown before the one it was at, and after it.
const BEFORE: usize = 6;
const AFTER: usize = 4;

/// The longest an x86 instruction can be.
const LONGEST: u64 = 15;

/// How many calls of the program's own are read. Recursion repeats one.
const CALLS: usize = 12;

/// Read the instructions around each call that was in the program itself.
pub fn read(runner: &ToolRunner, binary: &Path, analysis: &Analysis) -> Result<Vec<CodeAt>> {
    let symbols = SymbolTable::read(binary)?;
    let ours = |module: &str| Path::new(module).file_name() == binary.file_name();
    let mut read: Vec<(u64, CodeAt)> = Vec::new();

    let frames = analysis.stack.frames.iter().enumerate();
    for (frame, address) in frames
        .filter(|(_, frame)| frame.module.as_deref().is_some_and(ours))
        .filter_map(|(index, frame)| Some((index, frame.link_time_address?)))
        .take(CALLS)
    {
        if let Some((_, known)) = read.iter().find(|(at, _)| *at == address) {
            let again = CodeAt { frame, ..known.clone() };
            read.push((address, again));
            continue;
        }
        let Some(function) = symbols.symbols.iter().find(|symbol| {
            (symbol.address..symbol.address.saturating_add(symbol.size)).contains(&address)
        }) else {
            continue;
        };
        let end = (address + LONGEST * (AFTER as u64 + 1)).min(function.address + function.size);
        let output = runner.run(ToolInvocation::new(
            "objdump",
            [
                "--disassemble".to_string(),
                "--demangle".into(),
                "--no-show-raw-insn".into(),
                "--disassembler-options=intel".into(),
                format!("--start-address={:#x}", function.address),
                format!("--stop-address={end:#x}"),
                binary.display().to_string(),
            ],
        ))?;
        if !output.succeeded() {
            let said = output.stderr.lines().next().unwrap_or("it did not say why").to_string();
            return Err(Error::Other(format!("objdump failed: {said}")));
        }
        let lines = around(&parse(&output.stdout), address);
        if lines.is_empty() {
            continue;
        }
        let registers = match frame {
            0 => used(&lines, analysis),
            _ => Vec::new(),
        };
        read.push((address, CodeAt { frame, lines, registers }));
    }
    Ok(read.into_iter().map(|(_, code)| code).collect())
}

/// An address, a colon, a tab and an instruction, to a line.
fn parse(text: &str) -> Vec<(u64, String)> {
    text.lines()
        .filter_map(|line| {
            let (address, instruction) = line.split_once(":\t")?;
            let address = u64::from_str_radix(address.trim(), 16).ok()?;
            let words: Vec<&str> = instruction.split_whitespace().collect();
            Some((address, words.join(" ")))
        })
        .collect()
}

/// The ones near an address, which may be inside one of them.
fn around(all: &[(u64, String)], address: u64) -> Vec<Instruction> {
    let Some(here) = all.iter().rposition(|(at, _)| *at <= address) else { return Vec::new() };
    let first = here.saturating_sub(BEFORE);
    let last = all.len().min(here + AFTER + 1);
    (first..last)
        .map(|index| {
            let (address, text) = &all[index];
            Instruction { address: *address, text: text.clone(), here: index == here }
        })
        .collect()
}

/// What the registers it took an address from were holding. The one it stopped
/// at has not run, so they are as it found them.
fn used(lines: &[Instruction], analysis: &Analysis) -> Vec<(String, u64)> {
    let Some(here) = lines.iter().find(|line| line.here) else { return Vec::new() };
    let Some((_, operand)) = here.text.split_once('[') else { return Vec::new() };
    let operand = operand.split(']').next().unwrap_or_default();
    let words: Vec<&str> = operand.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let registers = &analysis.dump.crashing_thread().registers;
    (0..16)
        .map(DwarfRegister)
        .filter(|register| words.contains(&register.name()))
        .filter_map(|register| Some((register.name().to_string(), registers.get(register)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "\nholder:     file format elf64-x86-64\n\n\n\
        Disassembly of section .text:\n\n\
        0000000000015700 <holder::save>:\n   \
        15700:\tpush   rbp\n   \
        15701:\tmov    eax,DWORD PTR [rcx+r8*4]\n   \
        15705:\tcall   15000 <holder::other>\n   \
        1570a:\tret\n";

    #[test]
    fn a_listing_is_read_and_centred() {
        let all = parse(LISTING);
        assert_eq!(all.len(), 4);
        assert_eq!(all[1], (0x15701, "mov eax,DWORD PTR [rcx+r8*4]".to_string()));
        // A caller is looked up one byte into the call it was making.
        let lines = around(&all, 0x15709);
        let here = lines.iter().find(|line| line.here).unwrap();
        assert_eq!(here.text, "call 15000 <holder::other>");
        assert!(around(&all, 0x100).is_empty());
    }
}
