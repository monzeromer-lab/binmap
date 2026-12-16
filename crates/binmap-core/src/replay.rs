//! Where a bad value came from, read out of a recording.
//!
//! A core dump says what was true when a program died. Only a recording can
//! say which line made it true, because that line may have run long before.

use serde::{Deserialize, Serialize};

/// The rule that joins the moments into an explanation. Each moment was seen
/// happening; that the last of them is the cause is ours to conclude.
pub const ORIGIN_RULE: &str = "followed the value back to the last line that changed it";

/// One thing the program did to the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moment {
    /// How many instructions had run.
    pub at: u64,
    pub kind: MomentKind,
    /// The value being followed, as it was.
    pub value: String,
    pub function: String,
    pub file: String,
    pub line: u32,
    /// The variables in view there, for as many as the debugger can read.
    pub variables: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MomentKind {
    /// Where it stopped.
    Crashed,
    /// Taken from memory, where something else had put it.
    Read,
    /// Put in memory, or passed on.
    Written,
    /// What a chosen variable holds became something else.
    Changed,
}

impl MomentKind {
    pub fn label(self) -> &'static str {
        match self {
            MomentKind::Crashed => "Crashed",
            MomentKind::Read => "Read",
            MomentKind::Written => "Written",
            MomentKind::Changed => "Changed",
        }
    }
}

/// Why the search went no further back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    /// The line sets it to a fixed value.
    Constant,
    /// The line works it out from several others.
    Computed,
    /// The operating system filled it in, as when a file is read.
    Outside { call: String },
    /// It was already there when the recording began.
    BeforeRecording,
    /// The search has a limit, and reached it.
    OutOfSteps,
    /// The call the variable belongs to had only just begun.
    CallBegan,
}

impl Origin {
    /// `value` is what was being followed when the search ended.
    pub fn describe(&self, value: &str) -> String {
        match self {
            Origin::Constant => format!("This line sets it to {value}, whatever came before."),
            Origin::Computed => format!("This line works {value} out from other values."),
            Origin::Outside { call } => {
                format!("{value} came from outside the program, through {call}.")
            }
            Origin::BeforeRecording => {
                format!("The {value} it copies was there before the recording begins.")
            }
            Origin::OutOfSteps => {
                format!("The search stopped here at its limit. {value} may come from further back.")
            }
            Origin::CallBegan => "The call it belongs to begins before this.".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub target: String,
    /// What was run.
    pub command: String,
    pub recorder: String,
    /// How it ended this time.
    pub ended: String,
    /// The length of the recording.
    pub instructions: u64,
    /// In the order the program did them. The last is where it stopped.
    pub moments: Vec<Moment>,
    pub origin: Origin,
    /// Every place the value was followed to, latest first, as it was found.
    pub steps: Vec<String>,
    /// The variable whose every change this is, where one was asked about. The
    /// moments are then those changes, and the crash.
    #[serde(default)]
    pub watched: Option<Watched>,
}

/// A variable somebody asked about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    pub name: String,
    /// The optimised program keeps it in a register, so this is a recording of
    /// the program built without optimisation.
    pub unoptimised: bool,
}

impl ReplayReport {
    /// Where the value was set, if that was not where it crashed.
    pub fn cause(&self) -> Option<&Moment> {
        self.moments.first().filter(|moment| moment.kind != MomentKind::Crashed)
    }

    /// What was found, in one sentence.
    pub fn answer(&self) -> String {
        if let Some(watched) = &self.watched {
            return self.changes_of(watched);
        }
        match (self.cause(), &self.origin) {
            (Some(cause), _) => {
                format!("The value behind it was set in {}:{}.", cause.file, cause.line)
            }
            (None, Origin::Constant | Origin::Computed) => {
                "The line that crashed made the bad value itself.".into()
            }
            (None, origin) => {
                let value = self.moments.last().map_or("value", |last| last.value.as_str());
                origin.describe(value)
            }
        }
    }

    fn changes_of(&self, watched: &Watched) -> String {
        let changes = self.moments.iter().filter(|m| m.kind == MomentKind::Changed).count();
        let since = match (&self.origin, changes) {
            (Origin::OutOfSteps, _) => "at the least, and the search stopped there",
            (Origin::CallBegan, _) => "after its call began",
            _ => "while it was being recorded",
        };
        let times = match changes {
            0 => "did not change".to_string(),
            1 => "changed once".into(),
            2 => "changed twice".into(),
            n => format!("changed {n} times"),
        };
        format!("{} {times} {since}.", watched.name)
    }
}
