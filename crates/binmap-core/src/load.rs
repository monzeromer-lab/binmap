//! How long a page takes to show itself, and what that time went on.
//!
//! Never a gate by default: the same page on the same machine takes a
//! different time on every load, which is why there is no figure here without
//! its spread.

use serde::{Deserialize, Serialize};

/// Several measurements of one thing, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Spread {
    pub median: f64,
    /// A quarter of them were below this…
    pub low: f64,
    /// …and a quarter above this.
    pub high: f64,
}

impl Spread {
    pub fn of(mut values: Vec<f64>) -> Self {
        values.sort_by(f64::total_cmp);
        let at = |share: f64| {
            let place = share * values.len().saturating_sub(1) as f64;
            let below = values.get(place.floor() as usize).copied().unwrap_or_default();
            let above = values.get(place.ceil() as usize).copied().unwrap_or_default();
            below + (above - below) * place.fract()
        };
        Self { median: at(0.5), low: at(0.25), high: at(0.75) }
    }

    /// Half the distance between the quartiles: what goes after `±`.
    pub fn half(&self) -> f64 {
        (self.high - self.low) / 2.0
    }
}

/// What the browser was doing. At any moment it is one of these, so they add
/// up to the whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Idle, with something still on its way.
    Download,
    ParseScript,
    CompileScript,
    RunScript,
    Layout,
    Paint,
    /// Reading the page itself, and the browser's own work.
    Other,
    /// Idle, with nothing on its way: a timer, or another thread.
    Waiting,
}

impl Phase {
    pub const ALL: [Phase; 8] = [
        Phase::Download,
        Phase::ParseScript,
        Phase::CompileScript,
        Phase::RunScript,
        Phase::Layout,
        Phase::Paint,
        Phase::Other,
        Phase::Waiting,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Phase::Download => "Download",
            Phase::ParseScript => "Parse script",
            Phase::CompileScript => "Compile script",
            Phase::RunScript => "Run script",
            Phase::Layout => "Style and layout",
            Phase::Paint => "Paint",
            Phase::Other => "Browser's own work",
            Phase::Waiting => "Waiting",
        }
    }

    pub fn is_script(self) -> bool {
        matches!(self, Phase::ParseScript | Phase::CompileScript | Phase::RunScript)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseTime {
    pub phase: Phase,
    pub time: Spread,
}

/// One file the page asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileLoad {
    pub path: String,
    /// Asked for before the page showed its content.
    pub first: bool,
    /// As it crossed the network, compressed, with its headers.
    pub bytes: u64,
    pub download: Spread,
    pub parse_and_compile: Spread,
    pub run: Spread,
}

/// A connection and a processor to measure as if on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Network {
    #[default]
    Slow4g,
    Fast4g,
    /// Nothing is slowed down.
    Local,
}

impl Network {
    pub const ALL: [Network; 3] = [Network::Slow4g, Network::Fast4g, Network::Local];

    pub fn name(self) -> &'static str {
        match self {
            Network::Slow4g => "slow-4g",
            Network::Fast4g => "fast-4g",
            Network::Local => "local",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Network::Slow4g => "slow 4G",
            Network::Fast4g => "fast 4G",
            Network::Local => "this machine's own speed",
        }
    }

    /// Milliseconds before each answer, and bytes a second after. The same as
    /// Chrome's own presets.
    pub fn limits(self) -> Option<(f64, f64)> {
        match self {
            Network::Slow4g => Some((562.5, 180_000.0)),
            Network::Fast4g => Some((165.0, 1_012_500.0)),
            Network::Local => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadReport {
    /// The page, from the root of what was served.
    pub page: String,
    /// The folder has no page of its own, so an empty one that loads this
    /// script was measured instead.
    pub stand_in: Option<String>,
    pub browser: String,
    pub network: Network,
    /// How many times slower the processor was made.
    pub cpu: f64,
    pub loads: usize,
    /// Until the page showed its largest piece of content. Without any
    /// content, until it and its scripts had loaded.
    pub until: Spread,
    pub shows_content: bool,
    pub phases: Vec<PhaseTime>,
    /// Largest first.
    pub files: Vec<FileLoad>,
    /// Asked of other servers, and refused: they are not what is measured.
    pub elsewhere: Vec<String>,
    /// What the project says is too long, if it says anything.
    pub limit_ms: Option<f64>,
}

impl LoadReport {
    /// How far one load is from another for no reason, as a share.
    pub fn noise(&self) -> f64 {
        if self.until.median > 0.0 { self.until.half() / self.until.median } else { 0.0 }
    }

    pub fn script_ms(&self) -> f64 {
        self.phases.iter().filter(|p| p.phase.is_script()).map(|p| p.time.median).sum()
    }

    /// The part of the time that went on one thing, from 0 to 1.
    pub fn share(&self, milliseconds: f64) -> f64 {
        let all: f64 = self.phases.iter().map(|phase| phase.time.median).sum();
        if all > 0.0 { milliseconds / all } else { 0.0 }
    }

    /// What had been asked for when the page showed its content. Not all of it
    /// need have arrived.
    pub fn first_bytes(&self) -> u64 {
        self.files.iter().filter(|file| file.first).map(|file| file.bytes).sum()
    }

    /// How long `bytes` take on this connection, after the answer begins.
    pub fn milliseconds_for(&self, bytes: u64) -> Option<f64> {
        self.network.limits().map(|(_, rate)| bytes as f64 / rate * 1e3)
    }

    /// Over the project's own limit, by more than chance would do. `None`
    /// where it has not set one, which is the default.
    pub fn is_too_slow(&self) -> Option<bool> {
        self.limit_ms.map(|limit| self.until.low > limit)
    }

    pub fn conditions(&self) -> String {
        let cpu = match self.cpu {
            cpu if cpu > 1.0 => format!(", processor slowed {cpu} times"),
            _ => String::new(),
        };
        format!("Median of {} loads in Chrome, {}{cpu}", self.loads, self.network.label())
    }
}

/// `2184.0` as `2.18 s`, `214.0` as `214 ms`.
pub fn milliseconds(value: f64) -> String {
    match value {
        v if v >= 999.5 => format!("{:.2} s", v / 1e3),
        v if v >= 9.95 || v == 0.0 => format!("{v:.0} ms"),
        v => format!("{v:.1} ms"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spread_is_the_middle_half() {
        let spread = Spread::of(vec![9.0, 1.0, 3.0, 5.0, 7.0]);
        assert_eq!((spread.low, spread.median, spread.high), (3.0, 5.0, 7.0));
        assert_eq!(spread.half(), 2.0);
        assert_eq!(Spread::of(vec![1.0, 2.0]).median, 1.5);
        assert_eq!(Spread::of(Vec::new()), Spread::default());
    }

    #[test]
    fn a_limit_is_passed_only_by_more_than_chance() {
        let mut report = LoadReport {
            page: "/".into(),
            stand_in: None,
            browser: String::new(),
            network: Network::Slow4g,
            cpu: 4.0,
            loads: 9,
            until: Spread { median: 2000.0, low: 1900.0, high: 2100.0 },
            shows_content: true,
            phases: Vec::new(),
            files: Vec::new(),
            elsewhere: Vec::new(),
            limit_ms: None,
        };
        assert_eq!(report.is_too_slow(), None, "nothing is a gate until it is asked for");
        report.limit_ms = Some(1950.0);
        assert_eq!(report.is_too_slow(), Some(false), "a quarter of the loads were under it");
        report.limit_ms = Some(1800.0);
        assert_eq!(report.is_too_slow(), Some(true));
        assert_eq!(report.noise(), 0.05);
    }

    #[test]
    fn times_are_said_to_three_figures() {
        assert_eq!(milliseconds(2184.0), "2.18 s");
        assert_eq!(milliseconds(214.4), "214 ms");
        assert_eq!(milliseconds(3.44), "3.4 ms");
        assert_eq!(milliseconds(0.0), "0 ms");
    }
}
