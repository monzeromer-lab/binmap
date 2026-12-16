//! What a program compiled with NativeAOT is made of.
//!
//! The compiler says which method each piece of machine code came from, in a
//! file it writes when asked (`IlcGenerateMstatFile`). That file is itself an
//! assembly: its methods are lists of what was compiled and how long each is.
//!
//! Only the code is taken from it. It also lists the data of every type, but
//! that is packed before it is written, so those numbers are what it takes in
//! memory and not in the file. For the rest the sections of the file itself
//! are used, so that every byte of it is in one place.

use crate::assembly::Image;
use binmap_core::attribution::Owner;
use object::{Object, ObjectSection};
use std::collections::BTreeMap;

/// What ships with the .NET runtime is in packages of these names.
const RUNTIME: [&str; 3] = ["microsoft.netcore.app.", "microsoft.aspnetcore.app.", "runtime."];
/// The section that only holds what was compiled from C#.
const COMPILED: &str = "__managedcode";

/// Code by the assembly and then the type it came from.
pub type Code = BTreeMap<String, BTreeMap<String, u64>>;

/// Read the compiler's list.
pub fn code(list: &[u8]) -> Option<Code> {
    let image = Image::read(list)?;
    let tables = image.tables()?;
    let mut code = Code::new();
    for (method, size) in records(image.instructions(&tables, "Methods")?)? {
        // What the compiler made by itself has no type in any assembly.
        let (assembly, name) = tables
            .method_home(method)
            .unwrap_or_else(|| ("made by the compiler".into(), "helpers".into()));
        *code.entry(assembly).or_default().entry(name).or_default() += size;
    }
    Some(code)
}

/// Each thing a list names, with the first number after it. Later versions of
/// the list have more numbers.
fn records(mut instructions: &[u8]) -> Option<Vec<(u32, u64)>> {
    let mut found = Vec::new();
    let mut waiting = None;
    while let [code, rest @ ..] = instructions {
        let number = match code {
            0xd0 => {
                waiting = Some(u32::from_le_bytes(rest.get(..4)?.try_into().ok()?));
                instructions = &rest[4..];
                continue;
            }
            0x16..=0x1e => (0, (code - 0x16) as u64),
            0x1f => (1, u64::try_from(*rest.first()? as i8).ok()?),
            0x20 => {
                let number = i32::from_le_bytes(rest.get(..4)?.try_into().ok()?);
                (4, u64::try_from(number).ok()?)
            }
            0x2a => break,
            _ => return None,
        };
        if let Some(token) = waiting.take() {
            found.push((token, number.1));
        }
        instructions = &rest[number.0..];
    }
    Some(found)
}

/// Whose each assembly is, by where the compiler was given it from: its
/// `.rsp` file names each one with its path.
pub fn owners(inputs: &str) -> BTreeMap<String, Owner> {
    let paths = inputs.lines().filter_map(|line| line.strip_prefix("-r:"));
    // The first line is the program itself.
    let program = inputs.lines().next().into_iter();
    program
        .chain(paths)
        .filter_map(|path| {
            let path = path.trim().trim_matches('"').replace('\\', "/");
            let file = path.rsplit('/').next()?;
            let name = file.strip_suffix(".dll").unwrap_or(file).to_string();
            Some((name, owner(&path)))
        })
        .collect()
}

/// A package is kept in a folder of its name, its version and then one of a
/// few folders.
fn owner(path: &str) -> Owner {
    let parts: Vec<&str> = path.split('/').collect();
    let package = parts.windows(3).rev().find(|parts| {
        parts[1].starts_with(|first: char| first.is_ascii_digit())
            && parts[1].contains('.')
            && ["lib", "runtimes", "sdk", "framework"].contains(&parts[2])
    });
    match package {
        Some(parts) if RUNTIME.iter().any(|name| parts[0].starts_with(name)) => Owner::Std,
        Some(_) => Owner::Dependency,
        None => Owner::Yours,
    }
}

/// One part of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub area: String,
    pub owner: Owner,
    pub item: String,
    pub bytes: u64,
}

/// The whole file, divided up.
pub fn divide(program: &[u8], list: &[u8], inputs: &str) -> Result<Vec<Part>, String> {
    let file = object::File::parse(program).map_err(|error| error.to_string())?;
    let code = code(list).ok_or("the compiler's list of sizes cannot be read")?;
    let owners = owners(inputs);

    let on_disk = |section: &object::Section| section.file_range().map_or(0, |(_, size)| size);
    let compiled = file.section_by_name(COMPILED);
    let room = compiled.map(|section| on_disk(&section)).ok_or("it has no native C# code")?;
    let known: u64 = code.values().flat_map(|types| types.values()).sum();
    // Between two functions there is a little padding, and nothing else.
    if known > room || known * 10 < room * 8 {
        return Err(format!(
            "the compiler's list has {known} bytes of code and the program {room}, so they are \
             from two different builds"
        ));
    }

    let part = |area: &str, owner: Owner, item: &str, bytes: u64| Part {
        area: area.into(),
        owner,
        item: item.into(),
        bytes,
    };
    let mut parts = Vec::new();
    for (assembly, types) in &code {
        let owner = owners.get(assembly).copied().unwrap_or(Owner::Compiler);
        for (name, bytes) in types {
            parts.push(part(assembly, owner, name, *bytes));
        }
    }
    const DATA: &str = "names, types and constants";
    const REST: &str = "the rest of the file";
    let mut rest = program.len() as u64 - room;
    parts.push(part(REST, Owner::Compiler, "space between functions", room - known));
    for section in file.sections() {
        let bytes = on_disk(&section);
        let (area, owner, item) = match section.name().unwrap_or_default() {
            COMPILED => continue,
            ".text" => ("the runtime itself", Owner::Std, "written in C and C++"),
            ".rodata" => (DATA, Owner::Compiler, "what the code reads"),
            ".dotnet_eh_table" => (DATA, Owner::Compiler, "what catching an error needs"),
            ".eh_frame" | ".eh_frame_hdr" => {
                (DATA, Owner::Compiler, "how to get back out of each function")
            }
            ".data" | ".data.rel.ro" => (DATA, Owner::Compiler, "what the code changes"),
            _ => continue,
        };
        rest = rest.checked_sub(bytes).ok_or("its sections overlap")?;
        parts.push(part(area, owner, item, bytes));
    }
    parts.push(part(REST, Owner::Compiler, "headers and tables for loading it", rest));
    parts.retain(|part| part.bytes > 0);
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whose_it_is_follows_from_where_it_was_kept() {
        assert_eq!(owner("/home/a/shop/obj/Release/net10.0/linux-x64/Shop.dll"), Owner::Yours);
        assert_eq!(
            owner("/home/a/.nuget/packages/phrases/1.0.0/lib/net10.0/P.dll"),
            Owner::Dependency
        );
        let runtime =
            "microsoft.netcore.app.runtime.nativeaot.linux-x64/10.0.16/runtimes/linux-x64";
        assert_eq!(owner(&format!("/p/{runtime}/lib/net10.0/System.Linq.dll")), Owner::Std);
    }

    #[test]
    fn a_list_with_more_numbers_than_one_is_still_read() {
        // ldtoken, 1000, 7, then ldtoken, 3, then return.
        let list = [0xd0, 1, 0, 0, 10, 0x20, 0xe8, 3, 0, 0, 0x1d, 0xd0, 2, 0, 0, 10, 0x19, 0x2a];
        assert_eq!(records(&list), Some(vec![(0x0a00_0001, 1000), (0x0a00_0002, 3)]));
        assert_eq!(records(&[0xd0, 1]), None);
    }
}
