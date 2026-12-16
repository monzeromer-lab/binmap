//! What a built page is made of, as the same areas a program is drawn in.
//!
//! The build is the project's own, read where it was left. Binmap does not
//! build it: only the project knows how, and what it ships is what is there.

use crate::metafile::BundleAttribution;
use crate::project::{Asset, WebProject};
use crate::size::{CompressionSettings, measure};
use crate::tier::Tier;
use binmap_core::attribution::{Attribution, Delivered, Group, Owner, Region, Remark, package_of};
use binmap_core::error::{Error, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How many files of a package are listed.
const LARGEST: usize = 40;
/// What joins the modules, and belongs to none of them.
const GLUE: &str = "bundler glue";

/// Where every byte of a project's build came from.
pub fn attribute(project: &WebProject, settings: CompressionSettings) -> Result<Attribution> {
    if project.output_directory.is_none() || project.assets.is_empty() {
        return Err(Error::Other(
            "this has not been built, so there is nothing to measure. Build it the way you do"
                .into(),
        ));
    }
    match (&project.metafile, project.detection.chosen) {
        (Some(metafile), _) => {
            let raw = std::fs::read(metafile).map_err(|source| Error::io(metafile, source))?;
            from_metafile(project, &crate::metafile::attribute(&raw)?, metafile, settings)
        }
        (None, Tier::SourceMaps) => from_maps(project, settings),
        (None, _) => Err(Error::Other(format!(
            "what was built does not say what is in it. {}",
            match project.bundler {
                Some(bundler) => format!("To have it say so, {}", bundler.how_to_emit_metadata()),
                None => "Build it with source maps".into(),
            }
        ))),
    }
}

/// Bytes by the file they came from, and what was left over.
#[derive(Default)]
struct Bytes {
    by_file: BTreeMap<String, u64>,
    glue: u64,
}

fn from_metafile(
    project: &WebProject,
    bundle: &BundleAttribution,
    metafile: &Path,
    settings: CompressionSettings,
) -> Result<Attribution> {
    let beside = metafile.parent().unwrap_or(&project.root);
    let mut bytes = Bytes::default();
    let (mut first, mut later) = (0, 0);
    for chunk in &bundle.chunks {
        let built = find(project, beside, &chunk.path);
        let contents = std::fs::read(&built).map_err(|source| Error::io(&built, source))?;
        if contents.len() as u64 != chunk.bytes {
            return Err(Error::Other(format!(
                "{} is {} bytes and {} says {}, so they are from two different builds. Build it \
                 again",
                built.display(),
                contents.len(),
                metafile.display(),
                chunk.bytes
            )));
        }
        let sent = measure(&contents, settings).map_err(|source| Error::io(&built, source))?;
        match chunk.load.is_on_the_critical_path() {
            true => first += sent.transfer(),
            false => later += sent.transfer(),
        }
        for module in &chunk.modules {
            *bytes.by_file.entry(module.module.clone()).or_default() += module.bytes;
        }
        let known: u64 = chunk.modules.iter().map(|module| module.bytes).sum();
        bytes.glue += chunk.bytes.saturating_sub(known);
    }

    let mut attribution = bytes.into_attribution(settings, first, later);
    let importers = bundle.imported_by();
    for region in &mut attribution.regions {
        region.brought_in_by = brought_in(region, &importers);
    }
    attribution.remarks = crate::findings::analyse(bundle)
        .into_iter()
        .map(|finding| {
            let area = finding
                .modules
                .first()
                .map(|module| package_of(module).unwrap_or_else(|| module.clone()));
            Remark {
                id: format!("{}-{}", finding.kind.rule(), area.as_deref().unwrap_or("bundle")),
                title: finding.title,
                detail: finding.detail,
                cost: finding.kind.cost().into(),
                saves_at_most: finding.saves_at_most,
                rule: finding.kind.rule().into(),
                area,
            }
        })
        .collect();
    Ok(attribution)
}

/// Where a file the metafile names is now. It is named from where the build
/// ran, and a project may have been moved or copied since.
fn find(project: &WebProject, beside: &Path, named: &str) -> PathBuf {
    let built = project.root.join(named);
    match (built.is_file(), Path::new(named).file_name()) {
        (false, Some(name)) => beside.join(name),
        _ => built,
    }
}

/// The files between an entry point and the first file of an area.
fn brought_in(region: &Region, importers: &BTreeMap<&str, Option<&str>>) -> Vec<String> {
    let inside = |module: &str| {
        module == region.name || package_of(module).is_some_and(|package| package == region.name)
    };
    let ways = importers.keys().filter(|module| inside(module)).map(|module| {
        let mut way = vec![*module];
        // Each step is nearer an entry point, so this ends.
        while let Some(Some(importer)) = importers.get(way[way.len() - 1]) {
            way.push(importer);
        }
        way.reverse();
        way
    });
    ways.min_by_key(Vec::len).unwrap_or_default().into_iter().map(str::to_string).collect()
}

fn from_maps(project: &WebProject, settings: CompressionSettings) -> Result<Attribution> {
    let root = project.root.canonicalize().unwrap_or_else(|_| project.root.clone());
    let mut bytes = Bytes::default();
    let mut sent = 0;
    for Asset { path, map } in &project.assets {
        let contents = std::fs::read(path).map_err(|source| Error::io(path, source))?;
        sent += measure(&contents, settings).map_err(|source| Error::io(path, source))?.transfer();
        let Some(map) = map else {
            // Nothing says what is in it, so it is an area of its own.
            let name = path.strip_prefix(&project.root).unwrap_or(path).display().to_string();
            *bytes.by_file.entry(name).or_default() += contents.len() as u64;
            continue;
        };
        let raw = std::fs::read(map).map_err(|source| Error::io(map, source))?;
        let traced = crate::sourcemap::attribute(&contents, &raw)?;
        let beside = map.parent().and_then(|folder| folder.canonicalize().ok());
        let beside = beside.unwrap_or_else(|| root.clone());
        for source in &traced.sources {
            let file = crate::sourcemap::in_project(&source.source, &beside, &root);
            *bytes.by_file.entry(file).or_default() += source.bytes;
        }
        bytes.glue += traced.unattributed_bytes;
    }
    // Without the bundler's word, which of them a first visit waits for is not
    // known. All of it is the most it can be.
    Ok(bytes.into_attribution(settings, sent, 0))
}

impl Bytes {
    /// A package is one area. Each file of the reader's own is one, because
    /// those are what they can change.
    fn into_attribution(
        self,
        settings: CompressionSettings,
        first: u64,
        later: u64,
    ) -> Attribution {
        let mut areas: BTreeMap<String, (Owner, Vec<(String, u64)>)> = BTreeMap::new();
        for (file, size) in self.by_file.into_iter().filter(|(_, size)| *size > 0) {
            let (name, owner) = match package_of(&file) {
                Some(package) => (package, Owner::Dependency),
                None => (file.clone(), Owner::Yours),
            };
            areas.entry(name).or_insert((owner, Vec::new())).1.push((file, size));
        }
        if self.glue > 0 {
            areas.insert(GLUE.into(), (Owner::Compiler, vec![(GLUE.into(), self.glue)]));
        }

        let mut regions = Vec::new();
        let mut crates = Vec::new();
        let mut yours =
            Group { key: "your code".into(), bytes: 0, symbols: 0, examples: Vec::new() };
        for (name, (owner, mut files)) in areas {
            files.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
            let size = files.iter().map(|(_, size)| size).sum();
            let count = files.len() as u32;
            let examples = files.iter().take(3).map(|(file, _)| file.clone());
            match owner {
                Owner::Yours => {
                    yours.bytes += size;
                    yours.symbols += count;
                    if yours.examples.len() < 3 {
                        yours.examples.extend(examples);
                    }
                }
                _ => crates.push(Group {
                    key: name.clone(),
                    bytes: size,
                    symbols: count,
                    examples: examples.collect(),
                }),
            }
            files.truncate(LARGEST);
            let brought_in_by = Vec::new();
            regions.push(Region { name, owner, bytes: size, largest: files, brought_in_by });
        }
        if yours.bytes > 0 {
            crates.push(yours);
        }
        regions.sort_by_key(|region| std::cmp::Reverse(region.bytes));
        crates.sort_by_key(|group| std::cmp::Reverse(group.bytes));
        Attribution {
            attributed_bytes: regions.iter().map(|region| region.bytes).sum(),
            crates,
            drivers: Vec::new(),
            regions,
            monomorphizations: Vec::new(),
            remarks: Vec::new(),
            delivered: Some(Delivered { first, later, compression: settings.describe() }),
            files: None,
            inferred_fraction: 0.0,
            generic_arguments_available: true,
        }
    }
}
