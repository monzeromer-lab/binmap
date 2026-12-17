//! What a C# program crashed on, against what .NET says about it.
//!
//! These need a program that was published, so they are run by name, with
//! `BINMAP_FALL` as a folder that has `corpus/dotnet/fall/App` published in it,
//! any way: compiled as it runs or before, and as a folder or as one file.

use binmap_build::BinmapEngine;
use binmap_core::config::ProjectConfig;
use binmap_core::crash::CrashReport;
use binmap_core::event::{EngineEvent, EventSink};
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::{Engine, Request};
use binmap_verify::GatePlan;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, mpsc};

struct Sink(Mutex<mpsc::Sender<EngineEvent>>);

impl EventSink for Sink {
    fn emit(&self, event: EngineEvent) {
        let _ = self.0.lock().unwrap().send(event);
    }
}

fn fall() -> PathBuf {
    std::env::var_os("BINMAP_FALL").expect("BINMAP_FALL says where it is").into()
}

/// Where in a copy of the project it was published.
fn published(project: &Path) -> PathBuf {
    let release = project.join("bin/Release/net10.0");
    let mut both = [release.join("publish"), release.join("linux-x64/publish")].into_iter();
    both.find(|folder| {
        folder.join("Fall.runtimeconfig.json").is_file() || folder.join("Fall").is_file()
    })
    .expect("it was published")
}

/// Whether it has .NET inside its one file.
fn alone() -> bool {
    const SMALLEST: u64 = 10 << 20;
    std::fs::metadata(published(&fall()).join("Fall")).unwrap().len() > SMALLEST
}

/// Let it crash, and give what it printed and where .NET put the dump, which
/// is of the smallest kind it writes.
fn crash(how: &str, folder: &Path) -> (String, PathBuf) {
    let core = folder.join(format!("{how}.core"));
    let let_it = |kind: &str| {
        let ended = Command::new(published(&fall()).join("Fall"))
            .arg(how)
            .env("DOTNET_DbgEnableMiniDump", "1")
            .env("DOTNET_DbgMiniDumpType", kind)
            .env("DOTNET_DbgMiniDumpName", &core)
            .output()
            .unwrap();
        assert!(!ended.status.success(), "{how}: {ended:?}");
        ended
    };
    let mut ended = let_it("1");
    // It writes none but the largest of a program that has .NET inside it.
    if !core.is_file() {
        ended = let_it("4");
    }
    // .NET itself runs out of stack as it writes that of one it is inside.
    let cannot = how == "deep" && ended.stderr.starts_with(b"Stack overflow.") && alone();
    assert!(core.is_file() || cannot, "{how}: {ended:?}");
    (String::from_utf8(ended.stderr).unwrap(), core)
}

fn read(project: &Path, core: PathBuf) -> Result<CrashReport, String> {
    let gates = GatePlan::new(ToolInvocation::new("sh", ["-c", "true"]));
    let engine = BinmapEngine::open(ProjectConfig::new(project), gates).unwrap();
    let target = engine.targets().unwrap().remove(0).id;
    let (sender, events) = mpsc::channel();
    let request = Request::AnalyseCrash { target: target.clone(), core: core.clone() };
    engine.start(request, Arc::new(Sink(Mutex::new(sender)))).unwrap();
    for event in events.iter() {
        if matches!(event, EngineEvent::Finished { .. } | EngineEvent::Failed { .. }) {
            // Each is tens of megabytes.
            let _ = std::fs::remove_file(&core);
        }
        match event {
            EngineEvent::Finished { .. } => return Ok(engine.crash(&target).unwrap()),
            EngineEvent::Failed { error, .. } => return Err(error),
            _ => {}
        }
    }
    panic!("it never ended")
}

/// The lines .NET says it was on, in the order it says them.
fn lines(said: &str) -> Vec<u32> {
    let places = said.lines().filter(|line| line.starts_with("   at "));
    places.filter_map(|line| line.rsplit_once(":line ")?.1.parse().ok()).collect()
}

#[test]
#[ignore = "needs BINMAP_FALL"]
fn each_crash_is_on_the_lines_that_net_says_it_was_on() {
    let folder = tempfile::tempdir().unwrap();
    for (how, title, first) in [
        ("null", "NullReferenceException: Object reference", "Fall.Desk.Letters"),
        ("wrapped", "ArgumentException: Too long a name", "Fall.Desk.Read"),
        ("later", "TimeoutException: Nobody came", "Fall.Desk.Later"),
        ("task", "NullReferenceException: Object reference", "Fall.Desk.Letters"),
        ("generic", "ArgumentOutOfRangeException: Index was", "Fall.Shelf.Take"),
        ("thread", "NullReferenceException: Object reference", "Fall.Desk.Letters"),
    ] {
        let (said, core) = crash(how, folder.path());
        let report = read(&fall(), core).unwrap_or_else(|error| panic!("{how}: {error}"));
        assert!(report.title.starts_with(title), "{how}: {}", report.title);
        let yours: Vec<_> = report.entries.iter().filter(|one| one.yours == Some(true)).collect();
        // Compiled before, the one that takes is put inside its caller, and
        // .NET does not name it either.
        if said.contains(first.rsplit('.').next().unwrap()) {
            assert_eq!(yours[0].function.as_deref(), Some(first), "{how}");
        }
        let ours: Vec<u32> = yours.iter().filter_map(|one| one.line).collect();
        assert!(!ours.is_empty());
        assert_eq!(ours, lines(&said), "{how}: {said}");
        assert!(report.provenance.caveats().is_empty(), "{how}: {:?}", report.provenance);
    }
}

#[test]
#[ignore = "needs BINMAP_FALL"]
fn one_with_no_error_to_read_is_walked() {
    let folder = tempfile::tempdir().unwrap();
    let named = |report: &CrashReport, name: &str| {
        let named = report.entries.iter().filter(|one| one.function.as_deref() == Some(name));
        named.count()
    };
    let (_, core) = crash("deep", folder.path());
    if core.is_file() {
        let report = read(&fall(), core).unwrap();
        assert_eq!(report.title, "Stack overflow");
        assert_eq!(named(&report, "Fall.Desk.Deep"), report.entries.len());
        assert!(report.entries.len() > 400 && report.provenance.incomplete_because.is_some());
    }

    // Where .NET itself walks the stack to print it. Each call is there.
    let (said, core) = crash("quit", folder.path());
    let report = read(&fall(), core).unwrap();
    assert!(report.title.contains("Environment.FailFast"), "{}", report.title);
    let theirs = said.lines().filter(|line| line.starts_with("   at ")).count();
    assert_eq!(report.entries.len(), theirs, "{said}");
    assert!(report.entries.iter().any(|one| one.line.is_some()));
    assert!(report.provenance.is_trustworthy(), "{:?}", report.provenance);
}

#[test]
#[ignore = "needs BINMAP_FALL"]
fn a_dump_of_another_build_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let (_, core) = crash("null", folder.path());
    // One byte of what says which build it is, in a copy of the project.
    let project = folder.path().join("App");
    let copied = Command::new("cp").arg("-r").arg(fall()).arg(&project).status().unwrap();
    assert!(copied.success());
    let within = |folder: PathBuf| {
        let assembly = folder.join("Fall.dll");
        if assembly.is_file() { assembly } else { folder.join("Fall") }
    };
    let program = within(published(&fall()));
    let aside = folder.path().join("aside");
    let theirs = std::fs::read(&program).unwrap();
    let mut other = theirs.clone();
    let build = match binmap_dotnet::bundle::read(&theirs) {
        Some(files) => {
            let own = files.iter().find(|file| file.path == "Fall.dll").unwrap();
            let assembly = own.open(&theirs).unwrap();
            let build = binmap_dotnet::assembly::Names::read(&assembly).unwrap().build;
            // Any other byte of a compressed one makes it unreadable, which
            // is refused as well.
            own.place.start + if own.compressed { 40 } else { build }
        }
        None => binmap_dotnet::assembly::Names::read(&theirs).unwrap().build,
    };
    other[build] ^= 1;
    std::fs::write(within(published(&project)), &other).unwrap();
    std::fs::rename(&program, &aside).unwrap();
    let refused = read(&project, core);
    std::fs::copy(&aside, &program).unwrap();
    assert!(refused.unwrap_err().contains("not the build that crashed"));
}
