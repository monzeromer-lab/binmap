//! What a CPU profile looks like to the interface (`F3.2`–`F3.4`, `U3.1`).
//!
//! Here rather than in `binmap-perf` for the reason `crash.rs` gives: the
//! interface may depend on this crate and not on one that samples processes.
//!
//! The statistics live here too, and `binmap-perf` calls them. A profile is
//! compared twice — by the acceptance harness, from raw stacks, and by the
//! engine, from two saved reports — and two copies of "is this difference
//! real" would eventually give two answers.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Below this many samples a profile is reported as indicative, not ranked.
pub const TOO_FEW: u64 = 500;

/// The standard error on a count of `count` out of `total` samples.
///
/// Sampling is a binomial process, so this is `sqrt(k(n-k)/n)`.
pub fn standard_error(count: u64, total: u64) -> f64 {
    if total == 0 || count > total {
        return 0.0;
    }
    let (k, n) = (count as f64, total as f64);
    (k * (n - k) / n).sqrt()
}

/// Whether a function belongs to one of the crates the user wrote.
///
/// A method is spelled `<app::Thing as Trait>::run`, so a plain prefix check
/// files every trait implementation under somebody else.
pub fn belongs_to(function: &str, own: &[String]) -> bool {
    let path = function.trim_start_matches(['<', '&', '*']).trim_start_matches("mut ");
    own.iter().any(|name| path.strip_prefix(name.as_str()).is_some_and(|r| r.starts_with("::")))
}

/// What a difference between two profiles is a difference *of*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Basis {
    /// Both programs ran to completion, so a sample count is an amount of CPU
    /// time and the counts compare directly.
    Time,
    /// At least one was stopped by the clock. Its samples say how the time was
    /// divided and nothing about how much work was done, so only shares
    /// compare — and a share can fall because something else rose.
    Share,
}

impl Basis {
    pub fn describe(self) -> &'static str {
        match self {
            Basis::Time => "Both runs finished on their own, so more samples means more CPU time.",
            Basis::Share => {
                "The program was still running when sampling stopped, so this compares shares of \
                 time. A function's share can fall only because another's rose."
            }
        }
    }
}

/// How one function changed between two profiles (`F3.4`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub function: String,
    pub before: u64,
    pub after: u64,
    /// `None` when the difference is inside sampling error — which is not the
    /// same as zero, and reporting it as zero would make noise look like
    /// stability.
    pub significant_delta: Option<i64>,
}

impl Change {
    pub fn delta(&self) -> i64 {
        self.after as i64 - self.before as i64
    }

    pub fn is_significant(&self) -> bool {
        self.significant_delta.is_some()
    }

    pub fn describe(&self) -> String {
        match self.significant_delta {
            Some(delta) if delta > 0 => {
                format!("{} got slower: {} → {} samples", self.function, self.before, self.after)
            }
            Some(_) => {
                format!("{} got faster: {} → {} samples", self.function, self.before, self.after)
            }
            None => format!(
                "{}: {} → {} samples, which is inside sampling error — not a change",
                self.function, self.before, self.after
            ),
        }
    }
}

/// How [`significant_delta`] decides, as a reader is told it.
pub const DELTA_RULE: &str = "a difference larger than chance gives when this many functions are \
                              compared: at least two standard errors, and where whole runs are \
                              compared, at least a twentieth";

/// Two runs of one program do not take the same time, whatever is sampled:
/// the machine is never twice in the same state. One run of each says nothing
/// about by how much, so this is a guess, and on the careful side.
pub const RUN_TO_RUN: f64 = 0.05;

/// The difference between two counts, where it is bigger than their error.
///
/// Both counts carry their own error, so it is the combined one that has to be
/// cleared. Two of them is the ~95% convention the sweep's noise floor uses,
/// and it is enough for one comparison. `compared` is how many are being made
/// at once: one in twenty clears two errors by luck, so a profile with three
/// hundred functions would report fifteen changes between two runs of the same
/// program. The bar is where the luckiest of that many would land.
///
/// What the error is depends on `basis`. A share of a fixed number of looks
/// has a binomial's. An amount of time has a count's, because the total moves
/// too: a function that is nearly all of the program would otherwise seem to
/// have no error at all.
pub fn significant_delta(
    basis: Basis,
    before: u64,
    before_total: u64,
    after: u64,
    after_total: u64,
    compared: usize,
) -> Option<i64> {
    let (error, least) = match basis {
        Basis::Share => {
            (standard_error(before, before_total).hypot(standard_error(after, after_total)), 0.0)
        }
        Basis::Time => (((before + after) as f64).sqrt(), before.max(after) as f64 * RUN_TO_RUN),
    };
    let bar = (2.0 * (compared.max(1) as f64).ln()).sqrt().max(2.0);
    (before.abs_diff(after) as f64 > (bar * error.max(1.0)).max(least))
        .then(|| after as i64 - before as i64)
}

/// Compare two owner rankings, biggest regression first (`F3.4`).
pub fn compare(
    basis: Basis,
    before: &[(String, u64)],
    before_total: u64,
    after: &[(String, u64)],
    after_total: u64,
) -> Vec<Change> {
    let left: BTreeMap<&str, u64> = before.iter().map(|(n, c)| (n.as_str(), *c)).collect();
    let right: BTreeMap<&str, u64> = after.iter().map(|(n, c)| (n.as_str(), *c)).collect();
    let names: BTreeSet<&str> = left.keys().chain(right.keys()).copied().collect();
    let compared = names.len();

    let mut changes: Vec<Change> = names
        .into_iter()
        .map(|name| {
            let first = left.get(name).copied().unwrap_or(0);
            let second = right.get(name).copied().unwrap_or(0);
            Change {
                function: name.to_string(),
                before: first,
                after: second,
                significant_delta: significant_delta(
                    basis,
                    first,
                    before_total,
                    second,
                    after_total,
                    compared,
                ),
            }
        })
        .collect();
    changes.sort_by_key(|change| std::cmp::Reverse(change.significant_delta.unwrap_or(0)));
    changes
}

/// One row of the hot-function table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HotFunction {
    pub function: String,
    /// The function this code physically lives in. Different from `function`
    /// only when it was inlined, and then it is the one a reader can edit.
    pub owner: String,
    pub file: Option<String>,
    /// The line most of its samples landed on.
    pub line: Option<u32>,
    pub self_samples: u64,
    pub total_samples: u64,
    pub inlined: bool,
    /// Whether the code is in a crate the user wrote.
    pub yours: bool,
}

/// One bar of the flamegraph.
///
/// The tree is kept flattened in depth-first order rather than nested. A
/// recursive program nests thousands deep, and a nested form would fail to
/// read back from a saved session at `serde_json`'s recursion limit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlameFrame {
    pub depth: usize,
    /// Where the bar begins, in samples from the left edge.
    pub start: u64,
    pub samples: u64,
    pub self_samples: u64,
    pub function: String,
    pub inlined: bool,
    pub yours: bool,
    /// Against the baseline, where the difference clears sampling error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<i64>,
}

/// One line of source, and how many samples landed on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLine {
    pub number: u32,
    pub text: String,
    pub samples: u64,
}

/// A function's source with its samples beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub function: String,
    pub file: String,
    pub lines: Vec<SourceLine>,
    /// Why there is no source, when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// A metric a reader would expect and this profile does not have.
///
/// Listed rather than left out: an absent number reads as "nothing to see",
/// and the truth is that nothing looked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unmeasured {
    pub metric: String,
    pub because: String,
}

/// This profile against an earlier one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub basis: Basis,
    pub baseline_taken_unix: u64,
    pub baseline_commit: Option<String>,
    pub baseline_samples: u64,
    /// Every function in either, biggest regression first.
    pub changes: Vec<Change>,
}

impl Comparison {
    pub fn significant(&self) -> impl Iterator<Item = &Change> {
        self.changes.iter().filter(|change| change.is_significant())
    }
}

/// Everything the Perf view renders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileReport {
    pub target: String,
    /// What was run, as a user would type it.
    pub command: String,
    /// How it was built, because a profile of a different build is a profile
    /// of a different program.
    pub build: String,
    pub taken_unix: u64,
    pub commit: Option<String>,
    /// Samples of threads that were on a CPU.
    pub samples: u64,
    /// Times a thread was looked at and was waiting instead.
    pub waiting_samples: u64,
    pub threads: usize,
    pub interval_micros: u64,
    pub duration_millis: u64,
    /// Whether the program finished before sampling did.
    pub exited: bool,
    /// Samples that resolved to no function at all.
    pub unresolved_samples: u64,
    /// Hottest by self time first.
    pub hot: Vec<HotFunction>,
    /// Self samples by the function that physically owns them.
    pub owners: Vec<(String, u64)>,
    /// With inline frames expanded: what the program says.
    pub logical: Vec<FlameFrame>,
    /// Without: what the processor did.
    pub physical: Vec<FlameFrame>,
    pub listings: Vec<Listing>,
    pub unmeasured: Vec<Unmeasured>,
    #[serde(default)]
    pub comparison: Option<Comparison>,
}

impl ProfileReport {
    pub fn share(&self, samples: u64) -> f64 {
        if self.samples == 0 { 0.0 } else { samples as f64 / self.samples as f64 }
    }

    /// What share of *its* run a count from before was.
    pub fn share_before(&self, samples: u64) -> f64 {
        match &self.comparison {
            // Counts from before were brought to the size of this run.
            Some(Comparison { basis: Basis::Time, baseline_samples: whole, .. }) if *whole > 0 => {
                samples as f64 / *whole as f64
            }
            _ => self.share(samples),
        }
    }

    /// How much a change is, in what the two runs can be compared by.
    pub fn amount(&self, change: &Change) -> String {
        let (amount, unit) = match &self.comparison {
            Some(Comparison { basis: Basis::Time, baseline_samples: whole, .. }) => {
                (change.delta() as f64 / (*whole).max(1) as f64, "% of the run")
            }
            _ => (self.share(change.after) - self.share(change.before), " points"),
        };
        let sign = if amount < 0.0 { "−" } else { "+" };
        format!("{sign}{:.1}{unit}", amount.abs() * 100.0)
    }

    /// The ± beside a share, at two standard errors.
    pub fn margin(&self, samples: u64) -> f64 {
        if self.samples == 0 {
            return 0.0;
        }
        2.0 * standard_error(samples, self.samples) / self.samples as f64
    }

    pub fn has_enough_samples(&self) -> bool {
        self.samples >= TOO_FEW
    }

    pub fn graph(&self, logical: bool) -> &[FlameFrame] {
        if logical { &self.logical } else { &self.physical }
    }

    pub fn listing(&self, function: &str) -> Option<&Listing> {
        self.listings.iter().find(|listing| listing.function == function)
    }

    /// What the view opens on: the hottest function the reader can edit.
    pub fn first_of_yours(&self) -> Option<&HotFunction> {
        let owner = self
            .owners
            .iter()
            .find(|(name, _)| self.hot.iter().any(|hot| &hot.function == name && hot.yours))?;
        self.hot.iter().find(|hot| hot.function == owner.0)
    }

    /// What to know before reading the numbers, most important first.
    pub fn caveats(&self) -> Vec<String> {
        let mut caveats = Vec::new();
        if !self.has_enough_samples() {
            let planned = self.duration_millis * 1_000 / self.interval_micros.max(1);
            let cause = if self.exited {
                format!("the program finished after {} ms", self.duration_millis)
            } else if self.waiting_samples > self.samples {
                "the program was mostly waiting".to_string()
            } else {
                // Ours to own: blaming the program would send the reader to
                // look for a wait that is not there.
                format!("Binmap managed only {} of {planned} looks at it", self.samples)
            };
            caveats.push(format!(
                "{} samples is fewer than {TOO_FEW} — too few to rank functions against each \
                 other. The reason is that {cause}. Give it a longer workload with `[perf] \
                 arguments` in binmap.toml.",
                self.samples
            ));
        }
        let looks = self.samples + self.waiting_samples;
        if looks > 0 && self.waiting_samples > self.samples {
            caveats.push(format!(
                "Its threads were waiting, not computing, in {:.0}% of looks. This profile shows \
                 only where CPU time went, so it cannot explain the waiting.",
                self.waiting_samples as f64 * 100.0 / looks as f64
            ));
        }
        if self.samples > 0 && self.share(self.unresolved_samples) > 0.05 {
            caveats.push(format!(
                "{:.0}% of samples resolved to no function and are missing from the table below.",
                self.share(self.unresolved_samples) * 100.0
            ));
        }
        caveats
    }

    pub fn describe(&self) -> String {
        format!(
            "{} samples over {:.1} s, {} thread{}",
            self.samples,
            self.duration_millis as f64 / 1_000.0,
            self.threads,
            if self.threads == 1 { "" } else { "s" }
        )
    }

    /// Fill in what changed since `baseline`.
    pub fn compare_with(&mut self, baseline: &ProfileReport) {
        let basis = if self.exited && baseline.exited { Basis::Time } else { Basis::Share };
        // A share comparison rescales the baseline to this profile's size, so
        // the counts shown are of the same whole. The error is taken on the
        // unscaled counts' own proportions, which rescaling preserves.
        let scale = |count: u64| match basis {
            Basis::Share if baseline.samples > 0 => {
                (count as f64 * self.samples as f64 / baseline.samples as f64).round() as u64
            }
            _ => count,
        };
        let before_total = scale(baseline.samples);
        let before: Vec<(String, u64)> =
            baseline.owners.iter().map(|(name, count)| (name.clone(), scale(*count))).collect();

        let changes = compare(basis, &before, before_total, &self.owners, self.samples);
        let total = self.samples;
        for (frames, old) in
            [(&mut self.logical, &baseline.logical), (&mut self.physical, &baseline.physical)]
        {
            let earlier: BTreeMap<Vec<String>, u64> =
                by_path(old).into_iter().map(|(path, samples)| (path, scale(samples))).collect();
            let paths = by_path(frames);
            let compared = paths.len();
            for (frame, (path, samples)) in frames.iter_mut().zip(paths) {
                let was = earlier.get(&path).copied().unwrap_or(0);
                frame.change =
                    significant_delta(basis, was, before_total, samples, total, compared);
            }
        }
        self.comparison = Some(Comparison {
            basis,
            baseline_taken_unix: baseline.taken_unix,
            baseline_commit: baseline.commit.clone(),
            baseline_samples: baseline.samples,
            changes,
        });
    }
}

/// Each frame's full path and its samples, in the frames' own order.
fn by_path(frames: &[FlameFrame]) -> Vec<(Vec<String>, u64)> {
    let mut path: Vec<String> = Vec::new();
    frames
        .iter()
        .map(|frame| {
            path.truncate(frame.depth);
            path.push(frame.function.clone());
            (path.clone(), frame.samples)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(owners: &[(&str, u64)], exited: bool) -> ProfileReport {
        let samples = owners.iter().map(|(_, count)| count).sum();
        let mut start = 0;
        let mut logical = vec![FlameFrame {
            depth: 0,
            start: 0,
            samples,
            self_samples: 0,
            function: "all".into(),
            inlined: false,
            yours: false,
            change: None,
        }];
        for (name, count) in owners {
            logical.push(FlameFrame {
                depth: 1,
                start,
                samples: *count,
                self_samples: *count,
                function: (*name).into(),
                inlined: false,
                yours: true,
                change: None,
            });
            start += count;
        }
        ProfileReport {
            target: "app::app".into(),
            command: "app".into(),
            build: "release".into(),
            taken_unix: 0,
            commit: None,
            samples,
            waiting_samples: 0,
            threads: 1,
            interval_micros: 5_000,
            duration_millis: 5_000,
            exited,
            unresolved_samples: 0,
            hot: Vec::new(),
            owners: owners.iter().map(|(n, c)| (n.to_string(), *c)).collect(),
            physical: logical.clone(),
            logical,
            listings: Vec::new(),
            unmeasured: Vec::new(),
            comparison: None,
        }
    }

    #[test]
    fn a_trait_method_on_your_type_is_yours() {
        let own = vec!["app".to_string()];
        assert!(belongs_to("app::run", &own));
        assert!(belongs_to("<app::Thing as core::fmt::Debug>::fmt", &own));
        assert!(!belongs_to("<core::iter::Map<I, F> as Iterator>::next", &own));
        assert!(!belongs_to("apple::run", &own), "a longer crate name is another crate");
    }

    #[test]
    fn a_longer_run_of_the_same_program_is_not_a_regression() {
        // Twice the samples of an unchanged program: every count doubled and
        // nothing about the program did.
        let before = report(&[("app::a", 600), ("app::b", 400)], false);
        let mut after = report(&[("app::a", 1_200), ("app::b", 800)], false);
        after.compare_with(&before);
        let comparison = after.comparison.expect("compared");
        assert_eq!(comparison.basis, Basis::Share);
        assert_eq!(comparison.significant().count(), 0, "{:?}", comparison.changes);
    }

    #[test]
    fn a_program_that_finished_is_compared_by_time_not_by_share() {
        // `b` is unchanged. Its share fell from 50% to 25% only because `a`
        // tripled, and a comparison that ran to completion can tell.
        let before = report(&[("app::a", 1_000), ("app::b", 1_000)], true);
        let mut after = report(&[("app::a", 3_000), ("app::b", 1_000)], true);
        after.compare_with(&before);
        let comparison = after.comparison.as_ref().expect("compared");
        let slower: Vec<&str> = comparison.significant().map(|c| c.function.as_str()).collect();
        assert_eq!(slower, ["app::a"]);
        assert_eq!(after.logical[1].change, Some(2_000), "and the graph carries it");
        assert_eq!(after.logical[2].change, None);
    }

    #[test]
    fn one_run_taking_a_little_longer_is_not_a_regression() {
        // Both as measured: nearly all of the time in one function, and three
        // in a hundred more of it the second time.
        for (before, after) in [(1_000, 1_030), (1_500, 1_545), (200_000, 206_000)] {
            let first = report(&[("app::a", before), ("app::b", 20)], true);
            let mut second = report(&[("app::a", after), ("app::b", 20)], true);
            second.compare_with(&first);
            let comparison = second.comparison.expect("compared");
            assert_eq!(comparison.significant().count(), 0, "{:?}", comparison.changes);
        }
    }

    #[test]
    fn a_share_from_before_is_of_the_run_it_was_in() {
        let before = report(&[("app::a", 1_000)], true);
        let mut after = report(&[("app::a", 10_000)], true);
        after.compare_with(&before);
        assert_eq!(after.share_before(1_000), 1.0);
        let change = after.comparison.as_ref().unwrap().changes[0].clone();
        assert_eq!(after.amount(&change), "+900.0% of the run");
    }

    #[test]
    fn too_few_samples_is_the_first_thing_said() {
        let thin = report(&[("app::a", 12)], true);
        assert!(thin.caveats()[0].contains("12 samples"), "{:?}", thin.caveats());
        assert!(report(&[("app::a", 5_000)], true).caveats().is_empty());
    }

    #[test]
    fn a_deep_recursion_survives_being_saved_and_read_back() {
        let mut deep = report(&[("app::a", 900)], true);
        deep.logical = (0..2_000)
            .map(|depth| FlameFrame {
                depth,
                start: 0,
                samples: 900,
                self_samples: 0,
                function: "app::recurse".into(),
                inlined: false,
                yours: true,
                change: None,
            })
            .collect();
        let saved = serde_json::to_string(&deep).unwrap();
        let read: ProfileReport = serde_json::from_str(&saved).expect("reads back");
        assert_eq!(read, deep);
    }
}
