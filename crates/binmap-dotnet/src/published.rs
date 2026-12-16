//! What a published C# program is made of, as the areas a program is drawn in.
//!
//! A program that runs on .NET is not one file. What ships is a folder, so
//! that is what is measured: every byte of every file in it is in exactly one
//! area. Whose a file is comes from the `.deps.json` the SDK writes beside it.

use crate::assembly;
use crate::project::Project;
use binmap_core::attribution::{Attribution, Group, Owner, Region, Remark};
use binmap_core::error::{Error, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// How many things in an area are listed.
const LARGEST: usize = 40;
const DEBUG: &str = "debug files";
const STARTER: &str = "what starts it";
const YOURS: &str = "your code";

/// The parts of a `.deps.json` that say whose each file is.
#[derive(Debug, Deserialize)]
struct Dependencies {
    #[serde(rename = "runtimeTarget")]
    runtime: Runtime,
    targets: BTreeMap<String, BTreeMap<String, Assets>>,
    libraries: BTreeMap<String, Library>,
}

#[derive(Debug, Deserialize)]
struct Runtime {
    name: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Assets {
    runtime: BTreeMap<String, serde_json::Value>,
    native: BTreeMap<String, serde_json::Value>,
    resources: BTreeMap<String, serde_json::Value>,
    #[serde(rename = "runtimeTargets")]
    platforms: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct Library {
    #[serde(rename = "type")]
    kind: String,
}

/// Which area each file named in a `.deps.json` belongs to.
fn owners(text: &[u8]) -> Result<BTreeMap<String, (String, Owner)>> {
    let read: Dependencies = serde_json::from_slice(text)
        .map_err(|error| Error::Other(format!("its .deps.json cannot be read: {error}")))?;
    let mut owners = BTreeMap::new();
    for (library, assets) in read.targets.get(&read.runtime.name).into_iter().flatten() {
        let name = library.split('/').next().unwrap_or(library).to_string();
        let owner = match read.libraries.get(library).map(|library| library.kind.as_str()) {
            Some("project") => Owner::Yours,
            Some("runtimepack") => Owner::Std,
            _ => Owner::Dependency,
        };
        let mut own = |path: String| owners.insert(path, (name.clone(), owner));
        // A package keeps `lib/net8.0/fr/X.resources.dll` and ships
        // `fr/X.resources.dll`. What is for one platform ships where it was.
        for path in assets.runtime.keys().chain(assets.native.keys()) {
            own(last(path, 1));
        }
        for path in assets.resources.keys() {
            own(last(path, 2));
        }
        for path in assets.platforms.keys() {
            own(path.clone());
        }
    }
    Ok(owners)
}

/// The last so many parts of a path.
fn last(path: &str, parts: usize) -> String {
    let all: Vec<&str> = path.split('/').collect();
    all[all.len().saturating_sub(parts)..].join("/")
}

/// Where every byte of what a program ships as is.
pub fn attribute(project: &Project) -> Result<Attribution> {
    let Some(folder) = &project.published else {
        return Err(Error::Other(format!(
            "{} has not been published, so there is nothing to measure. Run dotnet publish in {}, \
             without -o, because only the folders it uses by itself are looked in",
            project.name,
            project.manifest.parent().unwrap_or(&project.manifest).display()
        )));
    };
    let program = &project.assembly;
    if !folder.join(format!("{program}.dll")).is_file() {
        return Err(Error::Other(format!(
            "{} was published as one file, with NativeAOT or as a single file. Binmap cannot read \
             what is in those yet",
            folder.display()
        )));
    }
    let list = folder.join(format!("{program}.deps.json"));
    let text = std::fs::read(&list).map_err(|source| Error::io(&list, source))?;
    let owners = owners(&text)?;

    let mut paths = Vec::new();
    collect(folder, &mut paths)?;
    let mut shipped = Shipped::default();
    for path in &paths {
        let inside = path.strip_prefix(folder).unwrap_or(path).to_string_lossy().into_owned();
        shipped.add(path, &inside, program, &owners)?;
    }
    Ok(shipped.into_attribution(paths.len() as u32))
}

fn collect(folder: &Path, paths: &mut Vec<PathBuf>) -> Result<()> {
    let entries = std::fs::read_dir(folder).map_err(|source| Error::io(folder, source))?;
    for entry in entries {
        let entry = entry.map_err(|source| Error::io(folder, source))?;
        let kind = entry.file_type().map_err(|source| Error::io(entry.path(), source))?;
        match kind.is_dir() {
            true => collect(&entry.path(), paths)?,
            false => paths.push(entry.path()),
        }
    }
    paths.sort();
    Ok(())
}

/// The files so far, by area.
#[derive(Default)]
struct Shipped {
    areas: BTreeMap<String, (Owner, BTreeMap<String, u64>)>,
    debug: (u64, u32),
    /// Translations, by language.
    languages: BTreeMap<String, u64>,
    /// What only one platform uses, by platform.
    platforms: BTreeMap<String, u64>,
}

impl Shipped {
    fn put(&mut self, area: &str, owner: Owner, item: String, bytes: u64) {
        if bytes > 0 {
            let area = self.areas.entry(area.into()).or_insert((owner, BTreeMap::new()));
            *area.1.entry(item).or_default() += bytes;
        }
    }

    fn add(
        &mut self,
        path: &Path,
        inside: &str,
        program: &str,
        owners: &BTreeMap<String, (String, Owner)>,
    ) -> Result<()> {
        let data = std::fs::read(path).map_err(|source| Error::io(path, source))?;
        let bytes = data.len() as u64;
        let parts: Vec<&str> = inside.split('/').collect();
        if let ["runtimes", platform, ..] = parts[..] {
            *self.platforms.entry(platform.into()).or_default() += bytes;
        }

        if let Some((area, owner)) = owners.get(inside) {
            if let [language, file] = parts[..]
                && file.ends_with(".resources.dll")
            {
                *self.languages.entry(language.into()).or_default() += bytes;
                self.put(area, *owner, format!("{language} translation"), bytes);
                return Ok(());
            }
            let found = assembly::read(&data)
                .map_err(|reason| Error::Other(format!("{inside} cannot be read: {reason}")))?;
            let Some(found) = found else {
                self.put(area, *owner, inside.into(), bytes);
                return Ok(());
            };
            for (name, bytes) in found.types {
                self.put(area, *owner, name, bytes);
            }
            let rest = match found.precompiled {
                true => "machine code compiled ahead of time, and headers",
                false => "headers and padding",
            };
            for (name, bytes) in [
                ("names and tables", found.metadata),
                ("embedded files", found.resources),
                ("constant data", found.constants),
                (rest, found.rest),
            ] {
                self.put(area, *owner, name.into(), bytes);
            }
        } else if inside.ends_with(".pdb") {
            self.debug.0 += bytes;
            self.debug.1 += 1;
            self.put(DEBUG, Owner::Compiler, inside.into(), bytes);
        } else if inside
            .strip_prefix(program)
            .is_some_and(|rest| ["", ".exe", ".deps.json", ".runtimeconfig.json"].contains(&rest))
        {
            self.put(STARTER, Owner::Compiler, inside.into(), bytes);
        } else {
            // Nothing the SDK made, so somebody put it there.
            self.put(parts[0], Owner::Yours, inside.into(), bytes);
        }
        Ok(())
    }

    fn into_attribution(self, files: u32) -> Attribution {
        let remarks = self.remarks();
        let mut regions = Vec::new();
        let mut crates = Vec::new();
        let mut yours = Group { key: YOURS.into(), bytes: 0, symbols: 0, examples: Vec::new() };
        for (name, (owner, items)) in self.areas {
            let mut items: Vec<_> = items.into_iter().collect();
            items.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
            let bytes = items.iter().map(|(_, bytes)| bytes).sum();
            let symbols = items.len() as u32;
            let examples: Vec<String> =
                items.iter().take(3).map(|(item, _)| item.clone()).collect();
            match owner {
                Owner::Yours => {
                    yours.bytes += bytes;
                    yours.symbols += symbols;
                    yours.examples.extend(examples);
                    yours.examples.truncate(3);
                }
                _ => crates.push(Group { key: name.clone(), bytes, symbols, examples }),
            }
            items.truncate(LARGEST);
            regions.push(Region { name, owner, bytes, largest: items, brought_in_by: Vec::new() });
        }
        crates.push(yours);
        crates.sort_by_key(|group| std::cmp::Reverse(group.bytes));
        regions.sort_by_key(|region| std::cmp::Reverse(region.bytes));
        Attribution {
            attributed_bytes: regions.iter().map(|region| region.bytes).sum(),
            crates,
            drivers: Vec::new(),
            regions,
            monomorphizations: Vec::new(),
            remarks,
            delivered: None,
            files: Some(files),
            inferred_fraction: 0.0,
            generic_arguments_available: true,
        }
    }

    /// What ships and may not be needed, the heaviest first.
    fn remarks(&self) -> Vec<Remark> {
        let mut remarks = Vec::new();
        let (debug, count) = self.debug;
        if debug > 0 {
            remarks.push(Remark {
                id: "debug-files".into(),
                title: "Debug files ship with it".into(),
                detail: format!(
                    "The program runs without its {count} .pdb {}. Publishing with \
                     -p:DebugType=none leaves out those of your own projects.",
                    if count == 1 { "file" } else { "files" }
                ),
                cost: "Errors no longer say which file and line they came from.".into(),
                saves_at_most: debug,
                rule: "debug-files-are-published".into(),
                area: Some(DEBUG.into()),
            });
        }
        if !self.languages.is_empty() {
            let named: Vec<&str> = self.languages.keys().map(String::as_str).collect();
            remarks.push(Remark {
                id: "translations".into(),
                title: match named[..] {
                    [one] => format!("A translation into {one} ships with it"),
                    _ => format!("Translations into {} languages ship with it", named.len()),
                },
                detail: format!(
                    "They are {}. Publishing with -p:SatelliteResourceLanguages=en leaves out the \
                     ones that come with packages.",
                    named.join(", ")
                ),
                cost: "Messages from those packages are only in their own language.".into(),
                saves_at_most: self.languages.values().sum(),
                rule: "translations-are-published".into(),
                area: None,
            });
        }
        if self.platforms.len() > 1 {
            let named: BTreeSet<&str> = self.platforms.keys().map(String::as_str).collect();
            let smallest = self.platforms.values().min().copied().unwrap_or(0);
            remarks.push(Remark {
                id: "platforms".into(),
                title: format!("It carries files for {} platforms", named.len()),
                detail: format!(
                    "They are {}, and one machine uses some of them. Publishing for one, such as \
                     with -r linux-x64 --no-self-contained, leaves out the others.",
                    named.into_iter().collect::<Vec<_>>().join(", ")
                ),
                cost: "It runs on that platform only, so each one needs a publish of its own."
                    .into(),
                saves_at_most: self.platforms.values().sum::<u64>() - smallest,
                rule: "several-platforms-are-published".into(),
                area: None,
            });
        }
        remarks.sort_by_key(|remark| std::cmp::Reverse(remark.saves_at_most));
        remarks
    }
}
