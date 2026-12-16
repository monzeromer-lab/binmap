//! The redaction pass that runs on export (`U13`).
//!
//! A session artifact is something a user attaches to a bug report. It is full
//! of absolute paths from their home directory, the environment their build
//! ran under, and whatever their compiler happened to print. The pass is
//! deliberately conservative in one direction and loud in the other: it would
//! rather redact a harmless path than leak a token, and it reports every
//! substitution it made so nothing is quietly different from what the tool saw.
//!
//! It is not a security boundary. It is a courtesy that catches the obvious
//! cases, and the report exists so the user can check the rest themselves.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One kind of thing the pass removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Redaction {
    /// The user's home directory, replaced with `~`.
    HomeDirectory,
    /// A value that looks like a credential.
    Secret,
    /// The machine's hostname.
    Hostname,
    /// The user's account name where it appears outside a path.
    Username,
    /// What a variable held. It is a piece of the program's memory, and no rule
    /// can tell a password in it from anything else, so none of it leaves.
    Memory,
}

impl Redaction {
    pub fn label(self) -> &'static str {
        match self {
            Redaction::HomeDirectory => "home directory paths",
            Redaction::Secret => "values that look like credentials",
            Redaction::Hostname => "the machine's hostname",
            Redaction::Username => "the account name",
            Redaction::Memory => "values of variables",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Redaction::HomeDirectory => "~",
            Redaction::Secret => "[redacted]",
            Redaction::Hostname => "[host]",
            Redaction::Username => "[user]",
            Redaction::Memory => "",
        }
    }
}

/// What the pass changed, counted by kind.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionReport {
    pub counts: BTreeMap<String, usize>,
}

impl RedactionReport {
    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    fn record(&mut self, redaction: Redaction, occurrences: usize) {
        if occurrences > 0 {
            *self.counts.entry(redaction.label().to_string()).or_insert(0) += occurrences;
        }
    }

    /// The sentence the export dialog shows.
    pub fn describe(&self) -> String {
        if self.counts.is_empty() {
            return "Nothing needed redacting.".to_string();
        }
        let parts: Vec<String> =
            self.counts.iter().map(|(what, count)| format!("{count} × {what}")).collect();
        format!("Redacted: {}.", parts.join(", "))
    }
}

/// The pass, configured with what to look for on this machine.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    home: Option<String>,
    username: Option<String>,
    hostname: Option<String>,
}

impl Redactor {
    /// Build a redactor from this machine's environment.
    pub fn from_environment() -> Self {
        Self {
            home: std::env::var("HOME").ok().filter(|home| home.len() > 1),
            username: std::env::var("USER").ok().filter(|user| user.len() > 2),
            hostname: std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|name| name.trim().to_string())
                .filter(|name| name.len() > 2),
        }
    }

    pub fn with_home(mut self, home: impl Into<String>) -> Self {
        self.home = Some(home.into());
        self
    }

    pub fn with_username(mut self, username: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self
    }

    pub fn with_hostname(mut self, hostname: impl Into<String>) -> Self {
        self.hostname = Some(hostname.into());
        self
    }

    /// Redact structured data: findings, gate reports, run state.
    ///
    /// Two rules, because it holds two kinds of string. Text a tool printed
    /// gets the whole pass. So does what a program was started with, where a
    /// password is as likely as anywhere. Everything else is a name or a path,
    /// and gets only
    /// the home directory taken out: the credential rule works on
    /// `key: value` lines, and it would read `auth::verify` as a secret called
    /// `auth` and cross out the function's name.
    pub fn redact_value(&self, value: &mut serde_json::Value, report: &mut RedactionReport) {
        self.walk(value, Text::Name, report);
    }

    fn walk(&self, value: &mut serde_json::Value, kind: Text, report: &mut RedactionReport) {
        match value {
            serde_json::Value::String(text) => {
                *text = match kind {
                    Text::Printed => self.redact(text, report),
                    Text::Started => self.redact_started(text, report),
                    Text::Name => self.home(text, report),
                };
            }
            // Together, for `--password` and what follows it are two of them.
            serde_json::Value::Array(items)
                if kind == Text::Started && items.iter().all(serde_json::Value::is_string) =>
            {
                let words: Vec<String> =
                    items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect();
                *items =
                    self.redact_arguments(&words, report).into_iter().map(Into::into).collect();
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    self.walk(item, kind, report);
                }
            }
            serde_json::Value::Object(fields) => {
                // A title that quotes the program is text the program wrote.
                let quotes = fields.get("said").is_some_and(|said| !said.is_null());
                for (key, field) in fields {
                    if (key == "variables" || key == "registers")
                        && let serde_json::Value::Array(held) = field
                    {
                        report.record(Redaction::Memory, held.len());
                        held.clear();
                        continue;
                    }
                    let kind = match key.as_str() {
                        "title" if quotes => Text::Printed,
                        "detail" | "output" | "message" => Text::Printed,
                        "ran" | "command" | "arguments" | "elsewhere" => Text::Started,
                        _ => Text::Name,
                    };
                    self.walk(field, kind, report);
                }
            }
            _ => {}
        }
    }

    /// Redact a command line, or an address, kept as one string.
    fn redact_started(&self, text: &str, report: &mut RedactionReport) -> String {
        let (out, count) = redact_words(&self.home(text, report));
        report.record(Redaction::Secret, count);
        out
    }

    /// Redact what a program was started with, one string to an argument.
    pub fn redact_arguments(
        &self,
        arguments: &[String],
        report: &mut RedactionReport,
    ) -> Vec<String> {
        let mut follows = false;
        arguments
            .iter()
            .map(|argument| {
                if std::mem::take(&mut follows) && !argument.starts_with("--") {
                    report.record(Redaction::Secret, 1);
                    return Redaction::Secret.placeholder().to_string();
                }
                follows = is_secret_flag(argument);
                // One argument can be a whole command line: `sh -c` takes one.
                let (out, count) = redact_words(&self.redact(argument, report));
                report.record(Redaction::Secret, count);
                out
            })
            .collect()
    }

    /// Take the home directory out.
    fn home(&self, text: &str, report: &mut RedactionReport) -> String {
        let Some(home) = &self.home else { return text.to_string() };
        let occurrences = text.matches(home.as_str()).count();
        report.record(Redaction::HomeDirectory, occurrences);
        text.replace(home.as_str(), Redaction::HomeDirectory.placeholder())
    }

    /// Redact one string, counting what was changed.
    pub fn redact(&self, text: &str, report: &mut RedactionReport) -> String {
        // Home first: a path under the home directory should come out as `~/…`
        // rather than have its username replaced mid-path.
        let mut out = self.home(text, report);

        let secrets = redact_secrets(&out);
        let words = redact_words(&secrets.0);
        out = words.0;
        report.record(Redaction::Secret, secrets.1 + words.1);

        for (value, kind) in
            [(&self.hostname, Redaction::Hostname), (&self.username, Redaction::Username)]
        {
            if let Some(value) = value {
                let occurrences = out.matches(value.as_str()).count();
                if occurrences > 0 {
                    out = out.replace(value.as_str(), kind.placeholder());
                    report.record(kind, occurrences);
                }
            }
        }

        out
    }
}

/// Words that mark the value after them as one nobody should read.
const SECRET_KEYS: [&str; 8] =
    ["token", "secret", "password", "passwd", "api_key", "apikey", "auth", "credential"];

/// Replace the value in any `KEY=value` or `"key": "value"` pair whose key
/// looks like a credential.
///
/// Line-oriented and case-insensitive on the key. It will not catch a secret
/// printed without a label, which is why the report exists.
fn redact_secrets(text: &str) -> (String, usize) {
    let mut count = 0;
    let mut lines = Vec::new();

    for line in text.lines() {
        let Some(separator) = line.find(['=', ':']) else {
            lines.push(line.to_string());
            continue;
        };
        if !names_a_secret(&line[..separator]) || line[separator + 1..].trim().is_empty() {
            lines.push(line.to_string());
            continue;
        }

        // Keep the key and the shape of the line; replace only the value.
        let value = &line[separator + 1..];
        let trailing = value.len() - value.trim_end().len();
        let mut redacted = String::with_capacity(line.len());
        redacted.push_str(&line[..=separator]);
        let leading: String =
            value.chars().take_while(|c| c.is_whitespace() || *c == '"').collect();
        redacted.push_str(&leading);
        redacted.push_str(Redaction::Secret.placeholder());
        if value.trim_end().ends_with('"') {
            redacted.push('"');
        }
        redacted.push_str(&value[value.len() - trailing..]);
        lines.push(redacted);
        count += 1;
    }

    let mut joined = lines.join("\n");
    if text.ends_with('\n') && !joined.ends_with('\n') {
        joined.push('\n');
    }
    (joined, count)
}

/// How much of the pass a string gets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Text {
    /// A tool said it.
    Printed,
    /// A program was started with it.
    Started,
    Name,
}

/// How the keys that services give out begin. These need no label.
const SECRET_PREFIXES: [&str; 9] =
    ["ghp_", "gho_", "ghs_", "github_pat_", "glpat-", "xoxb-", "xoxp-", "sk-", "AKIA"];

fn names_a_secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace('-', "_");
    SECRET_KEYS.iter().any(|marker| key.contains(marker))
}

/// `--password`, whose value is the argument after it.
fn is_secret_flag(word: &str) -> bool {
    let Some(name) = word.strip_prefix("--").filter(|name| !name.contains('=')) else {
        return false;
    };
    names_a_secret(name) || ["key", "pass", "pwd"].iter().any(|end| name.ends_with(end))
}

/// Redact the words of a line that are secrets by themselves: `--token=x`,
/// what follows `--token`, an address with a password or a query in it, and
/// keys that say what they are.
fn redact_words(text: &str) -> (String, usize) {
    let hidden = Redaction::Secret.placeholder();
    let (mut out, mut count, mut follows) = (String::with_capacity(text.len()), 0, false);
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let space = &piece[word.len()..];
        if word.is_empty() {
            out.push_str(piece);
            continue;
        }
        let replaced = if word.contains(hidden) {
            None
        } else if std::mem::take(&mut follows) && !word.starts_with("--") {
            Some(hidden.to_string())
        } else {
            follows = is_secret_flag(word);
            redact_word(word)
        };
        count += usize::from(replaced.is_some());
        out.push_str(replaced.as_deref().unwrap_or(word));
        out.push_str(space);
    }
    (out, count)
}

fn redact_word(word: &str) -> Option<String> {
    let hidden = Redaction::Secret.placeholder();
    if let Some((scheme, rest)) = word.split_once("://") {
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (open, query) = path.split_once('?').map_or((path, None), |(p, q)| (p, Some(q)));
        let named = host.rsplit_once('@');
        if named.is_none() && query.is_none_or(str::is_empty) {
            return None;
        }
        let host = named.map_or(host.to_string(), |(_, host)| format!("{hidden}@{host}"));
        // All of it: what a service calls the part that lets you in is its own.
        let query = query.map_or(String::new(), |_| format!("?{hidden}"));
        return Some(format!("{scheme}://{host}{open}{query}"));
    }
    if let Some((key, value)) = word.split_once('=')
        && !value.is_empty()
        && (names_a_secret(key) || is_secret_flag(key))
    {
        return Some(format!("{key}={hidden}"));
    }
    let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let given = SECRET_PREFIXES
        .iter()
        .any(|prefix| bare.len() >= prefix.len() + 16 && bare.starts_with(prefix));
    given.then(|| word.replace(bare, hidden))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor() -> Redactor {
        Redactor::default()
            .with_home("/home/ada")
            .with_username("ada")
            .with_hostname("difference-engine")
    }

    #[test]
    fn home_paths_become_tilde_rather_than_losing_their_username_mid_path() {
        let mut report = RedactionReport::default();
        let out = redactor().redact("built /home/ada/projects/app/target/release/app", &mut report);
        assert_eq!(out, "built ~/projects/app/target/release/app");
        assert_eq!(report.counts.get("home directory paths"), Some(&1));
    }

    #[test]
    fn a_labelled_secret_loses_its_value_and_keeps_its_shape() {
        let mut report = RedactionReport::default();
        let out = redactor().redact(
            "CARGO_REGISTRY_TOKEN=cio1234567890abcdef\nRUSTFLAGS=-Copt-level=3",
            &mut report,
        );
        assert_eq!(out, "CARGO_REGISTRY_TOKEN=[redacted]\nRUSTFLAGS=-Copt-level=3");
        assert_eq!(report.counts.get("values that look like credentials"), Some(&1));
    }

    #[test]
    fn a_json_style_secret_is_caught_too() {
        let mut report = RedactionReport::default();
        let out = redactor().redact(r#"  "api_key": "sk-live-abcdef""#, &mut report);
        assert_eq!(out, r#"  "api_key": "[redacted]""#);
    }

    #[test]
    fn the_hostname_and_account_name_go_even_outside_a_path() {
        let mut report = RedactionReport::default();
        let out = redactor().redact("running as ada on difference-engine", &mut report);
        assert_eq!(out, "running as [user] on [host]");
    }

    #[test]
    fn an_ordinary_build_log_is_left_alone_and_says_so() {
        let mut report = RedactionReport::default();
        let text = "   Compiling serde v1.0.229\n    Finished `release` profile in 12.4s";
        assert_eq!(redactor().redact(text, &mut report), text);
        assert!(report.is_empty());
        assert_eq!(report.describe(), "Nothing needed redacting.");
    }

    #[test]
    fn run_state_loses_its_paths_and_keeps_its_function_names() {
        let mut state = serde_json::json!({
            "file": "/home/ada/app/src/auth.rs",
            "function": "auth::verify",
            "outcomes": [{ "detail": "API_TOKEN=abc123" }],
        });
        let mut report = RedactionReport::default();
        redactor().redact_value(&mut state, &mut report);
        assert_eq!(state["file"], "~/app/src/auth.rs");
        assert_eq!(state["function"], "auth::verify", "a path is not a credential");
        assert_eq!(state["outcomes"][0]["detail"], "API_TOKEN=[redacted]");
    }

    #[test]
    fn what_a_program_was_started_with_is_searched_for_secrets() {
        let mut kept = serde_json::json!({
            "ran": ["--user", "ada", "--password", "hunter2", "--token=abc", "in.txt"],
            "command": "app --api-key=abc --size 5",
            "elsewhere": ["https://a.test/t.js?sig=abc", "https://a.test/plain.js"],
            "url": "https://me:hunter2@a.test/x",
            "function": "auth::token::verify",
        });
        let mut report = RedactionReport::default();
        redactor().redact_value(&mut kept, &mut report);
        let hidden = "[redacted]";
        assert_eq!(kept["ran"][3], hidden);
        assert_eq!(kept["ran"][4], "--token=[redacted]");
        assert_eq!(kept["ran"][5], "in.txt");
        assert_eq!(kept["command"], "app --api-key=[redacted] --size 5");
        assert_eq!(kept["elsewhere"][0], "https://a.test/t.js?[redacted]");
        assert_eq!(kept["elsewhere"][1], "https://a.test/plain.js");
        assert_eq!(kept["function"], "auth::token::verify");
        assert_eq!(report.counts.get("values that look like credentials"), Some(&4));
    }

    #[test]
    fn what_the_program_had_in_memory_is_not_sent() {
        let mut kept = serde_json::json!({
            "title": "panicked: could not log in with token=hunter2",
            "said": "the payload",
            "entries": [{ "function": "app::login", "variables": [
                { "name": "pin", "held": { "Value": "4711" } },
                { "name": "flag", "held": "OptimisedAway" },
            ] }],
            "code": [{ "frame": 0, "lines": [], "registers": [["rax", 4711]] }],
        });
        let mut report = RedactionReport::default();
        redactor().redact_value(&mut kept, &mut report);
        assert_eq!(kept["entries"][0]["variables"], serde_json::json!([]));
        assert_eq!(kept["code"][0]["registers"], serde_json::json!([]));
        assert_eq!(report.counts.get("values of variables"), Some(&3));
        assert!(!kept.to_string().contains("hunter2"), "{kept}");
        assert!(kept["title"].as_str().unwrap().starts_with("panicked: could not log in"));
    }

    #[test]
    fn a_key_that_says_what_it_is_needs_no_label() {
        let mut report = RedactionReport::default();
        let key = format!("ghp_{}", "a1".repeat(18));
        let out = redactor().redact(&format!("fetching with {key}, done"), &mut report);
        assert_eq!(out, "fetching with [redacted], done");
        let out = redactor().redact("cloning https://me:pw@git.test/r.git now", &mut report);
        assert_eq!(out, "cloning https://[redacted]@git.test/r.git now");
    }

    #[test]
    fn the_report_counts_every_kind_it_changed() {
        let mut report = RedactionReport::default();
        redactor().redact("/home/ada/a\n/home/ada/b\nTOKEN=xyz", &mut report);
        assert_eq!(report.counts.get("home directory paths"), Some(&2));
        assert!(report.describe().starts_with("Redacted: "));
    }
}
