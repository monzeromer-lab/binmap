//! What .NET said about `corpus/dotnet/busy` while it ran, read back.
//!
//! Recorded from a real run. Only the folders in it were given other names of
//! the same length.

use binmap_dotnet::{pdb, trace};
use std::io::Read;
use std::path::Path;

fn recorded(name: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/dotnet/busy/recorded");
    std::fs::read(folder.join(name)).unwrap()
}

fn trace() -> Vec<u8> {
    let mut data = Vec::new();
    let packed = recorded("Busy.nettrace.gz");
    flate2::read::GzDecoder::new(packed.as_slice()).read_to_end(&mut data).unwrap();
    data
}

#[test]
fn every_method_of_the_program_has_its_name_and_its_lines() {
    let data = trace();
    let trace = trace::read(&[&data]).unwrap();
    let lines = pdb::read(&recorded("Busy.pdb")).unwrap();
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/dotnet/busy/App/Program.cs");
    let source = std::fs::read_to_string(source).unwrap();
    let source: Vec<&str> = source.lines().collect();

    for (name, has) in [
        ("Busy.Work.Step", "sum * 31 + by"),
        ("Busy.Work.Deep", "Step(Deep(depth - 1), depth)"),
        ("Busy.Work.Fail", "throw new InvalidOperationException"),
        ("Busy.Work.Bit", "sum = sum * 31 + i"),
    ] {
        let versions: Vec<_> = trace.methods.iter().filter(|one| one.name() == name).collect();
        assert!(!versions.is_empty(), "{name} is not there");
        for method in versions {
            assert!(trace.file(method).unwrap().ends_with("/publish/Busy.dll"));
            assert_eq!(trace.at(method.start).unwrap().start, method.start);
            let last = method.start + u64::from(method.size) - 1;
            assert_eq!(trace.at(last).unwrap().start, method.start);
            let found = (0..method.size).any(|offset| {
                let place = method.origin(offset).and_then(|origin| lines.at(method.token, origin));
                place.is_some_and(|(file, line)| {
                    assert_eq!(file, "/busy/Program.cs");
                    source[line as usize - 1].contains(has)
                })
            });
            assert!(found, "{name} has no address on its own line");
        }
    }
    // Later, on another thread, under the name it was written with.
    assert!(trace.methods.iter().any(|one| one.name() == "Busy.Work.Later"));
    assert!(trace.methods.iter().any(|one| one.name() == "System.String.SplitInternal"));
    // No two of them share an address.
    for pair in trace.methods.windows(2) {
        assert!(pair[0].start + u64::from(pair[0].size) <= pair[1].start, "{pair:?}");
    }
}

#[test]
fn one_that_stops_anywhere_is_read_up_to_there_or_refused() {
    let data = trace();
    let all = trace::read(&[&data]).unwrap().methods.len();
    let mut before = 0;
    for part in 0..=40 {
        let until = data.len() * part / 40;
        let found = trace::read(&[&data[..until]]).map_or(0, |trace| trace.methods.len());
        assert!(found >= before && found <= all, "{found} at {until}");
        before = found;
    }
    assert_eq!(before, all);
    assert!(trace::read(&[]).is_err());
    assert!(trace::read(&[b"not a trace"]).is_err());
}
