//! What a Vite project builds today, asked of Vite.
//!
//! Its script says `vite build` and the settings are in a file that is a
//! program. Vite answers for what they come to, plugins included, so nothing
//! here reads that file.

use crate::configuration::Target;
use binmap_core::error::{Error, Result};
use serde::Deserialize;
use std::path::Path;

/// Marks our line among whatever the project's settings print.
const MARK: &str = "binmap:";

/// The settings Vite arrived at.
#[derive(Debug, Deserialize)]
struct Resolved {
    target: serde_json::Value,
    minify: serde_json::Value,
    lib: bool,
    ssr: bool,
    folders: Vec<String>,
    #[serde(default)]
    sourcemap: serde_json::Value,
}

/// What a sweep needs of them.
#[derive(Debug, PartialEq, Eq)]
pub struct Today {
    pub target: Target,
    /// As Vite names them, for the reader.
    pub builds_for: String,
    pub minify: bool,
    pub maps_inside: bool,
}

/// What to give `node` to have it say. `flags` are the script's own, each as
/// `--name=value`.
pub fn question(root: Option<&str>, flags: &[String], folder: &Path) -> Vec<String> {
    let given = |name: &str| {
        let flag = flags.iter().find_map(|flag| flag.strip_prefix(name)?.strip_prefix('='));
        serde_json::to_string(&flag.or(root.filter(|_| name == "root"))).unwrap_or_default()
    };
    let text = |text: &str| serde_json::to_string(text).unwrap_or_default();
    let code = format!(
        r#"const {{ resolveConfig }} = await import("vite");
const said = (value) => ({{ true: true, false: false }})[value] ?? value ?? undefined;
const config = await resolveConfig({{
  root: {root} ?? undefined,
  configFile: {config} ?? undefined,
  mode: {mode} ?? undefined,
  build: {{ outDir: {out}, target: {target} ?? undefined, minify: said({minify}) }},
}}, "build", "production", "production");
const builds = [config, config.environments?.client].filter(Boolean).map((one) => one.build);
console.log({mark} + JSON.stringify({{
  target: config.build.target, minify: config.build.minify,
  sourcemap: config.build.sourcemap,
  lib: Boolean(config.build.lib), ssr: Boolean(config.build.ssr),
  folders: builds.map((build) => build.outDir),
}}));
process.exit(0);"#,
        root = given("root"),
        config = given("--config"),
        mode = given("--mode"),
        target = given("--target"),
        minify = given("--minify"),
        out = text(&folder.display().to_string()),
        mark = text(MARK),
    );
    vec!["--input-type=module".into(), "-e".into(), code]
}

/// Read the answer, or refuse a project whose build is not a page's, or is
/// not put where it is asked to be.
pub fn answer(said: &str, folder: &Path) -> Result<Today> {
    let refuse = |why: &str| Err(Error::Other(format!("Vite's settings here {why}")));
    let line = said.lines().find_map(|line| line.trim().strip_prefix(MARK));
    let Some(resolved) = line.and_then(|line| serde_json::from_str::<Resolved>(line).ok()) else {
        return Err(Error::Other("Vite did not say what its settings are".into()));
    };
    if resolved.lib {
        return refuse("build a library, so no browser downloads what they make as it is");
    }
    if resolved.ssr {
        return refuse("build for a server, so no browser downloads what they make");
    }
    if resolved.folders.iter().any(|found| Path::new(found) != folder) {
        return refuse(
            "put the build in a folder of their own whatever they are asked, usually because of \
             a framework's plugin. Trying others would write over your build",
        );
    }
    let names: Vec<&str> = match &resolved.target {
        serde_json::Value::String(one) => one.split(',').collect(),
        serde_json::Value::Array(several) => several.iter().filter_map(|n| n.as_str()).collect(),
        _ => Vec::new(),
    };
    let known = match names.as_slice() {
        [one] => Target::ALL.into_iter().find(|target| target.flag() == *one),
        _ => None,
    };
    Ok(Today {
        target: known.unwrap_or(Target::Own),
        builds_for: names.join(", "),
        minify: resolved.minify != serde_json::Value::Bool(false),
        maps_inside: resolved.sourcemap == "inline",
    })
}

/// Why a build that Vite says succeeded is not what was asked for.
///
/// It warns and goes on when the code needs something the target does not
/// have. The result is then for newer browsers than it says it is for.
pub fn broken_promise(said: &str) -> Option<String> {
    let line = said.lines().find(|line| line.contains("not available in the configured target"))?;
    let plain = without_colours(line);
    // The rule's name is in brackets before it.
    let words = plain.split_once("] ").map_or(plain.as_str(), |(_, rest)| rest);
    Some(format!("It built, and would not run on what it is for. Vite: {}", words.trim()))
}

/// What a terminal would show, without how it would colour it.
fn without_colours(line: &str) -> String {
    let mut parts = line.split('\u{1b}');
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |shown, part| shown + part.split_once('m').map_or("", |(_, rest)| rest))
}

/// The files a first visit waits for, out of a build's manifest.
pub fn first_files(manifest: &[u8]) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        file: String,
        #[serde(default)]
        is_entry: bool,
        #[serde(default)]
        imports: Vec<String>,
        #[serde(default)]
        css: Vec<String>,
    }
    let entries: std::collections::BTreeMap<String, Entry> =
        serde_json::from_slice(manifest).ok()?;
    let mut waiting: Vec<&String> =
        entries.iter().filter(|(_, entry)| entry.is_entry).map(|(name, _)| name).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut files = std::collections::BTreeSet::new();
    while let Some(name) = waiting.pop() {
        let Some(entry) = entries.get(name).filter(|_| seen.insert(name)) else { continue };
        files.insert(entry.file.clone());
        files.extend(entry.css.iter().cloned());
        // The page itself, which is built to the place it was written in.
        files.extend(name.ends_with(".html").then(|| name.clone()));
        waiting.extend(&entry.imports);
    }
    (!files.is_empty()).then(|| files.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    // What Vite 8.3.8 says, with lines of the project's own before it.
    fn said(target: &str, minify: &str, folder: &str) -> String {
        format!(
            "reading settings\nbinmap:{{\"target\":{target},\"minify\":{minify},\"lib\":false,\
             \"ssr\":false,\"folders\":[\"/ours\",\"{folder}\"]}}\n"
        )
    }

    #[test]
    fn what_vite_arrives_at_is_what_is_compared_with() {
        let folder = Path::new("/ours");
        let today = answer(&said(r#"["chrome111","safari16.4"]"#, r#""oxc""#, "/ours"), folder);
        let today = today.unwrap();
        assert_eq!((today.target, today.minify), (Target::Own, true));
        assert_eq!(today.builds_for, "chrome111, safari16.4");
        let today = answer(&said(r#""es2020""#, "false", "/ours"), folder).unwrap();
        assert_eq!((today.target, today.minify), (Target::Es2020, false));
    }

    #[test]
    fn a_build_that_goes_where_it_likes_is_refused() {
        let error = answer(&said(r#""es2020""#, "false", "/project/build"), Path::new("/ours"));
        assert!(error.unwrap_err().to_string().contains("write over your build"));
        assert!(answer("nothing of ours", Path::new("/ours")).is_err());
    }

    #[test]
    fn a_target_the_code_does_not_fit_is_not_a_success() {
        let said = "\u{1b}[33m[TOLERATED_TRANSFORM] \u{1b}[0mTop-level await is not available in \
                    the configured target environment.\n  src/main.ts:24:1";
        let why = broken_promise(said).unwrap();
        assert!(
            why.ends_with(
                "Vite: Top-level await is not available in the configured target environment."
            ),
            "{why}"
        );
        assert_eq!(broken_promise("(!) Some chunks are larger than 500 kB"), None);
    }

    #[test]
    fn a_first_visit_waits_for_what_is_imported_and_not_for_the_rest() {
        let manifest = br#"{
            "_shared.js": { "file": "assets/shared.js", "css": ["assets/shared.css"] },
            "index.html": { "file": "assets/index.js", "isEntry": true,
              "imports": ["_shared.js"], "dynamicImports": ["src/late.ts"] },
            "src/late.ts": { "file": "assets/late.js", "isDynamicEntry": true,
              "imports": ["_shared.js"] }
        }"#;
        let files = first_files(manifest).unwrap();
        assert_eq!(
            files,
            ["assets/index.js", "assets/shared.css", "assets/shared.js", "index.html"]
        );
        assert_eq!(first_files(b"{}"), None);
    }
}
