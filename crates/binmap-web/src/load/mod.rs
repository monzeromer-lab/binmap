//! How long a page takes to show itself, and what on (`POLYGLOT §7.3`).

pub mod chrome;
pub mod serve;
pub(crate) use serve::decoded;
pub mod trace;

use binmap_core::error::{Error, Result};
use binmap_core::event::Cancellation;
use binmap_core::load::{FileLoad, LoadReport, Network, Phase, PhaseTime, Spread};
use chrome::Chrome;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long one load may take.
const LOAD: Duration = Duration::from_secs(90);
/// Nothing asked for in this long, after the page says it is loaded, is the
/// end of it.
const QUIET: Duration = Duration::from_millis(700);
/// A page that keeps asking, for news or for its own server, never goes quiet.
/// This long after it says it is loaded is the end all the same.
const SETTLE: Duration = Duration::from_secs(8);

/// What to load, and as if on what.
pub struct Run {
    /// The built site.
    pub folder: PathBuf,
    /// From its root, starting with `/`.
    pub page: String,
    pub network: Network,
    pub cpu: f64,
    pub loads: usize,
    pub limit_ms: Option<f64>,
}

/// Load the page again and again, and say how long it took and on what.
pub fn measure(
    run: &Run,
    cancellation: Cancellation,
    say: &mut dyn FnMut(usize, &str),
) -> Result<LoadReport> {
    let (program, browser) = chrome::installed().ok_or_else(|| Error::ToolUnavailable {
        tool: "google-chrome".into(),
        reason: "load time is measured in it, and neither it nor Chromium is here".into(),
    })?;
    let entry = entry(&run.folder, &run.page)?;
    let stand_in = entry.as_ref().map(|script| {
        format!("<!doctype html><script type=\"module\" src=\"/{script}\"></script>")
    });
    let server = serve::Server::start(&run.folder, stand_in)?;
    let origin = server.origin();
    let url = format!("{origin}{}", run.page);

    let profile = tempfile::Builder::new()
        .prefix("binmap-chrome-")
        .tempdir()
        .map_err(|source| Error::io(std::env::temp_dir(), source))?;
    let mut chrome = Chrome::start(program, profile.path(), cancellation)?;
    // The first has the browser's own start in it.
    say(0, "Loading it once to warm the browser up");
    once(&mut chrome, &url, run)?;
    let mut loads = Vec::with_capacity(run.loads);
    for index in 0..run.loads {
        say(index, &format!("Load {} of {}", index + 1, run.loads));
        loads.push(trace::read(&once(&mut chrome, &url, run)?, &url)?);
    }
    Ok(summarise(run, &loads, &origin, entry, browser))
}

/// The script to load where the folder has no page, or `None` where it has.
fn entry(folder: &Path, page: &str) -> Result<Option<String>> {
    if page != "/" || folder.join("index.html").is_file() {
        return Ok(None);
    }
    ["index.js", "main.js", "index.mjs", "bundle.js"]
        .into_iter()
        .find(|name| folder.join(name).is_file())
        .map(|name| Some(name.to_string()))
        .ok_or_else(|| {
            Error::Other(format!(
                "{} has no index.html and no index.js, so there is no page to load",
                folder.display()
            ))
        })
}

fn summarise(
    run: &Run,
    loads: &[trace::Load],
    origin: &str,
    stand_in: Option<String>,
    browser: String,
) -> LoadReport {
    let spread =
        |value: &dyn Fn(&trace::Load) -> f64| Spread::of(loads.iter().map(value).collect());
    let phases = Phase::ALL
        .into_iter()
        .map(|phase| PhaseTime {
            phase,
            time: spread(&|load| load.phases.get(&phase).copied().unwrap_or_default()),
        })
        // Less than it is ever shown to.
        .filter(|phase| phase.time.high >= 0.05)
        .collect();

    let mut seen: BTreeMap<&str, Vec<&trace::File>> = BTreeMap::new();
    for (url, file) in loads.iter().flat_map(|load| &load.files) {
        seen.entry(url).or_default().push(file);
    }
    let mut files = Vec::new();
    let mut elsewhere = Vec::new();
    for (url, times) in seen {
        let Some(path) = url.strip_prefix(origin) else {
            // `data:` and `blob:` are the page's own.
            if url.starts_with("http") {
                elsewhere.push(url.to_string());
            }
            continue;
        };
        let arrived: Vec<_> = times.iter().filter(|file| file.arrived).collect();
        let over = |value: fn(&trace::File) -> f64| {
            Spread::of(arrived.iter().map(|file| value(file)).collect())
        };
        if !arrived.is_empty() {
            files.push(FileLoad {
                path: path.to_string(),
                // In most of them: which side of the line it falls on can be
                // a matter of milliseconds.
                first: times.iter().filter(|file| file.first).count() * 2 > times.len(),
                bytes: over(|file| file.bytes as f64).median as u64,
                download: over(|file| file.download),
                parse_and_compile: over(|file| file.compile),
                run: over(|file| file.run),
            });
        }
    }
    files.sort_by_key(|file: &FileLoad| std::cmp::Reverse(file.bytes));

    LoadReport {
        page: run.page.clone(),
        stand_in,
        browser,
        network: run.network,
        cpu: run.cpu,
        loads: loads.len(),
        until: spread(&|load| load.until),
        shows_content: loads.iter().all(|load| load.shows_content),
        phases,
        files,
        elsewhere,
        limit_ms: run.limit_ms,
    }
}

/// Level 6 is what servers compress at when they do it as they answer.
fn gzip(body: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    encoder.write_all(body).ok()?;
    encoder.finish().ok().filter(|squeezed| squeezed.len() < body.len())
}

/// Load `url` once, as somebody who has never been there, and return
/// everything Chrome noted about it.
fn once(chrome: &mut Chrome, url: &str, run: &Run) -> Result<Vec<Value>> {
    let text = |value: &Value, key: &str| {
        value[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Error::Other(format!("Chrome gave no {key}")))
    };
    chrome.forget();
    let context =
        text(&chrome.ask(None, "Target.createBrowserContext", json!({}))?, "browserContextId")?;
    let target = json!({ "url": "about:blank", "browserContextId": context });
    let target = text(&chrome.ask(None, "Target.createTarget", target)?, "targetId")?;
    let attach = json!({ "targetId": target, "flatten": true });
    let page = text(&chrome.ask(None, "Target.attachToTarget", attach)?, "sessionId")?;
    let on = Some(page.as_str());
    chrome.ask(on, "Page.enable", json!({}))?;
    chrome.ask(on, "Network.enable", json!({}))?;
    if let Some((latency, throughput)) = run.network.limits() {
        let conditions = json!({
            "offline": false, "latency": latency,
            "downloadThroughput": throughput, "uploadThroughput": throughput,
        });
        chrome.ask(on, "Network.emulateNetworkConditions", conditions)?;
    }
    chrome.ask(on, "Emulation.setCPUThrottlingRate", json!({ "rate": run.cpu }))?;
    let categories = json!({
        "transferMode": "ReportEvents",
        "categories": "-*,devtools.timeline,blink.user_timing,loading,v8,v8.execute,toplevel,disabled-by-default-v8.compile",
    });
    chrome.ask(None, "Tracing.start", categories)?;
    chrome.ask(on, "Page.navigate", json!({ "url": url }))?;

    let give_up = Instant::now() + LOAD;
    let (mut loaded, mut open, mut last) = (None, 0i32, Instant::now());
    loop {
        let end = loaded.map_or(give_up, |loaded: Instant| give_up.min(loaded + SETTLE));
        let wait = if loaded.is_some() && open <= 0 { end.min(last + QUIET) } else { end };
        if Instant::now() >= end {
            break;
        }
        let Some(event) = chrome.event(wait)? else { break };
        if event["sessionId"].as_str() != on {
            continue;
        }
        match event["method"].as_str() {
            Some("Page.loadEventFired") => loaded = Some(Instant::now()),
            Some("Network.requestWillBeSent") => open += 1,
            Some("Network.loadingFinished" | "Network.loadingFailed") => open -= 1,
            _ => continue,
        }
        last = Instant::now();
    }
    if loaded.is_none() {
        return Err(Error::Other(format!(
            "the page had not loaded after {} seconds",
            LOAD.as_secs()
        )));
    }
    chrome.ask(None, "Tracing.end", json!({}))?;
    let mut events = Vec::new();
    let until = Instant::now() + LOAD;
    while let Some(mut event) = chrome.event(until)? {
        match event["method"].as_str() {
            Some("Tracing.dataCollected") => {
                if let Value::Array(part) = event["params"]["value"].take() {
                    events.extend(part);
                }
            }
            Some("Tracing.tracingComplete") => break,
            _ => {}
        }
    }
    chrome.ask(None, "Target.disposeBrowserContext", json!({ "browserContextId": context }))?;
    Ok(events)
}
