//! What a webpack project builds today, asked of webpack, and what it made.
//!
//! webpack does not rewrite code for older browsers. Babel and the like do it
//! for it, and all of them read a browserslist, so that is what is varied. It
//! can be given in the environment, which wins over the project's own.

use crate::configuration::Target;
use binmap_core::error::{Error, Result};
use serde::Deserialize;
use std::path::Path;

/// Marks our line among whatever the project's settings print.
const MARK: &str = "binmap:";

/// The settings webpack arrived at.
#[derive(Debug, Deserialize)]
struct Resolved {
    version: String,
    #[serde(default)]
    several: bool,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    devtool: serde_json::Value,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    minimize: bool,
    #[serde(default)]
    node: bool,
    #[serde(default)]
    library: bool,
    #[serde(default)]
    browsers: Vec<String>,
    /// Where it keeps what it made, if it does.
    #[serde(default)]
    cache: Option<String>,
    /// Whether what it builds can be read back.
    #[serde(default)]
    parser: bool,
}

/// What a sweep needs of them.
#[derive(Debug, PartialEq, Eq)]
pub struct Today {
    pub builds_for: String,
    pub production: bool,
    pub minify: bool,
    pub maps_inside: bool,
    /// The folder of a cache that does not notice other browsers.
    pub cache: Option<String>,
    /// Whether a build for older browsers can be checked to be one.
    pub can_check: bool,
}

/// The browsers a target stands for, as a browserslist names them.
pub fn browsers(target: Target) -> Option<&'static str> {
    Some(match target {
        Target::Own => return None,
        Target::Es2015 => "chrome >= 51, edge >= 15, firefox >= 54, safari >= 10, ios_saf >= 10",
        Target::Es2017 => "chrome >= 58, edge >= 16, firefox >= 53, safari >= 11, ios_saf >= 11",
        Target::Es2020 => "chrome >= 80, edge >= 80, firefox >= 80, safari >= 14, ios_saf >= 14",
        Target::Es2022 => {
            "chrome >= 94, edge >= 94, firefox >= 93, safari >= 16.4, ios_saf >= 16.4"
        }
        Target::EsNext => {
            "last 1 chrome version, last 1 edge version, last 1 firefox version, \
             last 1 safari version, last 1 ios_saf version"
        }
    })
}

/// What to give `node` to have webpack say, for the command line `words`.
///
/// webpack's own program reads them and the settings file, plugins and all,
/// and is stopped at the moment it would have started to build.
pub fn question(words: &[String]) -> Vec<String> {
    let code = format!(
        r#"const from = require("module").createRequire(process.cwd() + "/package.json");
const webpack = from("webpack");
const within = require("module").createRequire(from.resolve("webpack"));
const has = (name) => {{ try {{ within.resolve(name); return true }} catch {{ return false }} }};
const said = (compiler) => {{
  const options = compiler.options ?? {{}};
  const kept = options.cache?.type === "filesystem" ? options.cache.cacheDirectory : undefined;
  const browsers = has("browserslist")
    ? within("browserslist").loadConfig({{ path: process.cwd() }}) : undefined;
  console.log("\n" + {mark} + JSON.stringify({{
    version: webpack.version, several: Array.isArray(compiler.compilers), mode: options.mode,
    cache: kept && require("path").relative(process.cwd(), kept),
    devtool: options.devtool, path: options.output?.path,
    minimize: Boolean(options.optimization?.minimize),
    node: Boolean(options.externalsPresets?.node), library: Boolean(options.output?.library),
    browsers: [browsers ?? []].flat(), parser: has("acorn"),
  }}));
  process.exit(0);
}};
for (const kind of [webpack.Compiler, webpack.MultiCompiler])
  for (const start of ["run", "watch"]) kind.prototype[start] = function () {{ said(this) }};
const program = from.resolve("webpack/bin/webpack.js");
process.argv = [process.argv[0], program, ...{words}];
require(program);"#,
        mark = text(MARK),
        words = serde_json::to_string(words).unwrap_or_default(),
    );
    vec!["-e".into(), code]
}

fn text(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

/// Read the answer, or refuse a project whose build is not a page's, or is
/// not put where it is asked to be.
pub fn answer(said: &str, folder: &Path) -> Result<Today> {
    let refuse = |why: &str| Err(Error::Other(format!("webpack's settings here {why}")));
    let line = said.lines().find_map(|line| line.trim().strip_prefix(MARK));
    let Some(resolved) = line.and_then(|line| serde_json::from_str::<Resolved>(line).ok()) else {
        return Err(Error::Other("webpack did not say what its settings are".into()));
    };
    let major = resolved.version.split('.').next().and_then(|major| major.parse::<u32>().ok());
    if major.is_none_or(|major| major < 5) {
        return Err(Error::Other(format!(
            "this project has webpack {}, and Binmap varies the settings of 5 and later",
            resolved.version
        )));
    }
    if resolved.several {
        return refuse("make several builds at once, and it is not clear which one is the page");
    }
    if resolved.library {
        return refuse("build a library, so no browser downloads what they make as it is");
    }
    if resolved.node {
        return refuse("build for a server, so no browser downloads what they make");
    }
    if resolved.path.as_deref().map(Path::new) != Some(folder) {
        return refuse(
            "put the build in a folder of their own whatever they are asked. Trying others would \
             write over your build",
        );
    }
    // A list of them since 5.106, one for each kind of file.
    let maps = resolved.devtool.to_string();
    Ok(Today {
        builds_for: match resolved.browsers.as_slice() {
            [] => "the browsers your tools assume".into(),
            named => named.join(", "),
        },
        // Left out, it is production, and webpack warns about it.
        production: !matches!(resolved.mode.as_deref(), Some("development" | "none")),
        minify: resolved.minimize,
        maps_inside: maps.contains("inline") || maps.contains("eval"),
        cache: resolved.cache,
        can_check: resolved.parser,
    })
}

/// What to give `node` to have it read every script in `folder` as a browser
/// of `target` would.
///
/// Nothing warns where a project has no tool that rewrites its code, or has
/// told it about browsers of its own. The build then says it is for browsers
/// that cannot read it.
pub fn check(target: Target, folder: &Path) -> Option<Vec<String>> {
    let year = match target {
        Target::Own | Target::EsNext => return None,
        known => known.flag().strip_prefix("es")?,
    };
    let code = format!(
        r#"const {{ createRequire }} = require("module");
const from = createRequire(process.cwd() + "/package.json");
const acorn = createRequire(from.resolve("webpack"))("acorn");
const fs = require("fs"), path = require("path");
const read = (folder) => fs.readdirSync(folder, {{ withFileTypes: true }}).flatMap((entry) => {{
  const file = path.join(folder, entry.name);
  return entry.isDirectory() ? read(file) : /\.[cm]?js$/.test(entry.name) ? [file] : [];
}});
for (const file of read({folder})) {{
  const code = fs.readFileSync(file, "utf8");
  const as = (sourceType) => {{
    try {{ acorn.parse(code, {{ ecmaVersion: {year}, sourceType }}) }} catch (error) {{ return error }}
  }};
  const wrong = as("script") && as("module");
  if (wrong) {{ console.log(path.basename(file)); process.exit(1) }}
}}"#,
        folder = text(&folder.display().to_string()),
    );
    Some(vec!["-e".into(), code])
}

/// What to say of a build that [`check`] found wrong.
pub fn broken_promise(target: Target, file: &str) -> String {
    format!(
        "It built, and would not run on what it is for: {} has code newer than {}. Nothing here \
         rewrites all of it for the browsers in a browserslist",
        file.trim(),
        target.flag()
    )
}

/// The part of webpack's report that is read.
#[derive(Debug, Deserialize)]
struct Stats {
    #[serde(default)]
    entrypoints: std::collections::BTreeMap<String, Entry>,
    #[serde(default)]
    assets: Vec<Asset>,
    #[serde(default)]
    errors: Vec<Complaint>,
}

#[derive(Debug, Deserialize)]
struct Entry {
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
}

#[derive(Debug, Deserialize)]
struct Complaint {
    #[serde(default)]
    message: String,
    #[serde(default, rename = "moduleName")]
    module: Option<String>,
}

/// The files a first visit waits for.
pub fn first_files(stats: &[u8]) -> Option<Vec<String>> {
    let stats: Stats = serde_json::from_slice(stats).ok()?;
    let mut files: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for entry in stats.entrypoints.into_values() {
        files.extend(entry.assets.into_iter().map(|asset| asset.name));
    }
    if files.is_empty() {
        return None;
    }
    // Of several pages, nothing says which one is visited.
    let mut pages = stats.assets.into_iter().filter(|asset| asset.name.ends_with(".html"));
    if let (Some(page), None) = (pages.next(), pages.next()) {
        files.insert(page.name);
    }
    Some(files.into_iter().collect())
}

/// Why a build failed. Asked for a report, webpack says it there and nowhere
/// else.
pub fn first_error(stats: &[u8]) -> Option<String> {
    let stats: Stats = serde_json::from_slice(stats).ok()?;
    let first = stats.errors.into_iter().next()?;
    let line = first.message.lines().find(|line| !line.trim().is_empty())?.trim().to_string();
    Some(match first.module {
        Some(module) => format!("{module}: {line}"),
        None => line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // What webpack 5.113.0 says, with a line of the project's own before it.
    fn said(changed: &str) -> String {
        let mut whole: serde_json::Value = serde_json::from_str(
            r#"{"version":"5.113.0","several":false,"mode":"production","devtool":false,
                "path":"/ours","minimize":true,"node":false,"library":false,"browsers":[],
                "parser":true}"#,
        )
        .unwrap();
        let changed: serde_json::Value = serde_json::from_str(changed).unwrap();
        for (key, value) in changed.as_object().unwrap() {
            whole[key] = value.clone();
        }
        format!("reading settings\nbinmap:{whole}\n")
    }

    #[test]
    fn what_webpack_arrives_at_is_what_is_compared_with() {
        let read = |changed| answer(&said(changed), Path::new("/ours")).unwrap();
        let today = read("{}");
        assert!(today.production && today.minify && !today.maps_inside && today.can_check);
        let today =
            read(r#"{"mode":"development","devtool":"eval","minimize":false,"browsers":["> 1%"]}"#);
        assert!(!today.production && !today.minify && today.maps_inside);
        assert_eq!(today.builds_for, "> 1%");
        assert!(read(r#"{"devtool":[{"type":"all","use":"inline-source-map"}]}"#).maps_inside);
        assert!(!read(r#"{"devtool":"hidden-source-map"}"#).maps_inside);
    }

    #[test]
    fn a_build_that_is_not_a_page_of_ours_is_refused() {
        for (changed, why) in [
            (r#"{"several":true}"#, "several builds"),
            (r#"{"library":true}"#, "a library"),
            (r#"{"node":true}"#, "for a server"),
            (r#"{"path":"/project/dist"}"#, "write over your build"),
            (r#"{"version":"4.47.0"}"#, "webpack 4.47.0"),
        ] {
            let error = answer(&said(changed), Path::new("/ours")).expect_err(why).to_string();
            assert!(error.contains(why), "{error}");
        }
        assert!(answer("nothing of ours", Path::new("/ours")).is_err());
    }

    #[test]
    fn a_first_visit_waits_for_what_the_entry_names_and_its_page() {
        let stats = |more: &str| {
            format!(
                r#"{{"entrypoints":{{"main":{{"assets":[{{"name":"main.css"}},{{"name":"main.js"}}]}}}},
                    "assets":[{{"name":"740.js"}},{{"name":"index.html"}}{more}]}}"#
            )
        };
        let files = |more| first_files(stats(more).as_bytes()).unwrap();
        assert_eq!(files(""), ["index.html", "main.css", "main.js"]);
        assert_eq!(files(r#",{"name":"about.html"}"#), ["main.css", "main.js"]);
        assert_eq!(first_files(b"{}"), None);
    }
}
