//! What is worth doing about a program, in order.
//!
//! The interface is a list of things to look at rather than one screen per
//! analysis, and this is the list. It lives here, and not in the interface,
//! because deciding that a crash matters more than a saving is a conclusion —
//! and because the harness has to be able to print it without a window.
//!
//! Nothing here measures. It reads what the analyses left behind, and says
//! for every entry what it would gain, what it would cost, and how we know.

use crate::attribution::Attribution;
use crate::capability::{Capabilities, Capability};
use crate::crash::CrashReport;
use crate::facade::{Measurement, Product, SweepSummary};
use crate::finding::Provenance;
use crate::gate::{Gate, GateResult};
use crate::load::{LoadReport, Phase, milliseconds};
use crate::profile::{Basis, ProfileReport, belongs_to};
use crate::replay::{ORIGIN_RULE, ReplayReport};

/// A repeated generic below this many bytes is not worth anyone's afternoon.
const WORTH_COLLAPSING: u64 = 4_096;
/// …or below this share of the program.
const WORTH_COLLAPSING_SHARE: f64 = 0.005;
/// A page's other settings have to save this much of it to be worth a change.
const WORTH_REBUILDING_SHARE: f64 = 0.01;
/// How many entries one kind of problem may put on the list.
const PER_KIND: usize = 3;

/// The headings, in the order a reader should work through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Broken,
    Slower,
    /// How long a page takes. A measurement, and not a complaint.
    Load,
    Better,
    /// Tried and rejected. Kept so nobody tries it again.
    DidNotHold,
    Done,
}

impl Group {
    pub const ALL: [Group; 6] =
        [Group::Broken, Group::Slower, Group::Load, Group::Better, Group::DidNotHold, Group::Done];

    pub fn label(self) -> &'static str {
        match self {
            Group::Broken => "Broken",
            Group::Slower => "Slower than before",
            Group::Load => "Load time",
            Group::Better => "Could be better",
            Group::DidNotHold => "Tried, did not hold up",
            Group::Done => "Done",
        }
    }
}

/// How far an entry has been proven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proof {
    /// We know the problem is there. Nobody has tried a fix.
    Unproven,
    /// There is nothing to prove: it is a figure, and no change goes with it.
    Measured,
    /// Built and checked, and it passed.
    Proven,
    /// The same, and Cargo.toml has no way to say it.
    ByHand,
    /// Built and measured. Nothing ran it.
    Untried,
    Failed(Gate),
    Applied,
}

impl Proof {
    pub fn label(&self) -> String {
        match self {
            Proof::Unproven => "No fix tried yet".into(),
            Proof::Measured => "Measured, no change suggested".into(),
            Proof::Proven => "Proven, ready to apply".into(),
            Proof::ByHand => "Proven, with a build command of its own".into(),
            Proof::Untried => "Built and measured, not run".into(),
            Proof::Failed(gate) => format!("Failed: {}", gate.describes()),
            Proof::Applied => "Applied".into(),
        }
    }
}

/// What an entry is about, so the interface knows which picture to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    Crash,
    Slowdown {
        function: String,
    },
    Load,
    Settings {
        configuration: String,
    },
    Copies {
        generic: String,
    },
    /// Something in there that may not have to be.
    Weight {
        area: Option<String>,
    },
}

/// One reason to believe an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub statement: String,
    pub provenance: Provenance,
    /// Where it came from, in words.
    pub source: String,
}

impl Fact {
    fn measured(statement: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            statement: statement.into(),
            provenance: Provenance::Measured,
            source: source.into(),
        }
    }

    fn derived(statement: impl Into<String>, rule: &str) -> Self {
        Self {
            statement: statement.into(),
            provenance: Provenance::Derived { rule: rule.into() },
            source: format!("rule: {rule}"),
        }
    }
}

/// One thing to look at.
#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    /// Stable for as long as the problem is the same problem.
    pub id: String,
    pub group: Group,
    pub subject: Subject,
    pub title: String,
    /// The gain or the damage, as one figure.
    pub figure: String,
    /// What the figure counts.
    pub unit: String,
    /// What acting on it costs. Never empty: "not known" is an answer.
    pub cost: String,
    pub proof: Proof,
    pub facts: Vec<Fact>,
}

/// Something Binmap could find out and has not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    Size,
    Speed,
    Settings,
    Crash,
    Load,
}

impl Question {
    pub fn title(self) -> &'static str {
        match self {
            Question::Size => "What takes the space?",
            Question::Speed => "Where does the time go?",
            Question::Settings => "Are your build settings good?",
            Question::Crash => "Did it crash?",
            Question::Load => "How fast does the page load?",
        }
    }

    /// What asking costs, before it is asked.
    pub fn price(self, can: &Capabilities) -> &'static str {
        match self {
            Question::Size if can.is_read_as_built() => "Reads what you built, and builds nothing.",
            Question::Speed if can.is_a_page() => "Runs your workload in Node.",
            Question::Speed if can.is_read_as_built() => "Runs the program you published.",
            Question::Size => "Builds it once, in Binmap's own folder.",
            Question::Speed => "Builds it, then runs your program.",
            Question::Settings => "Builds it many times, in Binmap's own folder.",
            Question::Crash if can.has(Capability::DeploymentSize) => {
                "Needs a core dump, which .NET can write."
            }
            Question::Crash => "Needs a core dump.",
            Question::Load => "Opens what you built in Chrome, several times.",
        }
    }
}

/// One number, and what it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub label: &'static str,
    pub value: String,
    pub note: String,
    /// `Some(true)` better, `Some(false)` worse, `None` neither or unknown.
    pub better: Option<bool>,
    /// Before and now, on one scale, for the pair of bars.
    pub bars: Option<(f64, f64)>,
}

/// One thing that changed since the baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct Moved {
    pub name: String,
    pub change: String,
    /// Against the biggest change on the same scale, from 0 to 1.
    pub weight: f64,
    pub worse: bool,
}

/// Everything the list is built from. Absent means nobody has looked.
#[derive(Debug, Clone, Copy, Default)]
pub struct Readings<'a> {
    pub attribution: Option<&'a Attribution>,
    pub earlier: Option<&'a Attribution>,
    pub sweep: Option<&'a SweepSummary>,
    pub profile: Option<&'a ProfileReport>,
    pub crash: Option<&'a CrashReport>,
    pub replay: Option<&'a ReplayReport>,
    pub load: Option<&'a LoadReport>,
    /// The crates the user wrote.
    pub own: &'a [String],
    /// The configuration the manifest already asks for, if it is one of ours.
    pub applied: Option<&'a str>,
}

/// [`Readings`] that own what they read, for whoever has to keep them.
#[derive(Debug, Clone, Default)]
pub struct Holdings {
    pub attribution: Option<Attribution>,
    pub earlier: Option<Attribution>,
    pub sweep: Option<SweepSummary>,
    /// The last sweep, if it was stopped with something measured.
    pub unfinished: Option<crate::event::RunId>,
    pub profile: Option<ProfileReport>,
    pub crash: Option<CrashReport>,
    pub replay: Option<ReplayReport>,
    /// Every change to one variable, where somebody asked about one.
    pub watched: Option<ReplayReport>,
    pub load: Option<LoadReport>,
    /// What the program would be given, were its crash recorded now.
    pub replay_arguments: Vec<String>,
    pub own: Vec<String>,
    pub applied: Option<String>,
}

impl Holdings {
    /// The changes to a variable, or else the way to the cause.
    pub fn recording(&self, watching: bool) -> Option<&ReplayReport> {
        self.watched.as_ref().filter(|_| watching).or(self.replay.as_ref())
    }

    pub fn readings(&self) -> Readings<'_> {
        Readings {
            attribution: self.attribution.as_ref(),
            earlier: self.earlier.as_ref(),
            sweep: self.sweep.as_ref(),
            profile: self.profile.as_ref(),
            crash: self.crash.as_ref(),
            replay: self.replay.as_ref(),
            load: self.load.as_ref(),
            own: &self.own,
            applied: self.applied.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Worklist {
    pub headline: String,
    /// In reading order: the first is what to start with.
    pub cases: Vec<Case>,
    pub unchecked: Vec<Question>,
    pub scores: Vec<Score>,
    pub faster_or_slower: Vec<Moved>,
    pub bigger_or_smaller: Vec<Moved>,
}

impl Worklist {
    pub fn read(readings: &Readings, can: &Capabilities) -> Self {
        let mut cases = Vec::new();
        cases.extend(readings.crash.map(|crash| broken(crash, readings.replay, readings.own)));
        cases.extend(readings.profile.map(slower).unwrap_or_default());
        cases.extend(readings.load.map(load));
        cases.extend(readings.sweep.map(|s| settings(s, readings.applied)).unwrap_or_default());
        cases.extend(readings.attribution.map(|a| copies(a, readings.own)).unwrap_or_default());
        cases.extend(readings.attribution.map(weight).unwrap_or_default());
        cases.sort_by_key(|case| case.group);

        Self {
            headline: headline(&cases, readings),
            unchecked: unchecked(readings, can),
            scores: scores(readings, can),
            faster_or_slower: readings.profile.map(time_moved).unwrap_or_default(),
            bigger_or_smaller: readings
                .attribution
                .zip(readings.earlier)
                .map(|(now, before)| size_moved(before, now))
                .unwrap_or_default(),
            cases,
        }
    }

    pub fn case(&self, id: &str) -> Option<&Case> {
        self.cases.iter().find(|case| case.id == id)
    }

    /// How many entries still want something from the reader.
    pub fn open(&self) -> usize {
        self.cases.iter().filter(|case| case.group < Group::DidNotHold).count()
    }

    /// The entry after this one that still wants something, wrapping round.
    pub fn after(&self, id: &str) -> Option<&Case> {
        let open: Vec<&Case> =
            self.cases.iter().filter(|case| case.group < Group::DidNotHold).collect();
        let next = open.iter().position(|case| case.id == id).map_or(0, |at| at + 1);
        open.get(next % open.len().max(1)).copied().filter(|case| case.id != id)
    }
}

/// Bytes as a reader says them: decimal, three figures.
pub fn bytes(value: u64) -> String {
    let value = value as f64;
    match value {
        v if v < 1_000.0 => format!("{v:.0} B"),
        v if v < 99_950.0 => format!("{:.1} kB", v / 1e3),
        v if v < 999_500.0 => format!("{:.0} kB", v / 1e3),
        v if v < 999.5e6 => format!("{:.2} MB", v / 1e6),
        v => format!("{:.2} GB", v / 1e9),
    }
}

/// The same with a sign, using a real minus.
pub fn signed_bytes(value: i64) -> String {
    let sign = match value {
        ..0 => "−",
        0 => "",
        1.. => "+",
    };
    format!("{sign}{}", bytes(value.unsigned_abs()))
}

pub fn duration(nanos: u64) -> String {
    let seconds = nanos as f64 / 1e9;
    match seconds {
        s if s < 0.001 => format!("{:.0} µs", s * 1e6),
        s if s < 1.0 => format!("{:.1} ms", s * 1e3),
        s if s < 60.0 => format!("{s:.1} s"),
        s => format!("{}m {:02.0}s", (s / 60.0).floor(), s % 60.0),
    }
}

/// `alloc::vec::Vec<T>::push` as `Vec::push`: the last two steps, no arguments.
pub fn short_path(path: &str) -> String {
    // `<app::Thing as Trait>::run` is `Thing`'s, so the type comes out of the
    // brackets before they are dropped.
    let plain = match path.strip_prefix('<').map(crate::attribution::split_qualified) {
        Some((subject, _, item)) => {
            let subject = subject.trim_start_matches(['&', '*']);
            format!(
                "{}::{}",
                without_arguments(subject.strip_prefix("mut ").unwrap_or(subject)),
                without_arguments(item)
            )
        }
        None => without_arguments(path),
    };
    let steps: Vec<&str> = plain
        .split("::")
        // Which closure is a number nobody can act on.
        .filter(|step| !step.is_empty() && !step.starts_with("{closure"))
        .collect();
    match steps.as_slice() {
        [] => path.to_string(),
        [.., owner, name] => format!("{owner}::{name}"),
        [name] => (*name).to_string(),
    }
}

/// A path with every `<…>` taken out, arrows of function types included.
fn without_arguments(path: &str) -> String {
    let mut depth = 0usize;
    let mut before = ' ';
    let mut plain = String::with_capacity(path.len());
    for character in path.chars() {
        match character {
            '<' => depth += 1,
            '>' if before == '-' => {}
            '>' => depth = depth.saturating_sub(1),
            c if depth == 0 => plain.push(c),
            _ => {}
        }
        before = character;
    }
    plain
}

fn broken(crash: &CrashReport, replay: Option<&ReplayReport>, own: &[String]) -> Case {
    let yours = crash.first_of_yours(own).map(|index| &crash.entries[index]);
    // A panic says what it likes, over as many lines as it likes.
    let what = capitalised(&cut_to_a_title(&crash.title));
    let title = match yours.and_then(|entry| entry.function.as_deref()) {
        Some(function) => format!("{what} in {}", short_path(function)),
        None => what.clone(),
    };
    let mut facts = vec![Fact::measured(
        match yours {
            Some(entry) => format!("It stopped in {}.", entry.describe()),
            None => "None of the frames are in your own code.".into(),
        },
        format!("signal {}", crash.signal),
    )];
    if let Some(source) = &crash.said {
        facts.push(Fact::derived(format!("It {}", crash.title), source));
    }
    if !crash.what_to_look_at.is_empty() {
        facts.push(Fact::derived(
            crash.what_to_look_at.clone(),
            "the signal, the address and the frames together",
        ));
    }
    facts.push(Fact::measured(crash.provenance.correspondence.clone(), crash.describe()));
    if let Some(replay) = replay {
        facts.extend(traced(crash, replay, own));
    }
    Case {
        id: "crash".into(),
        group: Group::Broken,
        subject: Subject::Crash,
        title,
        figure: "Crash".into(),
        unit: format!("process {}", crash.pid),
        cost: "Not known. This shows where it stopped, and does not suggest a fix.".into(),
        proof: Proof::Unproven,
        facts,
    }
}

/// What a recording adds to a crash.
fn traced(crash: &CrashReport, replay: &ReplayReport, own: &[String]) -> Vec<Fact> {
    let mut facts = vec![Fact::measured(
        format!("It crashed again while being recorded, with {}.", replay.ended),
        format!(
            "{}, {} instructions of `{}`",
            replay.recorder, replay.instructions, replay.command
        ),
    )];
    facts.push(Fact::derived(replay.answer(), ORIGIN_RULE));
    // A second run may die of something else, and then explains nothing here.
    let first = crash.first_of_yours(own).map(|index| &crash.entries[index]);
    let again = replay.moments.last();
    if let Some((first, again)) = first.zip(again)
        && first.line != Some(again.line)
    {
        facts.push(Fact::measured(
            format!(
                "The recorded run stopped at {}:{}, which is not where the core dump did. It may \
                 be a different crash.",
                again.file, again.line
            ),
            "both stacks",
        ));
    }
    facts
}

/// The rule a load's title follows.
const LARGEST_PART: &str = "the part of the load with the largest median, with script as one part";

fn load(load: &LoadReport) -> Case {
    let script = ("JavaScript", load.script_ms());
    let parts = load.phases.iter().filter(|part| !part.phase.is_script());
    let (name, time) = parts
        .map(|part| {
            let name = match part.phase {
                Phase::Download => "Downloading",
                Phase::Paint => "Painting",
                other => other.label(),
            };
            (name, part.time.median)
        })
        .chain([script])
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or(script);
    let share = match (load.share(time) * 100.0).round() as u32 {
        48..=52 => "half".to_string(),
        share => format!("{share}%"),
    };
    let title = format!("{name} is {share} of the load time");

    let mut facts = vec![
        Fact::measured(
            match load.shows_content {
                true => format!(
                    "The largest thing on {} appeared after {}. Half of the loads took between \
                     {} and {}.",
                    load.page,
                    milliseconds(load.until.median),
                    milliseconds(load.until.low),
                    milliseconds(load.until.high)
                ),
                false => format!(
                    "{} shows nothing, so this is until it and its scripts had loaded.",
                    load.page
                ),
            },
            format!("{}, {}", load.conditions(), load.browser),
        ),
        Fact::derived(format!("{title}."), LARGEST_PART),
        Fact::measured(
            format!("{} had been asked for by then.", bytes(load.first_bytes())),
            "as it crossed the network, compressed with gzip",
        ),
    ];
    if let Some(script) = &load.stand_in {
        facts.push(Fact::measured(
            format!(
                "There is no page in the built folder, so an empty one that loads {script} was \
                 measured. A real page does more than this."
            ),
            "the built folder",
        ));
    }
    if !load.elsewhere.is_empty() {
        facts.push(Fact::measured(
            format!(
                "The page also asks other servers for {}. That was blocked, so a visitor waits \
                 for it and this does not.",
                match load.elsewhere.len() {
                    1 => "one file".to_string(),
                    n => format!("{n} files"),
                }
            ),
            load.elsewhere.join(", "),
        ));
    }
    if let Some(limit) = load.limit_ms {
        facts.push(Fact::measured(
            match load.is_too_slow() {
                Some(true) => format!("Over your limit of {}.", milliseconds(limit)),
                _ => format!("Not clearly over your limit of {}.", milliseconds(limit)),
            },
            "[load] limit-ms in binmap.toml",
        ));
    }
    Case {
        id: "load".into(),
        group: Group::Load,
        subject: Subject::Load,
        title,
        figure: milliseconds(load.until.median),
        unit: format!(
            "until the page {}, ±{}",
            if load.shows_content { "shows its content" } else { "has loaded" },
            milliseconds(load.until.half())
        ),
        cost: "Nothing has been changed. This is a measurement.".into(),
        proof: Proof::Measured,
        facts,
    }
}

fn slower(profile: &ProfileReport) -> Vec<Case> {
    let Some(comparison) = &profile.comparison else { return Vec::new() };
    let yours =
        |name: &str| profile.hot.iter().any(|hot| hot.yours && hot.function.as_str() == name);
    let mut worse: Vec<_> = comparison.significant().filter(|change| change.delta() > 0).collect();
    // The reader can edit their own code, so theirs comes first.
    worse.sort_by_key(|change| (!yours(&change.function), -change.delta()));

    worse
        .into_iter()
        .take(PER_KIND)
        .map(|change| {
            let points = profile.share(change.after) - profile.share(change.before);
            let (figure, unit) = match comparison.basis {
                Basis::Time => {
                    let whole = comparison.baseline_samples.max(1) as f64;
                    (
                        format!("+{:.1}%", change.delta() as f64 * 100.0 / whole),
                        "of the whole run's CPU time, since the baseline".to_string(),
                    )
                }
                Basis::Share => (
                    format!("+{:.1} points", points * 100.0),
                    "share of CPU time, since the baseline".to_string(),
                ),
            };
            let mut facts = vec![
                Fact::measured(
                    format!(
                        "{} took {} samples before and {} now.",
                        change.function, change.before, change.after
                    ),
                    profile.describe(),
                ),
                Fact::derived(
                    "The difference is larger than sampling error.",
                    crate::profile::DELTA_RULE,
                ),
            ];
            if comparison.basis == Basis::Share {
                facts.push(Fact::measured(
                    comparison.basis.describe(),
                    "how both profiles were taken",
                ));
            }
            Case {
                id: format!("slower-{}", change.function),
                group: Group::Slower,
                subject: Subject::Slowdown { function: change.function.clone() },
                title: format!("{} got slower", short_path(&change.function)),
                figure,
                unit,
                cost: "Not known. This shows where the time went, and does not suggest a fix."
                    .into(),
                proof: Proof::Unproven,
                facts,
            }
        })
        .collect()
}

/// The smallest build that passed, and the smaller one that did not.
fn settings(sweep: &SweepSummary, applied: Option<&str>) -> Vec<Case> {
    // Leaving out .NET makes a folder small by asking for it somewhere else.
    // That is for who ships it to choose, and not a better way to do the same.
    let needs_net = |m: &Measurement| {
        m.settings.iter().any(|(axis, value)| axis == "publish" && value == "framework-dependent")
    };
    let today = sweep.measured.iter().find(|m| m.flags.is_empty());
    let as_before = |m: &&Measurement| !needs_net(m) || today.is_none_or(needs_net);
    let smallest = |passing: bool| {
        sweep
            .measured
            .iter()
            .filter(as_before)
            .filter(|m| m.built && m.passed() == passing)
            .filter(|m| m.size_delta.is_some_and(|delta| delta < 0))
            .min_by_key(|m| m.size_bytes)
    };
    let worth_it = |m: &&Measurement| match sweep.product {
        Product::Program => true,
        Product::Page | Product::Folder => {
            let whole = sweep.baseline_bytes.unwrap_or(0) as f64;
            let saved = m.size_delta.unwrap_or(0).unsigned_abs();
            saved as f64 >= whole * WORTH_REBUILDING_SHARE
        }
    };
    // What a page's settings give up is mostly visitors. Nobody should be told
    // to lose some for what is too little to rebuild for.
    let nearly = |least: &Measurement| {
        let slack = sweep.baseline_bytes.unwrap_or(0) as f64 * WORTH_REBUILDING_SHARE;
        let limit = least.size_bytes.unwrap_or(0) as f64 + slack;
        sweep
            .measured
            .iter()
            .filter(as_before)
            .filter(|m| m.built && m.passed() && m.size_delta.is_some_and(|delta| delta < 0))
            .filter(|m| m.size_bytes.is_some_and(|size| (size as f64) < limit))
            .min_by_key(|m| (m.gives_up.len(), m.size_bytes))
    };
    let best = smallest(true).filter(worth_it).and_then(|least| match sweep.product {
        Product::Program => Some(least),
        Product::Page | Product::Folder => nearly(least).filter(worth_it).or(Some(least)),
    });
    let proof = match sweep.product {
        Product::Program if best.is_some_and(|m| m.by_hand.is_some()) => Proof::ByHand,
        Product::Program => Proof::Proven,
        Product::Folder if best.is_some_and(was_tested) => Proof::ByHand,
        Product::Page | Product::Folder => Proof::Untried,
    };
    let mut cases = Vec::new();

    if let Some(done) = applied.and_then(|id| sweep.measured.iter().find(|m| m.id == id)) {
        cases.push(setting_case(sweep, done, Proof::Applied));
    }
    let same = |m: &Measurement| applied == Some(m.id.as_str());
    let beats_applied = |m: &Measurement| {
        let done = applied.and_then(|id| sweep.measured.iter().find(|m| m.id == id));
        done.is_none_or(|done| m.size_bytes < done.size_bytes)
    };
    if let Some(best) = best.filter(|m| !same(m) && beats_applied(m)) {
        cases.push(setting_case(sweep, best, proof));
    }
    if let Some(near) = smallest(false)
        && best.is_none_or(|best| near.size_bytes < best.size_bytes)
        && let Some(gate) = near.rejected_by()
    {
        cases.push(setting_case(sweep, near, Proof::Failed(gate)));
    }
    cases
}

fn setting_case(sweep: &SweepSummary, m: &Measurement, proof: Proof) -> Case {
    let delta = m.size_delta.unwrap_or(0);
    let saved = bytes(delta.unsigned_abs());
    let percent = sweep
        .baseline_bytes
        .filter(|baseline| *baseline > 0)
        .map(|baseline| format!("{:.0}% smaller", -delta as f64 * 100.0 / baseline as f64));

    let mut facts = Vec::new();
    if let (Some(before), Some(after)) = (sweep.baseline_bytes, m.size_bytes) {
        facts.push(Fact::measured(
            match sweep.product {
                Product::Program => {
                    format!(
                        "The file is {} now and {} with these settings.",
                        bytes(before),
                        bytes(after)
                    )
                }
                Product::Folder => format!(
                    "Everything it ships as is {} now and {} published this way.",
                    bytes(before),
                    bytes(after)
                ),
                Product::Page => format!(
                    "A first visit downloads {} of script and style with your build command, and \
                     {} with these settings.",
                    bytes(before),
                    bytes(after)
                ),
            },
            m.flags.clone(),
        ));
    }
    facts.extend(m.gates.outcomes.iter().filter(|outcome| outcome.result.is_failure()).map(
        |outcome| {
            Fact::measured(
                format!("{} failed.", outcome.gate.label()),
                first_line(&outcome.detail).to_string(),
            )
        },
    ));
    facts.extend(m.gates.caveats().into_iter().map(|c| Fact::measured(c, "a limit of the check")));

    let (group, title) = match &proof {
        Proof::Applied => (Group::Done, format!("Build settings that save {saved}")),
        Proof::Failed(_) => {
            let smaller = match sweep.product {
                Product::Folder => "Smaller another way",
                _ => "Smaller settings",
            };
            (Group::DidNotHold, format!("{smaller}, but {}", failure_words(m)))
        }
        _ if sweep.product == Product::Folder => {
            (Group::Better, format!("Publishing it another way saves {saved}"))
        }
        _ => (Group::Better, format!("Your build settings leave {saved} on the table")),
    };
    Case {
        id: format!("settings-{}", m.id),
        group,
        subject: Subject::Settings { configuration: m.id.clone() },
        title,
        figure: signed_bytes(delta),
        unit: match (percent, sweep.product) {
            (Some(percent), Product::Program | Product::Folder) => percent,
            (Some(percent), Product::Page) => format!("of the first download, {percent}"),
            (None, _) => "file size".into(),
        },
        cost: cost_of(sweep, m),
        proof,
        facts,
    }
}

fn first_line(text: &str) -> &str {
    text.lines().find(|line| !line.trim().is_empty()).unwrap_or(text).trim()
}

fn failure_words(m: &Measurement) -> &'static str {
    match m.rejected_by() {
        Some(Gate::TestsPass) => "your tests fail",
        Some(Gate::BenchmarkNotWorse) => "it runs slower",
        Some(Gate::NoNewWarnings) => "new warnings appear",
        Some(Gate::MiriClean) => "the sanitizer objects",
        Some(Gate::Builds) => "it does not build cleanly",
        Some(Gate::SizeNotWorse) | None => "a check failed",
    }
}

/// Whether the user's own check ran on this build and passed.
fn was_tested(m: &Measurement) -> bool {
    m.gates.outcome(Gate::TestsPass).is_some_and(|tests| tests.result == GateResult::Passed)
}

/// What a configuration gives up, from its own settings and measurements.
pub fn cost_of(sweep: &SweepSummary, m: &Measurement) -> String {
    if !m.built {
        return "It cannot be used, so there is nothing to weigh up.".into();
    }
    if sweep.product == Product::Page {
        let mut costs = m.gives_up.clone();
        costs.push("Nothing has run this build. Try the page before you ship it.".into());
        return costs.join(" ");
    }
    if sweep.product == Product::Folder {
        let mut costs = m.gives_up.clone();
        let tests = m.gates.outcome(Gate::TestsPass).map(|tests| &tests.result);
        if !matches!(tests, Some(GateResult::Passed | GateResult::Failed)) {
            costs.push("Nothing has run this build. Try the program before you ship it.".into());
        }
        costs.extend(m.build_time_nanos.map(|took| format!("Building takes {}.", duration(took))));
        return costs.join(" ");
    }
    let set = |axis: &str| {
        m.settings.iter().find(|(name, _)| name == axis).map(|(_, value)| value.as_str())
    };
    let mut costs = Vec::new();
    if set("panic") == Some("abort") {
        costs.push("A panic ends the program instead of unwinding.".to_string());
    }
    if set("panic") == Some("immediate-abort") {
        costs.push(
            "A panic ends the program at once and prints nothing, not even where it was. \
             It needs the nightly compiler, so part of the difference may be the compiler's. \
             Tests cannot be built this way, so yours ran with the ordinary standard library."
                .to_string(),
        );
    }
    if set("strip").is_some_and(|value| value != "none" && value != "false") {
        costs.push("Crash reports lose their function names.".into());
    }
    match (m.runtime_nanos, sweep.noise_floor) {
        (Some(nanos), _) => costs.push(format!("Your benchmark takes {}.", duration(nanos))),
        (None, _) => {
            costs.push("Speed was not checked, because no benchmark is declared.".into());
        }
    }
    match m.build_time_nanos {
        Some(nanos) => costs.push(format!("Building takes {}.", duration(nanos))),
        None => costs.push("Build time was not measured.".into()),
    }
    costs.join(" ")
}

fn copies(attribution: &Attribution, own: &[String]) -> Vec<Case> {
    let floor =
        WORTH_COLLAPSING.max((attribution.attributed_bytes as f64 * WORTH_COLLAPSING_SHARE) as u64);
    let mut found: Vec<_> = attribution
        .monomorphizations
        .iter()
        // Only what the reader can edit. Nobody is going to rewrite `Vec`.
        .filter(|m| belongs_to(&m.generic_path, own) && m.collapsible_bytes() >= floor)
        .collect();
    found.sort_by_key(|m| std::cmp::Reverse(m.collapsible_bytes()));

    found
        .into_iter()
        .take(PER_KIND)
        .map(|m| Case {
            id: format!("copies-{}", m.generic_path),
            group: Group::Better,
            subject: Subject::Copies { generic: m.generic_path.clone() },
            title: format!(
                "{} is compiled {} times",
                short_path(&m.generic_path),
                m.instantiations
            ),
            figure: signed_bytes(-(m.collapsible_bytes() as i64)),
            unit: "at most, if one copy did the work".into(),
            cost: "One shared copy usually adds an indirect call each time it is used. \
                   Not measured here."
                .into(),
            proof: Proof::Unproven,
            facts: vec![
                Fact::measured(
                    format!("{} copies take {}.", m.instantiations, bytes(m.total_bytes)),
                    "the symbol table",
                ),
                Fact::derived(
                    "The most that can go is everything but the largest copy.",
                    "one copy has to stay",
                ),
            ],
        })
        .collect()
}

/// What a page or a folder carries that it may not need, the heaviest first.
fn weight(attribution: &Attribution) -> Vec<Case> {
    let remarks = attribution.remarks.iter().take(PER_KIND);
    remarks
        .map(|remark| {
            let mut facts = vec![Fact::derived(remark.detail.clone(), &remark.rule)];
            let region = attribution.regions.iter().find(|r| Some(&r.name) == remark.area.as_ref());
            if let Some(chain) = region.map(|r| &r.brought_in_by).filter(|chain| chain.len() > 1) {
                facts.push(Fact::measured(
                    format!("It is here because {}.", chain.join(" imports ")),
                    "the imports your bundler recorded",
                ));
            }
            Case {
                id: format!("weight-{}", remark.id),
                group: Group::Better,
                subject: Subject::Weight { area: remark.area.clone() },
                title: remark.title.clone(),
                figure: signed_bytes(-(remark.saves_at_most as i64)),
                unit: match attribution.files {
                    // Removing files changes the others a little too.
                    Some(_) => "about, going by the size of the files".into(),
                    None => "at most, before compression".into(),
                },
                cost: remark.cost.clone(),
                proof: Proof::Unproven,
                facts,
            }
        })
        .collect()
}

fn unchecked(readings: &Readings, can: &Capabilities) -> Vec<Question> {
    [
        (Question::Crash, Capability::CrashAnalysis, readings.crash.is_none()),
        (Question::Speed, Capability::PerformanceAttribution, readings.profile.is_none()),
        (Question::Load, Capability::LoadTime, readings.load.is_none()),
        (Question::Size, Capability::SizeAttribution, readings.attribution.is_none()),
        (Question::Settings, Capability::ConfigurationSweep, readings.sweep.is_none()),
    ]
    .into_iter()
    .filter(|(_, capability, unknown)| *unknown && can.has(*capability))
    .map(|(question, ..)| question)
    .collect()
}

fn headline(cases: &[Case], readings: &Readings) -> String {
    let count = |group| cases.iter().filter(|case| case.group == group).count();
    let mut parts = Vec::new();
    match count(Group::Broken) {
        0 => {}
        1 => parts.push("one crash".to_string()),
        n => parts.push(format!("{n} crashes")),
    }
    match count(Group::Slower) {
        0 => {}
        1 => parts.push("one slowdown".to_string()),
        n => parts.push(format!("{n} slowdowns")),
    }
    if let Some(load) = readings.load {
        parts.push(format!("{} to load the page", milliseconds(load.until.median)));
    }
    let better = |proven: bool| {
        cases.iter().filter(|case| case.group == Group::Better).find(|case| {
            matches!(case.proof, Proof::Proven | Proof::ByHand | Proof::Untried) == proven
        })
    };
    if let Some(case) = better(true) {
        parts.push(format!("{} to save", case.figure.trim_start_matches('−')));
    } else if let Some(case) = better(false) {
        let what = match case.subject {
            Subject::Weight { .. } if readings.attribution.is_some_and(|a| a.files.is_some()) => {
                "files it may not need"
            }
            Subject::Weight { .. } => "code the page may not need",
            _ => "repeated code",
        };
        parts.push(format!("up to {} of {what}", case.figure.trim_start_matches('−')));
    }

    let looked = readings.attribution.is_some()
        || readings.sweep.is_some()
        || readings.profile.is_some()
        || readings.crash.is_some()
        || readings.load.is_some();
    let sentence = match parts.as_slice() {
        [] if looked => return "Nothing to fix in what was checked".into(),
        [] => return "Nothing has been checked yet".into(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    capitalised(&sentence)
}

/// The first line of a text, and no more of it than fits a title.
fn cut_to_a_title(text: &str) -> String {
    const LONGEST: usize = 90;
    let first = text.lines().next().unwrap_or_default();
    let cut = first.char_indices().nth(LONGEST).map_or(first.len(), |(end, _)| end);
    if cut == text.len() { text.to_string() } else { format!("{}…", first[..cut].trim_end()) }
}

pub fn capitalised(sentence: &str) -> String {
    let mut letters = sentence.chars();
    letters.next().map(|c| c.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn scores(readings: &Readings, can: &Capabilities) -> Vec<Score> {
    let blank = |label, note: &str| Score {
        label,
        value: "Not checked".into(),
        note: note.into(),
        better: None,
        bars: None,
    };
    let mut scores = Vec::new();

    if can.has(Capability::SizeAttribution) || can.has(Capability::ConfigurationSweep) {
        scores.push(match (readings.attribution, readings.earlier, readings.sweep) {
            (Some(now), Some(before), _) => {
                let change = now.attributed_bytes as i64 - before.attributed_bytes as i64;
                Score {
                    label: "Size",
                    value: bytes(now.attributed_bytes),
                    note: match change {
                        0 => "No change".into(),
                        _ => format!(
                            "{}, was {}",
                            signed_bytes(change),
                            bytes(before.attributed_bytes)
                        ),
                    },
                    better: (change != 0).then_some(change < 0),
                    bars: Some((before.attributed_bytes as f64, now.attributed_bytes as f64)),
                }
            }
            (Some(now), None, sweep) => Score {
                label: "Size",
                value: bytes(now.attributed_bytes),
                note: match (&now.delivered, sweep.and_then(|sweep| sweep.baseline_bytes)) {
                    _ if now.files.is_some() => {
                        let files = now.files.unwrap_or_default();
                        format!(
                            "{}, everything it ships as",
                            crate::map::counted(files.into(), "file")
                        )
                    }
                    (Some(sent), _) => {
                        format!("{} to download first, compressed", bytes(sent.first))
                    }
                    (None, Some(file)) => format!("Code and data, in a {} file", bytes(file)),
                    (None, None) => "Code and data, without debug info".into(),
                },
                better: None,
                bars: None,
            },
            (None, _, Some(SweepSummary { baseline_bytes: Some(baseline), product, .. })) => {
                Score {
                    label: "Size",
                    value: bytes(*baseline),
                    note: match product {
                        Product::Program => "The file on disk".into(),
                        Product::Page => "Downloaded first, compressed".into(),
                        Product::Folder => "Everything it ships as".into(),
                    },
                    better: None,
                    bars: None,
                }
            }
            _ if can.is_read_as_built() => blank("Size", "Reads what you built"),
            _ => blank("Size", "Takes one build"),
        });
    }
    if can.has(Capability::PerformanceAttribution) {
        scores.push(readings.profile.map_or_else(|| blank("CPU time", "Runs your program"), cpu));
    }
    if can.has(Capability::LoadTime) {
        let score = |label, value: String, note: String| Score {
            label,
            value,
            note,
            better: None,
            bars: None,
        };
        scores.extend(match readings.load {
            None => vec![blank("Load time", "Opens it in Chrome")],
            Some(load) => vec![
                score(
                    "Load time",
                    milliseconds(load.until.median),
                    format!("±{}", milliseconds(load.until.half())),
                ),
                score("First download", bytes(load.first_bytes()), "Asked for by then".into()),
                score("JavaScript", milliseconds(load.script_ms()), "Of the load time".into()),
            ],
        });
    }
    // Nothing here runs a page's tests.
    if can.has(Capability::ConfigurationSweep) && !can.is_a_page() {
        let tests = readings.sweep.and_then(|sweep| {
            let verdicts: Vec<&GateResult> = sweep
                .measured
                .iter()
                .filter_map(|m| m.gates.outcome(Gate::TestsPass))
                .map(|outcome| &outcome.result)
                .filter(|result| matches!(result, GateResult::Passed | GateResult::Failed))
                .collect();
            (!verdicts.is_empty()).then(|| {
                let passed = verdicts.iter().filter(|r| ***r == GateResult::Passed).count();
                Score {
                    label: "Tests",
                    value: if passed > 0 { "Pass".into() } else { "Fail".into() },
                    note: format!("Under {passed} of {} build settings", verdicts.len()),
                    better: (passed == 0).then_some(false),
                    bars: None,
                }
            })
        });
        let how = match can.has(Capability::DeploymentSize) {
            true => "Say how in [test] in binmap.toml",
            false => "Run with the build settings",
        };
        scores.push(tests.unwrap_or_else(|| blank("Tests", how)));
    }
    if can.has(Capability::CrashAnalysis) {
        scores.push(match readings.crash {
            Some(crash) => Score {
                label: "Crashes",
                value: "1 report".into(),
                note: crash.title.clone(),
                better: Some(false),
                bars: None,
            },
            None => Score { value: "None given".into(), ..blank("Crashes", "Needs a core dump") },
        });
    }
    scores
}

fn cpu(profile: &ProfileReport) -> Score {
    let spent = |samples: u64| duration(samples * profile.interval_micros * 1_000);
    let now = spent(profile.samples);
    if !profile.has_enough_samples() {
        return Score {
            label: "CPU time",
            value: "Too short".into(),
            note: format!(
                "Only {}. It needs a longer workload",
                crate::map::counted(profile.samples, "sample")
            ),
            better: None,
            bars: None,
        };
    }
    match &profile.comparison {
        // Only two runs that finished say anything about how long it takes.
        Some(comparison) if comparison.basis == Basis::Time => {
            let before = comparison.baseline_samples;
            // Two counts, each with the error of a count.
            let error = ((before + profile.samples) as f64).sqrt();
            let least = before.max(profile.samples) as f64 * crate::profile::RUN_TO_RUN;
            let real = profile.samples.abs_diff(before) as f64 > (2.0 * error).max(least);
            let percent = (profile.samples as f64 - before as f64) * 100.0 / before.max(1) as f64;
            Score {
                label: "CPU time",
                value: now,
                note: if real {
                    let word = if percent > 0.0 { "slower" } else { "faster" };
                    format!("{:.1}% {word}, one run each", percent.abs())
                } else {
                    format!("No real change, was {}", spent(before))
                },
                better: real.then_some(percent < 0.0),
                bars: Some((before as f64, profile.samples as f64)),
            }
        }
        _ => Score {
            label: "CPU time",
            value: now,
            note: if profile.exited { "One whole run" } else { "Sampled, then stopped" }.into(),
            better: None,
            bars: None,
        },
    }
}

fn time_moved(profile: &ProfileReport) -> Vec<Moved> {
    let Some(comparison) = &profile.comparison else { return Vec::new() };
    let mut changes: Vec<_> = comparison.significant().collect();
    changes.sort_by_key(|change| std::cmp::Reverse(change.delta().unsigned_abs()));
    let biggest = changes.first().map_or(1, |c| c.delta().unsigned_abs()).max(1) as f64;
    changes
        .into_iter()
        .take(PER_KIND)
        .map(|change| Moved {
            name: change.function.clone(),
            change: profile.amount(change),
            weight: change.delta().unsigned_abs() as f64 / biggest,
            worse: change.delta() > 0,
        })
        .collect()
}

/// How many bytes each area of the program gained or lost. Areas that did not
/// change are left out; one that is gone counts as having shrunk to nothing.
pub fn region_changes(before: &Attribution, now: &Attribution) -> Vec<(String, i64)> {
    // A session from before there were regions still has crates to compare.
    let areas = |from: &Attribution| -> std::collections::BTreeMap<String, i64> {
        if before.regions.is_empty() || now.regions.is_empty() {
            from.crates.iter().map(|group| (group.key.clone(), group.bytes as i64)).collect()
        } else {
            from.regions.iter().map(|area| (area.name.clone(), area.bytes as i64)).collect()
        }
    };
    let mut changes = areas(now);
    for (name, bytes) in areas(before) {
        *changes.entry(name).or_default() -= bytes;
    }
    changes.into_iter().filter(|(_, change)| *change != 0).collect()
}

fn size_moved(before: &Attribution, now: &Attribution) -> Vec<Moved> {
    let mut changes = region_changes(before, now);
    changes.sort_by_key(|(_, change)| std::cmp::Reverse(change.unsigned_abs()));
    let biggest = changes.first().map_or(1, |(_, change)| change.unsigned_abs()).max(1) as f64;
    changes
        .into_iter()
        .take(PER_KIND)
        .map(|(name, change)| Moved {
            name,
            change: signed_bytes(change),
            weight: change.unsigned_abs() as f64 / biggest,
            worse: change > 0,
        })
        .collect()
}

#[cfg(test)]
mod tests;
