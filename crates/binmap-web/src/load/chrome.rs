//! Driving Chrome over a pipe, with the protocol its own developer tools use.

use binmap_core::error::{Error, Result};
use binmap_core::event::Cancellation;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Chrome answers at once, or has gone.
const ANSWER: Duration = Duration::from_secs(30);

const NAMES: [&str; 4] = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"];

/// The first Chrome on this machine, and what it calls itself.
pub fn installed() -> Option<(&'static str, String)> {
    NAMES.into_iter().find_map(|name| {
        let output = Command::new(name).arg("--version").stderr(Stdio::null()).output().ok()?;
        let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && !version.is_empty()).then_some((name, version))
    })
}

pub struct Chrome {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    /// What it said while something else was waited for.
    unread: VecDeque<Value>,
    next: u64,
    cancellation: Cancellation,
}

impl Chrome {
    /// Start one with an empty profile in `profile`: not the user's, with
    /// their extensions, sign-ins and cache.
    pub fn start(program: &str, profile: &Path, cancellation: Cancellation) -> Result<Self> {
        let gone = |error: std::io::Error| Error::ToolUnavailable {
            tool: program.into(),
            reason: format!("it would not start ({error})"),
        };
        // It reads commands from file 3 and answers on file 4, which the
        // shell makes out of the two ends this has.
        let mut child = Command::new("sh")
            .args(["-c", "exec \"$0\" \"$@\" 3<&0 4>&1 </dev/null >/dev/null 2>&1", program])
            .args([
                "--headless=new",
                "--remote-debugging-pipe",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-default-apps",
                "--disable-extensions",
                "--disable-sync",
                "--mute-audio",
                // One would look the names up itself, past the rule below.
                "--no-proxy-server",
                "--window-size=1280,800",
                // Only what is served from here. Somebody else's server is
                // not being measured, and is not told that anyone is.
                "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1",
            ])
            .arg(format!("--user-data-dir={}", profile.display()))
            // Its own new-tab page would be working beside the measurement.
            .arg("about:blank")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(gone)?;
        let stdin = child.stdin.take().expect("it was started with a pipe to it");
        let stdout = child.stdout.take().expect("it was started with a pipe from it");
        let (sender, messages) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut message = Vec::new();
            while reader.read_until(0, &mut message).is_ok_and(|read| read > 0) {
                let parsed = serde_json::from_slice(message.strip_suffix(&[0]).unwrap_or(&message));
                if parsed.is_ok_and(|message| sender.send(message).is_err()) {
                    break;
                }
                message.clear();
            }
        });
        Ok(Self { child, stdin, messages, unread: VecDeque::new(), next: 0, cancellation })
    }

    /// The next message, or `None` at `until`.
    fn next(&mut self, until: Instant) -> Result<Option<Value>> {
        loop {
            self.cancellation.check()?;
            if Instant::now() >= until {
                return Ok(None);
            }
            match self.messages.recv_timeout(Duration::from_millis(50)) {
                Ok(message) => return Ok(Some(message)),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::Other("Chrome ended before the page was measured".into()));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Ask for something and wait for the answer. `page` is whom to ask, or
    /// the browser itself.
    pub fn ask(&mut self, page: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.next += 1;
        let id = self.next;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(page) = page {
            message["sessionId"] = json!(page);
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        self.stdin
            .write_all(&bytes)
            .and_then(|()| self.stdin.flush())
            .map_err(|error| Error::Other(format!("Chrome stopped listening: {error}")))?;
        let until = Instant::now() + ANSWER;
        while let Some(mut message) = self.next(until)? {
            if message["id"] != json!(id) {
                self.unread.push_back(message);
                continue;
            }
            if let Some(refused) = message["error"]["message"].as_str() {
                return Err(Error::Other(format!("Chrome refused {method}: {refused}")));
            }
            return Ok(message["result"].take());
        }
        Err(Error::Other(format!("Chrome did not answer {method}")))
    }

    /// Forget what was said about the last page.
    pub fn forget(&mut self) {
        self.unread.clear();
    }

    /// The next thing it reports unasked, or `None` at `until`.
    pub fn event(&mut self, until: Instant) -> Result<Option<Value>> {
        match self.unread.pop_front() {
            Some(event) => Ok(Some(event)),
            None => self.next(until),
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // Asked to close it takes its helper processes with it; only then is
        // it made to.
        let _ = self.stdin.write_all(b"{\"id\":0,\"method\":\"Browser.close\"}\0");
        let _ = self.stdin.flush();
        for _ in 0..40 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
