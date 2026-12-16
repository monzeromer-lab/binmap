//! The project's own build command, read out of `package.json`.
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
use std::path::{Path, PathBuf};

/// A bundler whose settings can be varied from its command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Esbuild,
    Vite,
    Webpack,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Esbuild => "esbuild",
            Tool::Vite => "vite",
            Tool::Webpack => "webpack",
        }
    }
}

/// What a project runs to build its bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildCommand {
    /// The script it was read from.
    pub script: String,
    pub tool: Tool,
    /// The files it starts from. For Vite, the folder it was given, if any.
    pub entries: Vec<String>,
    /// What it asks for on the axes a sweep varies.
    pub configuration: WebConfiguration,
    /// A `--target` that is not one of ours, such as a list of browsers. It is
    /// kept as it is. With esbuild it is not varied.
    pub own_target: Option<String>,
    /// Vite's `--minify`, which may name what does it.
    pub own_minify: Option<String>,
    /// A `--sourcemap` that puts the map inside, as it is written.
    pub own_maps: Option<String>,
    /// The browsers it comes to, where the tool was asked.
    pub builds_for: Option<String>,
    /// Every other flag, passed to each build unchanged. For webpack, all the
    /// words it is given: of a setting said twice it takes the last.
    pub passed_on: Vec<String>,
    /// What the script sets for the tool to find. Only webpack's is kept.
    pub environment: Environment,
    /// Whether a build for older browsers can be checked to be one.
    pub can_check: bool,
    /// The folder of a cache that does not notice a change of browsers.
    pub cache: Option<String>,
}

/// Names and values of environment variables.
pub type Environment = BTreeMap<String, String>;

/// How something that was run ended, and all it said.
pub struct Ran {
    pub succeeded: bool,
    pub said: String,
}

/// Runs a program in the project, with these arguments and this environment.
pub type Run<'a> = &'a mut dyn FnMut(&str, Vec<String>, &Environment) -> Result<Ran>;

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
        let mut found: Vec<(&String, Call)> = Vec::new();
        let mut unreadable = None;
        for (name, script) in scripts {
            let named = |name| script.split_whitespace().any(|word| word == name);
            // `vite` alone is the server it has for development.
            if !named("esbuild") && !named("webpack") && !(named("vite") && named("build")) {
                continue;
            }
            match tool_in(script) {
                Ok(Some(words)) => found.push((name, words)),
                Ok(None) => {}
                Err(why) => unreadable = Some((name, why)),
            }
        }
        // `serve` and `watch` scripts call the same tool. `build` is what
        // everyone calls the one that ships.
        let at = found.iter().position(|(name, _)| *name == "build");
        let (name, Call { tool, words, environment }) = match (at, found.len(), unreadable) {
            (Some(at), ..) => found.swap_remove(at),
            (None, _, Some((name, why))) => {
                return Err(Error::Other(format!("the script `{name}` cannot be read: {why}")));
            }
            (None, 1, None) => found.swap_remove(0),
            (None, 0, None) => {
                return Err(Error::Other(
                    "no script in package.json runs esbuild, webpack or `vite build` directly, \
                     and those are the only builds whose settings Binmap can vary"
                        .into(),
                ));
            }
            (None, _, None) => {
                return Err(Error::Other(
                    "several scripts in package.json build and none is called `build`, so it is \
                     not clear which one ships"
                        .into(),
                ));
            }
        };
        match tool {
            Tool::Esbuild => Self::from_esbuild(name, &words),
            Tool::Vite => Self::from_vite(name, &words),
            Tool::Webpack => Ok(Self {
                script: name.to_string(),
                tool,
                entries: Vec::new(),
                // Until webpack is asked.
                configuration: WebConfiguration {
                    target: Target::Own,
                    minify: true,
                    tree_shaking: true,
                    splitting: true,
                    production: true,
                    maps_inside: false,
                },
                own_target: None,
                own_minify: None,
                own_maps: None,
                builds_for: None,
                passed_on: words,
                environment,
                can_check: false,
                cache: None,
            }),
        }
    }

    fn from_vite(script: &str, words: &[String]) -> Result<Self> {
        let refuse = |why: &str| Err(Error::Other(format!("the script `{script}` {why}")));
        // Whatever else is given a word after it takes that word.
        const ALONE: [&str; 4] = ["--emptyOutDir", "--clearScreen", "--watch", "--app"];
        const OURS: [&str; 9] = [
            "--outDir",
            "--emptyOutDir",
            "--clearScreen",
            "--logLevel",
            "--manifest",
            "--debug",
            "--filter",
            "--profile",
            "--watch",
        ];
        let mut command = Self {
            script: script.to_string(),
            tool: Tool::Vite,
            entries: Vec::new(),
            // Until Vite is asked. These are what it does when nobody says.
            configuration: WebConfiguration {
                target: Target::Own,
                minify: true,
                tree_shaking: true,
                splitting: true,
                production: true,
                maps_inside: false,
            },
            own_target: None,
            own_minify: None,
            own_maps: None,
            builds_for: None,
            passed_on: Vec::new(),
            environment: Environment::new(),
            can_check: false,
            cache: None,
        };
        let mut words = words.iter().peekable();
        while let Some(word) = words.next() {
            if !word.starts_with('-') {
                command.entries.push(word.clone());
                continue;
            }
            let (flag, value) = match word.split_once('=') {
                Some((flag, value)) => (flag, Some(value.to_string())),
                None => (word.as_str(), None),
            };
            let flag = match flag {
                "-c" => "--config",
                "-m" => "--mode",
                "-l" => "--logLevel",
                "-w" => "--watch",
                "-d" => "--debug",
                "-f" => "--filter",
                long => long,
            };
            let value = value.or_else(|| {
                (!ALONE.contains(&flag))
                    .then(|| words.next_if(|next| !next.starts_with('-')).cloned())
                    .flatten()
            });
            let whole = match &value {
                Some(value) => format!("{flag}={value}"),
                None => flag.to_string(),
            };
            match flag {
                "--ssr" => return refuse("builds for a server, so no browser downloads it"),
                "--app" => return refuse("builds more than the page, and into several folders"),
                "--target" => {
                    let known =
                        Target::ALL.into_iter().find(|t| Some(t.flag()) == value.as_deref());
                    command.configuration.target = known.unwrap_or(Target::Own);
                    command.own_target = known.is_none().then_some(whole);
                }
                "--minify" => {
                    command.configuration.minify = value.as_deref() != Some("false");
                    command.own_minify = Some(whole);
                }
                "--sourcemap" if value.as_deref() == Some("inline") => {
                    command.configuration.maps_inside = true;
                    command.own_maps = Some(whole);
                }
                _ if OURS.contains(&flag) => {}
                _ => command.passed_on.push(whole),
            }
        }
        Ok(command)
    }

    /// Have the tool say what the project's settings come to, where they are
    /// not all in the script. Nothing is built.
    pub fn ask(&mut self, folder: &Path, run: Run) -> Result<()> {
        let Some(question) = self.question(folder) else { return Ok(()) };
        let ran = run("node", question, &self.environment)?;
        if !ran.succeeded {
            let why = ran.said.lines().find(|line| line.contains("Error")).unwrap_or("").trim();
            let name = self.tool.name();
            return Err(Error::Other(format!("{name} cannot read its settings here. {why}")));
        }
        self.learn(&ran.said, folder)
    }

    /// Build one configuration into `folder`, or say why it is no use.
    pub fn make(
        &self,
        program: &Path,
        configuration: &WebConfiguration,
        folder: &Path,
        run: Run,
    ) -> Result<()> {
        let environment = self.surroundings(configuration);
        let ran =
            run(&program.display().to_string(), self.build(configuration, folder), &environment)?;
        if self.tool == Tool::Webpack {
            let report = std::fs::read(folder.join("meta.json")).unwrap_or_default();
            if !ran.succeeded
                && let Some(why) = crate::webpack::first_error(&report)
            {
                return Err(Error::Other(why));
            }
            let changed = configuration.target != self.configuration.target;
            if ran.succeeded
                && changed
                && let Some(check) = crate::webpack::check(configuration.target, folder)
            {
                let read = run("node", check, &self.environment)?;
                if !read.succeeded {
                    let why = crate::webpack::broken_promise(configuration.target, &read.said);
                    return Err(Error::Other(why));
                }
            }
        }
        let failure = self.failure(configuration, ran.succeeded, &ran.said);
        failure.map_or(Ok(()), |why| Err(Error::Other(why)))
    }

    /// The environment one configuration is built in.
    fn surroundings(&self, configuration: &WebConfiguration) -> Environment {
        let mut all = self.environment.clone();
        if self.tool == Tool::Webpack {
            let browsers = crate::webpack::browsers(configuration.target);
            all.extend(browsers.map(|browsers| ("BROWSERSLIST".into(), browsers.into())));
            // Babel goes by this one and not by webpack's mode.
            if configuration.production && !self.configuration.production {
                all.entry("NODE_ENV".into()).and_modify(|mode| *mode = "production".into());
            }
        }
        all
    }

    /// What `node` is given to ask with.
    fn question(&self, folder: &Path) -> Option<Vec<String>> {
        let known = Some(self.configuration.target).filter(|target| *target != Target::Own);
        let known = known.map(|target| format!("--target={}", target.flag()));
        let flags: Vec<String> = [&self.own_target, &known, &self.own_minify]
            .into_iter()
            .flatten()
            .chain(&self.passed_on)
            .cloned()
            .collect();
        let root = self.entries.first().map(String::as_str);
        match self.tool {
            Tool::Esbuild => None,
            Tool::Vite => Some(crate::vite::question(root, &flags, folder)),
            Tool::Webpack => {
                let mut words = self.build(&self.configuration, folder);
                // Whether the project keeps a cache is part of the answer.
                words.retain(|word| word != "--no-cache" || self.passed_on.contains(word));
                Some(crate::webpack::question(&words))
            }
        }
    }

    /// Take in the answer.
    fn learn(&mut self, said: &str, folder: &Path) -> Result<()> {
        if self.tool == Tool::Webpack {
            let today = crate::webpack::answer(said, folder)?;
            self.configuration.production = today.production;
            self.configuration.minify = today.minify;
            self.configuration.maps_inside = today.maps_inside;
            self.can_check = today.can_check;
            self.cache = today.cache;
            self.builds_for = Some(today.builds_for);
            return Ok(());
        }
        let today = crate::vite::answer(said, folder)?;
        self.configuration.target = today.target;
        self.configuration.minify = today.minify;
        // What the script says wins over the settings file.
        if !self.passed_on.iter().any(|flag| flag.starts_with("--sourcemap")) {
            self.configuration.maps_inside |= today.maps_inside;
        }
        self.builds_for = Some(today.builds_for);
        Ok(())
    }

    /// The project's own copy, so the version is the one it ships with.
    pub fn program(&self, root: &Path) -> Result<PathBuf> {
        let name = self.tool.name();
        let found = root.join("node_modules").join(".bin").join(name);
        found.is_file().then_some(found).ok_or_else(|| {
            Error::Other(format!(
                "{name} is not installed in this project. Install its packages first, with `npm \
                 install` or the tool you use"
            ))
        })
    }

    /// Everything the tool is given to build one configuration into `folder`.
    pub fn build(&self, configuration: &WebConfiguration, folder: &Path) -> Vec<String> {
        let mut arguments = self.arguments(configuration);
        let folder = folder.display();
        arguments.extend(match self.tool {
            Tool::Esbuild => vec![
                format!("--outdir={folder}"),
                format!("--metafile={folder}/meta.json"),
                "--log-level=warning".into(),
            ],
            Tool::Vite => vec![
                format!("--outDir={folder}"),
                "--emptyOutDir".into(),
                "--manifest=meta.json".into(),
                "--logLevel=warn".into(),
            ],
            Tool::Webpack => vec![
                format!("--output-path={folder}"),
                format!("--json={folder}/meta.json"),
                // The project's own may leave out what is read.
                "--stats=normal".into(),
                // One on disk does not know that the browsers changed, and
                // answers with what it made for the last ones.
                "--no-cache".into(),
            ],
        });
        arguments
    }

    /// Why a build is no use, going by how it ended and what it said.
    pub fn failure(
        &self,
        configuration: &WebConfiguration,
        succeeded: bool,
        said: &str,
    ) -> Option<String> {
        // What the project ships today is what it ships, warnings and all.
        let today = *configuration == self.configuration;
        match (succeeded, self.tool) {
            (true, Tool::Vite) if !today => crate::vite::broken_promise(said),
            (true, _) => None,
            (false, _) => {
                let first = said.lines().find(|line| !line.trim().is_empty()).unwrap_or("");
                Some(first.trim().to_string())
            }
        }
    }

    fn from_esbuild(script: &str, words: &[String]) -> Result<Self> {
        let refuse = |why: &str| Err(Error::Other(format!("the script `{script}` {why}")));
        let mut command = Self {
            script: script.to_string(),
            tool: Tool::Esbuild,
            entries: Vec::new(),
            configuration: WebConfiguration {
                target: Target::EsNext,
                minify: false,
                tree_shaking: true,
                splitting: false,
                production: false,
                maps_inside: false,
            },
            own_target: None,
            own_minify: None,
            own_maps: None,
            builds_for: None,
            passed_on: Vec::new(),
            environment: Environment::new(),
            can_check: false,
            cache: None,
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
                "--sourcemap" if ["inline", "both"].contains(&value) => {
                    command.configuration.maps_inside = true;
                    command.own_maps = Some(word.clone());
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

    /// Everything the tool is given for one configuration, except where to put
    /// the result.
    pub fn arguments(&self, configuration: &WebConfiguration) -> Vec<String> {
        let mut arguments = self.entries.clone();
        match self.tool {
            Tool::Esbuild => arguments.push("--bundle".into()),
            Tool::Vite => arguments.insert(0, "build".into()),
            Tool::Webpack => {}
        }
        arguments.extend(self.passed_on.iter().cloned());
        arguments.extend(self.varied(configuration));
        arguments
    }

    fn varied(&self, configuration: &WebConfiguration) -> Vec<String> {
        if self.tool == Tool::Vite {
            let target = match configuration.target {
                Target::Own => self.own_target.clone(),
                known => Some(format!("--target={}", known.flag())),
            };
            let minify = match configuration.minify == self.configuration.minify {
                true => self.own_minify.clone(),
                false => Some(format!("--minify={}", configuration.minify)),
            };
            let maps = self.maps(configuration, "--sourcemap=true");
            return target.into_iter().chain(minify).chain(maps).collect();
        }
        if self.tool == Tool::Webpack {
            let today = &self.configuration;
            let mut flags = Vec::new();
            if configuration.production && !today.production {
                flags.push("--mode=production".into());
            }
            if configuration.minify && !today.minify {
                flags.push("--optimization-minimize".into());
            }
            flags.extend(self.maps(configuration, "--devtool=source-map"));
            return flags;
        }
        let mut flags = configuration.flags();
        if let Some(own) = &self.own_target {
            flags.retain(|flag| !flag.starts_with("--target="));
            flags.insert(0, own.clone());
        }
        flags.extend(self.maps(configuration, "--sourcemap=linked"));
        flags
    }

    /// Moving the maps out is the one thing tried, and `beside` is how this
    /// tool is asked for it.
    fn maps(&self, configuration: &WebConfiguration, beside: &str) -> Option<String> {
        match (self.configuration.maps_inside, configuration.maps_inside) {
            (true, false) => Some(beside.to_string()),
            _ => self.own_maps.clone(),
        }
    }

    /// The flags that turn the project's command into this one.
    pub fn changes(&self, configuration: &WebConfiguration) -> Vec<String> {
        let today = self.varied(&self.configuration);
        let set = self.surroundings(configuration).into_iter();
        let set = set.filter(|(name, value)| self.environment.get(name) != Some(value));
        let set = set.map(|(name, value)| format!("{name}={}", quoted(&value)));
        set.chain(self.varied(configuration).into_iter().filter(|flag| !today.contains(flag)))
            .collect()
    }

    /// The whole command that makes a configuration, where its flags are not
    /// all of it. What webpack finds in the environment has to come before its
    /// name.
    pub fn by_hand(&self, configuration: &WebConfiguration) -> Option<String> {
        if self.tool != Tool::Webpack || self.changes(configuration).is_empty() {
            return None;
        }
        let set = self.surroundings(configuration).into_iter();
        let set = set.map(|(name, value)| format!("{name}={}", quoted(&value)));
        let words = self.arguments(configuration);
        let words = words.iter().map(|word| quoted(word));
        let whole: Vec<String> =
            set.chain(std::iter::once(self.tool.name().to_string())).chain(words).collect();
        Some(whole.join(" "))
    }

    /// What is worth building for this project.
    ///
    /// Not tree shaking turned off: that can only make a bundle bigger.
    /// Splitting is only for ES modules, and esbuild refuses it for the rest.
    pub fn matrix(&self) -> WebMatrix {
        let maps_inside = match self.configuration.maps_inside {
            true => vec![true, false],
            false => vec![false],
        };
        if self.tool == Tool::Webpack {
            let mut targets = vec![Target::Own];
            targets.extend(self.can_check.then_some(Target::ALL).into_iter().flatten());
            return WebMatrix {
                targets,
                minify: vec![true],
                tree_shaking: vec![true],
                splitting: vec![true],
                production: vec![true],
                // A development build has them inside, and one to ship does not
                // for being asked to be one.
                maps_inside: if self.configuration.production { maps_inside } else { vec![false] },
            };
        }
        if self.tool == Tool::Vite {
            let today = self.configuration.target;
            let mut targets = vec![today];
            targets.extend(Target::ALL.into_iter().filter(|target| *target != today));
            return WebMatrix {
                targets,
                minify: vec![true],
                tree_shaking: vec![true],
                splitting: vec![true],
                production: vec![true],
                maps_inside: maps_inside.clone(),
            };
        }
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
            maps_inside,
        }
    }

    /// What a configuration gives up against what the project builds today.
    pub fn gives_up(&self, configuration: &WebConfiguration) -> Vec<String> {
        let today = &self.configuration;
        let mut costs = Vec::new();
        if today.target == Target::Own
            && configuration.target != Target::Own
            && let Some(browsers) = &self.builds_for
        {
            costs.push(format!(
                "It {}. You build for {browsers} now.",
                configuration.target.audience()
            ));
        }
        if today.target != Target::Own
            && self.own_target.is_none()
            && configuration.target > today.target
        {
            costs.push(format!(
                "It {}, which is fewer browsers than you build for now.",
                configuration.target.audience()
            ));
        }
        if configuration.target != today.target
            && let Some(cache) = &self.cache
        {
            costs.push(format!(
                "webpack's cache does not notice other browsers, so delete {cache} once or you \
                 get the old build."
            ));
        }
        if configuration.splitting && !today.splitting {
            costs.push(
                "What is loaded later needs a request of its own when it is first used.".into(),
            );
        }
        if today.maps_inside && !configuration.maps_inside {
            costs.push(
                "Source maps become files of their own, which have to be put online with the rest."
                    .into(),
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

/// A word as a shell has to be given it.
fn quoted(word: &str) -> String {
    let plain = |letter: char| letter.is_ascii_alphanumeric() || "-_./:=,@%+".contains(letter);
    match !word.is_empty() && word.chars().all(plain) {
        true => word.to_string(),
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
}

/// A bundler, as a script calls it.
struct Call {
    tool: Tool,
    /// What comes after its name.
    words: Vec<String>,
    environment: Environment,
}

/// The call in a script, where there is a direct one.
fn tool_in(script: &str) -> std::result::Result<Option<Call>, String> {
    for words in commands(script)? {
        let mut words = words.into_iter().peekable();
        // `NODE_ENV=production esbuild …`
        let mut set = Vec::new();
        while let Some(word) = words.next_if(|word| !word.starts_with('-') && word.contains('=')) {
            set.push(word);
        }
        let runs = |words: &mut std::iter::Peekable<std::vec::IntoIter<String>>| {
            let runners = ["npx", "pnpm", "yarn", "bunx"];
            if words.next_if(|word| runners.contains(&word.as_str())).is_some() {
                while words.next_if(|word| word == "exec" || word.starts_with('-')).is_some() {}
            }
        };
        runs(&mut words);
        // The same as setting them first, for Windows too.
        if words.next_if_eq("cross-env").is_some() {
            while let Some(word) = words.next_if(|word| word.contains('=')) {
                set.push(word);
            }
            runs(&mut words);
        }
        let call =
            |tool, words: Vec<String>, environment| Ok(Some(Call { tool, words, environment }));
        match words.next().as_deref() {
            Some("esbuild") => return call(Tool::Esbuild, words.collect(), Environment::new()),
            Some("webpack") => {
                let words: Vec<String> = words.collect();
                // What it has besides building, and building for ever.
                const OTHER: [&str; 12] = [
                    "serve",
                    "server",
                    "s",
                    "watch",
                    "w",
                    "info",
                    "i",
                    "configtest",
                    "t",
                    "help",
                    "--watch",
                    "-w",
                ];
                let first = words.first().map(String::as_str);
                if first.is_some_and(|first| OTHER.contains(&first))
                    || words.iter().any(|word| word == "--watch" || word == "-w")
                {
                    continue;
                }
                let set = set.iter().filter_map(|set| set.split_once('='));
                let set = set.map(|(name, value)| (name.to_string(), value.to_string())).collect();
                return call(Tool::Webpack, words, set);
            }
            Some("vite") if words.next_if_eq("build").is_some() => {
                // esbuild reads none of these. A Vite project's settings can.
                if let Some(set) = set.iter().find(|set| *set != "NODE_ENV=production") {
                    return Err(format!("it sets `{set}`, which may change what is built"));
                }
                return call(Tool::Vite, words.collect(), Environment::new());
            }
            _ => {}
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
    fn a_vite_build_keeps_its_own_settings_and_varies_the_rest() {
        let mut command = read(&[
            ("dev", "vite"),
            ("build", "tsc -b && vite build app -m staging --outDir ../public --sourcemap"),
        ])
        .unwrap();
        assert_eq!((command.tool, command.entries.as_slice()), (Tool::Vite, &["app".into()][..]));
        assert_eq!(command.passed_on, ["--mode=staging", "--sourcemap"]);
        let folder = Path::new("/ours");
        let said = "binmap:{\"target\":[\"chrome111\"],\"minify\":false,\"lib\":false,\
                    \"ssr\":false,\"folders\":[\"/ours\"]}";
        command.learn(said, folder).unwrap();

        // Today's is the script as it is, put somewhere else.
        let today = command.build(&command.configuration, folder).join(" ");
        assert_eq!(
            today,
            "build app --mode=staging --sourcemap --outDir=/ours --emptyOutDir \
             --manifest=meta.json --logLevel=warn"
        );
        assert!(command.changes(&command.configuration).is_empty());
        let newer =
            WebConfiguration { target: Target::Es2022, minify: true, ..command.configuration };
        assert_eq!(command.changes(&newer), ["--target=es2022", "--minify=true"]);
        assert!(command.gives_up(&newer)[0].contains("You build for chrome111 now"));
        assert_eq!(command.matrix().cardinality(), 6);
    }

    #[test]
    fn maps_everybody_downloads_are_tried_outside() {
        let command =
            read(&[("build", "esbuild a.ts --bundle --minify --target=es2020 --sourcemap=inline")])
                .unwrap();
        assert!(command.configuration.maps_inside && command.passed_on.is_empty());
        assert_eq!(command.matrix().cardinality(), 10);
        let today = command.arguments(&command.configuration);
        assert!(today.contains(&"--sourcemap=inline".to_string()), "{today:?}");
        let beside = WebConfiguration { maps_inside: false, ..command.configuration };
        assert_eq!(command.changes(&beside), ["--sourcemap=linked"]);
        let given = command.arguments(&beside);
        assert_eq!(given.iter().filter(|flag| flag.starts_with("--sourcemap")).count(), 1);
        assert!(command.gives_up(&beside)[0].contains("put online"));

        // Vite's can be in its settings file, and the script wins over that.
        let said = "binmap:{\"target\":\"es2020\",\"minify\":true,\"lib\":false,\
                    \"ssr\":false,\"sourcemap\":\"inline\",\"folders\":[\"/ours\"]}";
        for (script, inside) in [("vite build", true), ("vite build --sourcemap", false)] {
            let mut command = read(&[("build", script)]).unwrap();
            command.learn(said, Path::new("/ours")).unwrap();
            assert_eq!(command.configuration.maps_inside, inside, "{script}");
        }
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
            (&[("dev", "vite"), ("preview", "vite preview")][..], "no script"),
            (&[("build", "node esbuild.config.js")], "no script"),
            (&[("build", "vite build --ssr src/server.ts")], "for a server"),
            (&[("build", "STAGE=beta vite build")], "sets `STAGE=beta`"),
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

    #[test]
    fn a_webpack_build_is_given_all_its_script_says_and_then_what_is_varied() {
        let mut command = read(&[
            ("start", "webpack serve"),
            ("dev", "webpack --watch"),
            ("ship", "cross-env NODE_ENV=development API=/v2 npx webpack -c own.js --env a b"),
        ])
        .unwrap();
        assert_eq!((command.tool, command.script.as_str()), (Tool::Webpack, "ship"));
        assert_eq!(command.passed_on, ["-c", "own.js", "--env", "a", "b"]);
        assert_eq!(command.environment["API"], "/v2");
        let folder = Path::new("/ours");
        let said = "binmap:{\"version\":\"5.1.0\",\"mode\":\"development\",\"devtool\":\"eval\",\
                    \"path\":\"/ours\",\"minimize\":false,\"parser\":true,\"cache\":\"kept\"}";
        let mut asked = Vec::new();
        command
            .ask(folder, &mut |program, given, environment| {
                assert!(!given.concat().contains("--no-cache"), "{given:?}");
                asked.push((program.to_string(), environment.clone()));
                Ok(Ran { succeeded: true, said: said.into() })
            })
            .unwrap();
        assert_eq!(asked[0].0, "node");
        assert_eq!(asked[0].1["NODE_ENV"], "development");

        let today = command.build(&command.configuration, folder).join(" ");
        assert_eq!(
            today,
            "-c own.js --env a b --output-path=/ours --json=/ours/meta.json --stats=normal \
             --no-cache"
        );
        assert!(command.changes(&command.configuration).is_empty());
        let tried = command.matrix().configurations();
        assert_eq!(tried.len(), 6);
        assert_eq!(
            command.changes(&tried[0]),
            [
                "NODE_ENV=production",
                "--mode=production",
                "--optimization-minimize",
                "--devtool=source-map"
            ]
        );
        assert!(command.changes(&tried[3])[0].starts_with("BROWSERSLIST='chrome >= 80, "));
        assert!(command.gives_up(&tried[3])[0].contains("the browsers your tools assume"));
        assert!(command.gives_up(&tried[3])[1].contains("delete kept once"));
        assert!(!command.gives_up(&tried[0]).concat().contains("delete kept"));
        // All of it is to be pasted, and reads back as what was meant.
        let whole = command.by_hand(&tried[0]).unwrap();
        assert_eq!(
            whole,
            "API=/v2 NODE_ENV=production webpack -c own.js --env a b --mode=production \
             --optimization-minimize --devtool=source-map"
        );
        let browsers = command.by_hand(&tried[3]).unwrap();
        let again = read(&[("build", &browsers)]).unwrap();
        assert!(again.environment["BROWSERSLIST"].starts_with("chrome >= 80, edge"));
        assert_eq!(command.by_hand(&command.configuration), None);
        // What it makes for older browsers could not be checked.
        command.can_check = false;
        assert_eq!(command.matrix().cardinality(), 1);
    }
}
