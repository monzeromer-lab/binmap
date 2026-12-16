//! Everything Find can do.

use super::{Action, AppState, AtKeys, Overlay, Place, permission};
use crate::control::Control;
use binmap_core::capability::Capability;
use binmap_core::config::TrustTier;
use binmap_core::facade::Product;
use binmap_core::map::Lens;
use binmap_core::worklist::{Question, Subject, short_path};

/// One line in Find. Choosing it does exactly what the button does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub label: String,
    pub group: &'static str,
    pub shortcut: Option<&'static str>,
    pub action: Action,
}

impl AppState {
    /// Every command that would do something now, filtered by `query`.
    ///
    /// An action that exists only as a click is a bug, so everything the
    /// pages offer is here too.
    pub fn commands(&self, query: &str) -> Vec<Command> {
        let mut commands = Vec::new();
        let mut add = |group, label: String, shortcut, action| {
            commands.push(Command { label, group, shortcut, action });
        };
        let readings = self.holdings.readings();

        if let Some(progress) = self.progress.as_ref().filter(|progress| !progress.stopping) {
            let label = format!("Stop: {}", progress.title);
            add("Running", label, Some("Esc"), Action::Cancel);
        }

        add("Go to", "Summary".into(), Some("Ctrl 1"), Action::Go(Place::Summary));
        if self.has_map() {
            add("Go to", "Browse the program".into(), Some("Ctrl 2"), Action::Go(Place::Map));
        }
        for case in &self.list.cases {
            add("Go to", case.title.clone(), None, Action::Go(Place::Case(case.id.clone())));
        }
        if self.holdings.profile.is_some() {
            add("Go to", "Where the time goes".into(), None, Action::Go(Place::Speed));
        }
        if self.holdings.sweep.is_some() {
            add("Go to", "Every build that was tried".into(), None, Action::Go(Place::Settings));
        }
        add("Go to", "What this computer has and lacks".into(), None, Action::Go(Place::Machine));
        add("Go to", "Everything Binmap ran".into(), None, Action::Go(Place::Log));
        if self.can_try_a_change() {
            let label = "Try a change to the source".to_string();
            add("Go to", label, None, Action::Go(Place::Change));
        }

        if self.target().is_some() && self.progress.is_none() {
            for (question, capability) in [
                (Question::Size, Capability::SizeAttribution),
                (Question::Speed, Capability::PerformanceAttribution),
                (Question::Settings, Capability::ConfigurationSweep),
                (Question::Crash, Capability::CrashAnalysis),
                (Question::Load, Capability::LoadTime),
            ] {
                if self.can(capability) {
                    let again = match question {
                        Question::Size => readings.attribution.is_some(),
                        Question::Speed => readings.profile.is_some(),
                        Question::Settings => readings.sweep.is_some(),
                        Question::Crash => false,
                        Question::Load => readings.load.is_some(),
                    };
                    let label = match again {
                        true => format!("Check again: {}", question.title()),
                        false => format!("Check: {}", question.title()),
                    };
                    add("Check", label, None, Action::Check(question));
                }
            }
            if self.can_measure_again() {
                add("Check", "Measure again".into(), Some("Ctrl R"), Action::MeasureAgain);
            }
            if self.holdings.unfinished.is_some() {
                let label = "Carry on with the builds that were not tried".into();
                add("Check", label, None, Action::CarryOn);
            }
            if readings.attribution.is_some() || readings.profile.is_some() {
                let label = "Compare with today's measurements from now on".into();
                add("Check", label, None, Action::Rebase);
            }
        }

        commands.extend(self.on_this_page());
        let mut add = |group, label: String, shortcut, action| {
            commands.push(Command { label, group, shortcut, action });
        };
        if self.holdings.crash.is_some() {
            match &self.holdings.replay {
                None if self.progress.is_none() && self.can(Capability::ReplayDebugging) => {
                    let label = "Find the line that set the bad value".to_string();
                    add("Check", label, None, Action::Record);
                }
                Some(replay) if replay.cause().is_some() => {
                    let label = "Show the line that set the bad value".to_string();
                    let action = match self.watching {
                        true => Action::Watching(false),
                        false => Action::Moment(0),
                    };
                    add("Go to", label, None, action);
                }
                _ => {}
            }
        }
        if self.undoable.is_some() {
            let label = "Undo the last change to Cargo.toml".to_string();
            add("Change", label, None, Action::Undo);
        }

        if self.has_baseline() {
            let label = match self.on_its_own {
                true => format!("Compare the summary with {}", self.baseline()),
                false => "Show the summary on its own".into(),
            };
            add("Change", label, None, Action::Compare(self.on_its_own));
        }

        for lens in Lens::ALL {
            if lens.missing(&readings).is_none() && readings.attribution.is_some() {
                let label = format!("Colour the map by {}", lens.label().to_lowercase());
                add("Map", label, None, Action::Lens(lens));
            }
        }
        if self.region.is_some() {
            add("Map", "Show the whole program".into(), None, Action::Region(None));
        }
        for region in readings.attribution.iter().flat_map(|a| &a.regions).take(MOST_AREAS) {
            let label = format!("Show {} on the map", region.name);
            add("Map", label, None, Action::Region(Some(region.name.clone())));
        }

        for target in &self.targets {
            if Some(&target.id) != self.selected_target.as_ref() {
                let label = format!("Switch to {}", target.name);
                add("Program", label, None, Action::SelectTarget(target.id.clone()));
            }
        }
        add("Program", "Open another project".into(), Some("Ctrl O"), Action::ChooseFolder);
        add("Program", "Open a session somebody sent".into(), None, Action::ChooseSession);
        if self.has_checked_anything() {
            let label = "Export what was measured, with private paths removed".to_string();
            add("Program", label, Some("Ctrl E"), Action::Export);
        }
        add("Program", "Choose another program".into(), None, Action::Open(Overlay::Targets));
        let label = "Change what Binmap may do here".to_string();
        add("Program", label, None, Action::Open(Overlay::Permission));
        for tier in [TrustTier::Observe, TrustTier::Propose, TrustTier::Tune] {
            if tier != self.tier {
                let label = format!("Change what Binmap may do to: {}", permission(tier).0);
                add("Program", label, None, Action::SetTier(tier));
            }
        }
        add("Program", "Ask about this program".into(), Some("Ctrl J"), Action::ToggleAsk);
        let keys = Action::Open(Overlay::Keys(AtKeys::List));
        add("Ask", "Add or forget a model's key".into(), None, keys);
        if self.can_reason() && self.progress.is_none() {
            let label = format!("Ask now: {}", crate::control::question_for(self));
            add("Ask", label, None, Action::StartReasoning);
        }
        for reasoner in &self.reasoner.available {
            if reasoner.is_selectable() && reasoner.id != self.reasoner.selected {
                let label = format!("Let {} think about it", reasoner.display);
                add("Ask", label, None, Action::SelectReasoner(reasoner.id.clone()));
            }
        }
        if self.notice.is_some() {
            add("Running", "Dismiss the message".into(), None, Action::Dismiss);
        }

        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        commands.retain(|command| {
            if self.shared.is_some() && command.action.needs_the_project() {
                return false;
            }
            let label = command.label.to_lowercase();
            words.iter().all(|word| label.contains(word))
        });
        commands
    }

    /// What only the page in view offers.
    fn on_this_page(&self) -> Vec<Command> {
        let mut commands = Vec::new();
        let mut add = |label: String, action| {
            commands.push(Command { label, group: "This page", shortcut: None, action });
        };
        let subject = self.case().map(|case| &case.subject);
        let h = &self.holdings;

        if self.proposal.is_some() {
            if Control::may_write(self.tier) {
                add("Write the change to Cargo.toml".into(), Action::Write);
            }
            add("Put the change away without writing it".into(), Action::PutAway);
        }
        if self.place == Place::Settings || matches!(subject, Some(Subject::Settings { .. })) {
            if let Some(id) = self.can_apply() {
                let label = "Apply to Cargo.toml, after showing the lines".to_string();
                add(label, Action::Propose(id.to_string()));
            }
            let page = h.sweep.as_ref().is_some_and(|sweep| sweep.product != Product::Program);
            if let Some((id, text)) = self.flags_to_copy() {
                let flags = h.sweep.iter().flat_map(|sweep| &sweep.measured);
                let flags = flags.filter(|build| build.id == id).any(|build| build.flags == text);
                let what = if page && flags { "Copy the flags" } else { "Copy the command" };
                add(what.into(), Action::CopyPatch(id.to_string()));
            } else if let Some(id) =
                self.shown_configuration().filter(|_| !page && self.shared.is_none())
            {
                add("Copy the patch".into(), Action::CopyPatch(id.to_string()));
            }
            if !self.show_all {
                add("Show every build".into(), Action::ShowAll);
            }
            for build in h.sweep.iter().flat_map(|sweep| &sweep.measured) {
                let label = match build.flags.as_str() {
                    "" => "Look at the build with your own settings".to_string(),
                    flags => format!("Look at the build with {flags}"),
                };
                add(label, Action::Configuration(build.id.clone()));
            }
        }
        if let (Some(Subject::Crash), Some(crash)) = (subject, &h.crash) {
            if !self.show_all {
                add("Show every call".into(), Action::ShowAll);
            }
            for name in self.watchable() {
                add(format!("Show every change to {name}"), Action::Watch(name.to_string()));
            }
            if let (Some(watched), Some(_)) = (&h.watched, &h.replay) {
                let label = match (self.watching, &watched.watched) {
                    (false, Some(watched)) => format!("Back to the changes to {}", watched.name),
                    _ => "Back to the bad value".into(),
                };
                add(label, Action::Watching(!self.watching));
            }
            let moments = self.recording().into_iter().flat_map(|r| &r.moments).enumerate();
            for (index, moment) in moments {
                let label = format!("Go to {}:{} in the recording", moment.file, moment.line);
                add(label, Action::Moment(index));
            }
            for (index, entry) in crash.entries.iter().enumerate() {
                let name = entry.function.as_deref().map_or("unknown code".into(), short_path);
                add(format!("Look at call {}: {name}", index + 1), Action::Frame(index));
            }
        }
        if self.place == Place::Speed || matches!(subject, Some(Subject::Slowdown { .. })) {
            if self.zoom().is_some() {
                add("Show the whole program's time".into(), Action::Flame(None));
            }
            if h.profile.as_ref().is_some_and(|profile| profile.comparison.is_some()) {
                let label = match self.by_owner {
                    true => format!("Colour by what changed since {}", self.baseline()),
                    false => "Colour by whose code it is".into(),
                };
                add(label, Action::Since(self.by_owner));
            }
            let bars = h.profile.iter().flat_map(|profile| &profile.logical).enumerate();
            for (index, frame) in bars.take(MOST_BARS) {
                add(
                    format!("Zoom in on {}", short_path(&frame.function)),
                    Action::Flame(Some(index)),
                );
            }
        }
        if self.is_browsing() {
            let asked =
                binmap_core::map::questions(self.region.as_deref(), &self.list, &h.readings());
            for (index, asked) in asked.into_iter().enumerate() {
                add(asked.question, Action::Question(index));
            }
        }
        if self.place == Place::Change && self.progress.is_none() {
            match (self.tried(), &self.change) {
                (Some(tried), _) if tried.report.passed() => {
                    add("Copy the command that makes the change".into(), Action::CopyChange);
                }
                (None, Some(_)) => add("Try the change in a copy".into(), Action::TryChange),
                _ => {}
            }
            add("Choose a change to the source".into(), Action::ChooseChange);
        }
        if self.place == Place::Machine && !self.probing {
            add("Look at this computer again".into(), Action::Recheck);
        }
        if self.place == Place::Log {
            if !self.show_all {
                add("Show every command".into(), Action::ShowAll);
            }
            for (index, entry) in self.log.iter().enumerate().take(MOST_AREAS) {
                add(format!("Open: {}", entry.invocation.command_line()), Action::Entry(index));
            }
        }
        commands
    }
}

/// The drawing's widest are first at every depth, and nobody types for the rest.
const MOST_BARS: usize = 400;

/// Enough areas to find any worth finding, few enough to filter on a keystroke.
const MOST_AREAS: usize = 200;
