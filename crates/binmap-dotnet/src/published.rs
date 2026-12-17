//! What a published C# program is made of, as the areas a program is drawn in.
//!
//! A program that runs on .NET is not one file. What ships is a folder, so
//! that is what is measured: every byte of every file in it is in exactly one
//! area. Whose a file is comes from the `.deps.json` the SDK writes beside it.
//!
//! Published as a single file, the same files are inside the program. Compiled
//! to a native one there are none, and what the compiler wrote down while it
//! was built says what it is made of.

use crate::project::Project;
use crate::{assembly, bundle, native};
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

/// Which area each file belongs to, and whose it is.
type Owners = BTreeMap<String, (String, Owner)>;

/// The same from what a restore wrote down, which is all that a native program
/// leaves. It has a list for each platform too.
#[derive(Debug, Deserialize)]
struct Restored {
    targets: BTreeMap<String, BTreeMap<String, Assets>>,
    libraries: BTreeMap<String, Library>,
}

/// Which area each file named in a `.deps.json` belongs to.
fn owners(text: &[u8]) -> Result<Owners> {
    let read: Dependencies = serde_json::from_slice(text)
        .map_err(|error| Error::Other(format!("its .deps.json cannot be read: {error}")))?;
    Ok(owners_in(read.targets.get(&read.runtime.name).into_iter().flatten(), &read.libraries))
}

fn owners_in<'a>(
    assets: impl Iterator<Item = (&'a String, &'a Assets)>,
    libraries: &BTreeMap<String, Library>,
) -> Owners {
    let mut owners = BTreeMap::new();
    for (library, assets) in assets {
        let name = library.split('/').next().unwrap_or(library);
        let name = name.strip_prefix("runtimepack.").unwrap_or(name).to_string();
        let owner = match libraries.get(library).map(|library| library.kind.as_str()) {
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
    owners
}

/// The last so many parts of a path.
fn last(path: &str, parts: usize) -> String {
    let all: Vec<&str> = path.split('/').collect();
    all[all.len().saturating_sub(parts)..].join("/")
}

/// How to start a published program, and which of its files are the user's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runs {
    pub program: PathBuf,
    /// What has to come before the program's own arguments.
    pub arguments: Vec<String>,
    /// The assemblies made from the user's projects, by file name.
    pub yours: BTreeSet<String>,
}

/// The program, where it was published as a native one.
pub fn native(project: &Project) -> Option<PathBuf> {
    let program = project.published.as_ref()?.join(&project.assembly);
    native::managed(&std::fs::read(&program).ok()?).map(|_| program)
}

/// How a published program is started, where .NET is what runs it.
pub fn runs(project: &Project) -> Result<Runs> {
    let folder = project.published.as_ref().ok_or_else(|| {
        Error::Other(format!(
            "{} has not been published, so there is nothing to run. Run dotnet publish -c Release \
             in {}, without -o, because only the folders it uses by itself are looked in",
            project.name,
            project.manifest.parent().unwrap_or(&project.manifest).display()
        ))
    })?;
    let name = &project.assembly;
    let (program, assembly) = (folder.join(name), folder.join(format!("{name}.dll")));
    let owners = if assembly.is_file() {
        owners(&read(&folder.join(format!("{name}.deps.json")))?)?
    } else {
        let data = read(&program)?;
        let inside = bundle::read(&data).ok_or_else(|| {
            Error::Other(format!(
                "{} was published as a native program, and Binmap follows C# only where .NET \
                 runs it. Publish it without PublishAot, and then look again",
                project.name
            ))
        })?;
        Shipped::default().add_bundle(&data, &inside, name)?
    };
    let yours = owners.into_iter().filter(|(_, (_, owner))| *owner == Owner::Yours);
    let runs = Runs {
        program,
        arguments: Vec::new(),
        yours: yours.map(|(file, _)| file).chain([format!("{name}.dll")]).collect(),
    };
    Ok(match runs.program.is_file() {
        true => runs,
        // Its project asks for no program of its own.
        false => Runs {
            program: "dotnet".into(),
            arguments: vec![assembly.display().to_string()],
            ..runs
        },
    })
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
    let mut shipped = Shipped::default();
    let mut one_file = None;
    let owners = if folder.join(format!("{program}.dll")).is_file() {
        owners(&read(&folder.join(format!("{program}.deps.json")))?)?
    } else {
        let path = [folder.join(program), folder.join(format!("{program}.exe"))]
            .into_iter()
            .find(|path| path.is_file())
            .ok_or_else(|| Error::Other(format!("{} has no program in it", folder.display())))?;
        let data = read(&path)?;
        one_file = Some(path);
        match bundle::read(&data) {
            Some(inside) => shipped.add_bundle(&data, &inside, program)?,
            None if bundle::is_a_host(&data) => {
                return Err(Error::Other(format!(
                    "{program} starts {program}.dll, and that is not in {}",
                    folder.display()
                )));
            }
            None => shipped.add_native(&data, folder, program)?,
        }
    };

    let mut paths = Vec::new();
    collect(folder, &mut paths)?;
    for path in paths.iter().filter(|path| one_file.as_ref() != Some(*path)) {
        let inside = path.strip_prefix(folder).unwrap_or(path).to_string_lossy().into_owned();
        shipped.add(&read(path)?, &inside, program, &owners)?;
    }
    Ok(shipped.into_attribution(paths.len() as u32))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|source| Error::io(path, source))
}

/// Where the native compiler kept its notes for what was published here. The
/// SDK gives both folders the same name under `obj` and `bin`, or under `obj`
/// and `publish` where it puts everything in one place.
fn notes(folder: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = folder.components().map(|part| part.as_os_str()).collect();
    let beside = folder.file_name()? == "publish";
    let wanted = if beside { "bin" } else { "publish" };
    let at = parts[..parts.len() - 1].iter().rposition(|part| *part == wanted)?;
    let last = parts.len() - usize::from(beside);
    let mut notes: PathBuf = parts[..at].iter().collect();
    notes.push("obj");
    notes.extend(&parts[at + 1..last]);
    notes.push("native");
    Some(notes)
}

/// What was restored for a native program, from the closest folder above its
/// notes that has it.
fn restored(notes: &Path) -> Owners {
    let found = notes.ancestors().take(5).find_map(|folder| {
        let text = std::fs::read(folder.join("project.assets.json")).ok()?;
        serde_json::from_slice::<Restored>(&text).ok()
    });
    let Some(found) = found else { return Owners::new() };
    owners_in(found.targets.values().flatten(), &found.libraries)
}

/// Every file in a folder and the folders in it.
pub fn collect(folder: &Path, paths: &mut Vec<PathBuf>) -> Result<()> {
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

    /// The files in a program, and what carries them.
    fn add_bundle(
        &mut self,
        data: &[u8],
        files: &[bundle::Inside],
        program: &str,
    ) -> Result<Owners> {
        let list = format!("{program}.deps.json");
        let list = files.iter().find(|file| file.path == list && !file.compressed);
        let owners = match list {
            Some(list) => owners(&data[list.place.clone()])?,
            None => return Err(Error::Other("the single file has no .deps.json in it".into())),
        };
        let mut carried = 0;
        for file in files {
            carried += file.place.len();
            let inside = &data[file.place.clone()];
            match owners.get(&file.path).filter(|_| file.compressed) {
                Some((area, owner)) => {
                    let name = format!("{}, compressed", file.path);
                    self.put(area, *owner, name, inside.len() as u64);
                }
                None => self.add(inside, &file.path, program, &owners)?,
            }
        }
        let host = "the program around the files in it".to_string();
        self.put(STARTER, Owner::Compiler, host, (data.len() - carried) as u64);
        Ok(owners)
    }

    /// A native program, by what its compiler wrote down.
    fn add_native(&mut self, data: &[u8], folder: &Path, program: &str) -> Result<Owners> {
        let again = |why: &str| {
            Error::Other(format!(
                "{program} was published as a native program, and {why}. Run dotnet publish \
                 again, with -p:IlcGenerateMstatFile=true, which makes the compiler write down \
                 what it is made of"
            ))
        };
        let notes = notes(folder).ok_or_else(|| again("not where the SDK puts it"))?;
        let inputs = std::fs::read_to_string(notes.join(format!("{program}.ilc.rsp")))
            .map_err(|_| again("its obj folder is gone"))?;
        // A list from an earlier build may still be there.
        if !inputs.lines().any(|line| line.starts_with("--mstat:")) {
            return Err(again("the compiler was not asked what it is made of"));
        }
        let sizes = std::fs::read(notes.join(format!("{program}.mstat")))
            .map_err(|_| again("the compiler's list of sizes is gone"))?;
        for part in native::divide(data, &sizes, &inputs).map_err(|why| again(&why))? {
            self.put(&part.area, part.owner, part.item, part.bytes);
        }
        Ok(restored(&notes))
    }

    fn add(&mut self, data: &[u8], inside: &str, program: &str, owners: &Owners) -> Result<()> {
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
            let found = assembly::read(data)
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
        } else if inside.ends_with(".pdb") || inside == format!("{program}.dbg") {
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
                    "The program runs without {}. Publishing with -p:DebugType=none leaves out \
                     those of your own projects.",
                    match count {
                        1 => "its debug file".to_string(),
                        _ => format!("its {count} debug files"),
                    }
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
