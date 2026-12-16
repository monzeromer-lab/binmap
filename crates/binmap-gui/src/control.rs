//! What happens when the reader asks for something.
//!
//! Owns the engine and the state, and knows nothing about windows: the things
//! only a window can do come back as an [`Effect`]. So a test can press every
//! button in the application against a scripted engine.

use crate::state::{Action, AppState, AtKeys, Change, Overlay, Place, Progress};
use binmap_core::config::TrustTier;
use binmap_core::configuration::BuildConfiguration;
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::facade::{Engine, Probe, Proposal, Request};
use binmap_core::reasoner::{ProviderKeys, Reasoner, Secret};
use binmap_core::traits::opens_on;
use binmap_core::worklist::{Question, Subject};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Something only the window can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Copy(String),
    ChooseFolder,
    ChooseSession,
    ChooseCore,
    ChooseChange,
    OpenProject(PathBuf),
}

/// What a run was for, so its end can be told properly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Check(Question),
    /// Its outcome is the message; there is nothing else to look at.
    Change,
    Reason,
    /// Drawn on the page of the crash it was asked on.
    Record,
    /// A change to the source, which has a page of its own.
    Try,
}

struct Active {
    /// `None` until the engine has said.
    run: Option<RunId>,
    purpose: Purpose,
    cancellation: Option<Cancellation>,
}

/// Forwards engine events to whoever calls [`Control::drain`].
struct Channel(Sender<EngineEvent>);

impl EventSink for Channel {
    fn emit(&self, event: EngineEvent) {
        // A closed channel means the window has gone; the run still records.
        let _ = self.0.send(event);
    }
}

pub struct Control {
    engine: Arc<dyn Engine>,
    pub state: AppState,
    events: Receiver<EngineEvent>,
    sender: Sender<EngineEvent>,
    active: Option<Active>,
    /// Still to check, when asked to check several things.
    queue: VecDeque<Question>,
    /// What another look at this computer will find.
    probing: Option<Receiver<Vec<Probe>>>,
    /// What the keyring will answer.
    asking: Option<Receiver<Keyring>>,
}

/// What came of a question to the keyring, and how things stand after it.
struct Keyring {
    /// `None` when all that was asked is which keys there are.
    outcome: Option<Result<String, String>>,
    keys: ProviderKeys,
    reasoners: Vec<Reasoner>,
}

/// Longer than anyone would read before running it.
const LONGEST_CHANGE: u64 = 100_000;

fn read_change(path: &Path) -> Result<Change, String> {
    let name = path.display();
    let cannot = |error: std::io::Error| format!("{name} cannot be read: {error}");
    let path = path.canonicalize().map_err(cannot)?;
    if std::fs::metadata(&path).map_err(cannot)?.len() > LONGEST_CHANGE {
        return Err(format!("{name} is too long to be read before it is run"));
    }
    let text = std::fs::read_to_string(&path).map_err(cannot)?;
    if !text.lines().any(|line| line.starts_with("+++ ") || line.starts_with("diff --git ")) {
        return Err(format!("{name} is not a change to any file. `git diff` writes one"));
    }
    Ok(Change { path, text })
}

impl Control {
    pub fn new(engine: Arc<dyn Engine>, project: impl Into<String>) -> Self {
        let (sender, events) = channel();
        let mut state = AppState::default();
        state.project = project.into();
        state.shared = engine.shared();
        match engine.targets() {
            Ok(targets) => {
                state.selected_target = opens_on(&targets).map(|target| target.id.clone());
                state.targets = targets;
            }
            Err(error) => state.warn(error.to_string()),
        }
        state.probes = engine.probe_environment();
        state.set_reasoners(engine.reasoners());
        state.cores = engine.cores();
        state.tier = engine.trust_tier();

        let mut control = Self {
            engine,
            state,
            events,
            sender,
            active: None,
            queue: VecDeque::new(),
            probing: None,
            asking: None,
        };
        control.restore();
        control
    }

    /// Read back what an earlier session measured about the selected target.
    fn restore(&mut self) {
        if let Some(target) = self.state.selected_target.clone()
            && let Err(error) = self.engine.restore_session(&target)
        {
            self.state.warn(error.to_string());
        }
        self.refresh();
    }

    fn refresh(&mut self) {
        let Some(target) = self.state.selected_target.clone() else { return };
        self.state.hold(self.engine.holdings(&target), self.engine.undoable());
        self.follow_frame();
    }

    /// Load the source beside the selected call, or the selected moment.
    fn follow_frame(&mut self) {
        let moment = self.state.moment.and_then(|index| {
            let moment = self.state.recording()?.moments.get(index)?;
            Some(self.engine.source(&moment.file, moment.line))
        });
        self.state.source = moment.or_else(|| {
            let index = self.state.shown_frame()?;
            let entry = self.state.holdings.crash.as_ref()?.entries.get(index)?;
            Some(self.engine.source(entry.file.as_deref()?, entry.line?))
        });
    }

    /// Apply whatever the engine has said since last time. Returns whether
    /// anything changed.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        if let Some(probes) = self.probing.as_ref().and_then(|found| found.try_recv().ok()) {
            self.state.probes = probes;
            self.state.probing = false;
            self.probing = None;
            changed = true;
        }
        if let Some(answer) = self.asking.as_ref().and_then(|answer| answer.try_recv().ok()) {
            self.asking = None;
            self.hear_the_keyring(answer);
            changed = true;
        }
        // What Find offers changes when a run ends, and Enter must do what the
        // reader was looking at.
        let pointed = match &self.state.overlay {
            Some(Overlay::Find { query, index }) => {
                let at = self.state.commands(query).into_iter().nth(*index);
                at.map(|command| command.action)
            }
            _ => None,
        };
        while let Ok(event) = self.events.try_recv() {
            // A word from a run that has ended would end the one after it.
            if self.active.as_ref().is_none_or(|active| active.run.as_ref() != Some(event.run())) {
                continue;
            }
            changed = true;
            let finished = event.is_terminal();
            let summary = match &event {
                EngineEvent::Finished { summary, .. } => Some(summary.clone()),
                _ => None,
            };
            self.state.apply(event);
            if finished {
                self.finish(summary);
            }
        }
        if changed
            && let Some(pointed) = pointed
            && let Some(Overlay::Find { query, .. }) = &self.state.overlay
        {
            let now = self.state.commands(query);
            let at = now.iter().position(|command| command.action == pointed).unwrap_or(0);
            if let Some(Overlay::Find { index, .. }) = &mut self.state.overlay {
                *index = at;
            }
        }
        changed
    }

    /// Ask the keyring something, away from the foreground: it may put up a
    /// window of its own and wait for a password.
    fn ask_the_keyring(
        &mut self,
        ask: impl FnOnce(&dyn Engine) -> Option<Result<String, String>> + Send + 'static,
    ) {
        if self.asking.is_some() {
            return;
        }
        let (answer, asking) = channel();
        let engine = Arc::clone(&self.engine);
        std::thread::spawn(move || {
            let outcome = ask(engine.as_ref());
            let (keys, reasoners) = (engine.keys(), engine.reasoners());
            let _ = answer.send(Keyring { outcome, keys, reasoners });
        });
        self.asking = Some(asking);
        self.state.keys_busy = true;
        self.state.key_outcome = None;
    }

    fn hear_the_keyring(&mut self, answer: Keyring) {
        self.state.keys_busy = false;
        self.state.keys = Some(answer.keys);
        self.state.set_reasoners(answer.reasoners);
        self.state.key_outcome = answer.outcome;
        match (&mut self.state.overlay, &self.state.key_outcome) {
            // What was typed stays there to be mended.
            (Some(Overlay::Keys(AtKeys::Typing { .. })), Some(Err(_))) => {}
            (Some(Overlay::Keys(at)), Some(_)) => *at = AtKeys::List,
            (Some(Overlay::Keys(_)), None) => {}
            // It was put away while the keyring was thinking.
            (_, Some(Ok(said))) => self.state.say(said.clone()),
            (_, Some(Err(reason))) => self.state.warn(reason.clone()),
            (_, None) => {}
        }
    }

    /// A run ended; `summary` is what it said if it ended well.
    fn finish(&mut self, summary: Option<String>) {
        let purpose = self.active.take().map(|active| active.purpose);
        // Where the reader was when they asked, so the answer does not pull
        // them away from something else.
        let waiting = self.state.place == Place::Summary;
        self.refresh();
        match (purpose, summary) {
            (Some(Purpose::Change), Some(summary)) => {
                self.state.proposal = None;
                self.state.say(summary);
            }
            // The crash is the one answer with a page of its own.
            (Some(Purpose::Check(Question::Crash)), Some(_)) if waiting => {
                self.state.go(Place::Case("crash".into()));
                self.follow_frame();
            }
            (Some(Purpose::Try), Some(_)) => {
                let target = self.state.selected_target.as_deref();
                self.state.change_did = target.and_then(|id| self.engine.tried_patch(id));
                if self.state.place != Place::Change
                    && let Some(tried) = self.state.tried()
                {
                    let how = if tried.report.passed() { "passed your checks" } else { "failed" };
                    let said = format!("The change was tried, and {how}. Its page says more.");
                    self.state.say(said);
                }
            }
            (_, None) => self.queue.clear(),
            _ => {}
        }
        if let Some(next) = self.queue.pop_front() {
            self.check(next);
        }
    }

    pub fn is_running(&self) -> bool {
        self.active.is_some()
    }

    fn start(&mut self, purpose: Purpose, title: &str, request: Request) {
        // Two at once would compete for the processor and for Cargo's lock,
        // and the one being timed would lose.
        if self.active.is_some() {
            self.state.warn("Something is already running. Stop it first, or let it finish.");
            return;
        }
        self.state.notice = None;
        // The builds of a page take a moment, and are kept together or not at all.
        let keeps = matches!(purpose, Purpose::Check(Question::Settings))
            && !self.state.capabilities().is_a_page();
        self.state.progress = Some(Progress { keeps, ..Progress::new(title.into()) });
        self.active = Some(Active { run: None, purpose, cancellation: None });
        match self.engine.start(request, Arc::new(Channel(self.sender.clone()))) {
            Ok((run, cancellation)) => {
                if let Some(active) = &mut self.active {
                    active.run = Some(run);
                    active.cancellation = Some(cancellation);
                }
            }
            Err(error) => {
                self.active = None;
                self.queue.clear();
                self.state.progress = None;
                self.state.warn(error.to_string());
            }
        }
        // A write finishes before `start` returns.
        self.drain();
    }

    fn check(&mut self, question: Question) {
        let Some(target) = self.state.selected_target.clone() else { return };
        let request = match question {
            Question::Size => Request::AttributeSize { target },
            Question::Speed => Request::Profile { target },
            Question::Settings => Request::Sweep { target },
            Question::Load => Request::Load { target },
            Question::Crash => {
                self.state.cores = self.engine.cores();
                self.state.overlay = Some(Overlay::Cores { index: 0 });
                return;
            }
        };
        self.start(Purpose::Check(question), question.title(), request);
    }

    /// The change a measured configuration makes.
    fn propose(&mut self, id: &str) -> Option<Proposal> {
        let measured = self.state.sweep().and_then(|s| s.measured.iter().find(|m| m.id == id));
        let Some(measured) = measured else {
            self.state.warn(format!("`{id}` was not measured in this session"));
            return None;
        };
        // Rebuilt from the recorded axes, so what is shown and what is written
        // are what was measured.
        let mut configuration = BuildConfiguration::default();
        configuration.apply_settings(&measured.settings);
        let target = self.state.selected_target.clone()?;
        match self.engine.propose_configuration(&target, &configuration) {
            Ok(proposal) => Some(proposal),
            Err(error) => {
                self.state.warn(error.to_string());
                None
            }
        }
    }

    pub fn act(&mut self, action: Action) -> Option<Effect> {
        // The shortcuts are not drawn, so they are not hidden either.
        if self.state.shared.is_some() && action.needs_the_project() {
            self.state
                .warn("This is a file and not the project. Open the project itself for that.");
            return None;
        }
        match action {
            Action::Go(place) => {
                self.state.overlay = None;
                if place == Place::Log {
                    self.state.log = self.engine.log();
                    self.state.log.reverse();
                    self.state.entry = None;
                }
                self.state.go(place);
            }
            Action::Step(by) => {
                let place = self.state.neighbour(by);
                self.state.go(place);
            }
            Action::SelectTarget(id) => {
                self.state.overlay = None;
                if self.active.is_some() {
                    self.state.warn("Stop what is running before switching to another program.");
                } else if self.state.targets.iter().any(|target| target.id == id)
                    && self.state.selected_target.as_ref() != Some(&id)
                {
                    self.state.selected_target = Some(id);
                    self.state.region = None;
                    self.state.question = None;
                    self.state.change_did = None;
                    // What was said was about the other program.
                    self.state.transcript = Default::default();
                    self.state.cost = Default::default();
                    self.state.notice = None;
                    if !self.state.is_browsing() {
                        self.state.go(Place::Summary);
                    }
                    self.restore();
                }
            }

            Action::Check(question) => {
                self.state.overlay = None;
                self.check(question);
            }
            Action::CheckCrash(core) => {
                self.state.overlay = None;
                let target = self.state.selected_target.clone()?;
                let request = Request::AnalyseCrash { target, core };
                self.start(Purpose::Check(Question::Crash), "Reading the core dump", request);
            }
            Action::ChooseCore => {
                self.state.overlay = None;
                return Some(Effect::ChooseCore);
            }
            Action::ChooseChange => {
                self.state.overlay = None;
                return Some(Effect::ChooseChange);
            }
            Action::ReadChange(path) => {
                if self.active.is_some() {
                    self.state.warn("Wait for what is running before choosing another change.");
                    return None;
                }
                match read_change(&path) {
                    Ok(change) => {
                        self.state.change = Some(change);
                        self.state.change_did = None;
                        self.state.notice = None;
                        self.state.go(Place::Change);
                    }
                    Err(reason) => self.state.warn(reason),
                }
            }
            Action::TryChange => {
                self.state.overlay = None;
                let target = self.state.selected_target.clone()?;
                let shown = self.state.change.clone()?;
                // What runs has to be what was read.
                match read_change(&shown.path) {
                    Ok(now) if now == shown => {}
                    Ok(now) => {
                        self.state.change = Some(now);
                        self.state.change_did = None;
                        self.state
                            .warn("The file is not as it was. Read it again, and try it then.");
                        return None;
                    }
                    Err(reason) => {
                        self.state.warn(reason);
                        return None;
                    }
                }
                let request = Request::TryPatch { target, patch: shown.path };
                self.start(Purpose::Try, "Trying a change to the source", request);
            }
            Action::CopyChange => {
                let command = self.state.tried().filter(|tried| tried.report.passed())?;
                let command = command.by_hand.clone();
                self.state.say("It is on the clipboard.");
                return Some(Effect::Copy(command));
            }
            Action::MeasureAgain => {
                let held = &self.state.holdings;
                let mut again = VecDeque::new();
                again.extend(held.attribution.as_ref().map(|_| Question::Size));
                again.extend(held.profile.as_ref().map(|_| Question::Speed));
                again.extend(held.load.as_ref().map(|_| Question::Load));
                // A sweep takes many builds, so it is only repeated when it is
                // all there is to repeat.
                if again.is_empty() && held.sweep.is_some() {
                    again.push_back(Question::Settings);
                }
                let Some(first) = again.pop_front() else {
                    self.state.warn("There is nothing here to measure again.");
                    return None;
                };
                if self.active.is_none() {
                    self.queue = again;
                }
                self.check(first);
            }
            Action::CarryOn => {
                let run = self.state.holdings.unfinished.clone()?;
                let purpose = Purpose::Check(Question::Settings);
                self.start(purpose, Question::Settings.title(), Request::ResumeSweep { run });
            }
            Action::Cancel => {
                self.queue.clear();
                if let Some(cancellation) =
                    self.active.as_ref().and_then(|active| active.cancellation.as_ref())
                {
                    cancellation.cancel();
                    if let Some(progress) = &mut self.state.progress {
                        progress.stopping = true;
                    }
                }
            }

            Action::Lens(lens) => {
                self.state.go(Place::Map);
                if lens.missing(&self.state.holdings.readings()).is_none() {
                    self.state.lens = lens;
                }
            }
            Action::Region(region) => {
                self.state.go(Place::Map);
                self.state.region = region;
                self.state.question = None;
            }
            Action::Question(index) => {
                self.state.question = (self.state.question != Some(index)).then_some(index);
            }
            Action::Frame(index) => {
                let frames = self.state.holdings.crash.as_ref().map_or(0, |c| c.entries.len());
                if index < frames {
                    self.state.frame = Some(index);
                    self.state.moment = None;
                    self.follow_frame();
                }
            }
            Action::Record => {
                let target = self.state.selected_target.clone()?;
                self.start(Purpose::Record, "Recording the crash", Request::Replay { target });
            }
            Action::Watch(variable) => {
                let target = self.state.selected_target.clone()?;
                let label = format!("Recording every change to {variable}");
                self.start(Purpose::Record, &label, Request::Watch { target, variable });
            }
            Action::Watching(changes) => {
                self.state.go(Place::Case("crash".into()));
                self.state.watching = changes && self.state.holdings.watched.is_some();
                self.state.moment = self.state.recording().map(|_| 0);
                self.follow_frame();
            }
            Action::Moment(index) => {
                self.state.go(Place::Case("crash".into()));
                let stops = self.state.recording().map_or(0, |r| r.moments.len());
                if index < stops {
                    self.state.moment = Some(index);
                    self.follow_frame();
                }
            }
            Action::Flame(index) => self.state.set_flame(index),
            Action::Since(since) => self.state.by_owner = !since,
            Action::Compare(compare) => self.state.on_its_own = !compare,
            Action::Rebase => {
                let target = self.state.selected_target.clone()?;
                if self.engine.rebase(&target) {
                    self.refresh();
                    self.state.say("Later measurements will be compared with today's.");
                } else {
                    self.state.warn("There is nothing measured yet to compare with.");
                }
            }

            Action::Configuration(id) => self.state.choose_configuration(id),
            Action::ShowAll => self.state.show_all = true,
            Action::Propose(id) => {
                self.state.proposal = match self.propose(&id) {
                    Some(proposal) if proposal.diff.is_empty() => {
                        self.state.say("Cargo.toml already has these settings.");
                        None
                    }
                    proposal => proposal,
                }
            }
            Action::Write => {
                let proposal = self.state.proposal.clone()?.id;
                self.start(Purpose::Change, "Writing Cargo.toml", Request::Apply { proposal });
            }
            Action::PutAway => self.state.proposal = None,
            Action::Undo => self.start(Purpose::Change, "Putting it back", Request::Undo),
            Action::CopyPatch(id) => {
                let flags = self.state.flags_to_copy().filter(|(shown, _)| *shown == id);
                if let Some((_, flags)) = flags {
                    let flags = flags.to_string();
                    self.state.say("It is on the clipboard.");
                    return Some(Effect::Copy(flags));
                }
                let proposal = self.propose(&id)?;
                self.state.say("The patch is on the clipboard.");
                return Some(Effect::Copy(proposal.diff));
            }

            Action::Open(overlay) => {
                if matches!(overlay, Overlay::Keys(_)) {
                    self.ask_the_keyring(|_| None);
                }
                self.state.overlay = match &self.state.overlay {
                    // Pressing what opened it closes it again.
                    Some(open)
                        if std::mem::discriminant(open) == std::mem::discriminant(&overlay) =>
                    {
                        None
                    }
                    _ => Some(overlay),
                };
            }
            // Back to the list first, where this was opened from.
            Action::Close
                if matches!(&self.state.overlay,
                    Some(Overlay::Keys(at)) if *at != AtKeys::List) =>
            {
                self.state.overlay = Some(Overlay::Keys(AtKeys::List));
                self.state.key_outcome = None;
            }
            Action::Close => {
                if self.state.overlay.take().is_none()
                    && self.state.proposal.take().is_none()
                    // While something runs, stopping it is what Escape is for.
                    && (self.active.is_some() || self.state.notice.take().is_none())
                {
                    return self.act(Action::Cancel);
                }
            }
            Action::Type(text) => self.edit(|typed| typed.push_str(&text)),
            Action::Backspace => self.edit(|typed| {
                typed.pop();
            }),
            Action::Move(by) => {
                let moved = |index: usize, count: usize| {
                    (index as i32 + by).checked_rem_euclid(count as i32).unwrap_or(0) as usize
                };
                self.state.overlay = match self.state.overlay.take() {
                    Some(Overlay::Find { query, index }) => {
                        let index = moved(index, self.state.commands(&query).len());
                        Some(Overlay::Find { query, index })
                    }
                    Some(Overlay::Cores { index }) => {
                        Some(Overlay::Cores { index: moved(index, self.state.cores.len() + 1) })
                    }
                    other => other,
                };
            }
            Action::Confirm if matches!(self.state.overlay, Some(Overlay::Keys(_))) => {
                match &self.state.overlay {
                    Some(Overlay::Keys(AtKeys::Typing { provider, key })) => {
                        let (provider, key) = (provider.clone(), key.clone());
                        self.ask_the_keyring(move |engine| {
                            let kept = engine.keep_key(&provider, key);
                            Some(kept.map(|()| "Kept.".into()).map_err(|error| error.to_string()))
                        });
                    }
                    Some(Overlay::Keys(AtKeys::Forgetting(provider))) => {
                        return self.act(Action::ForgetKey(provider.clone()));
                    }
                    _ => {}
                }
            }
            Action::Confirm => {
                let action = match &self.state.overlay {
                    Some(Overlay::Find { query, index }) => {
                        self.state.commands(query).into_iter().nth(*index)?.action
                    }
                    Some(Overlay::Cores { index }) => match self.state.cores.get(*index) {
                        Some(core) => Action::CheckCrash(core.clone()),
                        None => Action::ChooseCore,
                    },
                    _ => return None,
                };
                self.state.overlay = None;
                return self.act(action);
            }
            Action::SetTier(tier) => {
                self.engine.set_trust_tier(tier);
                // What the engine says, not what was asked for.
                self.state.tier = self.engine.trust_tier();
                if tier == self.state.tier {
                    self.state.overlay = None;
                }
            }
            Action::Dismiss => self.state.notice = None,

            Action::ToggleAsk => self.state.ask = !self.state.ask,
            Action::SelectReasoner(id) => {
                self.state.select_reasoner(&id);
            }
            Action::TypeKey(provider) => {
                let at = AtKeys::Typing { provider, key: Secret::default() };
                self.state.overlay = Some(Overlay::Keys(at));
                self.state.key_outcome = None;
            }
            Action::ForgetKey(provider) => {
                let asked = Overlay::Keys(AtKeys::Forgetting(provider.clone()));
                if self.state.overlay.as_ref() == Some(&asked) {
                    self.ask_the_keyring(move |engine| {
                        let gone = engine.forget_key(&provider);
                        Some(gone.map(|()| "Forgotten.".into()).map_err(|error| error.to_string()))
                    });
                } else {
                    self.state.overlay = Some(asked);
                    self.state.key_outcome = None;
                }
            }
            Action::TryKey(provider) => self.ask_the_keyring(move |engine| {
                let tried = engine.try_key(&provider);
                Some(tried.map(|said| format!("{said}.")).map_err(|error| error.to_string()))
            }),
            Action::StartReasoning => {
                let target = self.state.selected_target.clone()?;
                let question = question_for(&self.state);
                let reasoner = self.state.reasoner.selected.clone();
                let request = Request::Reason { target, question, reasoner };
                self.start(Purpose::Reason, "Thinking", request);
            }

            Action::Recheck => {
                if self.probing.is_none() {
                    // It runs a dozen commands, which is long enough to see.
                    let (found, probing) = channel();
                    let engine = Arc::clone(&self.engine);
                    std::thread::spawn(move || found.send(engine.probe_environment()));
                    self.probing = Some(probing);
                    self.state.probing = true;
                }
            }
            Action::Entry(index) => {
                self.state.entry = (self.state.entry != Some(index)).then_some(index);
            }
            Action::Export => {
                let target = self.state.selected_target.clone()?;
                match self.engine.export_session(&target) {
                    Ok((path, redacted)) => {
                        self.state.say(format!("Exported to {}. {redacted}", path.display()));
                    }
                    Err(error) => self.state.warn(format!("Could not export: {error}")),
                }
            }
            Action::ChooseFolder => return Some(Effect::ChooseFolder),
            Action::ChooseSession => return Some(Effect::ChooseSession),
            Action::OpenProject(path) => return Some(Effect::OpenProject(path)),
        }
        None
    }

    /// Change whatever is being typed.
    fn edit(&mut self, edit: impl FnOnce(&mut String)) {
        match &mut self.state.overlay {
            Some(Overlay::Find { query, index }) => {
                edit(query);
                // A shorter list makes the old position point at something the
                // reader never looked at.
                *index = 0;
            }
            // Not while it is being kept: what is shown would not be what is.
            Some(Overlay::Keys(AtKeys::Typing { key, .. })) if self.asking.is_none() => {
                edit(key.edit());
            }
            _ => {}
        }
    }

    /// Whether the change being shown may be written now.
    pub fn may_write(tier: TrustTier) -> bool {
        tier >= TrustTier::Tune
    }
}

/// What to ask. Written here rather than typed, so that a good answer does
/// not depend on the reader being good at asking.
pub fn question_for(state: &AppState) -> String {
    let target = state.target().map_or("this program", |target| target.name.as_str());
    match state.case().map(|case| (&case.subject, &case.title)) {
        Some((Subject::Crash, title)) => {
            format!("Why did {target} crash, and what is the smallest fix? {title}.")
        }
        Some((Subject::Load, title)) => format!("{title}. What would you change first, and why?"),
        Some((Subject::Slowdown { function }, _)) => {
            format!("Why does {function} in {target} take more time than it did?")
        }
        Some((Subject::Copies { generic }, _)) => {
            format!("How could {generic} in {target} be compiled fewer times?")
        }
        Some((Subject::Weight { .. }, title)) => {
            format!("{title}. Does {target} need it, and what would replace it?")
        }
        Some((Subject::Settings { configuration }, _)) => {
            format!("What would {target} give up by building with {configuration}?")
        }
        None => format!(
            "Where did the bytes in {target} go, and which of them could be removed without \
             changing what it does?"
        ),
    }
}

#[cfg(test)]
mod tests;
