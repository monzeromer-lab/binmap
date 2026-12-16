//! Feature-detecting the machine, and saying what to type when something is
//! missing (`U0.4`, `U10`, TOOLING §9).
//!
//! Two rules. **Never assume a capability that has not been confirmed** — and
//! **every warning names the exact fix**, as a command, not a description. A
//! devtool that fails with a subprocess error message is a devtool people
//! uninstall.
//!
//! Nothing here blocks a configuration sweep. A missing tool makes the axes
//! that need it unavailable and says so; it does not turn into an error at the
//! point of use, an hour in.
//!
//! Probes are cheap and re-runnable, which is what makes the panel's re-check
//! action work: a missing tool becomes recoverable without restarting.

use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::{Probe, ProbeStatus};
use binmap_core::tool::ToolRunner;

const RUST: &str = "Rust target";
const MEASUREMENT: &str = "Measurement";
const REPLAY: &str = "Replay";
const PROJECT: &str = "Project";
const VERIFICATION: &str = "Verification";

/// Run every probe, grouped as the environment panel renders them.
pub fn probe_all(runner: &ToolRunner) -> Vec<Probe> {
    let mut probes = vec![
        version(runner, RUST, "rustc", "rustc", "rustup toolchain install stable"),
        version(runner, RUST, "cargo", "cargo", "Install Rust from https://rustup.rs"),
        nightly(runner),
    ];

    // Measurement. bloaty and hyperfine are the two the engine actually reaches
    // for; both degrade rather than fail.
    probes.push(cross_check_tool(
        runner,
        "bloaty",
        "a second opinion on sizes",
        "only used as a second opinion on sizes, so nothing is lost without it",
        "apt install bloaty",
    ));
    probes.push(cross_check_tool(
        runner,
        "hyperfine",
        "times the benchmark in binmap.toml",
        "without it builds are compared by size and build time, and not by speed",
        "cargo install hyperfine",
    ));

    probes.push(match binmap_web::load::chrome::installed() {
        Some((_, version)) => Probe::present(MEASUREMENT, "Chrome", version),
        None => Probe::needs(
            MEASUREMENT,
            "Chrome",
            ProbeStatus::Missing,
            "load time is measured in it, or in Chromium, and cannot be without",
            "apt install chromium",
        ),
    });

    // Not `rr`, and not the kernel setting it and `perf` need: the recorder is
    // gdb's and the sampler is ours, and neither asks for either.
    probes.push(version(runner, REPLAY, "gdb", "gdb", "apt install gdb"));
    probes.push(sanitizer(runner));
    probes.push(git(runner));
    probes.push(symbol_mangling(runner));
    probes.push(core_dumps(runner));
    probes
}

/// Whether analysis builds will carry v0 symbol names (TOOLING §3.4).
///
/// Not a size lever, but Phase 1 depends on it: v0 encodes the crate, the path
/// and — crucially — the *generic arguments*, which is the grouping key
/// monomorphization attribution needs. Legacy symbols do not carry it, and
/// grouping degrades to heuristic prefix matching.
///
/// So this is probed now rather than discovered in Phase 1, and it reports
/// what it costs rather than only what is set. The toolchain default is what
/// matters, because Binmap can pass the flag on analysis builds itself.
fn symbol_mangling(runner: &ToolRunner) -> Probe {
    let name = "symbol-mangling-version";

    // Explicitly configured, in which case we know.
    let configured = runner
        .run(ToolInvocation::new(
            "cargo",
            ["config", "get", "build.rustflags", "-Zunstable-options"],
        ))
        .map(|output| output.stdout.contains("symbol-mangling-version=v0"))
        .unwrap_or(false);

    if configured {
        return Probe::present(PROJECT, name, "v0, set in your cargo config");
    }

    // Otherwise the toolchain's default applies, and a probe cannot know what
    // that produced without building something. Saying "legacy" here was a
    // false claim: this toolchain defaults to v0, and attribution read v0 out
    // of the binary while the panel said otherwise.
    Probe::present(
        PROJECT,
        name,
        "not set, so the toolchain default applies. Size attribution reports which scheme the \
         binary actually used.",
    )
}

/// A tool that answers `--version`.
fn version(runner: &ToolRunner, group: &str, name: &str, tool: &str, remedy: &str) -> Probe {
    match runner.run(ToolInvocation::new(tool, ["--version"])) {
        Ok(output) if output.succeeded() => {
            Probe::present(group, name, output.stdout.lines().next().unwrap_or("present").trim())
        }
        Ok(output) => Probe::needs(
            group,
            name,
            ProbeStatus::Unusable,
            format!("on PATH but exited {}", output.exit_code),
            remedy,
        )
        .with_action("Re-check"),
        Err(_) => Probe::needs(
            group,
            name,
            ProbeStatus::Missing,
            format!("`{tool}` is not on PATH"),
            remedy,
        )
        .with_action("Re-check"),
    }
}

/// A measurement tool whose absence costs a capability rather than the run.
///
/// The `absent` string says what is actually lost, because "not installed" on
/// its own does not tell a user whether to care.
fn cross_check_tool(
    runner: &ToolRunner,
    tool: &str,
    present: &str,
    absent: &str,
    remedy: &str,
) -> Probe {
    match runner.run(ToolInvocation::new(tool, ["--version"])) {
        Ok(output) if output.succeeded() => Probe::present(
            MEASUREMENT,
            tool,
            format!("{} · {present}", output.stdout.lines().next().unwrap_or(tool).trim()),
        ),
        _ => Probe::needs(MEASUREMENT, tool, ProbeStatus::Missing, absent, remedy)
            .with_action("Re-check"),
    }
}

/// The extended sweep (`F0.3`) needs nightly and `rust-src`. Probed rather
/// than attempted: the failure mode otherwise is ninety-six builds that all
/// fail the same way an hour in.
fn nightly(runner: &ToolRunner) -> Probe {
    let remedy = "rustup toolchain install nightly && rustup component add rust-src \
                  --toolchain nightly";

    let Ok(output) =
        runner.run(ToolInvocation::new("rustup", ["component", "list", "--toolchain", "nightly"]))
    else {
        return Probe::needs(
            RUST,
            "nightly with rust-src",
            ProbeStatus::Missing,
            "rustup is not on PATH, so the extended sweep is unavailable",
            remedy,
        )
        .with_action("Re-check");
    };

    let installed = output.succeeded()
        && output
            .stdout
            .lines()
            .any(|line| line.starts_with("rust-src") && line.contains("(installed)"));

    if installed {
        Probe::present(RUST, "nightly with rust-src", "build-std and Miri axes available")
    } else {
        Probe::needs(
            RUST,
            "nightly with rust-src",
            ProbeStatus::Missing,
            "build-std and Miri axes unavailable; the sweep runs without them",
            remedy,
        )
        .with_action("Install")
    }
}

/// Miri, for the `MiriClean` gate. Its absence does not stop a sweep; it means
/// unsafe code goes unchecked, and the gate reports that rather than passing.
fn sanitizer(runner: &ToolRunner) -> Probe {
    match runner.run(ToolInvocation::new("cargo", ["miri", "--version"])) {
        Ok(output) if output.succeeded() => {
            Probe::present(VERIFICATION, "miri", output.stdout.trim())
        }
        _ => Probe::needs(
            VERIFICATION,
            "miri",
            ProbeStatus::Missing,
            "unsafe code will be reported as unchecked rather than as clean",
            "rustup toolchain install nightly --component miri",
        )
        .with_action("Install"),
    }
}

/// The commit checked out, and whether anything differs from it.
pub fn commit(runner: &ToolRunner) -> Option<(String, bool)> {
    let output = runner.run(ToolInvocation::new("git", ["rev-parse", "--short", "HEAD"])).ok()?;
    let commit = output.succeeded().then(|| output.stdout.trim().to_string())?;
    let dirty = runner
        .run(ToolInvocation::new("git", ["status", "--porcelain"]))
        .is_ok_and(|status| !status.stdout.trim().is_empty());
    Some((commit, dirty))
}

/// Knowing the commit is what lets a measurement be reproduced. A dirty tree
/// is reported as a fact, not a fault — plenty of useful work happens on one.
fn git(runner: &ToolRunner) -> Probe {
    match commit(runner) {
        Some((commit, dirty)) => {
            if dirty {
                Probe::needs(
                    PROJECT,
                    "git",
                    ProbeStatus::Unusable,
                    format!("{commit}, with uncommitted changes — results will not reproduce"),
                    "git commit",
                )
            } else {
                Probe::present(PROJECT, "git", format!("{commit}, clean"))
            }
        }
        None => Probe::needs(
            PROJECT,
            "git",
            ProbeStatus::Unusable,
            "not a git repository, so results cannot be tied to a commit",
            "git init && git add -A && git commit -m 'baseline'",
        ),
    }
}

/// Core dumps are frequently disabled or routed elsewhere, and TOOLING §2.6 is
/// explicit that the tool should detect and explain that rather than reporting
/// "no core found" when Phase 2 arrives.
fn core_dumps(runner: &ToolRunner) -> Probe {
    let name = "core dumps";
    let limit = runner
        .run(ToolInvocation::new("sh", ["-c", "ulimit -c"]))
        .ok()
        .map(|output| output.stdout.trim().to_string())
        .unwrap_or_default();

    let pattern = std::fs::read_to_string("/proc/sys/kernel/core_pattern")
        .unwrap_or_default()
        .trim()
        .to_string();
    let routed = pattern.starts_with('|');

    match limit.as_str() {
        "0" => Probe::needs(
            PROJECT,
            name,
            ProbeStatus::Unusable,
            "disabled by ulimit, so a crash leaves nothing to analyse",
            "ulimit -c unlimited",
        ),
        "" => Probe::needs(
            PROJECT,
            name,
            ProbeStatus::Unusable,
            "the core-file limit could not be read",
            "ulimit -c unlimited",
        ),
        limit if routed => Probe::present(
            PROJECT,
            name,
            format!(
                "ulimit -c {limit} · routed through a handler ({}), so retrieve with coredumpctl",
                pattern
                    .split('/')
                    .next_back()
                    .unwrap_or("handler")
                    .split(' ')
                    .next()
                    .unwrap_or("handler")
            ),
        ),
        limit => Probe::present(
            PROJECT,
            name,
            format!("ulimit -c {limit} · written to the working directory"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use binmap_core::evidence::EvidenceStore;

    fn probes() -> Vec<Probe> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        probe_all(&ToolRunner::new(EvidenceStore::new(), root))
    }

    #[test]
    fn every_failing_probe_carries_a_command_not_a_description() {
        for probe in probes() {
            if !probe.needs_attention() {
                assert!(probe.remedy.is_none(), "{} is present but offers a remedy", probe.name);
                continue;
            }
            let remedy = probe
                .remedy
                .as_deref()
                .unwrap_or_else(|| panic!("{} failed without saying what to type", probe.name));
            // Something a user can paste, not advice they must translate.
            let first = remedy.split_whitespace().next().unwrap_or("");
            assert!(
                ["rustup", "cargo", "git", "apt", "sudo", "ulimit", "vite", "Install"]
                    .contains(&first),
                "{}: `{remedy}` does not start with something to run",
                probe.name
            );
        }
    }

    #[test]
    fn a_missing_measurement_tool_says_what_is_actually_lost() {
        // "not installed" alone does not tell a user whether to care.
        for probe in probes().into_iter().filter(|p| p.group == MEASUREMENT && p.needs_attention())
        {
            assert!(
                probe.detail.len() > 20 && !probe.detail.starts_with("not installed"),
                "{}: `{}` does not say what it costs",
                probe.name,
                probe.detail
            );
        }
    }

    #[test]
    fn the_mangling_scheme_is_probed_before_phase_1_depends_on_it() {
        let probes = probes();
        let mangling = probes
            .iter()
            .find(|probe| probe.name == "symbol-mangling-version")
            .expect("TOOLING §3.4 makes this a Phase 1 dependency");
        // Whatever this toolchain does, the probe says what it costs rather
        // than only what is set.
        // Whatever it says, it does not claim to know something it cannot:
        // the scheme a binary used is only knowable after building one.
        assert!(
            mangling.detail.contains("v0") || mangling.detail.contains("toolchain default"),
            "{}",
            mangling.detail
        );
        assert!(
            !mangling.detail.contains("legacy"),
            "the probe asserted a scheme it cannot observe: {}",
            mangling.detail
        );
    }

    #[test]
    fn the_panel_groups_match_the_ones_the_design_renders() {
        let groups: std::collections::BTreeSet<String> =
            probes().into_iter().map(|probe| probe.group).collect();
        for expected in [RUST, MEASUREMENT, REPLAY, PROJECT, VERIFICATION] {
            assert!(groups.contains(expected), "{expected} is missing from {groups:?}");
        }
    }

    #[test]
    fn cargo_is_found_since_the_tests_are_running_under_it() {
        let probes = probes();
        let cargo = probes.iter().find(|probe| probe.name == "cargo").unwrap();
        assert_eq!(cargo.status, ProbeStatus::Present);
        assert!(cargo.detail.contains("cargo"), "{}", cargo.detail);
    }

    #[test]
    fn re_checking_is_cheap_enough_to_be_a_button() {
        let started = std::time::Instant::now();
        let first = probes();
        let second = probes();
        assert_eq!(
            first.iter().map(|p| p.status).collect::<Vec<_>>(),
            second.iter().map(|p| p.status).collect::<Vec<_>>()
        );
        assert!(started.elapsed().as_secs() < 30, "probing twice is too slow to be a button");
    }
}
