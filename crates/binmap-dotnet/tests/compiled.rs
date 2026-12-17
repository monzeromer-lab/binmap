//! Lines of code that was compiled when its assembly was made, out of
//! `corpus/dotnet/fall` as SDK 10.0.405 made it.

use binmap_dotnet::assembly::Names;
use binmap_dotnet::compiled::Compiled;
use binmap_dotnet::pdb;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn file(name: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/dotnet/fall/compiled");
    std::fs::read(folder.join(name)).unwrap()
}

#[test]
fn every_place_in_a_method_is_on_a_line_of_it() {
    let (program, notes) = (file("Fall.dll"), file("Fall.pdb"));
    let (names, lines) = (Names::read(&program).unwrap(), pdb::read(&notes).unwrap());
    let compiled = Compiled::read(&program).unwrap();
    let starts: BTreeMap<u32, u32> = (0x0600_0001..0x0600_0100)
        .filter_map(|token| Some((compiled.method(token)?, token)))
        .collect();
    let mut seen: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for (start, token) in &starts {
        let end = starts.range(start + 1..).next().map_or(start + 64, |(next, _)| *next);
        for at in *start..end {
            let line = compiled.origin(*start, at).and_then(|origin| lines.at(*token, origin));
            if let Some((file, line)) = line {
                assert!(file.ends_with("Program.cs"), "{file}");
                seen.entry(names.of(*token).unwrap()).or_default().insert(line);
            }
        }
    }
    let lines = |name: &str| seen[name].iter().copied().collect::<Vec<_>>();
    assert_eq!(lines("Fall.Desk.Letters"), [34]);
    assert_eq!(lines("Fall.Desk.Total"), [29, 30, 31]);
    assert_eq!(lines("Fall.Desk.Open"), [38, 39, 40]);
    assert_eq!(lines("Fall.Desk.Read"), [44, 45, 46]);
    assert_eq!(lines("Fall.Desk.Deep"), [56]);
    // Not where a method begins.
    let (first, _) = starts.first_key_value().unwrap();
    assert_eq!(compiled.origin(first + 1, first + 2), None);
}

#[test]
fn one_with_nothing_compiled_in_it_says_so() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/dotnet/published");
    assert!(Compiled::read(&std::fs::read(folder.join("Shop.dll")).unwrap()).is_none());
    assert!(Compiled::read(b"MZ").is_none());
}

#[test]
fn a_damaged_one_is_not_believed_or_is_read_to_the_end() {
    let whole = file("Fall.dll");
    let read = |data: &[u8]| {
        let Some(compiled) = Compiled::read(data) else { return };
        for token in 0x0600_0000..0x0600_0040 {
            if let Some(start) = compiled.method(token) {
                let _ = compiled.origin(start, start + 9);
            }
        }
    };
    for end in (0..whole.len()).step_by(97) {
        read(&whole[..end]);
    }
    for at in 0..whole.len() {
        let mut other = whole.clone();
        other[at] = !other[at];
        read(&other);
    }
}
