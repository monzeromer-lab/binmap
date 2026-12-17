//! Finding the C# programs in a folder, and where each was published.
//!
//! Nothing is built. What ships is what `dotnet publish` left, and only the
//! project knows what it is published with.

use binmap_core::capability::{Capabilities, Capability};
use binmap_core::traits::{Target, TargetFamily};
use quick_xml::events::Event;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many folders down a project is looked for.
const DEEP: usize = 4;

/// A C# project that makes a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    /// What its files are called, which is usually its name.
    pub assembly: String,
    pub manifest: PathBuf,
    /// The folder it was published into last, if it was.
    pub published: Option<PathBuf>,
}

impl Project {
    pub fn target(&self) -> Target {
        let can = [
            Capability::SizeAttribution,
            Capability::DeploymentSize,
            Capability::ConfigurationSweep,
            Capability::PerformanceAttribution,
            Capability::CrashAnalysis,
        ];
        let capabilities: Capabilities = can.into_iter().collect();
        Target {
            id: format!("cs::{}", self.name),
            name: self.name.clone(),
            family: TargetFamily::CSharp,
            package: self.manifest.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            kind: "C# program".into(),
            manifest: self.manifest.clone(),
            capabilities,
        }
    }
}

/// Whether a folder is opened as a C# project: it has a solution or a project
/// in it, and not somewhere below.
pub fn is_one(root: &Path) -> bool {
    files(root).iter().any(|path| ends(path, &["sln", "slnx", "csproj"]))
}

/// The programs under a folder, by name. Libraries ship inside a program, and
/// tests do not ship.
pub fn discover(root: &Path) -> Vec<Project> {
    if !is_one(root) {
        return Vec::new();
    }
    let mut manifests = Vec::new();
    walk(root, DEEP, &mut |folder| {
        manifests.extend(files(folder).into_iter().filter(|path| ends(path, &["csproj"])));
    });
    let mut found: Vec<Project> = manifests
        .into_iter()
        .filter_map(|manifest| {
            let name = manifest.file_stem()?.to_str()?.to_string();
            let said = Said::read(&std::fs::read(&manifest).ok()?);
            let assembly = said.assembly.unwrap_or_else(|| name.clone());
            let published = published(root, manifest.parent()?, &name, &assembly);
            // Its settings may be in a file that several projects share.
            let runs = said.runs || published.is_some();
            (runs && !said.tests).then_some(Project { name, assembly, manifest, published })
        })
        .collect();
    found.sort_by(|a, b| (&a.name, &a.manifest).cmp(&(&b.name, &b.manifest)));
    // Two of one name would be one target.
    found.dedup_by(|a, b| a.name == b.name);
    found
}

/// What a project file says that matters here.
#[derive(Debug, Default, PartialEq, Eq)]
struct Said {
    runs: bool,
    tests: bool,
    assembly: Option<String>,
}

impl Said {
    fn read(text: &[u8]) -> Self {
        let mut said = Self::default();
        let mut reader = quick_xml::Reader::from_reader(text);
        let (mut buffer, mut inside) = (Vec::new(), Vec::new());
        // What cannot be read past is left out. The rest still counts.
        while let Ok(event) = reader.read_event_into(&mut buffer) {
            match event {
                Event::Eof => break,
                Event::Start(element) | Event::Empty(element) => {
                    inside = element.name().as_ref().to_vec();
                    let has = |key: &[u8], wanted: &dyn Fn(&str) -> bool| {
                        element.attributes().flatten().any(|attribute| {
                            attribute.key.as_ref() == key
                                && wanted(&String::from_utf8_lossy(&attribute.value))
                        })
                    };
                    if inside == b"Project" {
                        said.runs |= has(b"Sdk", &|sdk| {
                            let sdk = sdk.split('/').next().unwrap_or(sdk);
                            ["Microsoft.NET.Sdk.Web", "Microsoft.NET.Sdk.Worker"].contains(&sdk)
                        });
                    }
                    said.tests |= inside == b"PackageReference"
                        && has(b"Include", &|name| name == "Microsoft.NET.Test.Sdk");
                }
                Event::Text(text) => {
                    let text = String::from_utf8_lossy(&text).trim().to_string();
                    match inside.as_slice() {
                        _ if text.is_empty() => {}
                        b"OutputType" => {
                            said.runs =
                                ["exe", "winexe"].contains(&text.to_ascii_lowercase().as_str());
                        }
                        b"IsTestProject" => said.tests |= text.eq_ignore_ascii_case("true"),
                        // One that is worked out is not known here.
                        b"AssemblyName" if !text.contains("$(") => said.assembly = Some(text),
                        _ => {}
                    }
                }
                Event::End(_) => inside.clear(),
                _ => {}
            }
            buffer.clear();
        }
        said
    }
}

/// The folder a program was published into last, of those the SDK uses.
fn published(root: &Path, project: &Path, name: &str, assembly: &str) -> Option<PathBuf> {
    let mut folders = Vec::new();
    every(&project.join("bin"), DEEP, &mut |folder| {
        if folder.file_name().is_some_and(|name| name == "publish") {
            folders.push(folder.to_path_buf());
        }
    });
    every(&root.join("artifacts").join("publish").join(name), 1, &mut |folder| {
        folders.push(folder.to_path_buf());
    });
    let written = |folder: &PathBuf| -> Option<SystemTime> {
        // The first is there unless it was made into one file.
        [format!("{assembly}.dll"), assembly.to_string(), format!("{assembly}.exe")]
            .iter()
            .find_map(|file| std::fs::metadata(folder.join(file)).ok()?.modified().ok())
    };
    folders
        .into_iter()
        .filter_map(|folder| Some((written(&folder)?, folder)))
        .max()
        .map(|(_, folder)| folder)
}

fn ends(path: &Path, endings: &[&str]) -> bool {
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| endings.iter().any(|one| one.eq_ignore_ascii_case(ending)))
}

fn files(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).filter(|path| path.is_file()).collect()
}

/// Folders somebody writes code in.
fn walk(folder: &Path, deep: usize, visit: &mut dyn FnMut(&Path)) {
    visit(folder);
    for inner in folders(folder) {
        let name = inner.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let made = ["bin", "obj", "node_modules", "target", "artifacts"].contains(&name.as_str());
        if deep > 0 && !made && !name.starts_with('.') {
            walk(&inner, deep - 1, visit);
        }
    }
}

fn every(folder: &Path, deep: usize, visit: &mut dyn FnMut(&Path)) {
    visit(folder);
    if deep > 0 {
        for inner in folders(folder) {
            every(&inner, deep - 1, visit);
        }
    }
}

/// The folders in one. A link is not followed: it may lead back up.
fn folders(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_says_whether_it_makes_a_program() {
        let runs = |text: &str| Said::read(text.as_bytes()).runs;
        assert!(runs(r#"<Project Sdk="Microsoft.NET.Sdk"><OutputType>Exe</OutputType></Project>"#));
        assert!(runs(r#"<Project Sdk="Microsoft.NET.Sdk.Web"></Project>"#));
        assert!(!runs(r#"<Project Sdk="Microsoft.NET.Sdk"></Project>"#));
        assert!(!runs(
            r#"<Project Sdk="Microsoft.NET.Sdk.Web"><OutputType>Library</OutputType></Project>"#
        ));
    }

    #[test]
    fn tests_and_names_that_are_worked_out_are_noticed() {
        let said = Said::read(
            br#"<Project><AssemblyName>$(X).Y</AssemblyName>
            <PackageReference Include="Microsoft.NET.Test.Sdk" Version="1"/></Project>"#,
        );
        assert_eq!(said, Said { runs: false, tests: true, assembly: None });
    }
}
