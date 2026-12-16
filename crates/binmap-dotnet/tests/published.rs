//! A C# program as the SDK published it, in `corpus/dotnet/published`, and
//! what .NET's own reader says of it, in `corpus/dotnet/reference`.

use binmap_core::attribution::{Attribution, Owner};
use binmap_dotnet::assembly;
use binmap_dotnet::project::discover;
use binmap_dotnet::published::attribute;
use proptest::prelude::*;
use std::path::{Path, PathBuf};

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/dotnet")
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        match entry.path().is_dir() {
            true => copy(&entry.path(), &to),
            false => drop(std::fs::copy(entry.path(), to).unwrap()),
        }
    }
}

/// The corpus project in a folder of its own, published where the SDK does.
fn shop() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    copy(&corpus().join("shop"), root.path());
    let folder = root.path().join("App/bin/Release/net10.0/publish");
    let _ = std::fs::remove_dir_all(root.path().join("App/bin"));
    copy(&corpus().join("published"), &folder);
    (root, folder)
}

fn measured(root: &Path) -> Result<Attribution, String> {
    attribute(&discover(root)[0]).map_err(|error| error.to_string())
}

#[test]
fn each_type_is_the_size_dotnet_says() {
    let reference = std::fs::read_to_string(corpus().join("reference/published.tsv")).unwrap();
    let mut ours = String::new();
    for file in ["Shop.dll", "Prices.dll", "Phrases.dll", "fr/Phrases.resources.dll"] {
        let data = std::fs::read(corpus().join("published").join(file)).unwrap();
        let mut found = assembly::read(&data).unwrap().expect("an assembly");
        ours.push_str(&format!(
            "F\t{file}\t{}\t{}\t{}\t{}\t{}\n",
            found.bytes(),
            found.metadata,
            found.resources,
            found.constants,
            found.name
        ));
        found.types.sort();
        for (name, bytes) in found.types {
            ours.push_str(&format!("T\t{name}\t{bytes}\n"));
        }
    }
    assert_eq!(ours, reference);
}

#[test]
fn only_what_makes_a_program_is_offered() {
    let (root, folder) = shop();
    let found = discover(root.path());
    assert_eq!(found.len(), 1, "the libraries ship inside it");
    assert_eq!((found[0].name.as_str(), found[0].assembly.as_str()), ("App", "Shop"));
    assert_eq!(found[0].published.as_deref(), Some(folder.as_path()));
}

#[test]
fn every_byte_of_the_folder_is_in_one_area() {
    let (root, folder) = shop();
    let found = measured(root.path()).unwrap();
    let mut total = 0;
    let mut folders = vec![folder];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            match entry.path().is_dir() {
                true => folders.push(entry.path()),
                false => total += entry.metadata().unwrap().len(),
            }
        }
    }
    assert_eq!(found.attributed_bytes, total);
    assert_eq!(found.files, Some(13));
    let owner = |name: &str| found.regions.iter().find(|r| r.name == name).map(|r| r.owner);
    assert_eq!(owner("Shop"), Some(Owner::Yours));
    assert_eq!(owner("Prices"), Some(Owner::Yours), "a project of the same solution");
    assert_eq!(owner("Phrases"), Some(Owner::Dependency));
    assert_eq!(owner("stock.json"), Some(Owner::Yours));
    assert_eq!(owner("debug files"), Some(Owner::Compiler));
}

#[test]
fn what_ships_and_may_not_be_needed_is_said_with_its_cost() {
    let (root, folder) = shop();
    let rules = |found: &Attribution| -> Vec<(String, u64)> {
        assert!(found.remarks.iter().all(|remark| !remark.cost.is_empty()));
        found.remarks.iter().map(|r| (r.id.clone(), r.saves_at_most)).collect()
    };
    // Two .pdb files, two languages, and the larger of two platforms' files.
    let all = [("debug-files", 22_200), ("translations", 7168), ("platforms", 5000)];
    let found = measured(root.path()).unwrap();
    assert_eq!(rules(&found), all.map(|(id, bytes)| (id.to_string(), bytes)));

    for extra in ["Shop.pdb", "Prices.pdb"] {
        std::fs::remove_file(folder.join(extra)).unwrap();
    }
    for extra in ["de", "fr", "runtimes/win-x64"] {
        std::fs::remove_dir_all(folder.join(extra)).unwrap();
    }
    assert_eq!(rules(&measured(root.path()).unwrap()), []);
}

#[test]
fn what_cannot_be_read_is_refused() {
    let (root, folder) = shop();
    let program = folder.join("Shop.dll");
    let whole = std::fs::read(&program).unwrap();
    std::fs::write(&program, &whole[..whole.len() / 2]).unwrap();
    assert!(measured(root.path()).unwrap_err().contains("Shop.dll cannot be read"));

    std::fs::remove_file(&program).unwrap();
    assert!(measured(root.path()).unwrap_err().contains("published as one file"));

    std::fs::write(&program, &whole).unwrap();
    std::fs::remove_file(folder.join("Shop.deps.json")).unwrap();
    assert!(measured(root.path()).unwrap_err().contains("Shop.deps.json"));

    std::fs::remove_dir_all(&folder).unwrap();
    assert!(measured(root.path()).unwrap_err().contains("has not been published"));
}

proptest! {
    /// A damaged file is refused or adds up. It never stops the program.
    #[test]
    fn damage_does_not_stop_the_reader(
        changes in prop::collection::vec((0usize..4608, any::<u8>()), 1..8),
        length in 0usize..=4608,
    ) {
        let mut data = std::fs::read(corpus().join("published/Prices.dll")).unwrap();
        for (at, byte) in changes {
            data[at] = byte;
        }
        data.truncate(length);
        if let Ok(Some(found)) = assembly::read(&data) {
            prop_assert_eq!(found.bytes(), length as u64);
        }
    }
}
