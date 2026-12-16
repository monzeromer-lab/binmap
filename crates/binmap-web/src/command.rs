//! The project's own esbuild command, read out of `package.json`.
//!
//! A sweep compares with what the project does today, and what it does today
//! is in that script. Comparing with settings of ours instead would report a
//! saving over a build nobody makes.
//!
//! Only a command that is plain enough to be read is read. One that asks a
//! shell for something, or runs a script of its own, is refused with the
//! reason: half-understood, it would build something else.

use crate::configuration::{Target, WebConfiguration, WebMatrix};
use binmap_core::error::{Error, Result};
use std::collections::BTreeMap;

/// What a project runs to build its bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildCommand {
    /// The script it was read from.
    pub script: String,
    pub entries: Vec<String>,
    /// What it asks for on the axes a sweep varies.
    pub configuration: WebConfiguration,
    /// A `--target` that is not one of ours, such as a list of browsers. It is
    /// kept as it is, and not varied.
    pub own_target: Option<String>,
    /// Every other flag, passed to each build unchanged.
    pub passed_on: Vec<String>,
}

/// Flags that say where the output goes or how the tool behaves. Ours go
/// somewhere else.
const NOT_PASSED_ON: [&str; 12] = [
    "--outdir",
    "--outfile",
    "--outbase",
    "--metafile",
    "--watch",
    "--serve",
    "--servedir",
    "--analyze",
    "--log-level",
    "--color",
    "--allow-overwrite",
    "--entry-names",
];

impl BuildCommand {
    /// The build script in `scripts`, or why there is none to be had.
    pub fn read(scripts: &BTreeMap<String, String>) -> Result<Self> {
        let mut found: Vec<(&String, Vec<String>)> = Vec::new();
        let mut unreadable = None;
        for (name, script) in scripts {
            if !script.split_whitespace().any(|word| word == "esbuild") {
                continue;
            }
            match esbuild_in(script) {
                Ok(Some(words)) => found.push((name, words)),
                Ok(None) => {}
                Err(why) => unreadable = Some((name, why)),
            }
        }
        // `serve` and `watch` scripts call the same tool. `build` is what
        // everyone calls the one that ships.
        let at = found.iter().position(|(name, _)| *name == "build");
        let (name, words) = match (at, found.len(), unreadable) {
            (Some(at), ..) => found.swap_remove(at),
            (None, _, Some((name, why))) => {
                return Err(Error::Other(format!("the script `{name}` cannot be read: {why}")));
            }
            (None, 1, None) => found.swap_remove(0),
            (None, 0, None) => {
                return Err(Error::Other(
                    "no script in package.json runs esbuild directly, and that is the only build \
                     whose settings Binmap can vary"
                        .into(),
                ));
            }
            (None, _, None) => {
                return Err(Error::Other(
                    "several scripts in package.json run esbuild and none is called `build`, so \
                     it is not clear which one ships"
                        .into(),
                ));
            }
        };
        Self::from_words(name, &words)
    }

    fn from_words(script: &str, words: &[String]) -> Result<Self> {
        let refuse = |why: &str| Err(Error::Other(format!("the script `{script}` {why}")));
        let mut command = Self {
            script: script.to_string(),
            entries: Vec::new(),
            configuration: WebConfiguration {
                target: Target::EsNext,
                minify: false,
                tree_shaking: true,
                splitting: false,
                production: false,
            },
            own_target: None,
            passed_on: Vec::new(),
        };
        let mut bundles = false;
        let mut mode = None;
        for word in words {
            let (flag, value) = word.split_once('=').unwrap_or((word, ""));
            let on = value.is_empty() || value == "true";
            match flag {
                _ if !word.starts_with('-') => command.entries.push(word.clone()),
                "--bundle" => bundles = on,
                "--minify" => command.configuration.minify = on,
                "--splitting" => command.configuration.splitting = on,
                "--tree-shaking" => command.configuration.tree_shaking = on,
                "--platform" if value == "node" => {
                    return refuse("builds for Node, so no browser downloads what it makes");
                }
                "--target" => {
                    let known = Target::ALL.into_iter().find(|target| target.flag() == value);
                    match known {
                        Some(target) => command.configuration.target = target,
                        None => command.own_target = Some(word.clone()),
                    }
                }
                "--define:process.env.NODE_ENV" => mode = Some(value.contains("production")),
                _ if NOT_PASSED_ON.contains(&flag) => {}
                _ => command.passed_on.push(word.clone()),
            }
        }
        if !bundles {
            return refuse("does not ask for a bundle, so there is nothing to make smaller");
        }
        if command.entries.is_empty() {
            return refuse("names no file to start from");
        }
        // What esbuild does itself when nobody says.
        command.configuration.production = mode.unwrap_or(command.configuration.minify);
        Ok(command)
    }

    /// Everything esbuild is given for one configuration, except where to put
    /// the result.
    pub fn arguments(&self, configuration: &WebConfiguration) -> Vec<String> {
        let mut arguments = self.entries.clone();
        arguments.push("--bundle".into());
        arguments.extend(self.passed_on.iter().cloned());
        arguments.extend(self.varied(configuration));
        arguments
    }

    fn varied(&self, configuration: &WebConfiguration) -> Vec<String> {
        let mut flags = configuration.flags();
        if let Some(own) = &self.own_target {
            flags.retain(|flag| !flag.starts_with("--target="));
            flags.insert(0, own.clone());
        }
        flags
    }

    /// The flags that turn the project's command into this one.
    pub fn changes(&self, configuration: &WebConfiguration) -> Vec<String> {
        let today = self.varied(&self.configuration);
        self.varied(configuration).into_iter().filter(|flag| !today.contains(flag)).collect()
    }

    /// What is worth building for this project.
    ///
    /// Not tree shaking turned off: that can only make a bundle bigger.
    /// Splitting is only for ES modules, and esbuild refuses it for the rest.
    pub fn matrix(&self) -> WebMatrix {
        let modules = self.passed_on.iter().any(|flag| flag == "--format=esm");
        WebMatrix {
            targets: match self.own_target {
                Some(_) => vec![self.configuration.target],
                None => Target::ALL.to_vec(),
            },
            minify: vec![true],
            tree_shaking: vec![true],
            splitting: if modules { vec![false, true] } else { vec![false] },
            production: vec![true],
        }
    }

    /// What a configuration gives up against what the project builds today.
    pub fn gives_up(&self, configuration: &WebConfiguration) -> Vec<String> {
        let today = &self.configuration;
        let mut costs = Vec::new();
        if self.own_target.is_none() && configuration.target > today.target {
            costs.push(format!(
                "It {}, which is fewer browsers than you build for now.",
                configuration.target.audience()
            ));
        }
        if configuration.splitting && !today.splitting {
            costs.push(
                "What is loaded later needs a request of its own when it is first used.".into(),
            );
        }
        if configuration.minify && !today.minify {
            costs.push("Errors name shortened code, unless a source map is at hand.".into());
        }
        if configuration.production && !today.production {
            costs.push("Warnings your dependencies give during development are gone.".into());
        }
        costs
    }
}

/// The words after `esbuild` in a script, where it is called directly.
fn esbuild_in(script: &str) -> std::result::Result<Option<Vec<String>>, String> {
    for words in commands(script)? {
        let mut words = words.into_iter().peekable();
        // `NODE_ENV=production esbuild …`
        while words.next_if(|word| !word.starts_with('-') && word.contains('=')).is_some() {}
        if words.next_if(|w| ["npx", "pnpm", "yarn", "bunx"].contains(&w.as_str())).is_some() {
            while words.next_if(|word| word == "exec" || word.starts_with('-')).is_some() {}
        }
        if words.next().as_deref() == Some("esbuild") {
            return Ok(Some(words.collect()));
        }
    }
    Ok(None)
}

/// A script as the commands `&&` joins, each as its words.
fn commands(script: &str) -> std::result::Result<Vec<Vec<String>>, String> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut letters = script.chars().peekable();
    while let Some(letter) = letters.next() {
        match (quote, letter) {
            (Some(open), _) if letter == open => quote = None,
            // Inside single quotes a shell reads nothing.
            (Some('"') | None, '$' | '`') => {
                return Err(format!("it asks the shell for something with `{letter}`"));
            }
            (Some('"') | None, '\\') => {
                word.get_or_insert_default().extend(letters.next());
            }
            (Some(_), _) => word.get_or_insert_default().push(letter),
            (None, '"' | '\'') => {
                quote = Some(letter);
                word.get_or_insert_default();
            }
            (None, '&') if letters.next_if_eq(&'&').is_some() => {
                commands.last_mut().expect("one to begin with").extend(word.take());
                commands.push(Vec::new());
            }
            (None, '&' | '|' | ';' | '<' | '>' | '(' | ')' | '*' | '?' | '{' | '~') => {
                return Err(format!("it asks the shell for something with `{letter}`"));
            }
            (None, space) if space.is_whitespace() => {
                commands.last_mut().expect("one to begin with").extend(word.take());
            }
            (None, _) => word.get_or_insert_default().push(letter),
        }
    }
    if quote.is_some() {
        return Err("a quote in it is never closed".into());
    }
    commands.last_mut().expect("one to begin with").extend(word);
    Ok(commands)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(scripts: &[(&str, &str)]) -> Result<BuildCommand> {
        BuildCommand::read(&scripts.iter().map(|(n, s)| (n.to_string(), s.to_string())).collect())
    }

    #[test]
    fn what_the_project_asks_for_is_what_it_is_compared_with() {
        let command = read(&[
            ("serve", "esbuild src/index.ts --bundle --servedir=www"),
            (
                "build",
                "tsc --noEmit && NODE_ENV=production npx esbuild src/a.ts 'src/b c.ts' --bundle \
                 --format=esm --target=es2017 --outdir=dist --sourcemap --external:react",
            ),
        ])
        .unwrap();
        assert_eq!(command.entries, ["src/a.ts", "src/b c.ts"]);
        assert_eq!(command.configuration.target, Target::Es2017);
        assert!(!command.configuration.minify && !command.configuration.production);
        assert_eq!(command.passed_on, ["--format=esm", "--sourcemap", "--external:react"]);
        assert_eq!(command.matrix().cardinality(), 10);

        let better = WebConfiguration { minify: true, ..command.configuration };
        assert_eq!(command.changes(&better), ["--minify"]);
        let newer = WebConfiguration { target: Target::Es2022, ..command.configuration };
        assert!(command.gives_up(&newer)[0].contains("2022"), "{:?}", command.gives_up(&newer));
        assert!(command.gives_up(&command.configuration).is_empty());
    }

    #[test]
    fn a_list_of_browsers_is_kept_and_not_varied() {
        let command = read(&[(
            "build",
            "esbuild a.ts --bundle --minify --target=chrome100,safari15 \
             --define:process.env.NODE_ENV='\"development\"'",
        )])
        .unwrap();
        assert!(!command.configuration.production, "what is written wins over what is implied");
        assert_eq!(command.matrix().cardinality(), 1);
        let arguments = command.arguments(&command.configuration);
        assert!(arguments.contains(&"--target=chrome100,safari15".to_string()), "{arguments:?}");
        assert_eq!(arguments.iter().filter(|a| a.starts_with("--target")).count(), 1);
    }

    #[test]
    fn what_cannot_be_read_is_refused_with_the_reason() {
        for (scripts, why) in [
            (&[("build", "vite build")][..], "no script"),
            (&[("build", "node esbuild.config.js")], "no script"),
            (&[("build", "esbuild $ENTRY --bundle")], "asks the shell"),
            (&[("build", "esbuild src/*.ts --bundle")], "asks the shell"),
            (&[("build", "esbuild a.ts")], "does not ask for a bundle"),
            (&[("build", "esbuild a.ts --bundle --platform=node")], "builds for Node"),
            (&[("a", "esbuild a.ts --bundle"), ("b", "esbuild b.ts --bundle")], "several"),
        ] {
            let error = read(scripts).expect_err(why).to_string();
            assert!(error.contains(why), "{error}");
        }
    }
}
