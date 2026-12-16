//! Trying a change to the source (`A1.5`).
//!
//! It is not tried in the project. The project is copied beside its other build
//! products, the copy is built and tested as it is, the change is applied
//! there, and the copy goes through the same gates as any proposal. Only a
//! change that passed them can be made in the project, and only where the user
//! and the project both allow it.
//!
//! Both builds are of one copy in one place, because where a program was built
//! is written into it and would otherwise be part of the difference.

use super::{BinmapEngine, Inner};
use crate::cargo::CargoBuildSystem;
use crate::lock::ProjectLock;
use crate::unsafety::Unsafety;
use binmap_core::config::{BenchmarkCommand, TrustTier};
use binmap_core::configuration::BuildConfiguration;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::{EvidenceStore, ToolInvocation};
pub use binmap_core::facade::TriedPatch;
use binmap_core::gate::{Gate, GateOutcome, GateResult};
use binmap_core::tool::ToolRunner;
use binmap_core::traits::{BuildSystem, Target};
use binmap_measure::benchmark::ARTIFACT;
use binmap_measure::{HyperfineBenchmark, NoiseFloor, Samples, measure_size, timing};
use binmap_verify::{Candidate, Harness, SizeObservation};
use cargo_metadata::MetadataCommand;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

impl BinmapEngine {
    /// Build and test a copy of the project without `patch` and then with it.
    ///
    /// It runs what the patch contains, as building and testing any change
    /// does, so it is for a patch the user chose.
    pub fn try_patch(&self, target: &Target, patch: &Path) -> Result<TriedPatch> {
        self.inner.patched(target, patch, false, &mut |_| Ok(()))
    }

    /// The same, and make the change in the project if it passed.
    ///
    /// Needs the Autonomous tier and the project's own word for it, both asked
    /// before anything is built. A change whose tests did not run is not made.
    pub fn make_patch(&self, target: &Target, patch: &Path) -> Result<TriedPatch> {
        let (tier, allowed) = {
            let config = self.inner.config.read().expect("config poisoned");
            (config.trust_tier, config.allow_source_patches)
        };
        tier.require(TrustTier::Autonomous, "change the source")?;
        if !allowed {
            return Err(Error::Other(
                "changing this project's source also needs allow_source_patches = true in its \
                 binmap.toml, above every section"
                    .into(),
            ));
        }
        self.inner.patched(target, patch, true, &mut |_| Ok(()))
    }
}

/// What is done to judge a change, in order.
const STEPS: [&str; 5] = [
    "Copying the project",
    "Building the copy as it is",
    "Testing the copy as it is",
    "Building it with the change",
    "Checking it with the change",
];

impl Inner {
    /// Try a change, keep what it did, and say how it went.
    pub(super) fn run_patch(
        &self,
        run: RunId,
        target: &Target,
        patch: &Path,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: "Trying a change to the source".into(),
            total: Some(STEPS.len()),
        });
        let tried = self.patched(target, patch, false, &mut |step| {
            cancellation.check()?;
            events.emit(EngineEvent::Progress {
                run: run.clone(),
                completed: step,
                message: STEPS[step].into(),
            });
            Ok(())
        });
        events.emit(match tried {
            Ok(tried) => {
                let summary = tried.report.summary();
                self.patches.lock().expect("patches poisoned").insert(target.id.clone(), tried);
                EngineEvent::Finished { run, summary }
            }
            Err(Error::Cancelled) => EngineEvent::Cancelled { run, completed: 0 },
            Err(error) => EngineEvent::Failed { run, error: error.to_string() },
        });
    }

    /// `step` is told before each of [`STEPS`], and can end it there.
    fn patched(
        &self,
        target: &Target,
        patch: &Path,
        make: bool,
        step: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<TriedPatch> {
        let patch = patch.canonicalize().map_err(|source| Error::io(patch, source))?;
        let config = self.config.read().expect("config poisoned").clone();
        let root = config.root.canonicalize().map_err(|source| Error::io(&config.root, source))?;
        let project = Project::read(&root)?;
        let store = self.runner.store().clone();

        let products = root.join(&config.target_directory);
        let _lock = ProjectLock::acquire(&products)?;
        step(0)?;
        let copy = Copy::of(&project, &products)?;
        let there = copy.source.join(root.strip_prefix(&project.top).unwrap_or(Path::new("")));

        // Read before the first build, which takes far longer.
        let change = Change::read(&store, &copy, &project, &patch)?;

        let runner = ToolRunner::new(store.clone(), &there);
        let builder = CargoBuildSystem::new(runner.clone(), copy.folder.join("build"))
            .with_profile(config.profile.clone());
        let release = BuildConfiguration::default_release();
        let (mut plan, _) = self.gates_here();
        plan.env.extend(builder.build_environment(&release));

        step(1)?;
        let built = builder.build(target, &release)?;
        let said = |id| store.get(&id).map(|evidence| evidence.output).unwrap_or_default();
        let Some(artifact) = built.artifact else {
            return Err(Error::Other(format!(
                "a copy of this project does not build even without the change, so the change \
                 cannot be judged. {}",
                first_error(&said(built.evidence))
            )));
        };
        // Kept, because the next build writes over it.
        let was = copy.keep(&artifact, "before")?;
        let (size, measured_before) = measure_size(&runner, &artifact)?;
        let before = size.total_bytes;
        plan.baseline_warnings = built.warnings;
        step(2)?;
        let tests_before = match &plan.test {
            Some(test) => {
                let output = runner.run_with_env(test.clone(), &plan.env)?;
                if !output.succeeded() {
                    return Err(Error::Other(format!(
                        "this project's tests fail in a copy of it even without the change, so \
                         they cannot judge the change. {}",
                        first_error(&output.combined())
                    )));
                }
                tests_passed(&output.combined())
            }
            None => None,
        };

        let unsafe_before = change.unsafety(&copy);
        let tried_on = change.contents(&copy.source);
        change.apply(&store, &copy, &tried_on)?;
        let unsafe_after = change.unsafety(&copy);

        step(3)?;
        let mut candidate = Candidate::new(patch.display().to_string())
            .touching_unsafe(unsafe_before.present || unsafe_after.present)
            .citing([measured_before]);
        let mut after = None;
        let mut is = None;
        if let Some(artifact) = builder.build(target, &release)?.artifact {
            let (size, evidence) = measure_size(&runner, &artifact)?;
            after = Some(size.total_bytes);
            is = Some(copy.keep(&artifact, "after")?);
            candidate = candidate.citing([evidence]).sized(SizeObservation {
                baseline_bytes: before,
                candidate_bytes: size.total_bytes,
            });
        }
        step(4)?;
        let significance = plan.significance;
        let mut report = Harness::new(&runner, plan).verify(&candidate);
        // Last, as a change that fails anything else need not be timed.
        let mut speed = match (&config.benchmark, is) {
            (Some(command), Some(is)) if report.passed() => {
                let judged = compare_speed(&runner, command, &was, &is, significance)?;
                Some(judged.configured(format!("significance: {significance}")))
            }
            _ => None,
        };
        for outcome in &mut report.outcomes {
            match outcome.gate {
                Gate::TestsPass if outcome.result == GateResult::Passed => {
                    let ran =
                        outcome.evidence.last().and_then(|id| tests_passed(&said(id.clone())));
                    *outcome = fewer_tests(outcome.clone(), tests_before, ran);
                }
                Gate::BenchmarkNotWorse => {
                    if let Some(speed) = speed.take() {
                        *outcome = speed;
                    }
                }
                _ => {}
            }
        }
        let mut tried = TriedPatch {
            by_hand: change.command(&project, false),
            files: change.files.clone(),
            patch,
            before,
            after,
            report,
            undo: None,
        };
        if make && tried.report.passed() && tried.was_tested() {
            change.make(&store, &copy, &project, &tried_on)?;
            tried.undo = Some(change.command(&project, true));
        }
        Ok(tried)
    }
}

/// Times each program is measured, in turns.
const ROUNDS: usize = 5;

/// Run the project's own benchmark on both programs, turn and turn about, so
/// that whatever else slows this machine meanwhile slows both.
fn compare_speed(
    runner: &ToolRunner,
    command: &BenchmarkCommand,
    was: &Path,
    is: &Path,
    significance: f64,
) -> Result<GateOutcome> {
    let skipped = |why: &str| Ok(GateOutcome::skipped(Gate::BenchmarkNotWorse, why));
    let names_it = command.program.contains(ARTIFACT)
        || command.arguments.iter().any(|argument| argument.contains(ARTIFACT));
    if !names_it {
        return skipped(
            "the benchmark in binmap.toml does not say {artifact}, so it cannot be pointed at \
             the changed program",
        );
    }
    let Some(benchmark) = HyperfineBenchmark::new(runner.clone(), command.clone()) else {
        return skipped("hyperfine runs the benchmark, and it is not installed");
    };
    let (mut before, mut after, mut evidence) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        for (program, samples) in [(was, &mut before), (is, &mut after)] {
            let (taken, id) = benchmark.samples_for(program)?;
            samples.extend(taken.durations);
            evidence.push(id);
        }
    }
    let Some(floor) = NoiseFloor::from_samples(Samples::new(before)) else {
        return skipped("the benchmark ended too fast to be timed");
    };
    let mut outcome =
        timing::compare(&floor.samples, &Samples::new(after), &floor, significance).outcome();
    outcome.evidence = evidence;
    Ok(outcome)
}

/// Taking tests away is the easiest way to have none fail.
fn fewer_tests(outcome: GateOutcome, before: Option<u64>, after: Option<u64>) -> GateOutcome {
    let Some(before) = before else { return outcome };
    let after = after.unwrap_or(0);
    if before == 0 && after == 0 {
        // cargo calls this a success.
        return GateOutcome::skipped(Gate::TestsPass, "this project has no tests to run");
    }
    if after >= before {
        return GateOutcome { detail: format!("{after} pass, and {before} did before"), ..outcome };
    }
    GateOutcome {
        result: GateResult::Failed,
        detail: format!("{after} pass where {before} did, so what the others checked is not known"),
        ..outcome
    }
}

/// How many tests passed, as cargo's own test harness counts them. `None`
/// where another one ran and nothing here can read it.
fn tests_passed(output: &str) -> Option<u64> {
    let counts = output.lines().filter_map(|line| {
        let rest = line.trim().strip_prefix("test result: ok. ")?;
        rest.split_once(" passed")?.0.parse::<u64>().ok()
    });
    counts.fold(None, |sum, count| Some(sum.unwrap_or(0) + count))
}

fn first_error(output: &str) -> String {
    let telling = |line: &&str| line.starts_with("error") || line.contains("FAILED");
    output.lines().map(str::trim).find(telling).unwrap_or("It gave no reason.").to_string()
}

/// Where the project is, and everything it is built from.
struct Project {
    /// The top of the workspace.
    top: PathBuf,
    /// Cargo's folder of build products, which is not copied.
    products: PathBuf,
    /// Where `top` is in the repository, which is how git names files.
    inside: PathBuf,
}

impl Project {
    fn read(root: &Path) -> Result<Self> {
        let metadata = MetadataCommand::new()
            .manifest_path(root.join("Cargo.toml"))
            .exec()
            .map_err(|error| Error::Config(error.to_string()))?;
        let top = metadata.workspace_root.clone().into_std_path_buf();
        let top = top.canonicalize().map_err(|source| Error::io(&top, source))?;
        for package in metadata.packages.iter().filter(|package| package.source.is_none()) {
            let manifest = package.manifest_path.as_std_path();
            let real = manifest.canonicalize().unwrap_or(manifest.to_path_buf());
            if !real.starts_with(&top) {
                return Err(Error::Other(format!(
                    "`{}` is built from {}, which is outside this project. A change is tried in \
                     a copy, and the copy would not have it",
                    package.name,
                    manifest.display()
                )));
            }
        }
        let repository = top.ancestors().find(|folder| folder.join(".git").exists());
        let inside = repository.and_then(|folder| top.strip_prefix(folder).ok());
        Ok(Self {
            inside: inside.unwrap_or(Path::new("")).to_path_buf(),
            products: metadata.target_directory.into_std_path_buf(),
            top,
        })
    }
}

/// A copy of the project, there until this is dropped.
struct Copy {
    folder: PathBuf,
    source: PathBuf,
}

impl Copy {
    fn of(project: &Project, products: &Path) -> Result<Self> {
        let folder = products.join("patched");
        if folder.exists() {
            // Left by a run that was stopped.
            std::fs::remove_dir_all(&folder).map_err(|source| Error::io(&folder, source))?;
        }
        let copy = Self { source: folder.join("source"), folder };
        copy_folder(&project.top, &copy.source, &[&project.products, products])?;
        Ok(copy)
    }

    /// Put what was built aside, under the name it has.
    fn keep(&self, artifact: &Path, when: &str) -> Result<PathBuf> {
        let folder = self.folder.join(when);
        let kept = folder.join(artifact.file_name().unwrap_or_default());
        std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::copy(artifact, &kept))
            .map_err(|source| Error::io(artifact, source))?;
        Ok(kept)
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// Everything but the history and what cargo built. What git ignores is
/// copied, because a build may read it.
fn copy_folder(from: &Path, to: &Path, skip: &[&Path]) -> Result<()> {
    std::fs::create_dir_all(to).map_err(|source| Error::io(to, source))?;
    let entries = std::fs::read_dir(from).map_err(|source| Error::io(from, source))?;
    for entry in entries {
        let entry = entry.map_err(|source| Error::io(from, source))?;
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().map_err(|source| Error::io(&path, source))?;
        let done = if kind.is_symlink() {
            std::fs::read_link(&path).and_then(|to| std::os::unix::fs::symlink(to, &target))
        } else if kind.is_dir() {
            let cache = path.join("CACHEDIR.TAG").exists();
            if entry.file_name() != ".git" && !cache && !skip.contains(&path.as_path()) {
                copy_folder(&path, &target, skip)?;
            }
            Ok(())
        } else if kind.is_file() {
            std::fs::copy(&path, &target).map(drop)
        } else {
            // A socket or a pipe. Reading a pipe would wait for ever.
            Ok(())
        };
        done.map_err(|source| Error::io(&path, source))?;
    }
    Ok(())
}

/// A patch, and how to apply it to the copy.
struct Change {
    patch: PathBuf,
    files: Vec<String>,
    /// Leading folders to take off its names, as `git apply -p` counts them.
    strip: usize,
}

impl Change {
    fn read(store: &EvidenceStore, copy: &Copy, project: &Project, patch: &Path) -> Result<Self> {
        let listed = git_apply(store, &copy.source, &["--numstat", "-z"], patch)?;
        let named: Vec<PathBuf> = listed
            .split('\0')
            .filter_map(|entry| entry.splitn(3, '\t').nth(2))
            .map(PathBuf::from)
            .collect();
        if named.is_empty() {
            return Err(Error::Other(format!("{} changes no files", patch.display())));
        }
        // `git diff` names files from the top of the repository, which may be
        // above the project.
        let within = |file: &&PathBuf| file.starts_with(&project.inside);
        let depth = project.inside.components().count();
        let strip = match named.iter().filter(within).count() {
            all if all == named.len() => depth,
            0 => 0,
            _ => {
                let other = named.iter().find(|file| !within(file)).expect("one is not within");
                return Err(Error::Other(format!(
                    "the patch also changes {}, which is outside this project",
                    other.display()
                )));
            }
        };
        let files = named.iter().map(|file| {
            let file: PathBuf = file.components().skip(strip).collect();
            let plain = file.components().all(|part| matches!(part, Component::Normal(_)));
            plain.then(|| file.display().to_string()).ok_or_else(|| {
                Error::Other(format!("the patch names {}, which is not a file", file.display()))
            })
        });
        let change =
            Self { files: files.collect::<Result<_>>()?, patch: patch.to_path_buf(), strip };
        // Asked now, and not after the first build.
        change.git(store, &copy.source, &["--check"])?;
        Ok(change)
    }

    fn git(&self, store: &EvidenceStore, folder: &Path, asked: &[&str]) -> Result<String> {
        let level = format!("-p{}", self.strip + 1);
        let mut arguments = vec![level.as_str()];
        arguments.extend(asked);
        git_apply(store, folder, &arguments, &self.patch)
    }

    /// What its files hold, in their order. `None` for one that is not there.
    fn contents(&self, folder: &Path) -> Vec<Option<Vec<u8>>> {
        self.files.iter().map(|file| std::fs::read(folder.join(file)).ok()).collect()
    }

    /// Make the change in the project.
    fn make(
        &self,
        store: &EvidenceStore,
        copy: &Copy,
        project: &Project,
        tried_on: &[Option<Vec<u8>>],
    ) -> Result<()> {
        if self.contents(&project.top) != tried_on {
            return Err(Error::Other(
                "the change passed, and was not made: a file it changes has been edited since it \
                 was tried. Try it again"
                    .into(),
            ));
        }
        self.git(store, &project.top, &[])?;
        if self.contents(&project.top) != self.contents(&copy.source) {
            return Err(Error::Other(
                "the project's files are not as the change left them in the copy. Look at them \
                 before going on"
                    .into(),
            ));
        }
        Ok(())
    }

    /// The command that makes the change in the project, or takes it out.
    fn command(&self, project: &Project, out: bool) -> String {
        format!(
            "cd {} && GIT_CEILING_DIRECTORIES={} git apply {}-p{} {}",
            quoted(&project.top),
            quoted(above(&project.top)),
            if out { "-R " } else { "" },
            self.strip + 1,
            quoted(&self.patch)
        )
    }

    fn apply(
        &self,
        store: &EvidenceStore,
        copy: &Copy,
        tried_on: &[Option<Vec<u8>>],
    ) -> Result<()> {
        self.git(store, &copy.source, &[])?;
        // git can pass over a file and call it done.
        let now = self.contents(&copy.source);
        for ((file, was), is) in self.files.iter().zip(tried_on).zip(&now) {
            if was == is {
                return Err(Error::Other(format!(
                    "{file} is the same with the patch as without it, so there is nothing to try"
                )));
            }
        }
        Ok(())
    }

    fn unsafety(&self, copy: &Copy) -> Unsafety {
        let files: Vec<PathBuf> = self.files.iter().map(|file| copy.source.join(file)).collect();
        Unsafety::in_files(files.iter().map(PathBuf::as_path))
    }
}

/// For a shell, which takes everything between two quotes as it is.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', r"'\''"))
}

fn above(folder: &Path) -> &Path {
    folder.parent().unwrap_or(folder)
}

/// Run `git apply` in a folder that is in no repository as far as it knows.
///
/// In one, it passes over every file outside the folder it is run in, and says
/// that it succeeded.
fn git_apply(store: &EvidenceStore, folder: &Path, asked: &[&str], patch: &Path) -> Result<String> {
    let mut arguments = vec!["apply".to_string()];
    arguments.extend(asked.iter().map(|argument| argument.to_string()));
    arguments.push(patch.display().to_string());
    let alone = BTreeMap::from([(
        "GIT_CEILING_DIRECTORIES".to_string(),
        above(folder).display().to_string(),
    )]);
    let output = ToolRunner::new(store.clone(), folder)
        .run_with_env(ToolInvocation::new("git", arguments), &alone)?;
    if !output.succeeded() {
        let said = output.stderr.lines().next().unwrap_or("git gave no reason").to_string();
        return Err(Error::Other(format!("the patch does not apply to this project: {said}")));
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_are_counted_over_every_program_that_ran_some() {
        let said = "running 2 tests\n..\ntest result: ok. 2 passed; 0 failed; 0 ignored\n\n\
                    running 3 tests\n...\ntest result: ok. 3 passed; 0 failed; 0 ignored\n";
        assert_eq!(tests_passed(said), Some(5));
        assert_eq!(tests_passed("PASS src/index.test.ts"), None);
    }

    #[test]
    fn a_benchmark_that_cannot_run_the_changed_program_is_not_run() {
        let runner = ToolRunner::new(EvidenceStore::new(), ".");
        let command = BenchmarkCommand {
            program: "no-such-program".into(),
            arguments: vec!["--bench".into()],
            samples: 5,
        };
        let here = Path::new("app");
        let judged = compare_speed(&runner, &command, here, here, 0.05).unwrap();
        assert!(judged.detail.contains("{artifact}"), "{judged:?}");
        assert!(matches!(judged.result, GateResult::Skipped { .. }));
        assert!(runner.store().is_empty(), "something was run");
    }

    #[test]
    fn a_change_that_takes_tests_away_is_not_one_that_passes_them() {
        let passed = || GateOutcome::new(Gate::TestsPass, GateResult::Passed, "the suite passes");
        assert!(fewer_tests(passed(), Some(6), Some(5)).result.is_failure());
        assert!(fewer_tests(passed(), Some(6), None).result.is_failure());
        assert_eq!(fewer_tests(passed(), Some(6), Some(7)).result, GateResult::Passed);
        assert_eq!(fewer_tests(passed(), None, None), passed());
        let none = fewer_tests(passed(), Some(0), Some(0)).result;
        assert!(matches!(none, GateResult::Skipped { .. }), "nothing was checked");
    }
}
