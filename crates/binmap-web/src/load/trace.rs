//! Reading one load out of what Chrome noted about it.

use binmap_core::error::{Error, Result};
use binmap_core::load::Phase;
use serde_json::Value;
use std::collections::BTreeMap;

/// One load, in milliseconds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Load {
    pub until: f64,
    pub shows_content: bool,
    pub phases: BTreeMap<Phase, f64>,
    /// By address.
    pub files: BTreeMap<String, File>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct File {
    pub first: bool,
    /// It arrived. One that did not has no size and no time.
    pub arrived: bool,
    pub bytes: u64,
    pub download: f64,
    pub compile: f64,
    pub run: f64,
}

/// What an entry on the page's own thread is, by the name Chrome gives it.
/// `None` is whatever it is part of.
fn phase(name: &str) -> Option<Phase> {
    Some(match name {
        "V8.ParseFunction" | "V8.ParseProgram" | "V8.PreParse" => Phase::ParseScript,
        _ if name.starts_with("V8.Parse") || name.starts_with("V8.PreParse") => Phase::ParseScript,
        "v8.compile" | "v8.compileModule" | "v8.produceCache" => Phase::CompileScript,
        _ if name.starts_with("V8.Compile") => Phase::CompileScript,
        "EvaluateScript" | "v8.run" | "v8.evaluateModule" | "v8.callFunction" | "FunctionCall"
        | "TimerFire" | "EventDispatch" | "RunMicrotasks" | "FireAnimationFrame"
        | "FireIdleCallback" | "MinorGC" | "MajorGC" => Phase::RunScript,
        "UpdateLayoutTree" | "Layout" | "PrePaint" | "ParseAuthorStyleSheet" => Phase::Layout,
        "Paint" | "Layerize" | "Commit" | "Decode Image" | "ImageDecodeTask" => Phase::Paint,
        "ParseHTML" | "ThreadControllerImpl::RunTask" => Phase::Other,
        _ => return None,
    })
}

fn time(event: &Value) -> f64 {
    event["ts"].as_f64().unwrap_or_default() / 1e3
}

struct Span<'a> {
    end: f64,
    phase: Phase,
    file: Option<&'a str>,
}

/// Read the load of `page` out of `events`.
pub fn read(events: &[Value], page: &str) -> Result<Load> {
    let named = |name: &'static str| events.iter().filter(move |event| event["name"] == name);
    let start = named("navigationStart")
        .find(|event| event["args"]["data"]["documentLoaderURL"] == page)
        .ok_or_else(|| Error::Other(format!("Chrome did not note a load of {page}")))?;
    let frame = &start["args"]["frame"];
    let begins = time(start);
    let mine = |name| {
        named(name).filter(|event| event["args"]["frame"] == *frame && time(event) >= begins)
    };
    // It names a larger piece each time one appears, so the last is it.
    let shown = mine("largestContentfulPaint::Candidate").map(time).reduce(f64::max);
    let loaded = mine("loadEventEnd").map(time).reduce(f64::max);
    let ends = shown.or(loaded).ok_or_else(|| {
        Error::Other("the page neither showed anything nor finished loading".into())
    })?;

    let mut load = Load { until: ends - begins, shows_content: shown.is_some(), ..Load::default() };
    let mut arriving = Vec::new();
    files(events, begins, ends, &mut load.files, &mut arriving);
    // The page itself is asked for by the browser, before there is anything
    // to note it. Until its first byte that is what is being waited for.
    let came = named("ResourceSendRequest")
        .find(|event| event["args"]["data"]["url"] == page && time(event) >= begins)
        .map(time);
    if let Some((came, file)) = came.zip(load.files.get_mut(page)) {
        file.download += came - begins;
        arriving.insert(0, (begins, came));
    }

    let mut work: Vec<&Value> = events
        .iter()
        .filter(|event| {
            event["ph"] == "X"
                && event["pid"] == start["pid"]
                && event["tid"] == start["tid"]
                && time(event) >= begins
        })
        .collect();
    // An entry comes before what it contains.
    let length = |event: &Value| event["dur"].as_f64().unwrap_or_default() / 1e3;
    work.sort_by(|a, b| time(a).total_cmp(&time(b)).then(length(b).total_cmp(&length(a))));

    let mut open: Vec<Span> = Vec::new();
    let mut at = begins;
    let mut spend = |from: f64, to: f64, doing: Option<&Span>| {
        if let Some(Span { phase, file: Some(file), .. }) = doing
            && let Some(file) = load.files.get_mut(*file)
        {
            match phase {
                Phase::ParseScript | Phase::CompileScript => file.compile += to - from,
                Phase::RunScript => file.run += to - from,
                _ => {}
            }
        }
        let to = to.min(ends);
        if from >= to {
            return;
        }
        match doing {
            Some(doing) => *load.phases.entry(doing.phase).or_default() += to - from,
            None => {
                let downloading = overlap(&arriving, from, to);
                *load.phases.entry(Phase::Download).or_default() += downloading;
                *load.phases.entry(Phase::Waiting).or_default() += to - from - downloading;
            }
        }
    };
    for event in work {
        let from = time(event);
        while let Some(innermost) = open.pop_if(|span| span.end <= from) {
            if innermost.end > at {
                spend(at, innermost.end, Some(&innermost));
                at = innermost.end;
            }
        }
        if from > at {
            spend(at, from, open.last());
            at = from;
        }
        let around = open.last();
        let args = &event["args"];
        let file = args["data"]["url"].as_str().or_else(|| args["fileName"].as_str());
        open.push(Span {
            end: from + length(event),
            phase: phase(event["name"].as_str().unwrap_or_default())
                .or(around.map(|span| span.phase))
                .unwrap_or(Phase::Other),
            file: file.filter(|file| !file.is_empty()).or(around.and_then(|span| span.file)),
        });
    }
    while let Some(innermost) = open.pop() {
        if innermost.end > at {
            spend(at, innermost.end, Some(&innermost));
            at = innermost.end;
        }
    }
    spend(at, ends, None);
    Ok(load)
}

/// What was asked for, and when each was on its way.
fn files(
    events: &[Value],
    begins: f64,
    ends: f64,
    files: &mut BTreeMap<String, File>,
    arriving: &mut Vec<(f64, f64)>,
) {
    let mut asked: BTreeMap<&str, (&str, f64)> = BTreeMap::new();
    let mut in_order: Vec<&Value> = events.iter().filter(|event| time(event) >= begins).collect();
    in_order.sort_by(|a, b| time(a).total_cmp(&time(b)));
    for event in in_order {
        let data = &event["args"]["data"];
        let Some(request) = data["requestId"].as_str() else { continue };
        match event["name"].as_str() {
            Some("ResourceSendRequest") => {
                if let Some(url) = data["url"].as_str() {
                    asked.insert(request, (url, time(event)));
                    let file = files.entry(url.to_string()).or_default();
                    file.first |= time(event) < ends;
                }
            }
            Some("ResourceFinish") => {
                let Some((url, from)) = asked.remove(request) else { continue };
                arriving.push((from, time(event)));
                let file = files.entry(url.to_string()).or_default();
                if data["didFail"] != true {
                    file.arrived = true;
                    file.bytes += data["encodedDataLength"].as_u64().unwrap_or_default();
                    file.download += time(event) - from;
                }
            }
            _ => {}
        }
    }
    // Still on its way when the trace ends.
    arriving.extend(asked.values().map(|(_, from)| (*from, f64::INFINITY)));
    arriving.sort_by(|a, b| a.0.total_cmp(&b.0));
}

/// How much of `from..to` is inside any of `spans`, which are in order.
fn overlap(spans: &[(f64, f64)], from: f64, to: f64) -> f64 {
    let mut at = from;
    let mut covered = 0.0;
    for (start, end) in spans {
        let (start, end) = (start.max(at), end.min(to));
        if end > start {
            covered += end - start;
            at = end;
        }
    }
    covered
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PAGE: &str = "http://127.0.0.1:1/";

    fn task(name: &str, from: u64, length: u64, file: Option<&str>) -> Value {
        json!({ "ph": "X", "pid": 1, "tid": 1, "name": name, "ts": from, "dur": length,
                "args": { "data": { "url": file } } })
    }

    fn note(name: &str, at: u64, data: Value) -> Value {
        json!({ "ph": "I", "pid": 1, "tid": 1, "name": name, "ts": at,
                "args": { "frame": "F", "data": data } })
    }

    #[test]
    fn every_moment_is_spent_once_on_the_innermost_thing() {
        let script = "http://127.0.0.1:1/app.js";
        let events = [
            note("navigationStart", 0, json!({ "documentLoaderURL": PAGE })),
            note("ResourceSendRequest", 9_000, json!({ "requestId": "p", "url": PAGE })),
            note("ResourceFinish", 10_000, json!({ "requestId": "p", "encodedDataLength": 90 })),
            note("ResourceSendRequest", 10_000, json!({ "requestId": "a", "url": script })),
            note("ResourceFinish", 40_000, json!({ "requestId": "a", "encodedDataLength": 900 })),
            // 10 ms of script, of which 3 compiling and 1 of that parsing.
            task("EvaluateScript", 50_000, 10_000, Some(script)),
            task("V8.CompileCode", 52_000, 3_000, None),
            task("V8.ParseFunction", 53_000, 1_000, None),
            task("Layout", 60_000, 5_000, None),
            // After the page has shown itself.
            note("largestContentfulPaint::Candidate", 70_000, json!({})),
            task("EvaluateScript", 80_000, 10_000, Some(script)),
            // Somebody else's thread.
            json!({ "ph": "X", "pid": 1, "tid": 2, "name": "Layout", "ts": 0, "dur": 60_000 }),
        ];
        let load = read(&events, PAGE).unwrap();
        assert!(load.shows_content);
        assert_eq!(load.until, 70.0);
        let spent: Vec<_> = load.phases.iter().map(|(phase, time)| (*phase, *time)).collect();
        assert_eq!(
            spent,
            [
                (Phase::Download, 40.0),
                (Phase::ParseScript, 1.0),
                (Phase::CompileScript, 2.0),
                (Phase::RunScript, 7.0),
                (Phase::Layout, 5.0),
                (Phase::Waiting, 15.0),
            ]
        );
        let file = &load.files[script];
        assert_eq!((file.bytes, file.download, file.compile, file.run), (900, 30.0, 3.0, 17.0));
        assert_eq!(load.files[PAGE].download, 10.0, "since it was asked for, not since it came");
    }

    #[test]
    fn a_page_that_shows_nothing_is_measured_until_it_has_loaded() {
        let events = [
            note("navigationStart", 0, json!({ "documentLoaderURL": PAGE })),
            note("loadEventEnd", 9_000, Value::Null),
        ];
        let load = read(&events, PAGE).unwrap();
        assert!(!load.shows_content);
        assert_eq!(load.until, 9.0);
        assert!(read(&events, "http://127.0.0.1:1/other").is_err());
    }

    #[test]
    fn what_overlaps_is_counted_once() {
        let spans = [(0.0, 10.0), (5.0, 15.0), (30.0, f64::INFINITY)];
        assert_eq!(overlap(&spans, 2.0, 40.0), 13.0 + 10.0);
    }
}
