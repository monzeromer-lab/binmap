//! V8 CPU profiles, mapped back to TypeScript (`F3.2` for web targets).
//!
//! A `.cpuprofile` is a tree of call frames plus a list of sample indices into
//! it — the same idea as a native profile, shaped differently. What makes it
//! useful here is that its frames carry a **url, line and column** in the
//! *generated* bundle, which is exactly what a source map translates. So the
//! Phase 1.5 attribution layer does for a profile what it already does for
//! bytes.
//!
//! Three things the format gets wrong if read naively, and all three are in a
//! real profile from `node --cpu-prof`:
//!
//! - **`hitCount` is self time, and most nodes have none.** A tree where 60 of
//!   67 nodes have zero hits is normal; ranking by hit count without summing
//!   children gives a list of leaves and no structure.
//! - **Line and column are zero-based**, while every stack trace a JavaScript
//!   developer has ever read is one-based for lines. Off by one in the
//!   direction that looks plausible.
//! - **`(root)`, `(program)`, `(idle)` and `(garbage collector)` are not
//!   functions.** They are V8's own accounting, and leaving them in the
//!   ranking puts "(program)" at the top of a profile of someone's code.

use crate::load::decoded;
use binmap_core::attribution::package_of;
use binmap_core::error::{Error, Result};
use binmap_core::profile::{FlameFrame, HotFunction, ProfileReport, Unmeasured};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One frame, as V8 records it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct CallFrame {
    #[serde(rename = "functionName", default)]
    function_name: String,
    #[serde(default)]
    url: String,
    /// Zero-based, and `-1` for V8's synthetic frames.
    #[serde(rename = "lineNumber", default)]
    line_number: i64,
    #[serde(rename = "columnNumber", default)]
    column_number: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct RawNode {
    id: u32,
    #[serde(rename = "callFrame")]
    call_frame: CallFrame,
    #[serde(rename = "hitCount", default)]
    hit_count: u64,
    #[serde(default)]
    children: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct RawProfile {
    nodes: Vec<RawNode>,
    #[serde(default)]
    samples: Vec<u32>,
    /// Microseconds, from a clock of V8's own.
    #[serde(rename = "startTime", default)]
    start_time: i64,
    #[serde(rename = "endTime", default)]
    end_time: i64,
}

/// V8's own accounting entries, which are not functions anyone wrote.
///
/// Left in the ranking they put "(program)" at the top of a profile of
/// someone's code, which is true and useless — it is V8 telling you it was
/// busy.
const SYNTHETIC: [&str; 5] =
    ["(root)", "(program)", "(idle)", "(garbage collector)", "(anonymous)"];

fn is_synthetic(name: &str) -> bool {
    SYNTHETIC.contains(&name) || name.is_empty()
}

/// One function's share of a V8 profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hot {
    /// V8's name, or `(anonymous)` where the function has none.
    pub function: String,
    /// Where it is in the *generated* bundle.
    pub generated: Option<String>,
    /// Where it is in the original source, once a map has been applied.
    ///
    /// `None` until mapping, and `None` after it for a frame the map does not
    /// cover — node's own internals, for instance, which have no source map
    /// and are not the reader's code anyway.
    pub original: Option<String>,
    /// One-based, as every JavaScript stack trace a developer has read.
    pub line: Option<u32>,
    pub self_samples: u64,
    pub total_samples: u64,
}

impl Hot {
    pub fn self_share(&self, total: u64) -> f64 {
        if total == 0 {
            return 0.0;
        }
        self.self_samples as f64 / total as f64
    }

    /// Whether this is the reader's own code rather than node's or a
    /// dependency's.
    ///
    /// `§3` of the plan: "your-code-only on by default", because a profile of
    /// a node program is mostly node.
    pub fn is_yours(&self) -> bool {
        let Some(location) = self.original.as_deref().or(self.generated.as_deref()) else {
            return false;
        };
        !location.starts_with("node:")
            && !location.contains("node_modules/")
            && !location.starts_with("internal/")
    }

    pub fn describe(&self, total: u64) -> String {
        let location =
            self.original.as_deref().or(self.generated.as_deref()).unwrap_or("<unknown>");
        let line = self.line.map(|line| format!(":{line}")).unwrap_or_default();
        format!(
            "{} at {location}{line} — {:.1}% self, {} samples",
            self.function,
            self.self_share(total) * 100.0,
            self.self_samples
        )
    }
}

/// Where a frame is in the original source, as a source map has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    pub file: String,
    /// One-based.
    pub line: u32,
    /// What the function was called before it was shortened.
    pub name: Option<String>,
}

/// One function: the name V8 has for it, and where it starts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    function: String,
    url: String,
    /// Both zero-based. A minified bundle is one line, so the column is all
    /// that tells its functions apart.
    line: i64,
    column: i64,
}

impl Place {
    fn is_synthetic(&self) -> bool {
        is_synthetic(&self.function) && self.url.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Node {
    /// Index into `places`.
    place: usize,
    children: Vec<usize>,
    self_samples: u64,
}

/// A V8 profile, read.
#[derive(Debug, Clone, PartialEq)]
pub struct V8Profile {
    /// Hottest by self time first.
    pub hot: Vec<Hot>,
    pub total_samples: u64,
    /// Samples V8 attributed to its own accounting rather than to a function.
    ///
    /// Reported rather than dropped: a profile that hides them shows
    /// percentages that do not add up and gives no clue why.
    pub synthetic_samples: u64,
    /// From the first sample to the last.
    pub duration_micros: u64,
    places: Vec<Place>,
    originals: Vec<Option<Original>>,
    /// In the order a walk from the roots meets them, each after its parent.
    nodes: Vec<Node>,
    roots: Vec<usize>,
}

/// What a function is called in a report, with its file and line.
type Named = (String, Option<String>, Option<u32>);

/// What a report says about a run that the profile itself does not know.
pub struct Context {
    pub target: String,
    pub command: String,
    pub build: String,
    pub taken_unix: u64,
    pub commit: Option<String>,
    pub root: PathBuf,
}

impl V8Profile {
    /// Only the reader's own code.
    pub fn yours(&self) -> Vec<&Hot> {
        self.hot.iter().filter(|hot| hot.is_yours()).collect()
    }

    pub fn describe(&self) -> String {
        format!(
            "{} samples across {} functions; {} in V8's own accounting",
            self.total_samples,
            self.hot.len(),
            self.synthetic_samples
        )
    }

    /// Walk the calls, telling `visit` about each on the way in and out.
    ///
    /// A loop and not a recursion: a program that recurses ten thousand deep
    /// is in here ten thousand deep.
    fn walk(&self, mut visit: impl FnMut(usize, bool)) {
        let mut stack: Vec<(usize, bool)> = self.roots.iter().rev().map(|n| (*n, true)).collect();
        while let Some((node, entering)) = stack.pop() {
            visit(node, entering);
            if entering {
                stack.push((node, false));
                stack.extend(self.nodes[node].children.iter().rev().map(|child| (*child, true)));
            }
        }
    }

    /// Samples under each node, itself included.
    fn under(&self) -> Vec<u64> {
        let mut under: Vec<u64> = self.nodes.iter().map(|node| node.self_samples).collect();
        for index in (0..self.nodes.len()).rev() {
            under[index] += self.nodes[index].children.iter().map(|c| under[*c]).sum::<u64>();
        }
        under
    }

    /// Self and total samples by `key`. A function that calls itself is
    /// counted where it was first entered, and not again inside that.
    fn tally<K: Ord + Clone>(&self, key: impl Fn(usize) -> Option<K>) -> BTreeMap<K, (u64, u64)> {
        let under = self.under();
        let mut open: BTreeMap<K, usize> = BTreeMap::new();
        let mut counts: BTreeMap<K, (u64, u64)> = BTreeMap::new();
        self.walk(|index, entering| {
            let Some(key) = key(self.nodes[index].place) else { return };
            let depth = open.entry(key.clone()).or_default();
            if entering {
                let count = counts.entry(key).or_default();
                count.0 += self.nodes[index].self_samples;
                count.1 += if *depth == 0 { under[index] } else { 0 };
                *depth += 1;
            } else {
                *depth -= 1;
            }
        });
        counts
    }

    fn rank(&mut self) {
        let counts = self.tally(|place| (!self.places[place].is_synthetic()).then_some(place));
        let mut hot: Vec<Hot> = counts
            .into_iter()
            .map(|(index, (self_samples, total_samples))| {
                let place = &self.places[index];
                let original = self.originals[index].as_ref();
                Hot {
                    function: match original.and_then(|original| original.name.clone()) {
                        Some(name) => name,
                        None if place.function.is_empty() => "(anonymous)".into(),
                        None => place.function.clone(),
                    },
                    generated: (!place.url.is_empty()).then(|| place.url.clone()),
                    original: original.map(|original| original.file.clone()),
                    // V8 counts lines from zero and every JavaScript stack
                    // trace a developer has read counts from one. Off by one
                    // in the direction that looks entirely plausible.
                    line: original
                        .map(|original| original.line)
                        .or((place.line >= 0).then(|| place.line as u32 + 1)),
                    self_samples,
                    total_samples,
                }
            })
            .collect();
        hot.sort_by(|left, right| {
            right
                .self_samples
                .cmp(&left.self_samples)
                .then(right.total_samples.cmp(&left.total_samples))
                .then(left.function.cmp(&right.function))
        });
        self.hot = hot;
    }

    /// The same thing a native profile is shown as.
    ///
    /// `(idle)` is a thread waiting. `(program)` is V8 busy with something
    /// that is no function, and the collector is work the program caused.
    pub fn report(&self, context: Context) -> ProfileReport {
        /// The whole program, at the foot of the drawing.
        const ALL: &str = "all";
        let names: Vec<Option<Named>> =
            (0..self.places.len()).map(|place| self.named(place, &context.root)).collect();
        let waiting_for = |index: &usize| {
            let place = &self.places[self.nodes[*index].place];
            place.url.is_empty() && place.function == "(idle)"
        };
        let waiting: u64 = (0..self.nodes.len())
            .filter(waiting_for)
            .map(|index| self.nodes[index].self_samples)
            .sum();
        let samples = self.total_samples - waiting;

        let yours = |file: Option<&str>| {
            file.is_some_and(|file| !file.starts_with("node:") && package_of(file).is_none())
        };
        let counts = self.tally(|place| names[place].as_ref().map(|(name, ..)| name.clone()));
        let files: BTreeMap<&str, (Option<&str>, Option<u32>)> = names
            .iter()
            .flatten()
            .map(|(name, file, line)| (name.as_str(), (file.as_deref(), *line)))
            .collect();
        let mut hot: Vec<HotFunction> = counts
            .iter()
            .map(|(name, (self_samples, total_samples))| {
                let (file, line) = files[name.as_str()];
                HotFunction {
                    function: name.clone(),
                    owner: name.clone(),
                    file: file.filter(|file| !file.starts_with("node:")).map(str::to_string),
                    line,
                    self_samples: *self_samples,
                    total_samples: *total_samples,
                    inlined: false,
                    yours: yours(file),
                }
            })
            .collect();
        hot.sort_by_key(|hot| std::cmp::Reverse((hot.self_samples, hot.total_samples)));
        let owners: Vec<(String, u64)> = hot
            .iter()
            .filter(|hot| hot.self_samples > 0)
            .map(|hot| (hot.function.clone(), hot.self_samples))
            .collect();
        let named: u64 = owners.iter().map(|(_, samples)| samples).sum();

        // Calls of one function from one place are one bar, so the tree is
        // built again by name. A child always comes after its parent.
        struct Bar {
            name: String,
            children: BTreeMap<String, usize>,
            own: u64,
            all: u64,
        }
        let bar = |name: &str| Bar { name: name.into(), children: BTreeMap::new(), own: 0, all: 0 };
        let mut bars = vec![bar(ALL)];
        let mut at = vec![0usize];
        self.walk(|index, entering| {
            // What has no name is passed through: its children are whoever
            // called it calling them.
            let Some((name, ..)) = &names[self.nodes[index].place] else { return };
            if !entering {
                at.pop();
                return;
            }
            let parent = *at.last().expect("the root is never left");
            let child = match bars[parent].children.get(name) {
                Some(child) => *child,
                None => {
                    bars.push(bar(name));
                    let child = bars.len() - 1;
                    bars[parent].children.insert(name.clone(), child);
                    child
                }
            };
            bars[child].own += self.nodes[index].self_samples;
            at.push(child);
        });
        bars[0].own = samples - named;
        for index in (0..bars.len()).rev() {
            bars[index].all =
                bars[index].own + bars[index].children.values().map(|c| bars[*c].all).sum::<u64>();
        }
        let mut frames = Vec::new();
        let mut stack = vec![(0usize, 0usize, 0u64)];
        while let Some((index, depth, start)) = stack.pop() {
            let bar = &bars[index];
            frames.push(FlameFrame {
                depth,
                start,
                samples: bar.all,
                self_samples: bar.own,
                function: bar.name.clone(),
                inlined: false,
                yours: files.get(bar.name.as_str()).is_some_and(|(file, _)| yours(*file)),
                change: None,
            });
            let mut offset = start;
            let mut next = Vec::new();
            for child in bar.children.values().filter(|child| bars[**child].all > 0) {
                next.push((*child, depth + 1, offset));
                offset += bars[*child].all;
            }
            stack.extend(next.into_iter().rev());
        }

        let because = "Node's own profiler looks at the program by the clock. It sees which \
                       function runs, and not how the processor is doing.";
        ProfileReport {
            target: context.target,
            command: context.command,
            build: context.build,
            taken_unix: context.taken_unix,
            commit: context.commit,
            samples,
            waiting_samples: waiting,
            threads: 1,
            interval_micros: self.duration_micros / self.total_samples.max(1),
            duration_millis: self.duration_micros / 1_000,
            // Node writes a profile when the program ends, and only then.
            exited: true,
            unresolved_samples: samples - named,
            hot,
            owners,
            // V8 says what it inlined as if it had been called.
            physical: frames.clone(),
            logical: frames,
            listings: Vec::new(),
            unmeasured: ["Instructions per cycle", "Cache misses"]
                .map(|metric| Unmeasured { metric: metric.into(), because: because.into() })
                .to_vec(),
            comparison: None,
        }
    }

    /// `src/format.ts::formatRow`, with its file and line.
    fn named(&self, index: usize, root: &Path) -> Option<Named> {
        let place = &self.places[index];
        if place.url.is_empty() {
            return match place.function.as_str() {
                "(root)" | "(program)" | "(idle)" => None,
                "" | "(anonymous)" => Some(("code without a file".into(), None, None)),
                "(garbage collector)" => Some(("garbage collector".into(), None, None)),
                other => Some((other.to_string(), None, None)),
            };
        }
        let original = self.originals[index].as_ref();
        let file = match original {
            Some(original) => original.file.clone(),
            None => path_of(&place.url, root),
        };
        let line = original
            .map(|original| original.line)
            .or((place.line >= 0).then(|| place.line as u32 + 1));
        let name =
            original.and_then(|original| original.name.as_deref()).unwrap_or(&place.function);
        // Two on a line are told apart by where they start on it.
        let name = match (name, line) {
            ("" | "(anonymous)", Some(1)) if place.column <= 0 => "the file itself".into(),
            ("" | "(anonymous)", Some(line)) => format!("unnamed, line {line}"),
            ("" | "(anonymous)", None) => "unnamed".into(),
            (name, _) => name.to_string(),
        };
        Some((format!("{file}::{name}"), Some(file), line))
    }
}

/// A V8 url as a path, inside the project where it is inside it.
fn path_of(url: &str, root: &Path) -> String {
    let Some(path) = url.strip_prefix("file://") else { return url.to_string() };
    let path = decoded(path).unwrap_or_else(|| path.to_string());
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    Path::new(&path).strip_prefix(root).map(|p| p.display().to_string()).unwrap_or(path)
}

/// Read a `.cpuprofile`.
pub fn read(profile: &[u8]) -> Result<V8Profile> {
    let raw: RawProfile = serde_json::from_slice(profile).map_err(|error| {
        Error::Other(format!(
            "this is not a V8 CPU profile: {error}. Produce one with `node --cpu-prof`."
        ))
    })?;

    if raw.nodes.is_empty() {
        return Err(Error::Other(
            "this profile has no nodes in it, so there is nothing to attribute.".into(),
        ));
    }

    let by_id: BTreeMap<u32, &RawNode> = raw.nodes.iter().map(|node| (node.id, node)).collect();

    // `hitCount` is self time. Where `samples` is present it is the authority —
    // it is the actual sequence, and a profile can carry both.
    let mut self_counts: BTreeMap<u32, u64> = BTreeMap::new();
    if raw.samples.is_empty() {
        for node in &raw.nodes {
            if node.hit_count > 0 {
                self_counts.insert(node.id, node.hit_count);
            }
        }
    } else {
        for id in &raw.samples {
            *self_counts.entry(*id).or_insert(0) += 1;
        }
    }

    // Laid out from the roots. A malformed profile can point a child at an
    // ancestor, so a node is taken the first time it is met and not again; and
    // where every node is somebody's child, the first one has to be the root.
    let called: BTreeSet<u32> = raw.nodes.iter().flat_map(|n| n.children.iter().copied()).collect();
    let mut starts: Vec<u32> =
        raw.nodes.iter().map(|node| node.id).filter(|id| !called.contains(id)).collect();
    if starts.is_empty() {
        starts.push(raw.nodes[0].id);
    }
    let mut known: BTreeMap<Place, usize> = BTreeMap::new();
    let mut places = Vec::new();
    let mut nodes: Vec<Node> = Vec::new();
    let mut roots = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack: Vec<(u32, Option<usize>)> = starts.iter().rev().map(|id| (*id, None)).collect();
    while let Some((id, parent)) = stack.pop() {
        let Some(node) = by_id.get(&id) else { continue };
        if !seen.insert(id) {
            continue;
        }
        let frame = &node.call_frame;
        let place = Place {
            function: frame.function_name.clone(),
            url: frame.url.clone(),
            line: frame.line_number,
            column: frame.column_number,
        };
        let place = *known.entry(place.clone()).or_insert_with(|| {
            places.push(place);
            places.len() - 1
        });
        let index = nodes.len();
        nodes.push(Node {
            place,
            children: Vec::new(),
            self_samples: self_counts.get(&id).copied().unwrap_or(0),
        });
        match parent {
            Some(parent) => nodes[parent].children.push(index),
            None => roots.push(index),
        }
        stack.extend(node.children.iter().rev().map(|child| (*child, Some(index))));
    }

    let total_samples = nodes.iter().map(|node| node.self_samples).sum();
    let synthetic_samples = nodes
        .iter()
        .filter(|node| places[node.place].is_synthetic())
        .map(|node| node.self_samples)
        .sum();
    let mut read = V8Profile {
        hot: Vec::new(),
        total_samples,
        synthetic_samples,
        duration_micros: (raw.end_time - raw.start_time).max(0) as u64,
        originals: vec![None; places.len()],
        places,
        nodes,
        roots,
    };
    read.rank();
    Ok(read)
}

/// Map a profile's frames back through a source map.
///
/// `lookup` takes a url and a generated (line, column), both zero-based as V8
/// records them. Injected so this is testable without a bundle, and so a
/// caller with several bundles picks the right map per frame.
pub fn map_through<F>(profile: &mut V8Profile, mut lookup: F)
where
    F: FnMut(&str, u32, u32) -> Option<Original>,
{
    for (place, original) in profile.places.iter().zip(&mut profile.originals) {
        if place.url.is_empty() || place.line < 0 {
            continue;
        }
        *original = lookup(&place.url, place.line as u32, place.column.max(0) as u32);
    }
    profile.rank();
}

/// Map a profile through the source map beside each script it names.
///
/// Returns how many were found.
pub fn map_through_files(profile: &mut V8Profile, root: &Path) -> usize {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut maps: BTreeMap<String, Option<(PathBuf, sourcemap::SourceMap)>> = BTreeMap::new();
    let names: Vec<Place> = profile.places.clone();
    map_through(profile, |url, line, column| {
        let (script, map) = maps
            .entry(url.to_string())
            .or_insert_with(|| {
                let script = PathBuf::from(decoded(url.strip_prefix("file://")?)?);
                let mut beside = script.clone().into_os_string();
                beside.push(".map");
                let bytes = std::fs::read(beside).ok()?;
                Some((script, sourcemap::SourceMap::from_reader(&bytes[..]).ok()?))
            })
            .as_ref()?;
        let token = map.lookup_token(line, column)?;
        let file = crate::sourcemap::in_project(token.get_source()?, script.parent()?, &root);
        // A function is said to start at its brackets, and its name is right
        // before them. Any other name nearby is somebody else's.
        let called = names
            .iter()
            .find(|p| p.url == url && (p.line, p.column) == (line as i64, column as i64))
            .map_or(0, |place| place.function.encode_utf16().count() as u32);
        let name = column
            .checked_sub(called)
            .filter(|_| called > 0)
            .and_then(|start| map.lookup_token(line, start).filter(|t| t.get_dst_col() == start))
            .and_then(|token| token.get_name())
            .map(str::to_string);
        Some(Original { file, line: token.get_src_line() + 1, name })
    });
    maps.values().flatten().count()
}
