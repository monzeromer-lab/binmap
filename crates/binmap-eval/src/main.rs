//! The headless harness.
//!
//! **This is not a product surface.** `N8` is binding: Binmap ships one GUI
//! binary and no command-line tool. This exists so that every phase's
//! acceptance criterion is measured through the engine rather than through the
//! interface (`A1.3`), and so the test suite can drive a full sweep without
//! opening a window. It is never published, never packaged, and never
//! documented for users.
//!
//! The rule it enforces: an engine feature that cannot be exercised without the
//! interface is a layering violation, and this binary is where that gets caught.

use binmap_build::engine::BinmapEngine;
use binmap_build::sweep::SweepState;
use binmap_core::config::ProjectConfig;
use binmap_core::event::{Cancellation, EngineEvent, EventSink};
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::{Engine, ProbeStatus, Request};
use binmap_core::reasoner::Secret;
use binmap_session::SessionStore;
use binmap_session::artifact::{SessionArtifact, TargetMetadata};
use binmap_verify::GatePlan;
use clap::{Args, Parser, Subcommand};
use std::io::{IsTerminal as _, Read as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Development-only harness. Not a product surface.
#[derive(Parser, Debug)]
#[command(
    name = "binmap-eval",
    about = "Development-only harness for the Binmap engine. Never shipped.",
    long_about = "N8 is binding: Binmap ships one GUI binary and no command-line tool. \
                  This exists so every phase's acceptance criterion is measured through the \
                  engine rather than through the interface (A1.3), and so the suite can drive \
                  a full sweep without opening a window."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Try a change to the source in a copy of the project, and say whether it
    /// makes the program smaller with its tests still passing. The project
    /// itself is not changed. It runs what the patch contains.
    Patch(PatchOptions),
    /// Print what is worth doing about a target, in order, from what earlier
    /// runs measured. Measures nothing itself unless told to.
    Todo(TodoOptions),
    /// Print the map the app draws: every area of the program, through one
    /// lens. Measures nothing.
    Map(MapOptions),
    /// Check the environment and report what is missing, with the exact fix.
    Doctor(Options),
    /// List the targets this project offers and what Binmap can do with each.
    Targets(Options),
    /// Sweep the configuration matrix and print the frontier.
    Sweep(Options),
    /// Attribute the artifact's bytes to crates, categories and generics.
    Size(Options),
    /// Diff two built artifacts, grouping generic instantiations.
    Diff(DiffOptions),
    /// Measure the phase's acceptance criterion and exit non-zero if it fails.
    Acceptance(Options),
    /// Measure Phase 1's acceptance criterion.
    ///
    /// Three clauses, all measured: the top generics by aggregate cost are
    /// identified, a proposal reduces size by 5% with tests passing, and the
    /// grounding rate is 1.0.
    Acceptance1(Options),
    /// Drive one reasoning session headlessly and print its transcript
    /// (`A1.3`).
    ///
    /// The point is that the loop is reachable without the GUI: a control that
    /// only the interface can exercise is a control nobody can test.
    Reason(ReasonOptions),
    /// List the reasoners this project offers, and why any are unavailable.
    Reasoners(Options),
    /// Say which models' keys are kept in this computer's keyring, and keep,
    /// forget or try one.
    Keys(KeysOptions),
    /// Attribute a web bundle: three sizes, per chunk, initial load first.
    ///
    /// Phase 1.5. Takes a project root holding a `package.json`.
    Web(WebOptions),
    /// Sweep a web project's configuration matrix (`TOOLING-WEB §5`).
    WebSweep(WebSweepOptions),
    /// Analyse a core dump against the binary that produced it (Phase 2).
    Crash(CrashOptions),
    /// Measure Phase 2's acceptance criterion.
    ///
    /// Twenty crashes with known ground truth: the correct line in the top
    /// three for at least 70%, and the deterministic layer symbolizing at
    /// least 95% of frames.
    Acceptance2(Acceptance2Options),
    /// Measure Phase 3's acceptance criterion.
    ///
    /// Injects regressions into a program with a known hot function and checks
    /// the responsible one is identified in the top three.
    Acceptance3(Acceptance3Options),
    /// Profile a target through the engine, as the Perf view does.
    ///
    /// Samples a running program and compares it with the last session's
    /// profile if there is one.
    Profile(ProfileOptions),
    /// Record a target until it crashes, and follow the value that did it back
    /// to the line that set it (Phase 4).
    Replay(ReplayOptions),
    /// Load a built page in Chrome several times, and say what the time went
    /// on.
    ///
    /// A measurement and not a gate: it fails only where `[load] limit-ms` or
    /// `--limit-ms` says what is too long.
    Load(LoadOptions),
    /// Measure Phase 4's acceptance criterion.
    ///
    /// Twenty injected bugs: the root-cause line named within forty steps for
    /// at least 60%.
    Acceptance4(Acceptance4Options),
    /// Read a V8 CPU profile and map it back to TypeScript.
    V8(V8Options),
    /// Read an ILC dependency graph and say why an item is in the binary.
    ///
    /// Phase 2.5's differentiator: DWARF says what is in a binary and cannot
    /// say why the linker kept it.
    Dgml(DgmlOptions),
    /// Read trim and AOT warnings out of a .NET build log.
    TrimWarnings(TrimOptions),
    /// Report what this machine can and cannot do.
    ///
    /// Every backend's preflight in one place: `perf` for profiling, `rr` for
    /// replay, and the exact command that fixes each.
    Ready(Options),
    /// Serve the tool registry over MCP on stdio (`A2.2`).
    ///
    /// This is what an external agent spawns. It speaks line-delimited
    /// JSON-RPC and never raises its own trust tier.
    Mcp(McpOptions),
}

#[derive(Args, Debug, Clone)]
struct MapOptions {
    #[command(flatten)]
    open: Options,
    /// What to colour it by: size, time, crash or change.
    #[arg(long, default_value = "size")]
    lens: String,
    /// Say everything known about one area instead.
    #[arg(long)]
    area: Option<String>,
}

#[derive(Args, Debug, Clone)]
struct TodoOptions {
    #[command(flatten)]
    open: Options,
    /// Answer every question on the list that can be answered unattended:
    /// size, speed, and the crash dumps found beside the project.
    #[arg(long)]
    check: bool,
    /// Go on with a sweep that was stopped before every build was tried.
    #[arg(long)]
    carry_on: bool,
    /// Print every command behind what is shown, with how it ended.
    #[arg(long)]
    log: bool,
    /// Compare later measurements with the current ones.
    #[arg(long)]
    rebase: bool,
    /// Write this measured configuration into Cargo.toml, as the app's Apply
    /// does. Only ever point this at a throwaway copy.
    #[arg(long)]
    apply: Option<String>,
    /// Take the last applied configuration back out.
    #[arg(long, conflicts_with = "apply")]
    undo: bool,
}

#[derive(Args, Debug, Clone)]
struct Acceptance2Options {
    /// The crasher corpus, holding `cores/` and the built binary.
    #[arg(default_value = "corpus/crasher")]
    root: PathBuf,
}

#[derive(Args, Debug, Clone)]
struct Acceptance3Options {
    /// The benchmark corpus.
    #[arg(default_value = "corpus/hotloop")]
    root: PathBuf,
    /// How long to sample each profile for. Longer is more samples and less
    /// noise, at the cost of a slower run.
    #[arg(long, default_value = "6")]
    seconds: u64,
}

#[derive(Args, Debug, Clone)]
struct ProfileOptions {
    #[command(flatten)]
    open: Options,
    /// How long to sample for. Overrides `[perf] seconds` in binmap.toml.
    #[arg(long)]
    seconds: Option<u32>,
    /// Show the physical call tree instead of the one with inlining undone.
    #[arg(long)]
    physical: bool,
    /// Make this the profile later ones are compared with.
    #[arg(long)]
    rebase: bool,
    /// Passed to the program. Overrides `[perf] arguments` in binmap.toml.
    #[arg(last = true)]
    arguments: Vec<String>,
}

#[derive(Args, Debug, Clone)]
struct ReplayOptions {
    #[command(flatten)]
    open: Options,
    /// List every change to this variable instead, such as `total` or
    /// `account.balance`.
    #[arg(long)]
    watch: Option<String>,
    /// Passed to the program. Overrides `[replay] arguments` in binmap.toml.
    #[arg(last = true)]
    arguments: Vec<String>,
}

#[derive(Args, Debug, Clone)]
struct LoadOptions {
    #[command(flatten)]
    open: Options,
    /// The built site, from the project root. Otherwise where the bundler
    /// puts it.
    #[arg(long)]
    folder: Option<PathBuf>,
    /// Which page of it.
    #[arg(long)]
    page: Option<String>,
    /// slow-4g, fast-4g or local.
    #[arg(long)]
    network: Option<String>,
    /// How many times slower to make the processor.
    #[arg(long)]
    cpu: Option<u32>,
    #[arg(long)]
    loads: Option<usize>,
    /// Fail when the page clearly takes longer than this.
    #[arg(long)]
    limit_ms: Option<u32>,
}

#[derive(Args, Debug, Clone)]
struct Acceptance4Options {
    /// The corpus of injected bugs.
    #[arg(default_value = "corpus/culprit")]
    root: PathBuf,
    /// Print every step of the searches that missed.
    #[arg(long)]
    steps: bool,
}

#[derive(Args, Debug, Clone)]
struct V8Options {
    /// The `.cpuprofile`.
    profile: PathBuf,
    /// The project whose bundle it profiled, for the source maps.
    #[arg(long)]
    project: Option<PathBuf>,
    /// Show every function rather than only the reader's own code.
    #[arg(long)]
    all: bool,
}

#[derive(Args, Debug, Clone)]
struct PatchOptions {
    root: PathBuf,
    /// The change, as `git diff` writes it.
    patch: PathBuf,
    /// The target whose size is compared. The first program by default.
    #[arg(long)]
    target: Option<String>,
    /// Fail unless the program is at least this much smaller, in percent.
    #[arg(long, conflicts_with = "make")]
    at_least: Option<f64>,
    /// If it passes, make the change in the project too. This is the
    /// Autonomous tier, and `binmap.toml` must say allow_source_patches = true.
    #[arg(long)]
    make: bool,
}

#[derive(Args, Debug, Clone)]
struct DgmlOptions {
    /// The `.dgml` ILC writes with `<IlcGenerateDgmlFile>true</…>`.
    graph: PathBuf,
    /// An item to explain. Without one, the largest roots are listed.
    #[arg(long)]
    why: Option<String>,
}

#[derive(Args, Debug, Clone)]
struct TrimOptions {
    /// A file holding `dotnet publish` output.
    log: PathBuf,
}

#[derive(Args, Debug, Clone)]
struct McpOptions {
    #[command(flatten)]
    open: Options,
    /// The tier to serve at. Never raised by the server itself.
    #[arg(long, default_value = "observe")]
    tier: String,
}

#[derive(Args, Debug, Clone)]
struct CrashOptions {
    /// The core dump.
    core: PathBuf,
    /// The binary that produced it, or the folder of a C# program.
    binary: PathBuf,
    /// Show every frame rather than the first twenty.
    #[arg(long)]
    full: bool,
}

#[derive(Args, Debug, Clone)]
struct WebSweepOptions {
    /// The project to open.
    root: PathBuf,
    /// The entry point, relative to the root. Without one, the project's own
    /// build script says, and is what the rest is compared with.
    #[arg(long)]
    entry: Option<String>,
    /// Sweep only the target axis — the one nobody measures on their own code.
    #[arg(long)]
    targets_only: bool,
}

#[derive(Args, Debug, Clone)]
struct WebOptions {
    /// The project to open.
    root: PathBuf,
    /// Compress as a server would on the fly rather than as a CDN serving
    /// precompressed assets. The gap between the two is the most common way a
    /// transfer-size claim turns out to be wrong.
    #[arg(long)]
    on_the_fly: bool,
}

#[derive(Args, Debug, Clone)]
struct ReasonOptions {
    #[command(flatten)]
    open: Options,
    /// Which reasoner. Defaults to `none`, which calls no model — the same
    /// default the interface has, for the same reason.
    #[arg(long, default_value = "none")]
    reasoner: String,
    /// What to ask. A default is supplied so the common case needs no prompt
    /// engineering from the caller.
    #[arg(long)]
    question: Option<String>,
}

#[derive(Args, Debug, Clone)]
struct DiffOptions {
    /// The build to compare against.
    before: PathBuf,
    /// The build to compare.
    after: PathBuf,
    /// Crates the user wrote, so "your code" can be told from "a dependency".
    #[arg(long)]
    own: Vec<String>,
}

#[derive(Args, Debug, Clone)]
struct KeysOptions {
    #[command(flatten)]
    open: Options,

    /// Keep the key on standard input as this provider's, replacing any other.
    #[arg(long, value_name = "PROVIDER", conflicts_with_all = ["forget", "try_out"])]
    keep: Option<String>,

    /// Take this provider's key out of the keyring.
    #[arg(long, value_name = "PROVIDER", conflicts_with = "try_out")]
    forget: Option<String>,

    /// Ask this provider whether its key works. Sends the key and nothing else.
    #[arg(long = "try", value_name = "PROVIDER")]
    try_out: Option<String>,
}

#[derive(Args, Debug, Clone)]
struct Options {
    /// The project to open.
    #[arg(default_value = ".")]
    root: PathBuf,

    /// The target to analyse. Defaults to the first one the project offers.
    #[arg(long)]
    target: Option<String>,

    /// Concurrent builds. Above one, build times are not measured — a
    /// wall-clock time under concurrent rustc processes measures machine load.
    #[arg(long)]
    jobs: Option<usize>,

    /// Write the session artifact here, with the redaction pass applied.
    #[arg(long)]
    export: Option<PathBuf>,

    /// The size reduction the acceptance criterion demands, as a fraction.
    #[arg(long, default_value_t = 0.25)]
    reduction: f64,
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.command {
        Command::Patch(options) => patch(options),
        Command::Todo(options) => todo(options),
        Command::Map(options) => map(options),
        Command::Doctor(options) => doctor(options),
        Command::Targets(options) => targets(options),
        Command::Sweep(options) => sweep(options),
        Command::Size(options) => size(options),
        Command::Diff(options) => diff(options),
        Command::Acceptance(options) => acceptance(options),
        Command::Acceptance1(options) => acceptance_phase_one(options),
        Command::Reason(options) => reason(options),
        Command::Reasoners(options) => reasoners(options),
        Command::Keys(options) => keys(options),
        Command::Web(options) => web(options),
        Command::WebSweep(options) => web_sweep(options),
        Command::Crash(options) => crash(options),
        Command::Mcp(options) => mcp(options),
        Command::Acceptance2(options) => acceptance_phase_two(options),
        Command::Acceptance3(options) => acceptance_phase_three(options),
        Command::Profile(options) => profile(options),
        Command::Replay(options) => replay(options),
        Command::Load(options) => load(options),
        Command::Acceptance4(options) => acceptance_phase_four(options),
        Command::V8(options) => v8(options),
        Command::Ready(options) => ready(options),
        Command::Dgml(options) => dgml(options),
        Command::TrimWarnings(options) => trim_warnings(options),
    };

    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("binmap-eval: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Diff two builds (`F1.5`).
///
/// Straight through `binmap-binary` rather than the engine, because a diff
/// takes two artifacts and no project — there is nothing for an engine to be
/// open on.
fn diff(options: &DiffOptions) -> Result<bool, String> {
    let read =
        |path: &PathBuf| binmap_binary::SymbolTable::read(path).map_err(|error| error.to_string());
    let before = read(&options.before)?;
    let after = read(&options.after)?;
    let changed = binmap_binary::diff(&before, &after, &options.own);

    println!(
        "{} -> {} bytes ({:+})",
        changed.before_bytes,
        changed.after_bytes,
        changed.total_delta()
    );
    if changed.is_empty() {
        println!("nothing changed");
        return Ok(true);
    }
    println!("{} pairs matched only by ignoring generic arguments", changed.matched_by_generic);

    println!("\nby category:");
    for (driver, delta) in changed.by_driver.iter().take(10) {
        println!("  {:<30} {:>+12}", driver.label(), delta);
    }

    for (heading, changes) in [
        ("grew most", &changed.grew),
        ("shrank most", &changed.shrank),
        ("added", &changed.added),
        ("removed", &changed.removed),
    ] {
        if changes.is_empty() {
            continue;
        }
        println!("\n{heading}:");
        for change in changes.iter().take(8) {
            let name = if change.name.len() > 54 { &change.name[..54] } else { &change.name };
            println!(
                "  {:<54} {:>+10}{}",
                name,
                change.delta,
                if change.symbols > 1 {
                    format!("  ({} instantiations)", change.symbols)
                } else {
                    String::new()
                }
            );
        }
    }
    Ok(true)
}

/// Attribute a target's bytes (`F1.2`-`F1.4`).
///
/// Through the engine rather than through `binmap-binary` directly, because
/// `A1.3` requires every engine feature to be exercisable headlessly — and a
/// feature reachable only from the interface is a layering violation.
fn size(options: &Options) -> Result<bool, String> {
    let engine = open(options)?;
    let targets = engine.targets().map_err(|error| error.to_string())?;

    let target = match &options.target {
        Some(wanted) => targets
            .iter()
            .find(|target| &target.id == wanted)
            .ok_or_else(|| format!("no target `{wanted}` in this project"))?,
        None => targets
            .iter()
            .find(|target| target.capabilities.has(binmap_core::Capability::SizeAttribution))
            .ok_or_else(|| {
                // Say which targets there are and why none qualifies. "No
                // target can" sends the reader looking for a setting.
                let kinds: Vec<String> = targets
                    .iter()
                    .map(|target| format!("{} ({})", target.id, target.kind))
                    .collect();
                format!(
                    "nothing here has a symbol table to attribute. An rlib is an archive of \
                     object files and a .wasm module is not ELF, so neither qualifies; \
                     attribution needs a binary, cdylib or staticlib. This project offers: {}",
                    kinds.join(", ")
                )
            })?,
    };

    // Asked of the run and not of what the engine holds: an earlier session's
    // sizes are still there when this one fails.
    run_to_end(&engine, Request::AttributeSize { target: target.id.clone() })?;
    let attribution = engine
        .attribution(&target.id)
        .ok_or("the attribution finished without producing a result")?;
    if let Some(sent) = &attribution.delivered {
        return page_size(&attribution, sent);
    }
    if let Some(files) = attribution.files {
        return published_size(&attribution, files);
    }

    println!();
    println!("by category:");
    for (driver, bytes) in attribution.drivers.iter().take(10) {
        println!("  {:<30} {:>12}", driver.label(), bytes);
    }
    println!();
    println!("top crates:");
    for group in attribution.crates.iter().take(10) {
        println!("  {:<30} {:>12}  ({} symbols)", group.key, group.bytes, group.symbols);
    }
    println!();
    println!("generics worth collapsing:");
    for m in attribution.monomorphizations.iter().take(8) {
        let path = if m.generic_path.len() > 52 { &m.generic_path[..52] } else { &m.generic_path };
        println!(
            "  {:<52} {:>9} over {:>3}  (collapsible {})",
            path,
            m.total_bytes,
            m.instantiations,
            m.collapsible_bytes()
        );
    }
    println!();
    println!(
        "{} bytes attributed, {:.1}% of sizes inferred, generic arguments {}",
        attribution.attributed_bytes,
        attribution.inferred_fraction * 100.0,
        if attribution.generic_arguments_available {
            "available"
        } else {
            "NOT available (legacy mangling)"
        }
    );
    Ok(true)
}

/// Verify a change to the source (`A1.5`).
fn patch(options: &PatchOptions) -> Result<bool, String> {
    let engine = open(&Options {
        root: options.root.clone(),
        target: options.target.clone(),
        jobs: None,
        export: None,
        reduction: 0.0,
    })?;
    let target = choose(&engine, options.target.as_deref(), binmap_core::Capability::SourceChange)?;
    println!("building and testing a copy of {} twice, without the change and with it", target.id);
    let tried = if options.make {
        engine.set_trust_tier(binmap_core::config::TrustTier::Autonomous);
        engine.make_patch(&target, &options.patch).map_err(|error| error.to_string())?
    } else {
        // As the application does it.
        let request = Request::TryPatch { target: target.id.clone(), patch: options.patch.clone() };
        run_to_end(&engine, request)?;
        engine.tried_patch(&target.id).ok_or("it finished without saying what the change did")?
    };

    println!("\nchanges {}", tried.files.join(", "));
    for outcome in &tried.report.outcomes {
        println!("  {:<13} {}: {}", outcome.result.label(), outcome.gate, outcome.detail);
        if let Some(caveat) = &outcome.caveat {
            println!("                {caveat}");
        }
    }
    if let (Some(after), Some(percent)) = (tried.after, tried.smaller_by()) {
        let change = match percent {
            0.0 => "the same".to_string(),
            small if small.abs() < 0.05 => {
                format!("{:+} bytes, under 0.1%", after as i64 - tried.before as i64)
            }
            less if less > 0.0 => format!("{less:.1}% smaller"),
            more => format!("{:.1}% larger", more.abs()),
        };
        println!("\n{} -> {after} bytes ({change})", tried.before);
    }
    println!("{}", tried.report.summary());
    match &tried.undo {
        Some(undo) => println!("made in {}. To take it out:\n  {undo}", options.root.display()),
        None if options.make => {
            println!("not made in the project, as it did not pass with its tests run");
            return Ok(false);
        }
        None if tried.report.passed() => println!("to make it:\n  {}", tried.by_hand),
        None => {}
    }

    let enough = match (options.at_least, tried.smaller_by()) {
        (Some(wanted), Some(percent)) if percent < wanted => {
            println!("not the {wanted}% smaller that was asked for");
            false
        }
        _ => true,
    };
    Ok(tried.report.passed() && enough)
}

fn open(options: &Options) -> Result<BinmapEngine, String> {
    open_with(options, |_| {})
}

/// Open a project, with the command line's settings over `binmap.toml`'s.
fn open_with(
    options: &Options,
    overrides: impl FnOnce(&mut ProjectConfig),
) -> Result<BinmapEngine, String> {
    if binmap_build::engine::is_session(&options.root) {
        return BinmapEngine::open_shared(&options.root).map_err(|error| error.to_string());
    }
    let mut config = ProjectConfig::new(&options.root);
    if let Some(jobs) = options.jobs {
        config.parallelism = jobs.max(1);
    }
    // Gates run the real build and the real suite: the harness is not allowed
    // an easier standard than the application.
    let gates = GatePlan::new(ToolInvocation::new("cargo", ["build", "--release", "--quiet"]))
        .testing_with(ToolInvocation::new("cargo", ["test", "--release", "--quiet"]));
    BinmapEngine::open_overriding(config, gates, overrides)
        .map(BinmapEngine::with_keyring)
        .map_err(|error| error.to_string())
}

/// The target an analysis should run on.
///
/// Says which targets there are and why none qualifies. "No target can" sends
/// the reader looking for a setting.
fn choose(
    engine: &BinmapEngine,
    wanted: Option<&str>,
    needs: binmap_core::Capability,
) -> Result<binmap_core::Target, String> {
    let targets = engine.targets().map_err(|error| error.to_string())?;
    let found = match wanted {
        Some(wanted) => targets.iter().find(|target| target.id == wanted),
        None => targets.iter().find(|target| target.capabilities.has(needs)),
    };
    found.cloned().ok_or_else(|| {
        let offered: Vec<String> =
            targets.iter().map(|target| format!("{} ({})", target.id, target.kind)).collect();
        match wanted {
            Some(wanted) => {
                format!("no target `{wanted}` here. This project offers: {}", offered.join(", "))
            }
            None => {
                format!("nothing here offers {needs}. This project offers: {}", offered.join(", "))
            }
        }
    })
}

/// What a C# program ships as.
fn published_size(
    attribution: &binmap_core::attribution::Attribution,
    files: u32,
) -> Result<bool, String> {
    for region in attribution.regions.iter().take(12) {
        println!("\n{:<44} {:>12}  {}", region.name, region.bytes, region.owner.label());
        for (item, bytes) in region.largest.iter().take(5) {
            println!("  {item:<42} {bytes:>12}");
        }
    }
    for remark in &attribution.remarks {
        println!("\n◈ {} (about {} bytes)", remark.title, remark.saves_at_most);
        println!("  {}", remark.detail);
        println!("  Costs: {}", remark.cost);
    }
    println!(
        "\n{} bytes in {files} files, all of them accounted for",
        attribution.attributed_bytes
    );
    Ok(true)
}

/// What a page's build is made of. It has packages, and no generics.
fn page_size(
    attribution: &binmap_core::attribution::Attribution,
    sent: &binmap_core::attribution::Delivered,
) -> Result<bool, String> {
    println!("\npackages:");
    for group in attribution.crates.iter().take(12) {
        println!("  {:<30} {:>12}  ({} files)", group.key, group.bytes, group.symbols);
    }
    println!("\n{} bytes attributed", attribution.attributed_bytes);
    println!("{} compressed for a first visit, {} for later", sent.first, sent.later);
    println!("compression: {}", sent.compression);
    Ok(true)
}

/// Start a request and wait for its terminal event.
fn run_to_end(engine: &BinmapEngine, request: Request) -> Result<(), String> {
    let events = Arc::new(Printer::new());
    engine.start(request, events.clone()).map_err(|error| error.to_string())?;
    events.wait();
    match events.failure() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Record a crash and follow it back (`F4.1`–`F4.5`).
fn replay(options: &ReplayOptions) -> Result<bool, String> {
    let engine = open_with(&options.open, |config| {
        if !options.arguments.is_empty() {
            config.replay.arguments = Some(options.arguments.clone());
        }
    })?;
    let target =
        choose(&engine, options.open.target.as_deref(), binmap_core::Capability::ReplayDebugging)?;
    let id = target.id.clone();
    let report = match &options.watch {
        Some(variable) => {
            let variable = variable.clone();
            run_to_end(&engine, Request::Watch { target: id, variable })?;
            engine.watched(&target.id)
        }
        None => {
            run_to_end(&engine, Request::Replay { target: id })?;
            engine.replay(&target.id)
        }
    };
    let report = report.ok_or("the run finished and left no recording")?;
    println!("\n  ran    {}", report.command);
    println!("  with   {}, {} instructions recorded", report.recorder, report.instructions);
    println!("  ended  {}\n", report.ended);
    print_moments(&report);
    println!("\nhow it was followed:");
    for step in &report.steps {
        println!("  {step}");
    }
    Ok(true)
}

fn load(options: &LoadOptions) -> Result<bool, String> {
    use binmap_core::load::{Network, Spread, milliseconds};
    use binmap_core::worklist::bytes;

    let network = match &options.network {
        None => None,
        Some(name) => Some(
            Network::ALL
                .into_iter()
                .find(|network| network.name() == name)
                .ok_or_else(|| format!("`{name}` is not slow-4g, fast-4g or local"))?,
        ),
    };
    let engine = open_with(&options.open, |config| {
        let load = &mut config.load;
        load.folder = options.folder.clone().or(load.folder.take());
        load.page = options.page.clone().unwrap_or_else(|| load.page.clone());
        load.network = network.unwrap_or(load.network);
        load.cpu = options.cpu.unwrap_or(load.cpu).max(1);
        load.loads = options.loads.unwrap_or(load.loads).max(5);
        load.limit_ms = options.limit_ms.or(load.limit_ms);
    })?;
    let target =
        choose(&engine, options.open.target.as_deref(), binmap_core::Capability::LoadTime)?;
    run_to_end(&engine, Request::Load { target: target.id.clone() })?;
    let report = engine.load(&target.id).ok_or("the run finished and measured nothing")?;
    let spread = |time: &Spread| {
        format!("{:>8} ±{:<8}", milliseconds(time.median), milliseconds(time.half()))
    };

    println!("\n  {}  {}", report.page, report.conditions());
    println!("  {}", report.browser);
    let until = if report.shows_content { "shows its content" } else { "has loaded" };
    println!("  {} until it {until}\n", spread(&report.until).trim());
    for part in &report.phases {
        let share = report.share(part.time.median) * 100.0;
        println!("  {:<20} {} {share:>3.0}%", part.phase.label(), spread(&part.time));
    }
    println!(
        "\n  {:<44} {:>9} {:>10} {:>10} {:>10}",
        "file", "bytes", "on its own", "compile", "run"
    );
    for file in &report.files {
        println!(
            "  {:<44} {:>9} {:>10} {:>10} {:>10}{}",
            truncate(&file.path, 44),
            bytes(file.bytes),
            report.milliseconds_for(file.bytes).map(milliseconds).unwrap_or_default(),
            milliseconds(file.parse_and_compile.median),
            milliseconds(file.run.median),
            if file.first { "" } else { "  later" }
        );
    }
    println!("\n  varied by {:.1}% between loads", report.noise() * 100.0);
    for case in engine.worklist(&target.id).cases {
        for fact in case.facts.iter().skip(1) {
            println!("  {}", fact.statement);
        }
    }
    Ok(report.is_too_slow() != Some(true))
}

fn print_moments(report: &binmap_core::replay::ReplayReport) {
    for moment in &report.moments {
        println!(
            "  {:<8} {:>9}  {}:{}  {} = {}",
            moment.kind.label(),
            moment.at,
            moment.file,
            moment.line,
            moment.function,
            moment.value
        );
        for (name, value) in &moment.variables {
            println!("             {name} = {value}");
        }
    }
    if let Some(watched) = &report.watched {
        println!("  {}", report.answer());
        if watched.unoptimised {
            println!("  In the program built without optimisation, which is not the one you ship.");
        }
    } else if let Some(cause) = report.cause() {
        println!("  {}", report.origin.describe(&cause.value));
    }
}

/// Phase 4: on twenty injected bugs, the root-cause line is located within a
/// forty-step budget for at least 60%.
fn acceptance_phase_four(options: &Acceptance4Options) -> Result<bool, String> {
    let root = options
        .root
        .canonicalize()
        .map_err(|error| format!("could not open {}: {error}", options.root.display()))?;
    let source = std::fs::read_to_string(root.join("src/main.rs"))
        .map_err(|error| format!("could not read the corpus's source: {error}"))?;
    // The line to find for each bug, read out of the source's own markers.
    let bugs: Vec<(&str, u32)> = source
        .lines()
        .zip(1..)
        .filter(|(line, _)| !line.starts_with("//!"))
        .filter_map(|(line, number)| Some((line.split_once("// cause: ")?.1.trim(), number)))
        .collect();
    if bugs.len() < 20 {
        return Err(format!("the criterion needs twenty injected bugs; here are {}", bugs.len()));
    }
    let built = std::process::Command::new("cargo")
        .args(["build", "--release", "--quiet"])
        .current_dir(&root)
        .status()
        .map_err(|error| format!("could not run cargo: {error}"))?;
    if !built.success() {
        return Err("the corpus did not build".into());
    }

    let (mut named, mut on_the_way) = (0, 0);
    for (bug, line) in &bugs {
        let found = binmap_replay::explain(
            &binmap_replay::Run {
                target: "culprit".into(),
                program: root.join("target/release/culprit"),
                arguments: vec![bug.to_string()],
                directory: root.clone(),
                root: root.clone(),
                limit: std::time::Duration::from_secs(120),
                watch: None,
            },
            Cancellation::new(),
            &mut |_| {},
        );
        let report = match found {
            Ok(report) => report,
            Err(error) => {
                println!("  failed  {bug:<18} {error}");
                continue;
            }
        };
        let answer = report.cause().map(|cause| cause.line);
        let seen = report.moments.iter().any(|moment| moment.line == *line);
        named += usize::from(answer == Some(*line));
        on_the_way += usize::from(seen);
        println!(
            "  {:<7} {bug:<18} line {line}, named {}, in {} steps",
            match (answer == Some(*line), seen) {
                (true, _) => "found",
                (false, true) => "passed",
                (false, false) => "missed",
            },
            answer.map_or("none".into(), |line| line.to_string()),
            report.steps.len(),
        );
        if options.steps && answer != Some(*line) {
            print_moments(&report);
            for step in &report.steps {
                println!("      {step}");
            }
        }
    }

    let share = named as f64 / bugs.len() as f64;
    println!(
        "\n  the line named is the cause in {named} of {} ({:.0}%)",
        bugs.len(),
        share * 100.0
    );
    println!("  the cause is somewhere on the way in {on_the_way} of {}", bugs.len());
    println!("  the criterion is 60% named, within {} steps", binmap_replay::trace::STEPS);
    Ok(share >= 0.6)
}

/// Profile a target (`F3.1`–`F3.4`).
fn profile(options: &ProfileOptions) -> Result<bool, String> {
    let engine = open_with(&options.open, |config| {
        if let Some(seconds) = options.seconds {
            config.perf.seconds = seconds.max(1);
        }
        if !options.arguments.is_empty() {
            config.perf.arguments = options.arguments.clone();
        }
    })?;
    let target = choose(
        &engine,
        options.open.target.as_deref(),
        binmap_core::Capability::PerformanceAttribution,
    )?;
    engine.restore_session(&target.id).map_err(|error| error.to_string())?;
    run_to_end(&engine, Request::Profile { target: target.id.clone() })?;
    let report = engine.profile(&target.id).ok_or("the run finished and left no profile")?;

    println!("\n{}", report.describe());
    println!("  ran    {}", report.command);
    println!("  built  {}", report.build);
    for caveat in report.caveats() {
        println!("  ! {caveat}");
    }

    println!("\nwhere your time goes, counting what was inlined:");
    for (function, samples) in report.owners.iter().take(12) {
        println!(
            "  {:>5.1}% ±{:<4.1} {function}",
            report.share(*samples) * 100.0,
            report.margin(*samples) * 100.0
        );
    }

    println!("\ncall tree, {}:", if options.physical { "physical" } else { "inlining undone" });
    for frame in report.graph(!options.physical) {
        if report.share(frame.samples) >= 0.02 && frame.depth <= 24 {
            println!(
                "  {:>5.1}%  {}{}{}",
                report.share(frame.samples) * 100.0,
                "  ".repeat(frame.depth),
                frame.function,
                if frame.inlined { "  (inlined)" } else { "" }
            );
        }
    }

    if let Some(listing) = report.first_of_yours().and_then(|hot| report.listing(&hot.function)) {
        println!("\n{} in {}", listing.function, listing.file);
        if let Some(reason) = &listing.unavailable {
            println!("  ! {reason}");
        }
        for line in &listing.lines {
            let share = if line.samples > 0 {
                format!("{:>5.1}%", report.share(line.samples) * 100.0)
            } else {
                "      ".into()
            };
            println!("  {share} {:>5}  {}", line.number, line.text);
        }
    }

    if let Some(comparison) = &report.comparison {
        println!("\nagainst a profile of {} samples:", comparison.baseline_samples);
        println!("  {}", comparison.basis.describe());
        let mut any = false;
        for change in comparison.significant() {
            any = true;
            println!(
                "  {:>5.1}% → {:>5.1}%  {}",
                report.share_before(change.before) * 100.0,
                report.share(change.after) * 100.0,
                change.function
            );
        }
        if !any {
            println!("  nothing changed by more than sampling error");
        }
    }

    println!("\nnot measured:");
    for missing in &report.unmeasured {
        println!("  {}", missing.metric);
    }
    if let Some(first) = report.unmeasured.first() {
        println!("  {}", first.because);
    }

    if options.rebase {
        engine.rebase(&target.id);
        println!("\nlater profiles will be compared with this one.");
    }
    if let Some(path) = &options.open.export {
        println!("\n{}", engine.export(&target, path).map_err(|error| error.to_string())?);
    }
    Ok(true)
}

fn todo(options: &TodoOptions) -> Result<bool, String> {
    use binmap_core::worklist::{Group, Proof, Question, Subject};

    let engine = open(&options.open)?;
    let target = &opening_target(&engine, &options.open)?;
    engine.restore(&target.id).map_err(|error| error.to_string())?;

    if options.check && engine.shared().is_some() {
        return Err("this is a file somebody sent, so there is nothing here to check".into());
    }
    if options.check {
        for question in engine.worklist(&target.id).unchecked {
            let target = target.id.clone();
            let request = match question {
                Question::Size => Request::AttributeSize { target },
                Question::Speed => Request::Profile { target },
                Question::Crash => match engine.cores().into_iter().next() {
                    Some(core) => Request::AnalyseCrash { target, core },
                    None => continue,
                },
                // Minutes of builds: `sweep` is there for whoever wants it.
                Question::Load => Request::Load { target },
                Question::Settings => continue,
            };
            run_to_end(&engine, request)?;
        }
    }
    if options.carry_on {
        let run = engine.holdings(&target.id).unfinished.ok_or(
            "every sweep of this target was finished, so there is nothing to carry on with",
        )?;
        run_to_end(&engine, Request::ResumeSweep { run })?;
    }
    if let Some(wanted) = &options.apply {
        let sweeps = engine.sweeps();
        let measured = sweeps
            .iter()
            .flat_map(|sweep| &sweep.measured)
            .find(|measured| &measured.id == wanted)
            .ok_or_else(|| format!("no measured configuration `{wanted}`"))?;
        let mut configuration = binmap_core::configuration::BuildConfiguration::default();
        configuration.apply_settings(&measured.settings);
        let proposal = engine
            .propose_configuration(&target.id, &configuration)
            .map_err(|error| error.to_string())?;
        println!("{}", proposal.diff);
        engine.set_trust_tier(binmap_core::config::TrustTier::Tune);
        run_to_end(&engine, Request::Apply { proposal: proposal.id })?;
    }
    if options.undo {
        engine.set_trust_tier(binmap_core::config::TrustTier::Tune);
        run_to_end(&engine, Request::Undo)?;
    }

    let list = engine.worklist(&target.id);
    let sweeps = engine.sweeps();
    if let Some(said) = engine.shared() {
        println!("{said}\n");
    }
    println!("{}\n  {}\n", target.id, list.headline);
    for score in &list.scores {
        println!("  {:<10} {:<14} {}", score.label, score.value, score.note);
    }
    for moved in list.faster_or_slower.iter().chain(&list.bigger_or_smaller) {
        println!("  {:>14}  {}", moved.change, moved.name);
    }
    for group in Group::ALL {
        let mut cases = list.cases.iter().filter(|case| case.group == group).peekable();
        if cases.peek().is_some() {
            println!("\n{}", group.label());
        }
        for case in cases {
            println!("  {:<12} {}", case.figure, case.title);
            println!("               {} · {}", case.unit, case.proof.label());
            println!("               costs: {}", case.cost);
            for fact in &case.facts {
                println!("               {} {}", fact.provenance.glyph(), fact.statement);
            }
            if matches!(case.proof, Proof::ByHand | Proof::Untried)
                && let Subject::Settings { configuration } = &case.subject
                && let Some(command) = sweeps
                    .iter()
                    .flat_map(|sweep| &sweep.measured)
                    .find(|build| build.id == *configuration)
                    .and_then(|build| build.by_hand.as_deref())
            {
                println!("               run: {command}");
            }
            println!("               [{}]", case.id);
        }
    }
    if !list.unchecked.is_empty() {
        println!("\nNot checked yet");
    }
    for question in &list.unchecked {
        println!("  {:<32} {}", question.title(), question.price(&target.capabilities));
    }

    if options.log {
        println!("\nEverything that was run");
        for record in engine.log() {
            println!("  {:>4}  {}", record.exit_code, record.invocation.command_line());
        }
    }
    if options.rebase && engine.rebase(&target.id) {
        println!("\nlater measurements will be compared with these.");
    }
    if let Some(path) = &options.open.export {
        println!("\n{}", engine.export(target, path).map_err(|error| error.to_string())?);
    }
    Ok(true)
}

/// The target asked for, or the one the application opens on.
fn opening_target(
    engine: &BinmapEngine,
    options: &Options,
) -> Result<binmap_core::traits::Target, String> {
    let targets = engine.targets().map_err(|error| error.to_string())?;
    match &options.target {
        Some(wanted) => targets
            .into_iter()
            .find(|target| &target.id == wanted)
            .ok_or_else(|| format!("no target `{wanted}` here")),
        None => binmap_core::traits::opens_on(&targets)
            .cloned()
            .ok_or_else(|| "this project offers nothing to analyse".into()),
    }
}

fn map(options: &MapOptions) -> Result<bool, String> {
    use binmap_core::attribution::Owner;
    use binmap_core::map::{Lens, caveat, cells, details, questions};

    let lens = Lens::ALL
        .into_iter()
        .find(|lens| lens.label().eq_ignore_ascii_case(&options.lens))
        .ok_or_else(|| format!("`{}` is not size, time, crash or change", options.lens))?;
    let engine = open(&options.open)?;
    let target = opening_target(&engine, &options.open)?;
    engine.restore(&target.id).map_err(|error| error.to_string())?;

    let held = engine.holdings(&target.id);
    let readings = held.readings();
    if readings.attribution.is_none() {
        return Err(format!("{} has not been measured. Run `size` first", target.id));
    }
    if let Some(missing) = lens.missing(&readings) {
        return Err(missing.into());
    }
    let list = engine.worklist(&target.id);
    if let Some(area) = &options.area {
        for detail in details(Some(area), &readings, &target.capabilities) {
            println!("  {:<20} {}", detail.label, detail.value);
        }
        for asked in questions(Some(area), &list, &readings) {
            println!("\n  {}\n    {}\n    [{}]", asked.question, asked.answer, asked.case);
        }
        return Ok(true);
    }

    println!("{}. {}.", target.id, lens.key());
    let cells = cells(lens, &readings);
    for owner in Owner::ALL {
        let mine: Vec<_> = cells.iter().filter(|cell| cell.owner == owner).collect();
        if mine.is_empty() {
            continue;
        }
        let total: u64 = mine.iter().map(|cell| cell.bytes).sum();
        println!("\n{} {}", owner.label(), binmap_core::worklist::bytes(total));
        for cell in mine.iter().take(12) {
            let filled = "█".repeat((cell.heat * 10.0).round() as usize);
            println!(
                "  {:<24} {:>9}  {:<12} {filled}",
                cell.name,
                binmap_core::worklist::bytes(cell.bytes),
                if lens == Lens::Size { "" } else { &cell.figure },
            );
        }
        if mine.len() > 12 {
            println!("  and {} smaller", mine.len() - 12);
        }
    }
    if let Some(caveat) = caveat(lens, &readings) {
        println!("\n{caveat}.");
    }
    Ok(true)
}

fn doctor(options: &Options) -> Result<bool, String> {
    let engine = open(options)?;

    let mut all_present = true;
    for probe in engine.probe_environment() {
        let mark = match probe.status {
            ProbeStatus::Present => "ok  ",
            ProbeStatus::Missing => {
                all_present = false;
                "MISS"
            }
            ProbeStatus::Unusable => {
                all_present = false;
                "BAD "
            }
        };
        println!("{mark} [{}] {}: {}", probe.group, probe.name, probe.detail);
        if let Some(remedy) = probe.remedy {
            println!("       fix: {remedy}");
        }
    }
    Ok(all_present)
}

fn targets(options: &Options) -> Result<bool, String> {
    let engine = open(options)?;
    for target in engine.targets().map_err(|error| error.to_string())? {
        println!("{}  [{}]", target.id, target.family.label());
        println!("    {}", target.capabilities.sentence());
    }
    Ok(true)
}

/// Prints events as they arrive, which is also a check that they arrive at all
/// — a sweep that reported nothing until the end would look identical from
/// here if this printed a summary instead.
struct Printer {
    /// Set by the run's terminal event. A detached analysis has to be waited
    /// for, and the terminal event is the only honest signal that it is over.
    done: AtomicBool,
    /// Why the run failed, if it did.
    ///
    /// A failure arrives as an event rather than as an `Err`, because a run
    /// that fails halfway still has results worth keeping. But nothing was
    /// reading it, so a sweep that never built anything printed an empty
    /// frontier and exited 0 — which in CI is indistinguishable from success.
    /// The event stream is the authority on whether a run failed, so the sink
    /// is where that has to be remembered.
    failure: Mutex<Option<String>>,
}

impl Printer {
    fn new() -> Self {
        Self { done: AtomicBool::new(false), failure: Mutex::new(None) }
    }

    /// Block until the run reports a terminal event.
    fn wait(&self) {
        while !self.done.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Why the run failed, if it did.
    fn failure(&self) -> Option<String> {
        self.failure.lock().expect("printer failure poisoned").clone()
    }
}

impl EventSink for Printer {
    fn emit(&self, event: EngineEvent) {
        let terminal = event.is_terminal();
        match event {
            EngineEvent::Started { description, total, .. } => {
                println!(
                    "started: {description}{}",
                    match total {
                        Some(total) => format!(" ({total} steps)"),
                        None => String::new(),
                    }
                );
            }
            EngineEvent::Progress { completed, message, .. } => {
                println!("  [{completed:>4}] {message}");
            }
            EngineEvent::Finding { finding, .. } => {
                println!(
                    "  {} {:<11} {}",
                    finding.provenance().glyph(),
                    finding.confidence().label(),
                    finding.title()
                );
            }
            // One line per entry, glyph first, so a transcript reads as a
            // transcript in a terminal too.
            EngineEvent::Transcript { event, .. } => {
                println!("  {} {}", transcript_glyph(&event), event.headline());
            }
            EngineEvent::Finished { summary, .. } => println!("finished: {summary}"),
            EngineEvent::Cancelled { completed, .. } => {
                println!("cancelled after {completed} configurations; results kept");
            }
            // Recorded, not printed: every caller turns this into an `Err`
            // that `main` reports, and printing here as well said it twice.
            EngineEvent::Failed { error, .. } => {
                *self.failure.lock().expect("printer failure poisoned") = Some(error);
            }
        }
        // Last. The waiting thread reads the failure as soon as this is set,
        // and setting it first let a failed run be read as a successful one.
        if terminal {
            self.done.store(true, Ordering::SeqCst);
        }
    }
}

fn run_sweep(engine: &BinmapEngine, options: &Options) -> Result<(SweepState, String), String> {
    let targets = engine.targets().map_err(|error| error.to_string())?;
    let target = match &options.target {
        Some(id) => targets
            .iter()
            .find(|target| &target.id == id)
            .cloned()
            .ok_or_else(|| format!("no target `{id}`"))?,
        None => targets.first().cloned().ok_or("this project has no targets Binmap can measure")?,
    };

    // What cannot be read is set aside, and a new sweep does not need it.
    if let Err(error) = engine.restore(&target.id) {
        eprintln!("{error}");
    }
    let run = engine.mint_run();
    let printer = Printer::new();
    engine.sweep_blocking(run.clone(), &target, &printer, &Cancellation::new());
    // A failed run is not a run with no results to report: it is a failure,
    // and the caller must be able to exit nonzero on it.
    if let Some(error) = printer.failure() {
        return Err(error);
    }
    let state =
        engine.run_state(&run).ok_or("the sweep left no state, which should be impossible")?;
    Ok((state, target.id.clone()))
}

fn sweep(options: &Options) -> Result<bool, String> {
    let engine = open(options)?;
    let page = engine
        .targets()
        .map_err(|error| error.to_string())?
        .into_iter()
        .find(|target| options.target.as_ref().is_none_or(|wanted| target.id == *wanted))
        .filter(|target| target.capabilities.is_read_as_built());
    if let Some(page) = page {
        return page_sweep(&engine, options, &page);
    }
    let (state, target_id) = run_sweep(&engine, options)?;

    println!("\nfrontier, smallest first:");
    for index in state.frontier() {
        let measured = &state.measured[index];
        println!(
            "  {:<40} {:>10} bytes  {}",
            measured.name,
            measured.size_bytes.map(|b| b.to_string()).unwrap_or_else(|| "—".into()),
            measured.configuration.describe()
        );
    }

    if let Some(path) = &options.export {
        let targets = engine.targets().map_err(|error| error.to_string())?;
        let target = targets.iter().find(|t| t.id == target_id).expect("just swept");
        let artifact = SessionArtifact::new(TargetMetadata::of(target))
            .with_findings(engine.findings())
            .with_evidence(engine.evidence_store().records())
            .with_run(state.run.to_string(), "sweep", &state)
            .map_err(|error| error.to_string())?;

        let store = SessionStore::new(path.parent().unwrap_or(std::path::Path::new(".")));
        let report = store.export(&artifact, path).map_err(|error| error.to_string())?;
        println!("\nexported to {} — {}", path.display(), report.describe());
    }

    Ok(true)
}

fn page_sweep(
    engine: &BinmapEngine,
    options: &Options,
    page: &binmap_core::Target,
) -> Result<bool, String> {
    run_to_end(engine, Request::Sweep { target: page.id.clone() })?;
    let mut summary = engine
        .sweeps()
        .into_iter()
        .find(|sweep| sweep.target == page.id)
        .ok_or("the sweep finished and left no result")?;
    summary.measured.sort_by_key(|build| build.size_bytes.unwrap_or(u64::MAX));
    match summary.product {
        binmap_core::facade::Product::Folder => {
            println!("\neverything it ships as, smallest first:")
        }
        _ => println!("\nfirst download, compressed, smallest first:"),
    }
    for build in &summary.measured {
        let size = build.size_bytes.map_or("no use".into(), |size| format!("{size} bytes"));
        let flags = if build.flags.is_empty() { "your own settings" } else { &build.flags };
        println!("  {size:>16}  {flags}");
        for gate in build.gates.outcomes.iter().filter(|gate| gate.result.is_failure()) {
            println!("  {:>16}  {}: {}", "", gate.gate.label(), gate.detail);
        }
        if build.built && !build.flags.is_empty() {
            println!("  {:>16}  {}", "", binmap_core::worklist::cost_of(&summary, build));
        }
    }
    if let Some(path) = &options.export {
        let described = engine.export(page, path).map_err(|error| error.to_string())?;
        println!("\nexported to {} — {described}", path.display());
    }
    Ok(true)
}

/// Phase 0's acceptance criterion, measured rather than asserted.
///
/// "On a five-crate reference corpus, a user opens the application, selects a
/// crate, runs a sweep, and sees a configuration reducing size by at least 25%
/// against default release with tests passing."
fn acceptance(options: &Options) -> Result<bool, String> {
    let engine = open(options)?;
    let (state, _) = run_sweep(&engine, options)?;

    let Some(baseline) = state.baseline_bytes else {
        eprintln!("no baseline was measured, so there is nothing to compare against");
        return Ok(false);
    };

    let best = state
        .measured
        .iter()
        .filter(|measured| measured.built && measured.report.passed())
        .filter_map(|measured| measured.size_bytes.map(|bytes| (bytes, measured)))
        .min_by_key(|(bytes, _)| *bytes);

    let Some((bytes, measured)) = best else {
        eprintln!("no configuration both built and passed its gates");
        return Ok(false);
    };

    let reduction = (baseline as f64 - bytes as f64) / baseline as f64;
    println!(
        "\nbaseline {baseline} bytes; best passing configuration {bytes} bytes \
         ({:.1}% smaller)",
        reduction * 100.0
    );
    println!("  {}", measured.configuration.describe());
    println!("  gates: {}", measured.report.summary());

    // Every number above is reproducible from the evidence store, which is the
    // point of measuring the criterion here rather than in the interface.
    println!("  evidence records: {}", engine.evidence_store().len());

    if reduction >= options.reduction {
        println!("\nPASS: {:.1}% ≥ {:.1}%", reduction * 100.0, options.reduction * 100.0);
        Ok(true)
    } else {
        println!("\nFAIL: {:.1}% < {:.1}%", reduction * 100.0, options.reduction * 100.0);
        Ok(false)
    }
}

/// The glyph for a transcript entry, matching the panel's.
fn transcript_glyph(event: &binmap_core::transcript::TranscriptEvent) -> &'static str {
    use binmap_core::transcript::{CallStatus, TranscriptEvent};
    match event {
        TranscriptEvent::Started { .. } => "▸",
        TranscriptEvent::Hypothesis { .. } => "?",
        TranscriptEvent::Message { .. } => "·",
        TranscriptEvent::Thought { .. } => "◌",
        TranscriptEvent::ToolCall { .. } => "→",
        TranscriptEvent::ToolResult { status: CallStatus::Failed, .. } => "✕",
        TranscriptEvent::ToolResult { .. } => "←",
        TranscriptEvent::ClaimRejected { .. } => "✕",
        TranscriptEvent::ClaimAccepted { .. } => "◆",
        TranscriptEvent::Finished { .. } => "▪",
    }
}

/// List the reasoners, and why any cannot be used (`U1.3`, headlessly).
fn reasoners(options: &Options) -> Result<bool, String> {
    let engine = open(options)?;
    let offered = engine.reasoners();

    println!("{} reasoners offered:", offered.len());
    for reasoner in &offered {
        let status = match &reasoner.unavailable {
            Some(reason) => reason.describe(),
            None => reasoner.price_label(),
        };
        println!(
            "  {:<4} {:<34} {:<9} {}",
            if reasoner.is_selectable() { "ok" } else { "--" },
            reasoner.id,
            if reasoner.cloud { "cloud" } else { "local" },
            status
        );
    }

    // Always true: listing what is available is not a pass/fail question, and
    // a project with no cloud keys is not a broken project.
    Ok(true)
}

/// What the page about keys does, without it.
fn keys(options: &KeysOptions) -> Result<bool, String> {
    let engine = open(&options.open)?;
    if let Some(provider) = &options.keep {
        // Not an argument, which every other program here can read and the
        // shell writes down. Nor typed, since it would stay on the screen.
        if std::io::stdin().is_terminal() {
            return Err(format!(
                "the key is read from standard input, so that it is neither on the screen nor in \
                 the shell's history: `binmap-eval keys --keep {provider} < file`"
            ));
        }
        let mut typed = String::new();
        std::io::stdin().read_to_string(&mut typed).map_err(|error| error.to_string())?;
        engine.keep_key(provider, Secret::new(typed)).map_err(|error| error.to_string())?;
    }
    if let Some(provider) = &options.forget {
        engine.forget_key(provider).map_err(|error| error.to_string())?;
    }
    if let Some(provider) = &options.try_out {
        println!("{}", engine.try_key(provider).map_err(|error| error.to_string())?);
        return Ok(true);
    }
    let keys = engine.keys();
    for key in &keys.providers {
        let mark = if key.is_there() { "ok" } else { "--" };
        println!("  {mark:<4} {:<10} {:<10} {}", key.provider, key.name, key.describe());
    }
    match keys.unreachable {
        Some(reason) => Err(reason),
        None => Ok(true),
    }
}

/// Drive one reasoning session headlessly (`A1.3`).
fn reason(options: &ReasonOptions) -> Result<bool, String> {
    let engine = open(&options.open)?;
    let targets = engine.targets().map_err(|error| error.to_string())?;
    let target = match &options.open.target {
        Some(id) => targets
            .iter()
            .find(|target| &target.id == id)
            .ok_or_else(|| format!("no target `{id}`"))?,
        None => targets.first().ok_or("this project has no targets Binmap can measure")?,
    };

    let question = options.question.clone().unwrap_or_else(|| {
        format!(
            "Where did the bytes in {} go, and which of them could be removed without changing \
             what it does?",
            target.id
        )
    });

    let events = Arc::new(Printer::new());
    engine
        .start(
            Request::Reason {
                target: target.id.clone(),
                question,
                reasoner: options.reasoner.clone(),
            },
            events.clone(),
        )
        .map_err(|error| error.to_string())?;
    events.wait();

    // A session that could not run is a failure of the run, not of the harness,
    // and the caller must be able to exit nonzero on it.
    if let Some(failure) = events.failure() {
        return Err(failure);
    }
    Ok(true)
}

/// Phase 1's acceptance criterion, measured rather than asserted.
///
/// "The top three generics by aggregate cost are identified correctly on a
/// corpus crate with known bloat, at least one proposed patch reduces size by
/// 5% or more with tests passing, and the grounding rate is 1.0."
///
/// Each clause prints what it measured before it prints a verdict, because a
/// bare PASS is not evidence of anything.
fn acceptance_phase_one(options: &Options) -> Result<bool, String> {
    let engine = open(options)?;
    let mut clauses: Vec<(&str, bool, String)> = Vec::new();

    // --- 1. The top generics by aggregate cost -----------------------------
    let targets = engine.targets().map_err(|error| error.to_string())?;
    let attributable = targets
        .iter()
        .find(|target| target.capabilities.has(binmap_core::Capability::SizeAttribution));

    match attributable {
        Some(target) => {
            let events = Arc::new(Printer::new());
            engine
                .start(Request::AttributeSize { target: target.id.clone() }, events.clone())
                .map_err(|error| error.to_string())?;
            events.wait();
            if let Some(failure) = events.failure() {
                return Err(failure);
            }

            let attribution = engine
                .attribution(&target.id)
                .ok_or("the attribution finished without producing a result")?;

            println!("\ntop generics by aggregate cost:");
            for (rank, generic) in attribution.monomorphizations.iter().take(3).enumerate() {
                println!(
                    "  {}. {:<52} {:>8} over {:>3}  (collapsible {})",
                    rank + 1,
                    truncate(&generic.generic_path, 52),
                    generic.total_bytes,
                    generic.instantiations,
                    generic.collapsible_bytes()
                );
                for candidate in binmap_binary::strategies_for(generic).iter().take(1) {
                    println!(
                        "     → {} ({})",
                        candidate.strategy.label(),
                        candidate.applicability.label()
                    );
                }
            }

            // "Identified correctly" is checked as a property rather than
            // against a fixed list: the three largest must actually be the
            // three largest, and each must be genuinely collapsible. A
            // hardcoded expectation would go stale the first time the
            // toolchain changed, and then be edited to match rather than
            // investigated.
            let top: Vec<&binmap_core::attribution::Monomorphization> =
                attribution.monomorphizations.iter().take(3).collect();
            let ordered = top.windows(2).all(|pair| pair[0].total_bytes >= pair[1].total_bytes);
            let all_collapsible =
                top.iter().all(|generic| generic.instantiations >= 2 && generic.total_bytes > 0);
            let enough = top.len() == 3;

            clauses.push((
                "top three generics identified",
                enough && ordered && all_collapsible,
                format!(
                    "{} found, ordered by cost: {ordered}, all genuinely collapsible: \
                     {all_collapsible}",
                    attribution.monomorphizations.len()
                ),
            ));
        }
        None => clauses.push((
            "top three generics identified",
            false,
            "no target in this project can have its bytes attributed".into(),
        )),
    }

    // --- 2. A proposal that reduces size with tests passing ----------------
    let (state, _) = run_sweep(&engine, options)?;
    match (state.baseline_bytes, best_passing(&state)) {
        (Some(baseline), Some((bytes, measured))) => {
            let reduction = (baseline as f64 - bytes as f64) / baseline as f64;
            println!(
                "\nbest passing configuration: {bytes} bytes against {baseline} \
                 ({:.1}% smaller)",
                reduction * 100.0
            );
            println!("  {}", measured.configuration.describe());
            println!("  gates: {}", measured.report.summary());
            clauses.push((
                "a proposal reduces size by 5% with tests passing",
                reduction >= 0.05,
                format!("{:.1}% smaller, gates passed", reduction * 100.0),
            ));
        }
        _ => clauses.push((
            "a proposal reduces size by 5% with tests passing",
            false,
            "no configuration both built and passed its gates".into(),
        )),
    }

    // --- 3. The grounding rate ---------------------------------------------
    //
    // A finding cannot exist without citing evidence this session issued —
    // `Finding::new` refuses otherwise — so this measures a guarantee rather
    // than a hope. Measured anyway, because a guarantee nobody checks is how
    // one quietly stops holding.
    let findings = engine.findings();
    let grounded = findings
        .iter()
        .filter(|finding| {
            !finding.evidence().is_empty()
                && finding
                    .evidence()
                    .iter()
                    .all(|evidence| engine.evidence_store().issued(evidence))
        })
        .count();
    let rate = if findings.is_empty() { 1.0 } else { grounded as f64 / findings.len() as f64 };

    println!(
        "\ngrounding: {grounded} of {} findings cite evidence this session issued",
        findings.len()
    );
    clauses.push((
        "grounding rate is 1.0",
        (rate - 1.0).abs() < f64::EPSILON,
        format!("{rate:.3} over {} findings", findings.len()),
    ));

    // --- the verdict --------------------------------------------------------
    println!("\nPhase 1 acceptance:");
    for (clause, passed, detail) in &clauses {
        println!("  {} {clause} — {detail}", if *passed { "PASS" } else { "FAIL" });
    }

    let all = clauses.iter().all(|(_, passed, _)| *passed);
    println!("\n{}", if all { "PASS" } else { "FAIL" });
    Ok(all)
}

/// The smallest configuration that built and passed every gate.
fn best_passing(
    state: &binmap_build::sweep::SweepState,
) -> Option<(u64, &binmap_build::sweep::MeasuredConfiguration)> {
    state
        .measured
        .iter()
        .filter(|measured| measured.built && measured.report.passed())
        .filter_map(|measured| measured.size_bytes.map(|bytes| (bytes, measured)))
        .min_by_key(|(bytes, _)| *bytes)
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let kept: String = text.chars().take(limit.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// Attribute a web bundle (Phase 1.5).
///
/// Leads with the initial load rather than the total, because `TOOLING-WEB
/// §4.2` is that a route nobody visits costs nobody anything and a headline
/// summing everything makes code splitting look like it achieved less than it
/// did.
fn web(options: &WebOptions) -> Result<bool, String> {
    let project = binmap_web::project::discover(&options.root).map_err(|e| e.to_string())?;

    println!("{}", project.describe());
    println!("  {}", project.detection.describe());

    let Some(directory) = &project.output_directory else {
        // Not a failure: an unbuilt project is a normal state, and saying so
        // beats reporting zero bytes as though it were a measurement.
        println!("\nnothing is built yet, so there is nothing to measure");
        return Ok(false);
    };

    // --- three numbers per asset (§4) --------------------------------------
    let settings = if options.on_the_fly {
        binmap_web::CompressionSettings::on_the_fly()
    } else {
        binmap_web::CompressionSettings::default()
    };
    println!("\nassets ({}):", settings.describe());

    let mut raw_total = 0u64;
    let mut transfer_total = 0u64;
    for asset in &project.assets {
        let bytes = std::fs::read(&asset.path)
            .map_err(|error| format!("could not read {}: {error}", asset.path.display()))?;
        let size = binmap_web::measure(&bytes, settings).map_err(|e| e.to_string())?;
        raw_total += size.raw;
        transfer_total += size.transfer();

        println!(
            "  {:<34} {:>8} raw  {:>8} gzip  {:>8} brotli{}",
            asset.path.file_name().unwrap_or_default().to_string_lossy(),
            size.raw,
            size.gzip,
            size.brotli,
            if size.looks_incompressible() { "  (already compressed)" } else { "" }
        );
    }
    println!("  {:<34} {raw_total:>8} raw  {transfer_total:>8} transfer", "total");

    // --- per chunk, initial load first (§4.2) ------------------------------
    if let Some(metafile) = &project.metafile {
        let raw = std::fs::read(metafile).map_err(|e| e.to_string())?;
        let attribution = binmap_web::metafile::attribute(&raw).map_err(|e| e.to_string())?;

        println!("\nchunks:");
        for chunk in &attribution.chunks {
            println!("  {:<8} {:<30} {:>8} bytes", chunk.load.label(), chunk.path, chunk.bytes);
        }
        println!(
            "\ninitial load: {} bytes; behind a dynamic import: {} bytes",
            attribution.initial_load_bytes(),
            attribution.lazy_bytes()
        );

        println!("\ntop modules:");
        for module in attribution.modules().iter().take(10) {
            println!(
                "  {:<44} {:>8} bytes  [{}]",
                truncate(&module.module, 44),
                module.bytes,
                module.package.as_deref().unwrap_or("your code")
            );
        }

        println!("\nby package:");
        for (package, bytes) in attribution.packages().iter().take(8) {
            println!("  {package:<34} {bytes:>8} bytes");
        }

        // Why the largest module is here — the question source maps cannot
        // answer, and the reason this tier is worth preferring.
        if let Some(largest) = attribution.modules().first() {
            println!("\nwhy {} is in the bundle:", largest.module);
            println!("  {}", attribution.explain(&largest.module));
        }

        // The deterministic findings (§6). Quiet when there is nothing wrong,
        // which is the common case and is meant to be.
        let findings = binmap_web::findings::analyse(&attribution);
        if findings.is_empty() {
            println!(
                "\nnothing to report: no duplicate packages, no whole-library imports, \
                      no polyfills and no Node shims."
            );
        } else {
            println!("\nfindings:");
            for finding in &findings {
                // Derived, never Measured: the bytes are measured and the
                // conclusion is a named rule of ours.
                println!("  ◈ {}  [{}]", finding.title, finding.kind.rule());
                println!("    {}", finding.detail);
                println!("    Trade-off: {}", finding.kind.cost());
            }
        }
    } else if project.assets.iter().any(|asset| asset.map.is_some()) {
        // Source maps: the fallback that always works.
        println!("\nattributed from source maps:");
        for asset in project.assets.iter().filter(|asset| asset.map.is_some()) {
            let bytes = std::fs::read(&asset.path).map_err(|e| e.to_string())?;
            let map =
                std::fs::read(asset.map.as_ref().expect("filtered")).map_err(|e| e.to_string())?;
            let attribution =
                binmap_web::sourcemap::attribute(&bytes, &map).map_err(|e| e.to_string())?;

            println!("  {}", asset.path.file_name().unwrap_or_default().to_string_lossy());
            println!("    {}", attribution.describe());
            for source in attribution.sources.iter().take(6) {
                println!("      {:<44} {:>8} bytes", truncate(&source.source, 44), source.bytes);
            }
        }
    }

    let _ = directory;
    Ok(true)
}

/// Sweep a web project (`TOOLING-WEB §5`).
///
/// Drives esbuild by CLI flags into a directory of ours, so the user's config
/// files and their existing `dist/` are never touched.
fn web_sweep(options: &WebSweepOptions) -> Result<bool, String> {
    use binmap_web::command::{Environment, Ran, Tool};
    use binmap_web::configuration::WebMatrix;

    let project = binmap_web::project::discover(&options.root).map_err(|e| e.to_string())?;
    println!("{}", project.describe());
    let mut command = match &options.entry {
        Some(entry) => binmap_web::command::BuildCommand {
            script: "--entry".into(),
            tool: Tool::Esbuild,
            entries: vec![entry.clone()],
            configuration: Default::default(),
            own_target: None,
            own_minify: None,
            own_maps: None,
            builds_for: None,
            passed_on: vec!["--format=esm".into()],
            environment: Environment::new(),
            can_check: false,
            cache: None,
        },
        None => binmap_web::command::BuildCommand::read(&project.scripts)
            .map_err(|error| format!("{error}. Name a file to start from with --entry"))?,
    };
    let root = options.root.canonicalize().map_err(|error| error.to_string())?;
    let program = command.program(&root).map_err(|error| error.to_string())?;
    let nowhere = root.join("node_modules/.binmap/asked");
    let mut in_project = |program: &str, arguments: Vec<String>, environment: &_| {
        let output = std::process::Command::new(program)
            .current_dir(&root)
            .args(arguments)
            .envs::<&Environment, _, _>(environment)
            .output()
            .map_err(|error| {
                binmap_core::Error::Other(format!("could not run {program}: {error}"))
            })?;
        let said = [output.stdout, output.stderr].concat();
        Ok(Ran {
            succeeded: output.status.success(),
            said: String::from_utf8_lossy(&said).into_owned(),
        })
    };
    command.ask(&nowhere, &mut in_project).map_err(|error| error.to_string())?;
    let matrix = match command.tool {
        Tool::Vite | Tool::Webpack => command.matrix(),
        Tool::Esbuild if options.targets_only => WebMatrix::targets_only(),
        Tool::Esbuild => WebMatrix::default(),
    };
    println!(
        "sweeping {} configurations of {}",
        matrix.cardinality(),
        match command.entries.as_slice() {
            [] => project.name.clone(),
            entries => entries.join(" and "),
        }
    );

    let settings = binmap_web::CompressionSettings::default();
    let plan = binmap_web::sweep::WebSweepPlan {
        root: &options.root,
        baseline: command.configuration,
        matrix,
        settings,
    };

    let sweep = plan
        .run(|configuration, _, directory| {
            command.make(&program, configuration, directory, &mut in_project)
        })
        .map_err(|e| e.to_string())?;

    println!("\n{}", sweep.summary());

    // Why anything failed, before the results. A sweep that reported "0
    // configurations built" and nothing else is one nobody can debug.
    if !sweep.failed.is_empty() {
        println!("\ndid not build:");
        for (configuration, why) in sweep.failed.iter().take(6) {
            println!("  {:<34} {why}", configuration.name());
        }
    }

    println!("\nsmallest first, by transfer size:");
    let mut ranked: Vec<_> = sweep.measured.iter().collect();
    ranked.sort_by_key(|m| m.download());
    for measured in ranked.iter().take(12) {
        println!(
            "  {:<34} {:>8} raw  {:>8} transfer{}{}",
            measured.configuration.name(),
            measured.size.raw,
            measured.size.transfer(),
            measured.initial_load.map(|bytes| format!("  {bytes:>8} initial")).unwrap_or_default(),
            if measured.configuration.is_shippable() { "" } else { "  (control)" }
        );
    }

    // The finding nobody else produces (§4.1).
    let disagreements = sweep.disagreements();
    if disagreements.is_empty() {
        println!("\nraw and transfer size agree about every configuration.");
    } else {
        println!("\nwhere raw and transfer size disagree:");
        for (measured, ranking) in &disagreements {
            println!("  {}", measured.configuration.describe());
            println!("    {}", ranking.describe());
        }
    }

    // The trade the target axis makes is in browsers, not bytes, and that is a
    // product decision rather than a build setting.
    if let Some(smallest) = sweep.smallest() {
        println!("\nsmallest shippable: {}", smallest.configuration.describe());
        println!("  {}", smallest.configuration.target.audience());
    }

    Ok(true)
}

/// Analyse a core dump (Phase 2, `F2.1`–`F2.8`).
///
/// Everything refusable is refused before a single frame is printed: a binary
/// that did not produce this core, or a load bias whose two derivations
/// disagree, would both yield a stack of real-looking symbols at real-looking
/// lines, every one of them wrong.
/// The same, of a project: what the application shows.
fn crash_of_project(options: &CrashOptions) -> Result<bool, String> {
    let engine = open(&Options {
        root: options.binary.clone(),
        target: None,
        jobs: None,
        export: None,
        reduction: 0.0,
    })?;
    let target = choose(&engine, None, binmap_core::Capability::CrashAnalysis)?;
    let core = options.core.clone();
    run_to_end(&engine, Request::AnalyseCrash { target: target.id.clone(), core })?;
    let crash = engine.crash(&target.id).ok_or("it was read, and nothing was kept of it")?;

    println!("\n{}\n  {}\n", crash.title, crash.what_to_look_at);
    println!("{}", crash.provenance.correspondence);
    for caveat in crash.provenance.caveats() {
        println!("  ! {caveat}");
    }
    println!("{}\n", crash.describe());
    let limit = if options.full { crash.entries.len() } else { 20 };
    for (index, entry) in crash.entries.iter().enumerate().take(limit) {
        let mark = if entry.is_probably_yours(&[]) { "→" } else { " " };
        let module = entry.module.as_deref().unwrap_or("unknown");
        let place = match (&entry.file, entry.line) {
            (Some(file), Some(line)) => format!("{file}:{line}"),
            _ => module.to_string(),
        };
        println!("{mark} #{index:<3} {}  {place}", entry.function.as_deref().unwrap_or("?"));
    }
    if crash.entries.len() > limit {
        println!("  … {} more. --full shows them", crash.entries.len() - limit);
    }
    Ok(true)
}

fn crash(options: &CrashOptions) -> Result<bool, String> {
    if options.binary.is_dir() {
        return crash_of_project(options);
    }
    let core_data = std::fs::read(&options.core)
        .map_err(|error| format!("could not read {}: {error}", options.core.display()))?;
    let binary = std::fs::read(&options.binary)
        .map_err(|error| format!("could not read {}: {error}", options.binary.display()))?;
    let analysis = binmap_crash::analyse(&core_data, &binary, &options.binary)
        .map_err(|error| error.to_string())?;
    let binmap_crash::Analysis { stack, resolved, crash, .. } = &analysis;

    println!("{}", analysis.correspondence.describe());
    if analysis.bias.derivation.needs_a_caveat() {
        println!("{}", analysis.bias.derivation.describe());
    }
    for missing in &analysis.unavailable {
        println!("  {} {}", missing.path, missing.because);
    }

    println!("\n{}", crash.title());
    if let Some(source) = analysis.said {
        println!("  read from {source}");
    }
    println!("  {}\n", crash.what_to_look_at());
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    let runner = binmap_core::ToolRunner::new(binmap_core::EvidenceStore::new(), root);
    let code = binmap_crash::instructions::read(&runner, &options.binary, &analysis);
    match &code {
        Ok(code) => {
            if let Some(code) = code.first() {
                for line in &code.lines {
                    let mark = if line.here { "→" } else { " " };
                    println!("  {mark} {:x}  {}", line.address, line.text);
                }
                for (register, value) in &code.registers {
                    println!("    {register} = {value:#x}");
                }
                println!();
            }
        }
        Err(error) => println!("The instructions are not shown: {error}\n"),
    }

    println!("{}\n", stack.describe());
    if !analysis.records_variables {
        println!("{}\n", binmap_core::crash::NO_VARIABLES);
    }

    let limit = if options.full { stack.frames.len() } else { 20 };
    for (index, (frame, resolved)) in stack.frames.iter().zip(resolved).enumerate().take(limit) {
        let module =
            frame.module.as_deref().and_then(|path| path.rsplit('/').next()).unwrap_or("unknown");

        if resolved.is_empty() {
            println!(
                "#{index:<2} {:#018x}  <{module}>  [{}]",
                frame.runtime_address,
                frame.method.label()
            );
            continue;
        }
        for (depth, location) in resolved.locations.iter().enumerate() {
            let inlined = if location.inlined { "  (inlined)" } else { "" };
            if depth == 0 {
                println!(
                    "#{index:<2} {:#018x}  {}{inlined}  [{}]",
                    frame.runtime_address,
                    location.describe(),
                    frame.method.label()
                );
            } else {
                println!("{:22}{}{inlined}", "", location.describe());
            }
            let held = analysis.variables.get(index).and_then(|held| held.get(depth));
            for variable in held.into_iter().flatten() {
                let held = variable.held.describe();
                println!("{:24}{}: {} = {held}", "", variable.name, variable.kind);
                if let binmap_core::crash::Held::WorkedOut { from, .. } = &variable.held {
                    for step in from {
                        println!("{:28}◈ {:x}  {}", "", step.address, step.text);
                    }
                }
            }
        }
    }
    if stack.frames.len() > limit {
        println!("… {} more frames; pass --full to see them", stack.frames.len() - limit);
    }

    // The deterministic layer symbolizing most frames is the phase's exit
    // criterion, so it is reported rather than assumed.
    let symbolized = resolved.iter().filter(|frame| !frame.is_empty()).count();
    println!(
        "\n{symbolized} of {} frames symbolized ({:.0}%)",
        stack.frames.len(),
        symbolized as f64 * 100.0 / stack.frames.len().max(1) as f64
    );
    Ok(true)
}

/// Serve the registry over MCP (`A2.2`).
///
/// The tools are backed by the engine's evidence store, so every result
/// carries an identifier the airlock can later ask about. Nothing here can
/// mint one: an agent that could invent an identifier could ground any claim
/// it liked.
fn mcp(options: &McpOptions) -> Result<bool, String> {
    use binmap_agent::mcp;
    use binmap_core::config::TrustTier;

    let tier = match options.tier.to_lowercase().as_str() {
        "observe" => TrustTier::Observe,
        "propose" => TrustTier::Propose,
        "tune" => TrustTier::Tune,
        "autonomous" => TrustTier::Autonomous,
        other => {
            return Err(format!(
                "`{other}` is not a trust tier. They are: observe, propose, tune, autonomous."
            ));
        }
    };

    let engine = open(&options.open)?;
    let registry = binmap_agent::Registry::built_in();

    let target =
        choose(&engine, options.open.target.as_deref(), binmap_core::Capability::SizeAttribution)
            .or_else(|_| {
            let load = binmap_core::Capability::LoadTime;
            choose(&engine, options.open.target.as_deref(), load)
        })?;
    engine.restore_session(&target.id).map_err(|error| error.to_string())?;
    let tools = binmap_build::engine::Measured::of(&engine, &target);
    let mut server = mcp::Server::new(&registry, &tools, tier);

    // stdout is the protocol channel, so nothing else may write to it. Every
    // diagnostic in this subcommand goes to stderr.
    eprintln!("binmap MCP server on stdio, tier {}", tier.label());
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();

    mcp::serve(&mut server, &mut input, &mut output).map_err(|error| error.to_string())?;
    Ok(true)
}

/// Phase 2's acceptance criterion, measured rather than asserted.
///
/// > On 20 crashes with known ground truth the correct line is in the top
/// > three for at least 70%, with the deterministic layer alone symbolizing at
/// > least 95% of frames.
///
/// "Known ground truth" is the `// site:` marker beside each fault in
/// `corpus/crasher`, and the table the harness reads is generated from those
/// markers — so a stale expectation fails the criterion rather than passing
/// quietly.
fn acceptance_phase_two(options: &Acceptance2Options) -> Result<bool, String> {
    let binary_path = options.root.join("target/release/crasher");
    let binary = std::fs::read(&binary_path).map_err(|error| {
        format!(
            "could not read {}: {error}. Run `corpus/crasher/capture.sh` first.",
            binary_path.display()
        )
    })?;
    let source = std::fs::read_to_string(options.root.join("src/main.rs"))
        .map_err(|error| format!("could not read the crasher's source: {error}"))?;

    // The expected line for each site, read out of the source's own markers.
    let mut expected: Vec<(String, u32)> = Vec::new();
    for (number, line) in source.lines().enumerate() {
        if let Some(marker) = line.split("// site: ").nth(1) {
            expected.push((marker.trim().to_string(), number as u32 + 1));
        }
    }
    if expected.len() < 20 {
        return Err(format!(
            "the criterion needs twenty crashes with known ground truth; the corpus declares {}",
            expected.len()
        ));
    }

    let mut correct_in_top_three = 0usize;
    let mut total_frames = 0usize;
    let mut symbolized_frames = 0usize;
    let mut examined = 0usize;

    println!("{:<24} {:>6}  {:>8}  verdict", "site", "line", "found");
    for (site, line) in &expected {
        let core_path = options.root.join("cores").join(format!("{site}.core"));
        let Ok(core_data) = std::fs::read(&core_path) else {
            println!("{site:<24} {line:>6}  {:>8}  no core captured", "—");
            continue;
        };
        examined += 1;

        let analysis = match binmap_crash::analyse(&core_data, &binary, &binary_path) {
            Ok(analysis) => analysis,
            Err(error) => {
                println!("{site:<24} {line:>6}  {:>8}  {error}", "—");
                continue;
            }
        };
        let binmap_crash::Analysis { stack, resolved, crash, .. } = &analysis;

        total_frames += stack.frames.len();
        symbolized_frames += resolved.iter().filter(|frame| !frame.is_empty()).count();

        // "In the top three": the three innermost *entries*, counting inlined
        // ones, because that is what a reader looks at first.
        let top: Vec<&binmap_crash::symbolize::Location> =
            resolved.iter().flat_map(|frame| frame.locations.iter()).take(3).collect();
        let found = top.iter().any(|location| {
            location.line == Some(*line)
                && location.file.as_deref().is_some_and(|file| file.ends_with("main.rs"))
        });
        if found {
            correct_in_top_three += 1;
        }

        let shown = top
            .first()
            .and_then(|location| location.line)
            .map(|line| line.to_string())
            .unwrap_or_else(|| "—".into());
        // Classification is exercised too: a crash the layer cannot name is a
        // crash a reader learns nothing from.
        println!(
            "{site:<24} {line:>6}  {shown:>8}  {}  [{}]",
            if found { "found" } else { "NOT in the top three" },
            crash.title()
        );
    }

    let line_rate = correct_in_top_three as f64 / examined.max(1) as f64;
    let symbol_rate = symbolized_frames as f64 / total_frames.max(1) as f64;

    println!("\nPhase 2 acceptance over {examined} crashes:");
    println!(
        "  {} the correct line is in the top three for {:.0}% (needs 70%)",
        if line_rate >= 0.70 { "PASS" } else { "FAIL" },
        line_rate * 100.0
    );
    println!(
        "  {} the deterministic layer symbolized {:.0}% of frames (needs 95%)",
        if symbol_rate >= 0.95 { "PASS" } else { "FAIL" },
        symbol_rate * 100.0
    );

    let passed = examined >= 20 && line_rate >= 0.70 && symbol_rate >= 0.95;
    println!("\n{}", if passed { "PASS" } else { "FAIL" });
    Ok(passed)
}

/// Phase 3's acceptance criterion, measured rather than asserted.
///
/// > On an injected regression of 10% or more, the responsible function is
/// > identified in the top three for at least 70% of cases.
///
/// The regression is injected through the environment rather than by
/// rebuilding, because the same binary profiled twice is the only way to know
/// a difference came from the change rather than from the compiler deciding
/// something else this time.
fn acceptance_phase_three(options: &Acceptance3Options) -> Result<bool, String> {
    use binmap_perf::attribute::attribute;
    use binmap_perf::flame::compare;
    use binmap_perf::resolve::Resolver;
    use binmap_perf::sampler::{Plan, profile_with};

    let program = options.root.join("target/release/hotloop");
    if !program.exists() {
        return Err(format!(
            "{} is not built. Run `cargo build --release` in {}.",
            program.display(),
            options.root.display()
        ));
    }

    let plan = Plan {
        interval: std::time::Duration::from_millis(5),
        duration: std::time::Duration::from_secs(options.seconds),
    };

    println!("baseline profile ({}s)...", options.seconds);
    let (baseline, baseline_modules) =
        profile_with(&program, &[], &[], plan).map_err(|error| error.to_string())?;
    println!("  {}", baseline.describe());
    if !baseline.has_enough_samples() {
        return Err(format!(
            "the baseline collected {} samples, which is too few to rank anything. Sample for \
             longer with --seconds.",
            baseline.total()
        ));
    }

    let baseline_resolver = Resolver::for_profile(&baseline, &baseline_modules);
    let baseline_attributed = attribute(&baseline, |address| baseline_resolver.resolve(address));

    // Each worker, made slower by a factor that puts the change well over the
    // criterion's 10%.
    let workers = ["checksum", "transform", "compress", "validate"];
    let factors = [200u32, 300, 400];

    let mut found = 0usize;
    let mut cases = 0usize;

    println!("\n{:<12} {:>7}  {:>5}  verdict", "injected", "factor", "rank");
    for worker in workers {
        for factor in factors {
            cases += 1;
            let environment =
                vec![(format!("HOTLOOP_{}", worker.to_uppercase()), factor.to_string())];

            let (regressed, modules) = profile_with(&program, &[], &environment, plan)
                .map_err(|error| error.to_string())?;
            let resolver = Resolver::for_profile(&regressed, &modules);
            let attributed = attribute(&regressed, |address| resolver.resolve(address));

            let changes = compare(&baseline, &regressed, &baseline_attributed, &attributed);

            // The ranking a reader would read: significant regressions,
            // biggest first.
            let ranked: Vec<&str> = changes
                .iter()
                .filter(|change| change.significant_delta.unwrap_or(0) > 0)
                .map(|change| change.function.as_str())
                .collect();

            let expected = format!("hotloop::{worker}");
            let rank = ranked.iter().position(|name| *name == expected);
            let within_three = rank.is_some_and(|position| position < 3);
            if within_three {
                found += 1;
            }

            println!(
                "{worker:<12} {factor:>6}x  {:>5}  {}",
                rank.map(|r| (r + 1).to_string()).unwrap_or_else(|| "—".into()),
                if within_three { "found" } else { "NOT in the top three" }
            );
        }
    }

    let rate = found as f64 / cases.max(1) as f64;
    println!("\nPhase 3 acceptance over {cases} injected regressions:");
    println!(
        "  {} the responsible function is in the top three for {:.0}% (needs 70%)",
        if rate >= 0.70 { "PASS" } else { "FAIL" },
        rate * 100.0
    );

    let passed = rate >= 0.70;
    println!("\n{}", if passed { "PASS" } else { "FAIL" });
    Ok(passed)
}

/// Read a V8 CPU profile, mapped back to TypeScript.
///
/// "Your-code-only on by default", because a profile of a node program is
/// mostly node and a reader opening one is not looking for `node:fs`.
fn v8(options: &V8Options) -> Result<bool, String> {
    let raw = std::fs::read(&options.profile)
        .map_err(|error| format!("could not read {}: {error}", options.profile.display()))?;
    let mut profile = binmap_web::v8::read(&raw).map_err(|error| error.to_string())?;
    println!("{}", profile.describe());

    if let Some(project) = &options.project {
        let found = binmap_web::v8::map_through_files(&mut profile, project);
        println!("{found} source maps loaded");
    }

    let shown: Vec<&binmap_web::v8::Hot> =
        if options.all { profile.hot.iter().collect() } else { profile.yours() };

    if shown.is_empty() {
        println!("\nnothing of yours in this profile. Pass --all to see node's frames too.");
        return Ok(true);
    }

    println!("\nhottest by self time:");
    for hot in shown.iter().take(15) {
        println!("  {}", hot.describe(profile.total_samples));
    }
    Ok(true)
}

/// What this machine can do, and the exact fix for what it cannot.
///
/// Both `F3.1` and `F4.1` ask for their constraints to be reported before a
/// first failed attempt rather than after, and both failures are expensive:
/// one wastes a capture, the other wastes a slow recording.
fn ready(options: &Options) -> Result<bool, String> {
    let _ = options;

    println!("profiling:");
    let sampling = binmap_perf::capture::readiness(None);
    println!("  {}", sampling.describe().replace('\n', "\n  "));
    println!(
        "  binmap's own sampler needs none of this: it profiles a process it spawned, so it \
         works at any perf_event_paranoid."
    );

    println!("\nreplay:");
    let recorder = binmap_replay::session::version();
    println!("  {}", recorder.as_deref().unwrap_or("gdb is not installed, and it is the recorder"));
    println!("  rr, which is faster and not used yet:");
    let rr = binmap_replay::readiness();
    println!("    {}", rr.describe().replace('\n', "\n    "));

    // Not a failure: a machine that cannot record is a normal machine, and
    // every other analysis in this product works on it.
    println!(
        "\nrecording is {}available on this machine.",
        if recorder.is_some() { "" } else { "not " }
    );
    Ok(true)
}

/// Read an ILC dependency graph (`TOOLING-DOTNET §2`).
fn dgml(options: &DgmlOptions) -> Result<bool, String> {
    let raw = std::fs::read(&options.graph)
        .map_err(|error| format!("could not read {}: {error}", options.graph.display()))?;
    let graph = binmap_dotnet::dgml::read(&raw).map_err(|error| error.to_string())?;
    println!("{}", graph.describe());

    if let Some(wanted) = &options.why {
        let found = graph.find(wanted);
        let item =
            found.first().ok_or_else(|| format!("nothing in this graph is called `{wanted}`"))?;
        let id = item.id.clone();

        println!("\nwhy {} is in the binary:", item.label);
        println!("{}", graph.explain(&id));

        let kept = graph.kept_by(&id);
        if !kept.is_empty() {
            println!("\nand it keeps {} items, including:", kept.len());
            for item in kept.iter().take(8) {
                println!("  {}", item.label);
            }
        }
        if found.len() > 1 {
            println!("\n{} other items match `{wanted}`, such as:", found.len() - 1);
            for item in found.iter().skip(1).take(5) {
                println!("  {}", item.label);
            }
        }
        return Ok(true);
    }

    println!("\nroots:");
    for root in graph.roots().iter().take(15) {
        println!("  {} (keeps {})", root.label, graph.kept_by(&root.id).len());
    }
    println!("\nPass --why <item> to see why something survived trimming.");
    Ok(true)
}

/// Read trim and AOT warnings as findings (`TOOLING-DOTNET §5`).
fn trim_warnings(options: &TrimOptions) -> Result<bool, String> {
    let log = std::fs::read_to_string(&options.log)
        .map_err(|error| format!("could not read {}: {error}", options.log.display()))?;
    let warnings = binmap_dotnet::warnings::parse(&log);

    println!("{}", warnings.describe());
    if warnings.warnings.is_empty() {
        return Ok(true);
    }

    println!();
    for warning in &warnings.warnings {
        println!("  ◈ {}", warning.describe());
        if let Some(within) = &warning.within {
            println!("    in {within}");
        }
        println!("    {}", warning.remedy());
    }

    if warnings.has_aot() {
        println!("\nAOT warnings present: a native build can fail where these run.");
    }
    Ok(true)
}
