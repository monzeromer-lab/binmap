//! What the interface knows, as plain data.
//!
//! Deliberately free of any framework type, so that a test can put the
//! application in any state and ask what it would show without a window.

mod commands;

pub use commands::Command;

use binmap_core::capability::{Capabilities, Capability};
use binmap_core::config::TrustTier;
use binmap_core::event::EngineEvent;
use binmap_core::evidence::Evidence;
use binmap_core::facade::{Probe, Product, Proposal, SweepSummary, TriedPatch};
use binmap_core::map::Lens;
use binmap_core::profile::{FlameFrame, Listing, ProfileReport};
use binmap_core::reasoner::{ProviderKeys, Reasoner, ReasonerChoice, Secret};
use binmap_core::replay::ReplayReport;
use binmap_core::traits::Target;
use binmap_core::transcript::{SessionCost, Transcript, TranscriptEvent};
use binmap_core::worklist::{Case, Holdings, Question, Subject, Worklist};
use std::path::PathBuf;

/// Where the reader is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Place {
    /// The whole program in one page.
    #[default]
    Summary,
    /// One thing on the list.
    Case(String),
    /// Everything the profile saw, whether or not it made the list.
    Speed,
    /// Every build that was tried.
    Settings,
    Map,
    /// What this computer has and lacks.
    Machine,
    /// Every command behind what is shown, and what each one said.
    Log,
    /// A change to the source, and what it did to a copy.
    Change,
}

/// A change to the source, as it was when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub text: String,
}

/// What floats over the page. One at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    Find {
        query: String,
        index: usize,
    },
    Permission,
    Targets,
    /// And which of the ones found is chosen.
    Cores {
        index: usize,
    },
    Keys(AtKeys),
}

/// Where somebody is with the models' keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AtKeys {
    #[default]
    List,
    Typing {
        provider: String,
        key: Secret,
    },
    /// Asked whether it should really go.
    Forgetting(String),
}

/// Everything the interface can ask the application to do.
///
/// A click, a key and a line in Find all produce one of these, and one place
/// handles them. That is what makes "the keyboard reaches everything" a
/// property rather than a promise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Go(Place),
    /// Move along the list, and the summary above it.
    Step(i32),
    SelectTarget(String),

    Check(Question),
    CheckCrash(PathBuf),
    /// Look for a core dump with the file dialog.
    ChooseCore,
    /// Look for a change to the source with the file dialog.
    ChooseChange,
    /// Show one. Nothing is run.
    ReadChange(PathBuf),
    /// Build and test a copy of the project with the one that is shown.
    TryChange,
    /// Copy the command that makes it.
    CopyChange,
    /// Repeat whatever has been checked.
    MeasureAgain,
    /// Go on with a sweep that was stopped.
    CarryOn,
    /// Stop what is running and keep what it measured.
    Cancel,

    Lens(Lens),
    Region(Option<String>),
    /// Unfold a question beside the map, or fold it.
    Question(usize),
    Frame(usize),
    /// Record the crash happening again, and follow the bad value back.
    Record,
    /// Record it once more, for every change to one variable.
    Watch(String),
    /// Show those changes, or go back to the way to the cause.
    Watching(bool),
    /// Go to one stop on that way back.
    Moment(usize),
    Flame(Option<usize>),
    /// Colour by change rather than by owner.
    Since(bool),
    /// Show the summary against the baseline, or on its own.
    Compare(bool),
    /// Make what was just measured the baseline.
    Rebase,

    Configuration(String),
    /// The whole of a list that was cut short on this page.
    ShowAll,
    /// Show the exact lines a configuration would write.
    Propose(String),
    Write,
    PutAway,
    Undo,
    CopyPatch(String),

    Open(Overlay),
    Close,
    Type(String),
    Backspace,
    Move(i32),
    Confirm,
    SetTier(TrustTier),
    Dismiss,

    ToggleAsk,
    SelectReasoner(String),
    StartReasoning,
    /// Type a key for this provider, or paste one.
    TypeKey(String),
    /// Ask whether this provider's should go, and the second time, do it.
    ForgetKey(String),
    /// Ask the provider whether its key works.
    TryKey(String),

    Recheck,
    /// Unfold one command's output, or fold it.
    Entry(usize),
    Export,
    ChooseFolder,
    /// Look for a session somebody sent.
    ChooseSession,
    OpenProject(PathBuf),
}

impl Action {
    /// Whether this runs something in the project, changes it, or sends what
    /// is in it somewhere. None of that can be done to a file.
    pub fn needs_the_project(&self) -> bool {
        matches!(
            self,
            Action::Check(_)
                | Action::CheckCrash(_)
                | Action::ChooseCore
                | Action::ChooseChange
                | Action::ReadChange(_)
                | Action::TryChange
                | Action::CopyChange
                | Action::Go(Place::Change)
                | Action::MeasureAgain
                | Action::CarryOn
                | Action::Record
                | Action::Watch(_)
                | Action::Rebase
                | Action::Propose(_)
                | Action::Write
                | Action::Undo
                | Action::Open(Overlay::Permission | Overlay::Cores { .. })
                | Action::SetTier(_)
                | Action::ToggleAsk
                | Action::SelectReasoner(_)
                | Action::StartReasoning
                | Action::Open(Overlay::Keys(_))
                | Action::Export
        )
    }
}

/// Something running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub title: String,
    pub completed: usize,
    pub total: Option<usize>,
    pub message: String,
    /// Asked to stop, and has not yet.
    pub stopping: bool,
    /// Stopping leaves the part that is done, rather than nothing.
    pub keeps: bool,
}

impl Progress {
    /// `None` is drawn as a bar that does not claim to know.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.filter(|total| *total > 0)?;
        Some((self.completed as f32 / total as f32).clamp(0.0, 1.0))
    }
}

/// How something ended, until the reader puts it away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub bad: bool,
}

/// Everything one window shows.
#[derive(Debug, Clone, Default)]
pub struct AppState {
    pub project: String,
    /// Where it is, to shorten the paths in it.
    pub root: Option<String>,
    /// What to say about the file this is, when it is not a project.
    pub shared: Option<String>,
    pub targets: Vec<Target>,
    pub selected_target: Option<String>,
    pub place: Place,
    /// The case to come back to from the map.
    pub last_case: Option<String>,

    pub holdings: Holdings,
    pub list: Worklist,
    /// The same, as if there were nothing to compare with.
    alone: Worklist,
    pub undoable: Option<String>,
    pub on_its_own: bool,
    /// Nothing on this page is cut short. Back to short on the next one.
    pub show_all: bool,

    pub lens: Lens,
    pub region: Option<String>,
    pub question: Option<usize>,

    pub frame: Option<usize>,
    /// The stop in view, when what is in view is a recording and not the dump.
    pub moment: Option<usize>,
    /// Which of the two recordings is in view, where a variable was asked
    /// about.
    pub watching: bool,
    pub source: Option<Listing>,

    flame: Option<usize>,
    pub by_owner: bool,

    configuration: Option<String>,
    pub proposal: Option<Proposal>,

    pub change: Option<Change>,
    /// What `change` did, once it was tried.
    pub change_did: Option<TriedPatch>,

    pub tier: TrustTier,
    pub cores: Vec<PathBuf>,
    pub probes: Vec<Probe>,
    /// Looking again at this computer.
    pub probing: bool,
    /// Newest first. Read when its page is opened.
    pub log: Vec<Evidence>,
    pub entry: Option<usize>,
    pub overlay: Option<Overlay>,
    pub progress: Option<Progress>,
    pub notice: Option<Notice>,

    pub ask: bool,
    pub reasoner: ReasonerChoice,
    pub reasoner_refusal: Option<String>,
    /// `None` until the keyring has been asked.
    pub keys: Option<ProviderKeys>,
    /// What the last thing done with a key came to.
    pub key_outcome: Option<Result<String, String>>,
    /// Waiting for the keyring, or for whoever has to unlock it.
    pub keys_busy: bool,
    pub transcript: Transcript,
    pub cost: SessionCost,
}

impl AppState {
    pub fn target(&self) -> Option<&Target> {
        let id = self.selected_target.as_ref()?;
        self.targets.iter().find(|target| &target.id == id)
    }

    pub fn can(&self, capability: Capability) -> bool {
        self.target().is_some_and(|target| target.capabilities.has(capability))
    }

    /// A page has no areas to draw, and a map that can never fill is a dead end.
    pub fn has_map(&self) -> bool {
        self.can(Capability::SizeAttribution)
    }

    pub fn can_try_a_change(&self) -> bool {
        self.shared.is_none() && self.can(Capability::SourceChange)
    }

    /// What the change in view did. Not what another one did.
    pub fn tried(&self) -> Option<&TriedPatch> {
        let shown = &self.change.as_ref()?.path;
        self.change_did.as_ref().filter(|tried| &tried.patch == shown)
    }

    /// Take in everything measured about the selected target.
    pub fn hold(&mut self, holdings: Holdings, undoable: Option<String>) {
        let can: Capabilities =
            self.target().map(|target| target.capabilities.clone()).unwrap_or_default();
        self.list = Worklist::read(&holdings.readings(), &can);
        if self.shared.is_some() {
            self.list.unchecked.clear();
        }
        let mut uncompared = holdings.profile.clone();
        if let Some(profile) = &mut uncompared {
            profile.comparison = None;
        }
        let mut alone = holdings.readings();
        alone.earlier = None;
        alone.profile = uncompared.as_ref();
        self.alone = Worklist::read(&alone, &can);

        if self.holdings.crash != holdings.crash {
            self.frame = None;
        }
        if self.holdings.replay != holdings.replay {
            // Where the value was set, which is what was asked.
            self.moment = holdings.replay.as_ref().map(|_| 0);
            self.watching = false;
        }
        if self.holdings.watched != holdings.watched {
            self.watching = holdings.watched.is_some();
            self.moment = holdings.recording(self.watching).map(|_| 0);
        }
        if self.holdings.profile != holdings.profile {
            self.flame = None;
        }
        self.holdings = holdings;
        self.undoable = undoable;

        // What was open may no longer be there.
        match &self.place {
            Place::Case(id) if self.list.case(id).is_none() => self.place = Place::Summary,
            Place::Map if !self.has_map() => self.place = Place::Summary,
            Place::Change if !self.can_try_a_change() => self.place = Place::Summary,
            Place::Speed if self.holdings.profile.is_none() => self.place = Place::Summary,
            Place::Settings if self.holdings.sweep.is_none() => self.place = Place::Summary,
            _ => {}
        }
        if self.lens.missing(&self.holdings.readings()).is_some() {
            self.lens = Lens::Size;
        }
        // `Default` for a project measured once is "on its own" anyway.
        self.on_its_own &= self.has_baseline();
    }

    pub fn has_baseline(&self) -> bool {
        self.holdings.earlier.is_some()
            || self.holdings.profile.as_ref().is_some_and(|profile| profile.comparison.is_some())
    }

    /// What the summary reads from.
    pub fn summary(&self) -> &Worklist {
        if self.on_its_own { &self.alone } else { &self.list }
    }

    /// What to call the measurement everything is compared with.
    pub fn baseline(&self) -> String {
        self.holdings
            .profile
            .as_ref()
            .and_then(|profile| {
                let commit = profile.comparison.as_ref()?.baseline_commit.clone();
                // Edits that were never committed have the same name before
                // and after, which would tell the reader nothing.
                commit.filter(|_| {
                    profile.comparison.as_ref().is_some_and(|c| c.baseline_commit != profile.commit)
                })
            })
            .unwrap_or_else(|| "the baseline".into())
    }

    pub fn has_checked_anything(&self) -> bool {
        let h = &self.holdings;
        h.attribution.is_some()
            || h.sweep.is_some()
            || h.profile.is_some()
            || h.crash.is_some()
            || h.load.is_some()
    }

    /// Whether anything can be repeated. A crash cannot: it was read from a
    /// file that says the same every time.
    pub fn can_measure_again(&self) -> bool {
        let h = &self.holdings;
        h.attribution.is_some() || h.sweep.is_some() || h.profile.is_some() || h.load.is_some()
    }

    /// Whether the build in view may be written, as the page offers it.
    pub fn can_apply(&self) -> Option<&str> {
        let on_page = self.place == Place::Settings
            || matches!(self.case().map(|case| &case.subject), Some(Subject::Settings { .. }));
        let id = self.shown_configuration().filter(|_| on_page)?;
        let sweep = self.sweep().filter(|sweep| sweep.product == Product::Program)?;
        if self.shared.is_some() {
            return None;
        }
        let build = sweep.measured.iter().find(|m| m.id == id)?;
        let applied = self.holdings.applied.as_deref() == Some(id);
        (build.built && build.passed() && !applied && build.by_hand.is_none()).then_some(id)
    }

    pub fn case(&self) -> Option<&Case> {
        match &self.place {
            Place::Case(id) => self.list.case(id),
            _ => None,
        }
    }

    pub fn is_browsing(&self) -> bool {
        self.place == Place::Map
    }

    /// What makes the shown build, to be put to use by hand: the whole command
    /// where flags are not enough, and a page's flags where they are.
    pub fn flags_to_copy(&self) -> Option<(&str, &str)> {
        let sweep = self.sweep().filter(|_| self.shared.is_none())?;
        let id = self.shown_configuration()?;
        let build = sweep.measured.iter().find(|m| m.id == id)?;
        let text = match sweep.product {
            Product::Page if build.by_hand.is_none() => {
                Some(&build.flags).filter(|flags| !flags.is_empty())
            }
            _ => build.by_hand.as_ref(),
        };
        text.filter(|_| build.built).map(|text| (id, text.as_str()))
    }

    /// What can be asked about the target that is open.
    pub fn capabilities(&self) -> Capabilities {
        self.target().map(|target| target.capabilities.clone()).unwrap_or_default()
    }

    /// Go somewhere, if there is anything there.
    pub fn go(&mut self, place: Place) -> bool {
        let exists = match &place {
            Place::Case(id) => self.list.case(id).is_some(),
            Place::Speed => self.holdings.profile.is_some(),
            Place::Settings => self.holdings.sweep.is_some(),
            Place::Map => self.has_map(),
            Place::Change => self.can_try_a_change(),
            Place::Summary | Place::Machine | Place::Log => true,
        };
        if exists && self.place != place {
            if let Place::Case(id) = &self.place {
                self.last_case = Some(id.clone());
            }
            self.place = place;
            // Each page starts at its own subject.
            self.flame = None;
            self.configuration = None;
            self.proposal = None;
            self.show_all = false;
        }
        exists
    }

    /// The place `by` rows away in the list.
    pub fn neighbour(&self, by: i32) -> Place {
        let at = match &self.place {
            Place::Case(id) => self.list.cases.iter().position(|case| &case.id == id),
            _ => None,
        }
        .map_or(0, |index| index as i32 + 1);
        match (at + by).clamp(0, self.list.cases.len() as i32) {
            0 => Place::Summary,
            row => Place::Case(self.list.cases[row as usize - 1].id.clone()),
        }
    }

    /// The frame in view: the chosen one, or the first the reader wrote.
    pub fn shown_frame(&self) -> Option<usize> {
        let crash = self.holdings.crash.as_ref()?;
        self.frame
            .or_else(|| crash.first_of_yours(&self.holdings.own))
            .or_else(|| crash.entries.iter().position(|entry| entry.file.is_some()))
            .or_else(|| (!crash.entries.is_empty()).then_some(0))
    }

    /// The recording, while its crash is the page in view.
    fn open_recording(&self) -> Option<&ReplayReport> {
        let crashed = matches!(self.case()?.subject, Subject::Crash);
        self.recording().filter(|_| crashed)
    }

    /// The recording in view: the way to the cause, or a variable's changes.
    pub fn recording(&self) -> Option<&ReplayReport> {
        self.holdings.recording(self.watching)
    }

    /// The variables that can be asked about: those in view where it crashed.
    pub fn watchable(&self) -> impl Iterator<Item = &str> {
        let crashed = self.recording().and_then(|recording| recording.moments.last());
        let can = self.progress.is_none() && self.shared.is_none();
        let names = crashed.filter(|_| can).into_iter().flat_map(|moment| &moment.variables);
        names.map(|(name, _)| name.as_str())
    }

    /// The moment before or after the one in view. From the core dump, which
    /// is after them all, back is to the last.
    pub fn moment_beside(&self, by: i32) -> Option<usize> {
        let count = self.open_recording()?.moments.len();
        let at = self.moment.unwrap_or(count);
        at.checked_add_signed(by as isize).filter(|to| *to < count)
    }

    /// The bar in view: the chosen one, or the widest of what the page is
    /// about.
    pub fn shown_flame(&self) -> Option<usize> {
        let profile = self.holdings.profile.as_ref()?;
        self.flame.or_else(|| {
            let subject = match self.case().map(|case| &case.subject) {
                Some(Subject::Slowdown { function }) => function.as_str(),
                _ => profile.first_of_yours()?.function.as_str(),
            };
            widest(profile, subject)
        })
    }

    pub fn set_flame(&mut self, index: Option<usize>) {
        let frames = self.holdings.profile.as_ref().map_or(0, |profile| profile.logical.len());
        self.flame = index.filter(|index| *index < frames);
    }

    /// The bar the drawing is zoomed into. Only a click zooms.
    pub fn zoom(&self) -> Option<usize> {
        self.flame
    }

    pub fn sweep(&self) -> Option<&SweepSummary> {
        self.holdings.sweep.as_ref()
    }

    /// The build in view: the chosen one, or the one the page is about.
    pub fn shown_configuration(&self) -> Option<&str> {
        self.configuration.as_deref().or_else(|| {
            match self.case().map(|case| &case.subject) {
                Some(Subject::Settings { configuration }) => Some(configuration),
                // On the page of all of them, the one worth having.
                _ => self.list.cases.iter().find_map(|case| match &case.subject {
                    Subject::Settings { configuration } => Some(configuration),
                    _ => None,
                }),
            }
            .map(String::as_str)
        })
    }

    pub fn choose_configuration(&mut self, id: String) {
        self.proposal = None;
        self.configuration = Some(id);
    }

    // -- the reasoner -----------------------------------------------------

    /// Offer a set of reasoners. One that can no longer be used is not left
    /// selected.
    pub fn set_reasoners(&mut self, available: Vec<Reasoner>) {
        let kept = available
            .iter()
            .any(|reasoner| reasoner.id == self.reasoner.selected && reasoner.is_selectable());
        self.reasoner.available = available;
        if !kept {
            self.reasoner.selected = Reasoner::none().id;
        }
    }

    /// Choose one, or keep why it could not be chosen.
    pub fn select_reasoner(&mut self, id: &str) -> bool {
        self.reasoner_refusal = self.reasoner.select(id).err();
        self.reasoner_refusal.is_none()
    }

    pub fn can_reason(&self) -> bool {
        self.reasoner.uses_a_model() && self.target().is_some()
    }

    // -- events -----------------------------------------------------------

    /// Apply one engine event. This is how the interface learns anything
    /// about a run.
    pub fn apply(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::Started { description, total, .. } => {
                let progress = self.progress.get_or_insert_with(|| Progress::new(String::new()));
                progress.title = description;
                progress.total = total;
            }
            EngineEvent::Progress { completed, message, .. } => {
                if let Some(progress) = &mut self.progress {
                    // Workers report out of order, and a bar that goes
                    // backwards reads as a bug in the measurement.
                    progress.completed = progress.completed.max(completed);
                    progress.message = message;
                }
            }
            EngineEvent::Transcript { event, .. } => {
                // A new session replaces the last one's transcript.
                if matches!(*event, TranscriptEvent::Started { .. }) {
                    self.transcript = Transcript::new();
                    self.cost = SessionCost::default();
                }
                match &*event {
                    TranscriptEvent::Hypothesis { step, .. } => {
                        self.cost.steps = self.cost.steps.max(*step);
                    }
                    TranscriptEvent::Finished { steps, elapsed, .. } => {
                        self.cost.steps = self.cost.steps.max(*steps);
                        self.cost.elapsed = *elapsed;
                    }
                    _ => {}
                }
                self.transcript.push(*event);
            }
            // The list is built from the measurements themselves.
            EngineEvent::Finding { .. } => {}
            EngineEvent::Finished { .. } => self.progress = None,
            EngineEvent::Cancelled { completed, .. } => {
                let kept = self.progress.take().is_some_and(|progress| progress.keeps);
                self.say(match kept && completed > 0 {
                    true => "Stopped. What it had measured is kept.",
                    false => "Stopped. It had not finished measuring anything, so nothing changed.",
                });
            }
            EngineEvent::Failed { error, .. } => {
                self.progress = None;
                self.warn(error);
            }
        }
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { text: text.into(), bad: false });
    }

    pub fn warn(&mut self, text: impl Into<String>) {
        // Errors are written to follow something, and here nothing precedes.
        let text: String = text.into();
        let mut rest = text.chars();
        let first = rest.next().into_iter().flat_map(char::to_uppercase);
        self.notice = Some(Notice { text: first.chain(rest).collect(), bad: true });
    }
}

impl Progress {
    pub fn new(title: String) -> Self {
        Self {
            title,
            completed: 0,
            total: None,
            message: String::new(),
            stopping: false,
            keeps: false,
        }
    }
}

/// The widest bar for a function.
fn widest(profile: &ProfileReport, function: &str) -> Option<usize> {
    let samples = |(_, frame): &(usize, &FlameFrame)| frame.samples;
    profile
        .logical
        .iter()
        .enumerate()
        .filter(|(_, frame)| frame.function == function)
        .max_by_key(samples)
        .map(|(index, _)| index)
}

/// The tier as a reader is asked to choose it.
pub fn permission(tier: TrustTier) -> (&'static str, &'static str) {
    match tier {
        TrustTier::Observe => ("Read only", "Measures and explains. Suggests no changes."),
        TrustTier::Propose => {
            ("Suggests only", "Shows the exact lines it would change, and never writes them.")
        }
        TrustTier::Tune => (
            "Writes build settings",
            "Edits Cargo.toml when you press Write, and only settings that passed your checks.",
        ),
        TrustTier::Autonomous => {
            ("Writes code", "Not built yet. Nothing in Binmap edits your source.")
        }
    }
}

#[cfg(test)]
mod tests;
