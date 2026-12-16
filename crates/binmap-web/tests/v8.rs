//! V8 CPU profiles (`F3.2` for web targets).
//!
//! The profile in `corpus/web/profiles` is real — `node --cpu-prof` running
//! the built bundle — so the shapes being handled are the ones node actually
//! emits rather than the ones the documentation describes.

use binmap_web::v8::{Original, map_through, read};
use serde_json::json;
use std::path::PathBuf;

fn real_profile() -> Option<Vec<u8>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../corpus/web/profiles");
    let entry = std::fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| entry.ok())
        .find(|entry| entry.file_name().to_string_lossy().ends_with(".cpuprofile"))?;
    std::fs::read(entry.path()).ok()
}

#[test]
fn a_real_node_profile_is_read() {
    let Some(profile) = real_profile() else {
        eprintln!("no .cpuprofile in corpus/web/profiles; run `node --cpu-prof` there");
        return;
    };
    let read = read(&profile).expect("node emits a readable profile");

    assert!(read.total_samples > 0, "a real profile has samples");
    assert!(!read.hot.is_empty());
    assert!(read.describe().contains("samples"), "{}", read.describe());
}

#[test]
fn v8s_own_accounting_is_counted_separately_from_functions() {
    // `(program)` at the top of a profile of someone's code is true and
    // useless — it is V8 telling you it was busy.
    let Some(profile) = real_profile() else { return };
    let read = read(&profile).unwrap();

    for hot in &read.hot {
        assert!(!hot.function.starts_with("(program)"), "{}", hot.function);
        assert!(!hot.function.starts_with("(root)"), "{}", hot.function);
        assert!(!hot.function.starts_with("(garbage"), "{}", hot.function);
    }
    // And it is reported rather than hidden, or the percentages would not add
    // up and nothing would say why.
    assert!(read.describe().contains("V8's own accounting"));
}

#[test]
fn your_own_code_can_be_told_from_nodes() {
    // "Your-code-only on by default", because a profile of a node program is
    // mostly node.
    let Some(profile) = real_profile() else { return };
    let read = read(&profile).unwrap();

    let yours = read.yours();
    for hot in &yours {
        let location = hot.original.as_deref().or(hot.generated.as_deref()).unwrap_or("");
        assert!(!location.starts_with("node:"), "{location}");
        assert!(!location.contains("node_modules/"), "{location}");
    }
    assert!(yours.len() < read.hot.len(), "a node profile has node frames in it");
}

// --- the traps, on shapes a real profile contains --------------------------

#[test]
fn lines_are_converted_from_v8s_zero_base_to_the_one_a_developer_reads() {
    // Off by one in the direction that looks entirely plausible.
    let profile = json!({
        "nodes": [
            {"id": 1, "callFrame": {"functionName": "(root)", "url": "", "lineNumber": -1,
                                    "columnNumber": -1}, "hitCount": 0, "children": [2]},
            {"id": 2, "callFrame": {"functionName": "work", "url": "file:///app.js",
                                    "lineNumber": 0, "columnNumber": 4}, "hitCount": 10}
        ],
        "samples": [2, 2, 2]
    })
    .to_string();

    let read = read(profile.as_bytes()).unwrap();
    let work = read.hot.iter().find(|h| h.function == "work").expect("work");
    assert_eq!(work.line, Some(1), "V8's line 0 is a developer's line 1");
}

#[test]
fn a_synthetic_frames_negative_line_becomes_no_line_rather_than_line_zero() {
    let profile = json!({
        "nodes": [{"id": 1, "callFrame": {"functionName": "f", "url": "file:///a.js",
                                          "lineNumber": -1, "columnNumber": -1},
                   "hitCount": 1}],
        "samples": [1]
    })
    .to_string();
    let read = read(profile.as_bytes()).unwrap();
    assert_eq!(read.hot[0].line, None);
}

#[test]
fn total_time_sums_the_subtree_and_self_time_does_not() {
    // A tree where most nodes have no hits is normal; ranking by hit count
    // without summing children gives a list of leaves and no structure.
    let profile = json!({
        "nodes": [
            {"id": 1, "callFrame": {"functionName": "outer", "url": "file:///a.js",
                                    "lineNumber": 0, "columnNumber": 0},
             "hitCount": 0, "children": [2]},
            {"id": 2, "callFrame": {"functionName": "inner", "url": "file:///a.js",
                                    "lineNumber": 5, "columnNumber": 0},
             "hitCount": 0, "children": []}
        ],
        "samples": [2, 2, 2, 2]
    })
    .to_string();

    let read = read(profile.as_bytes()).unwrap();
    let outer = read.hot.iter().find(|h| h.function == "outer").expect("outer");
    let inner = read.hot.iter().find(|h| h.function == "inner").expect("inner");

    assert_eq!(outer.self_samples, 0, "nothing stopped in outer");
    assert_eq!(outer.total_samples, 4, "but everything went through it");
    assert_eq!(inner.self_samples, 4);
}

#[test]
fn one_function_appearing_at_several_nodes_is_ranked_once() {
    // A function appears once per call path, and ranking nodes ranks call
    // paths rather than functions.
    let profile = json!({
        "nodes": [
            {"id": 1, "callFrame": {"functionName": "a", "url": "file:///x.js",
                                    "lineNumber": 0, "columnNumber": 0},
             "hitCount": 0, "children": [2, 3]},
            {"id": 2, "callFrame": {"functionName": "shared", "url": "file:///x.js",
                                    "lineNumber": 9, "columnNumber": 0}, "hitCount": 0},
            {"id": 3, "callFrame": {"functionName": "shared", "url": "file:///x.js",
                                    "lineNumber": 9, "columnNumber": 0}, "hitCount": 0}
        ],
        "samples": [2, 2, 3]
    })
    .to_string();

    let read = read(profile.as_bytes()).unwrap();
    let shared: Vec<_> = read.hot.iter().filter(|h| h.function == "shared").collect();
    assert_eq!(shared.len(), 1, "one entry, not two: {:?}", read.hot);
    assert_eq!(shared[0].self_samples, 3, "both call paths summed");
}

#[test]
fn a_cycle_in_the_tree_does_not_hang() {
    // A malformed profile can point a child at an ancestor.
    let profile = json!({
        "nodes": [
            {"id": 1, "callFrame": {"functionName": "a", "url": "file:///x.js",
                                    "lineNumber": 0, "columnNumber": 0},
             "hitCount": 1, "children": [2]},
            {"id": 2, "callFrame": {"functionName": "b", "url": "file:///x.js",
                                    "lineNumber": 1, "columnNumber": 0},
             "hitCount": 1, "children": [1]}
        ],
        "samples": [1, 2]
    })
    .to_string();
    assert!(read(profile.as_bytes()).is_ok());
}

#[test]
fn hit_counts_are_used_when_a_profile_carries_no_sample_list() {
    // Both forms exist, and `samples` is the authority when present because it
    // is the actual sequence.
    let profile = json!({
        "nodes": [{"id": 1, "callFrame": {"functionName": "f", "url": "file:///a.js",
                                          "lineNumber": 0, "columnNumber": 0},
                   "hitCount": 7}]
    })
    .to_string();
    let read = read(profile.as_bytes()).unwrap();
    assert_eq!(read.total_samples, 7);
    assert_eq!(read.hot[0].self_samples, 7);
}

#[test]
fn something_that_is_not_a_profile_says_how_to_make_one() {
    let error = read(b"<html>not a profile</html>").expect_err("not a profile");
    assert!(error.to_string().contains("not a V8 CPU profile"), "{error}");
    assert!(error.to_string().contains("--cpu-prof"), "{error}");
}

#[test]
fn an_empty_profile_says_so_rather_than_reporting_nothing_wrong() {
    let error =
        read(json!({"nodes": [], "samples": []}).to_string().as_bytes()).expect_err("no nodes");
    assert!(error.to_string().contains("no nodes"), "{error}");
}

// --- mapping back to TypeScript --------------------------------------------

#[test]
fn frames_are_mapped_back_through_a_source_map() {
    // The point of the whole exercise: a profile of a minified bundle names
    // `o` and `u`, and a reader needs `format.ts`.
    let profile = json!({
        "nodes": [{"id": 1, "callFrame": {"functionName": "o", "url": "file:///dist/index.js",
                                          "lineNumber": 0, "columnNumber": 12},
                   "hitCount": 5}],
        "samples": [1]
    })
    .to_string();

    let mut read = read(profile.as_bytes()).unwrap();
    map_through(&mut read, |url, line, column| {
        assert_eq!(column, 12, "a minified bundle is one line, so the column is the answer");
        assert_eq!(url, "file:///dist/index.js");
        assert_eq!(line, 0, "the lookup speaks V8's zero-based numbering");
        Some(Original { file: "src/format.ts".into(), line: 3, name: None })
    });

    assert_eq!(read.hot[0].original.as_deref(), Some("src/format.ts"));
    assert_eq!(read.hot[0].line, Some(3));
    assert!(read.hot[0].is_yours(), "a mapped source file is the reader's code");
}

#[test]
fn a_frame_the_map_does_not_cover_keeps_its_generated_location() {
    // node's own internals have no source map, and losing their location
    // would make them unidentifiable rather than merely unmapped.
    let profile = json!({
        "nodes": [{"id": 1, "callFrame": {"functionName": "readFile", "url": "node:fs",
                                          "lineNumber": 40, "columnNumber": 0},
                   "hitCount": 5}],
        "samples": [1]
    })
    .to_string();

    let mut read = read(profile.as_bytes()).unwrap();
    map_through(&mut read, |_, _, _| None);

    assert_eq!(read.hot[0].original, None);
    assert_eq!(read.hot[0].generated.as_deref(), Some("node:fs"));
    assert_eq!(read.hot[0].line, Some(41), "and its line is untouched");
    assert!(!read.hot[0].is_yours(), "node's internals are not your code");
}

fn a_frame(id: u32, name: &str, url: &str, at: (i64, i64), children: &[u32]) -> serde_json::Value {
    json!({"id": id, "children": children, "callFrame": {
        "functionName": name, "url": url, "lineNumber": at.0, "columnNumber": at.1}})
}

fn context(root: &std::path::Path) -> binmap_web::v8::Context {
    binmap_web::v8::Context {
        target: "web::shop".into(),
        command: "node bench.js".into(),
        build: "as built".into(),
        taken_unix: 0,
        commit: None,
        root: root.to_path_buf(),
    }
}

#[test]
fn two_functions_on_the_one_line_of_a_minified_bundle_stay_two() {
    // Both are called nothing. Only the column says which is which.
    let profile = json!({
        "nodes": [
            a_frame(1, "(root)", "", (-1, -1), &[2, 3]),
            a_frame(2, "", "file:///app/out.js", (0, 10), &[]),
            a_frame(3, "", "file:///app/out.js", (0, 90), &[]),
        ],
        "samples": [2, 2, 3], "startTime": 1_000, "endTime": 4_000,
    });
    let mut read = read(profile.to_string().as_bytes()).unwrap();
    assert_eq!(read.hot.iter().filter(|hot| hot.self_samples > 0).count(), 2);
    map_through(&mut read, |_, _, column| {
        let (name, line) = if column == 10 { ("first", 3) } else { ("second", 8) };
        Some(Original { file: "src/a.ts".into(), line, name: Some(name.into()) })
    });
    let named: Vec<(&str, u64)> =
        read.hot.iter().take(2).map(|hot| (hot.function.as_str(), hot.self_samples)).collect();
    assert_eq!(named, [("first", 2), ("second", 1)]);
}

#[test]
fn a_function_that_calls_itself_is_not_counted_twice() {
    let profile = json!({
        "nodes": [
            a_frame(1, "(root)", "", (-1, -1), &[2, 5]),
            a_frame(2, "walk", "file:///app/a.js", (4, 0), &[3]),
            a_frame(3, "walk", "file:///app/a.js", (4, 0), &[4]),
            a_frame(4, "walk", "file:///app/a.js", (4, 0), &[]),
            a_frame(5, "walk", "file:///app/a.js", (4, 0), &[]),
        ],
        "samples": [2, 3, 4, 4, 5],
    });
    let read = read(profile.to_string().as_bytes()).unwrap();
    assert_eq!((read.hot[0].self_samples, read.hot[0].total_samples), (5, 5));
}

#[test]
fn a_report_accounts_for_every_sample_it_was_given() {
    let profile = json!({
        "nodes": [
            a_frame(1, "(root)", "", (-1, -1), &[2, 3, 4, 5]),
            a_frame(2, "(idle)", "", (-1, -1), &[]),
            a_frame(3, "(program)", "", (-1, -1), &[]),
            a_frame(4, "(garbage collector)", "", (-1, -1), &[]),
            a_frame(5, "main", "file:///app/src/a%20b.js", (4, 0), &[6]),
            a_frame(6, "readSync", "node:fs", (700, 0), &[]),
        ],
        "samples": [2, 2, 3, 4, 5, 5, 6, 6, 6, 6], "startTime": 0, "endTime": 10_000,
    });
    let report =
        read(profile.to_string().as_bytes()).unwrap().report(context(std::path::Path::new("/app")));
    assert_eq!((report.waiting_samples, report.samples), (2, 8), "waiting is not work");
    assert_eq!(report.unresolved_samples, 1, "the engine's own");
    assert_eq!(report.interval_micros, 1_000);
    let owned: u64 = report.owners.iter().map(|(_, samples)| samples).sum();
    assert_eq!(owned + report.unresolved_samples, report.samples);
    assert_eq!((report.logical[0].depth, report.logical[0].samples), (0, 8));

    let yours: Vec<&str> =
        report.hot.iter().filter(|hot| hot.yours).map(|hot| hot.function.as_str()).collect();
    assert_eq!(yours, ["src/a b.js::main"], "what Node brings is not yours");
    // Nothing is drawn wider than what it sits on.
    for frame in &report.logical {
        assert!(frame.start + frame.samples <= 8, "{frame:?}");
    }
}
