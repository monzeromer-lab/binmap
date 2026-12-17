//! Turning a capture into what the Perf view renders.
//!
//! The counterpart of `binmap_crash::report`: everything the interface may not
//! reach goes in, and a plain [`ProfileReport`] comes out.

use crate::attribute::{self, LineHits};
use crate::flame::{self, Node};
use crate::resolve::Resolver;
use crate::sampler::{Capture, Plan};
use binmap_core::profile::{
    FlameFrame, HotFunction, Listing, ProfileReport, SourceLine, Unmeasured, belongs_to,
};
use binmap_crash::symbolize::Resolved;
use std::path::{Path, PathBuf};

/// What the report says about itself that the capture cannot know.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub target: String,
    pub command: String,
    pub build: String,
    pub taken_unix: u64,
    pub commit: Option<String>,
    /// The crates the user wrote.
    pub own_crates: Vec<String>,
    /// Where relative paths in the debug information are relative to.
    pub root: PathBuf,
}

/// How many functions get a source listing.
///
/// A listing is read from disk and saved with the session, and nobody reads
/// the fiftieth.
const LISTED: usize = 12;

/// Unsampled lines shown around a sampled one.
const CONTEXT_LINES: u32 = 4;

/// Assemble the report.
pub fn assemble(capture: &Capture, plan: Plan, context: &Context) -> ProfileReport {
    let resolver = Resolver::for_profile(&capture.profile, &capture.modules);
    let yours = |function: &str| belongs_to(function, &context.own_crates);
    assemble_with(capture, plan, context, &|address| resolver.resolve(address), &yours)
}

/// Assemble one of a program that something else knows the functions of.
pub fn assemble_with(
    capture: &Capture,
    plan: Plan,
    context: &Context,
    resolve: &dyn Fn(u64) -> Resolved,
    own: &dyn Fn(&str) -> bool,
) -> ProfileReport {
    let attributed = attribute::attribute(&capture.profile, resolve);
    let lines = attribute::lines(&capture.profile, resolve);

    let hot: Vec<HotFunction> = attributed
        .hot
        .iter()
        .map(|entry| {
            // The table wants the line the time is on. The attribution keeps
            // whichever line it met first, which for a function sampled in
            // forty places is an arbitrary one.
            let hottest = hottest_line(&lines, &entry.function);
            HotFunction {
                yours: own(&entry.function),
                function: entry.function.clone(),
                owner: entry.owner.clone(),
                file: hottest.as_ref().map(|(file, _)| file.clone()).or(entry.file.clone()),
                line: hottest.map(|(_, line)| line).or(entry.line),
                self_samples: entry.self_samples,
                total_samples: entry.total_samples,
                inlined: entry.inlined,
            }
        })
        .collect();

    let graph = |logical| {
        let built = flame::build(&capture.profile, logical, resolve);
        let mut frames = Vec::new();
        flatten(&built.root, 0, 0, own, &mut frames);
        frames
    };

    let owners = attributed.by_owner();
    let listings = owners
        .iter()
        .map(|(name, _)| name)
        .filter(|name| own(name))
        .take(LISTED)
        .filter_map(|name| listing(name, &lines, &context.root))
        .collect();

    ProfileReport {
        target: context.target.clone(),
        command: context.command.clone(),
        build: context.build.clone(),
        taken_unix: context.taken_unix,
        commit: context.commit.clone(),
        samples: capture.profile.total(),
        waiting_samples: capture.waiting,
        threads: capture.threads,
        interval_micros: plan.interval.as_micros() as u64,
        duration_millis: capture.elapsed.as_millis() as u64,
        exited: capture.exited,
        unresolved_samples: attributed.unresolved_samples,
        hot,
        owners,
        logical: graph(true),
        physical: graph(false),
        listings,
        unmeasured: unmeasured(),
        comparison: None,
    }
}

/// What a profile from this sampler cannot contain.
fn unmeasured() -> Vec<Unmeasured> {
    let because = "This profile comes from stopping threads and reading their stacks, which sees \
                   where a program is and not how the processor is doing. Counting instructions \
                   and cache misses needs the hardware counters."
        .to_string();
    ["Instructions per cycle", "Cache misses", "Vectorized instructions"]
        .into_iter()
        .map(|metric| Unmeasured { metric: metric.into(), because: because.clone() })
        .collect()
}

fn hottest_line(lines: &LineHits, function: &str) -> Option<(String, u32)> {
    lines
        .iter()
        .filter(|((name, _), _)| name == function)
        .flat_map(|((_, file), hits)| hits.iter().map(move |(line, count)| (file, *line, *count)))
        .max_by_key(|(_, line, count)| (*count, std::cmp::Reverse(*line)))
        .map(|(file, line, _)| (file.clone(), line))
}

fn flatten(
    node: &Node,
    depth: usize,
    start: u64,
    own: &dyn Fn(&str) -> bool,
    out: &mut Vec<FlameFrame>,
) {
    out.push(FlameFrame {
        depth,
        start,
        samples: node.samples,
        self_samples: node.self_samples,
        function: node.function.clone(),
        inlined: node.inlined,
        yours: own(&node.function),
        change: None,
    });
    let mut offset = start;
    for child in &node.children {
        flatten(child, depth + 1, offset, own, out);
        offset += child.samples;
    }
}

/// The source around one line, for a reader who has only a location.
pub fn around(file: &str, line: u32, root: &Path) -> Listing {
    let path = Path::new(file);
    let path = if path.is_absolute() { path.to_path_buf() } else { root.join(path) };
    let (first, last) = (line.saturating_sub(CONTEXT_LINES).max(1), line + CONTEXT_LINES);
    let (lines, unavailable) = match std::fs::read_to_string(&path) {
        Ok(text) => (
            text.lines()
                .zip(1u32..)
                .filter(|(_, number)| (first..=last).contains(number))
                .map(|(text, number)| SourceLine { number, text: text.to_string(), samples: 0 })
                .collect(),
            None,
        ),
        Err(error) => (Vec::new(), Some(format!("{} could not be read: {error}", path.display()))),
    };
    Listing { function: String::new(), file: path.display().to_string(), lines, unavailable }
}

/// One function's source, around the lines that were sampled.
fn listing(function: &str, lines: &LineHits, root: &Path) -> Option<Listing> {
    // A macro or a generated file can put one function's lines in two files.
    // The one with more samples is the one worth reading.
    let ((_, file), hits) = lines
        .iter()
        .filter(|((name, _), _)| name == function)
        .max_by_key(|(_, hits)| hits.values().sum::<u64>())?;

    let path = Path::new(file);
    let path = if path.is_absolute() { path.to_path_buf() } else { root.join(path) };
    let first = hits.keys().next()?.saturating_sub(CONTEXT_LINES).max(1);
    let last = hits.keys().next_back()? + CONTEXT_LINES;

    let (lines, unavailable) = match std::fs::read_to_string(&path) {
        Ok(text) => {
            let lines = text
                .lines()
                .zip(1u32..)
                .filter(|(_, number)| (first..=last).contains(number))
                .map(|(text, number)| SourceLine {
                    number,
                    text: text.to_string(),
                    samples: hits.get(&number).copied().unwrap_or(0),
                })
                .collect();
            (lines, None)
        }
        // The counts are still worth having without the text beside them.
        Err(error) => (
            hits.iter()
                .map(|(number, samples)| SourceLine {
                    number: *number,
                    text: String::new(),
                    samples: *samples,
                })
                .collect(),
            Some(format!("{} could not be read: {error}", path.display())),
        ),
    };
    Some(Listing {
        function: function.to_string(),
        file: path.display().to_string(),
        lines,
        unavailable,
    })
}
