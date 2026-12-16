//! Loading a real page in a real Chrome, where there is one.

use binmap_core::event::Cancellation;
use binmap_core::load::{Network, Phase};
use binmap_web::load::{Run, chrome, measure};
use std::path::Path;

fn run(folder: &Path) -> Run {
    Run {
        folder: folder.into(),
        page: "/".into(),
        network: Network::Local,
        cpu: 1.0,
        loads: 5,
        limit_ms: None,
    }
}

#[test]
fn the_time_is_put_on_what_the_page_is_known_to_do() {
    if chrome::installed().is_none() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    // Busy for 80 ms, and then shows something.
    std::fs::write(
        folder.path().join("index.html"),
        "<!doctype html><body><script src=\"busy.js\"></script>\
         <script src=\"https://example.com/elsewhere.js\"></script>",
    )
    .unwrap();
    std::fs::write(
        folder.path().join("busy.js"),
        "const from = performance.now(); while (performance.now() - from < 80);\n\
         document.body.append('Something to read');",
    )
    .unwrap();

    let report = measure(&run(folder.path()), Cancellation::new(), &mut |_, _| {}).unwrap();
    assert!(report.shows_content);
    assert!(report.stand_in.is_none());
    let script = report.phases.iter().find(|part| part.phase == Phase::RunScript).unwrap();
    assert!((75.0..160.0).contains(&script.time.median), "{script:?}");
    assert!(report.until.median >= script.time.median, "{:?}", report.until);
    let busy = report.files.iter().find(|file| file.path == "/busy.js").unwrap();
    assert!(busy.first && busy.run.median >= 75.0, "{busy:?}");
    assert_eq!(report.elsewhere, ["https://example.com/elsewhere.js"], "asked for and refused");
}

#[test]
fn a_folder_with_nothing_to_load_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    if chrome::installed().is_none() {
        return;
    }
    let error = measure(&run(folder.path()), Cancellation::new(), &mut |_, _| {}).unwrap_err();
    assert!(error.to_string().contains("no page to load"), "{error}");
}
