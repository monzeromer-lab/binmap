//! `binmap.toml` — the project's own settings.
//!
//! `F0.2` asks for a *configurable* matrix. It was not configurable: the axes
//! were whatever `SweepMatrix::default` said, and a user who wanted to sweep
//! `overflow-checks` or narrow a matrix that takes an hour had no way to say
//! so. This file is how they say so.
//!
//! Everything is optional. A project with no `binmap.toml` gets the defaults,
//! which is the case this must not make worse — the file exists to let someone
//! narrow or widen a sweep, not to become a thing they have to write before
//! the tool works.

use binmap_core::config::{
    BenchmarkCommand, DebugInfo, LoadWorkload, Lto, OptLevel, PanicStrategy, ProjectConfig, Strip,
};
use binmap_core::error::{Error, Result};
use binmap_core::load::Network;
use toml_edit::{DocumentMut, Item};

/// The file's name, in the project root.
pub const FILE: &str = "binmap.toml";

/// Lets the Autonomous tier change the source. See `TrustTier`.
const SOURCE_PATCHES: &str = "allow_source_patches";

const SECTIONS: [&str; 7] = ["sweep", "benchmark", "test", "models", "perf", "replay", "load"];

/// What each section takes. `[load]` and `[models]` check their own.
const SETTINGS: [(&str, &[&str]); 5] = [
    (
        "sweep",
        &[
            "opt-level",
            "lto",
            "codegen-units",
            "panic",
            "strip",
            "debug",
            "overflow-checks",
            "target-cpu",
            "parallelism",
            "profile",
            "keep-build-directories",
        ],
    ),
    ("benchmark", &["program", "arguments", "samples"]),
    ("test", &["program", "arguments"]),
    ("perf", &["arguments", "seconds"]),
    ("replay", &["arguments", "seconds"]),
];

/// Load `binmap.toml` over a config, if the project has one.
///
/// Returns whether anything was read, so the interface can say "using your
/// binmap.toml" rather than leaving the user guessing whether it was found.
pub fn apply(config: &mut ProjectConfig) -> Result<bool> {
    let path = config.root.join(FILE);
    if !path.exists() {
        return Ok(false);
    }

    let text = std::fs::read_to_string(&path).map_err(|source| Error::io(&path, source))?;
    let document: DocumentMut =
        text.parse().map_err(|error| Error::Config(format!("{}: {error}", path.display())))?;

    // A misspelt section would otherwise be obeyed by doing nothing, and the
    // one that keeps code on this machine is here.
    for (section, value) in document.iter() {
        // The one setting that is in no section, so that it stands at the top
        // of the file where whoever reads it first sees it.
        if section == SOURCE_PATCHES {
            config.allow_source_patches = value.as_bool().ok_or_else(|| {
                Error::Config(format!("{FILE}: {SOURCE_PATCHES} takes true or false"))
            })?;
            continue;
        }
        if !SECTIONS.contains(&section) {
            return Err(Error::Config(format!(
                "{FILE}: there is no section `{section}`. They are: {}",
                SECTIONS.join(", ")
            )));
        }
    }

    // A misspelt setting would otherwise leave the default in force without a
    // word, and the results would read as if it had been taken.
    for (section, known) in SETTINGS {
        let Some(table) = document.get(section).and_then(Item::as_table_like) else { continue };
        if let Some((key, _)) = table.iter().find(|(key, _)| !known.contains(key)) {
            return Err(Error::Config(format!(
                "{FILE}: [{section}] has no setting `{key}`. They are: {}",
                known.join(", ")
            )));
        }
    }

    if let Some(models) = document.get("models") {
        let wrong = || {
            Error::Config(format!(
                "{FILE}: [models] takes one setting, allow-cloud = true or false"
            ))
        };
        for (key, value) in models.as_table_like().ok_or_else(wrong)?.iter() {
            match (key, value.as_bool()) {
                ("allow-cloud", Some(allowed)) => config.allow_cloud_models = allowed,
                _ => return Err(wrong()),
            }
        }
    }

    if let Some(test) = document.get("test").and_then(Item::as_table) {
        let program = test
            .get("program")
            .and_then(Item::as_str)
            .ok_or_else(|| Error::Config(format!("{FILE}: [test] needs a `program`")))?;
        let arguments = match test.get("arguments") {
            Some(arguments) => strings(arguments, "test")?,
            None => Vec::new(),
        };
        config.test_command =
            Some(BenchmarkCommand { program: program.to_string(), arguments, samples: 1 });
    }

    if let Some(sweep) = document.get("sweep").and_then(Item::as_table) {
        let mut matrix = config.matrix.clone();
        let wrong =
            |key: &str, takes: &str| Error::Config(format!("{FILE}: [sweep] {key} takes {takes}"));
        read_axis(sweep, "opt-level", &mut matrix.opt_level, opt_level)?;
        read_axis(sweep, "lto", &mut matrix.lto, lto)?;
        read_axis(sweep, "panic", &mut matrix.panic, panic_strategy)?;
        read_axis(sweep, "strip", &mut matrix.strip, strip)?;
        read_axis(sweep, "debug", &mut matrix.debug, debug_info)?;

        if let Some(values) = sweep.get("codegen-units").and_then(Item::as_array) {
            matrix.codegen_units = values
                .iter()
                .map(|v| v.as_integer().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0))
                .collect::<Option<_>>()
                .ok_or_else(|| wrong("codegen-units", "whole numbers above 0"))?;
        }
        if let Some(values) = sweep.get("overflow-checks").and_then(Item::as_array) {
            matrix.overflow_checks = values
                .iter()
                .map(|v| v.as_bool())
                .collect::<Option<_>>()
                .ok_or_else(|| wrong("overflow-checks", "true or false"))?;
        }
        if let Some(values) = sweep.get("target-cpu").and_then(Item::as_array) {
            matrix.target_cpu =
                values.iter().filter_map(|v| v.as_str()).map(str::to_string).collect();
        }
        config.matrix = matrix;
    }

    if let Some(benchmark) = document.get("benchmark").and_then(Item::as_table) {
        let program = benchmark
            .get("program")
            .and_then(Item::as_str)
            .ok_or_else(|| Error::Config(format!("{FILE}: [benchmark] needs a `program`")))?;
        let arguments = benchmark
            .get("arguments")
            .and_then(Item::as_array)
            .map(|values| {
                values.iter().filter_map(|v| v.as_str()).map(str::to_string).collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let samples = benchmark
            .get("samples")
            .and_then(Item::as_integer)
            .map(|n| n.max(3) as u32)
            .unwrap_or(10);
        config.benchmark =
            Some(BenchmarkCommand { program: program.to_string(), arguments, samples });
    }

    if let Some(perf) = document.get("perf").and_then(Item::as_table) {
        if let Some(arguments) = perf.get("arguments") {
            config.perf.arguments = strings(arguments, "perf")?;
        }
        if let Some(value) = perf.get("seconds") {
            config.perf.seconds = seconds(value, "perf", 600)?;
        }
    }

    if let Some(replay) = document.get("replay").and_then(Item::as_table) {
        if let Some(arguments) = replay.get("arguments") {
            config.replay.arguments = Some(strings(arguments, "replay")?);
        }
        if let Some(value) = replay.get("seconds") {
            config.replay.seconds = seconds(value, "replay", 3600)?;
        }
    }

    if let Some(load) = document.get("load").and_then(Item::as_table) {
        read_load(load, &mut config.load)?;
    }

    if let Some(keep) =
        document.get("sweep").and_then(|s| s.get("keep-build-directories")).and_then(Item::as_bool)
    {
        config.keep_build_directories = keep;
    }

    if let Some(profile) =
        document.get("sweep").and_then(|s| s.get("profile")).and_then(Item::as_str)
    {
        config.profile = profile.to_string();
    }

    if let Some(parallelism) =
        document.get("sweep").and_then(|s| s.get("parallelism")).and_then(Item::as_integer)
    {
        config.parallelism = parallelism.max(1) as usize;
    }

    Ok(true)
}

fn read_load(table: &toml_edit::Table, load: &mut LoadWorkload) -> Result<()> {
    let wrong =
        |key: &str, wants: &str| Error::Config(format!("{FILE}: [load] {key} must be {wants}"));
    for (key, value) in table {
        let number = |least: i64, most: i64| {
            value
                .as_integer()
                .filter(|n| (least..=most).contains(n))
                .map(|n| n as u32)
                .ok_or_else(|| wrong(key, &format!("between {least} and {most}")))
        };
        match key {
            "folder" => {
                let folder = value.as_str().ok_or_else(|| wrong(key, "a folder"))?;
                load.folder = Some(folder.into());
            }
            "page" => {
                let page = value.as_str().filter(|page| page.starts_with('/'));
                load.page = page.ok_or_else(|| wrong(key, "a path that starts with /"))?.into();
            }
            "network" => {
                let named = Network::ALL.into_iter().find(|n| Some(n.name()) == value.as_str());
                load.network = named.ok_or_else(|| wrong(key, "slow-4g, fast-4g or local"))?;
            }
            "cpu" => load.cpu = number(1, 20)?,
            // Fewer have no middle half to speak of.
            "loads" => load.loads = number(5, 100)? as usize,
            "limit-ms" => load.limit_ms = Some(number(1, 600_000)?),
            _ => return Err(Error::Config(format!("{FILE}: [load] has no setting `{key}`"))),
        }
    }
    Ok(())
}

/// Refused rather than skipped: dropping the one that is not a string would
/// run a different command than the one written.
fn strings(item: &Item, section: &str) -> Result<Vec<String>> {
    item.as_array()
        .and_then(|values| values.iter().map(|v| v.as_str().map(str::to_string)).collect())
        .ok_or_else(|| {
            Error::Config(format!("{FILE}: [{section}] arguments must be a list of strings"))
        })
}

fn seconds(item: &Item, section: &str, most: u32) -> Result<u32> {
    item.as_integer()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=most).contains(n))
        .ok_or_else(|| {
            Error::Config(format!("{FILE}: [{section}] seconds must be between 1 and {most}"))
        })
}

/// Read one axis, refusing a value we do not recognise rather than dropping it.
///
/// Silently ignoring `opt-level = ["fast"]` would sweep a matrix the user did
/// not ask for and report results they would reasonably read as covering it.
fn read_axis<T>(
    table: &toml_edit::Table,
    key: &str,
    axis: &mut Vec<T>,
    parse: fn(&str) -> Option<T>,
) -> Result<()> {
    let Some(values) = table.get(key).and_then(Item::as_array) else {
        return Ok(());
    };

    let mut parsed = Vec::new();
    for value in values.iter() {
        // Both `lto = [false, "fat"]` and `opt-level = [3, "s"]` are natural to
        // write, so a number or a boolean is accepted where a name is.
        let spelling = value
            .as_str()
            .map(str::to_string)
            .or_else(|| value.as_integer().map(|n| n.to_string()))
            .or_else(|| value.as_bool().map(|b| b.to_string()))
            .ok_or_else(|| {
                Error::Config(format!("{FILE}: [sweep] {key} has a value that is not a name"))
            })?;

        parsed.push(parse(&spelling).ok_or_else(|| {
            Error::Config(format!("{FILE}: [sweep] {key} does not accept `{spelling}`"))
        })?);
    }
    *axis = parsed;
    Ok(())
}

fn opt_level(value: &str) -> Option<OptLevel> {
    Some(match value {
        "0" => OptLevel::Zero,
        "1" => OptLevel::One,
        "2" => OptLevel::Two,
        "3" => OptLevel::Three,
        "s" => OptLevel::Size,
        "z" => OptLevel::SizeNoLoopVec,
        _ => return None,
    })
}

fn lto(value: &str) -> Option<Lto> {
    Some(match value {
        "false" | "off" => Lto::Off,
        "thin" => Lto::Thin,
        "fat" | "true" => Lto::Fat,
        _ => return None,
    })
}

fn panic_strategy(value: &str) -> Option<PanicStrategy> {
    Some(match value {
        "unwind" => PanicStrategy::Unwind,
        "abort" => PanicStrategy::Abort,
        "immediate-abort" => PanicStrategy::ImmediateAbort,
        _ => return None,
    })
}

fn strip(value: &str) -> Option<Strip> {
    Some(match value {
        "none" | "false" => Strip::None,
        "debuginfo" => Strip::Debuginfo,
        "symbols" | "true" => Strip::Symbols,
        _ => return None,
    })
}

fn debug_info(value: &str) -> Option<DebugInfo> {
    Some(match value {
        "0" | "false" => DebugInfo::None,
        "line-tables-only" => DebugInfo::LineTablesOnly,
        "1" | "limited" => DebugInfo::Limited,
        "2" | "true" | "full" => DebugInfo::Full,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use binmap_core::config::SweepMatrix;

    fn config_with(contents: &str) -> (tempfile::TempDir, ProjectConfig) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        std::fs::write(directory.path().join(FILE), contents).unwrap();
        let config = ProjectConfig::new(directory.path());
        (directory, config)
    }

    #[test]
    fn a_project_without_the_file_keeps_the_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = ProjectConfig::new(directory.path());
        let defaults = config.matrix.clone();
        assert!(!apply(&mut config).unwrap());
        assert_eq!(config.matrix, defaults);
    }

    #[test]
    fn how_a_page_is_loaded_can_be_set_and_has_no_limit_until_it_is() {
        let (_d, mut config) = config_with("[load]\nfolder = \"docs\"\nnetwork = \"fast-4g\"\n");
        assert!(apply(&mut config).unwrap());
        assert_eq!(config.load.folder.as_deref(), Some("docs".as_ref()));
        assert_eq!((config.load.network, config.load.limit_ms), (Network::Fast4g, None));

        for wrong in ["network = \"3g\"", "loads = 1", "page = \"about\"", "limit = 5"] {
            let (_d, mut config) = config_with(&format!("[load]\n{wrong}\n"));
            assert!(apply(&mut config).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_project_can_keep_its_code_on_this_machine_and_a_typo_is_not_consent() {
        let (_d, mut config) = config_with("[models]\nallow-cloud = false\n");
        assert!(config.allow_cloud_models);
        apply(&mut config).unwrap();
        assert!(!config.allow_cloud_models);

        for typo in ["[model]\nallow-cloud = false\n", "[models]\nallow_cloud = false\n"] {
            let (_d, mut config) = config_with(typo);
            assert!(apply(&mut config).is_err(), "{typo}");
        }
    }

    #[test]
    fn a_test_command_can_be_declared() {
        let (_d, mut config) =
            config_with("[test]\nprogram = \"cargo\"\narguments = [\"nextest\", \"run\"]\n");
        apply(&mut config).unwrap();
        let test = config.test_command.unwrap();
        assert_eq!((test.program.as_str(), test.arguments.len()), ("cargo", 2));
    }

    #[test]
    fn what_a_recording_is_given_can_be_set() {
        let (_d, mut config) =
            config_with("[replay]\narguments = [\"--in\", \"a b\"]\nseconds = 20\n");
        assert!(apply(&mut config).unwrap());
        assert_eq!(config.replay.arguments.unwrap(), ["--in", "a b"]);
        assert_eq!(config.replay.seconds, 20);

        let (_d, mut config) = config_with("[replay]\nseconds = 0\n");
        assert!(apply(&mut config).is_err(), "a run stopped at once records nothing");
    }

    #[test]
    fn an_axis_can_be_narrowed_or_widened() {
        let (_d, mut config) =
            config_with("[sweep]\nopt-level = [\"3\", \"z\"]\noverflow-checks = [false, true]\n");
        assert!(apply(&mut config).unwrap());
        assert_eq!(config.matrix.opt_level, vec![OptLevel::Three, OptLevel::SizeNoLoopVec]);
        assert_eq!(config.matrix.overflow_checks, vec![false, true]);
        // Axes the file did not mention are untouched.
        assert_eq!(config.matrix.lto, SweepMatrix::default().lto);
    }

    #[test]
    fn numbers_and_booleans_are_accepted_where_names_are() {
        // `lto = [false, "fat"]` and `opt-level = [3, "s"]` are both natural to
        // write, and refusing either would be pedantry.
        let (_d, mut config) =
            config_with("[sweep]\nopt-level = [3, \"s\"]\nlto = [false, \"fat\"]\n");
        apply(&mut config).unwrap();
        assert_eq!(config.matrix.opt_level, vec![OptLevel::Three, OptLevel::Size]);
        assert_eq!(config.matrix.lto, vec![Lto::Off, Lto::Fat]);
    }

    #[test]
    fn a_value_we_do_not_recognise_is_refused_and_named() {
        // Dropping it silently would sweep a matrix the user did not ask for
        // and report results they would read as covering it.
        let (_d, mut config) = config_with("[sweep]\nopt-level = [\"fast\"]\n");
        let error = apply(&mut config).unwrap_err().to_string();
        assert!(error.contains("opt-level"), "{error}");
        assert!(error.contains("fast"), "{error}");
    }

    #[test]
    fn a_misspelt_setting_is_refused_in_every_section() {
        for wrong in [
            "[sweep]\nopt_level = [\"s\"]\n",
            "[sweep]\ncodegen-units = [\"one\"]\n",
            "[sweep]\noverflow-checks = [1]\n",
            "[benchmark]\nprogram = \"a\"\nargs = []\n",
            "[test]\nprogram = \"a\"\nargs = []\n",
            "[perf]\nsecond = 5\n",
            "[replay]\nsecond = 5\n",
            "[load]\npages = \"/\"\n",
        ] {
            let (_d, mut config) = config_with(wrong);
            assert!(apply(&mut config).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_project_that_ships_from_a_custom_profile_can_say_so() {
        let (_d, mut config) = config_with("[sweep]\nprofile = \"dist\"\n");
        apply(&mut config).unwrap();
        assert_eq!(config.profile, "dist");
    }

    #[test]
    fn a_project_that_says_nothing_sweeps_release() {
        let (_d, mut config) = config_with("[sweep]\nopt-level = [\"3\"]\n");
        apply(&mut config).unwrap();
        assert_eq!(config.profile, "release");
    }

    #[test]
    fn a_benchmark_is_read_and_never_invented() {
        let (_d, mut config) = config_with(
            "[benchmark]\nprogram = \"{artifact}\"\narguments = [\"--bench\"]\nsamples = 20\n",
        );
        apply(&mut config).unwrap();
        let benchmark = config.benchmark.expect("declared");
        assert_eq!(benchmark.program, "{artifact}");
        assert_eq!(benchmark.arguments, ["--bench"]);
        assert_eq!(benchmark.samples, 20);

        // And a project that declares none still has none.
        let (_d, mut bare) = config_with("[sweep]\n");
        apply(&mut bare).unwrap();
        assert!(bare.benchmark.is_none());
    }

    #[test]
    fn a_benchmark_with_no_program_says_so() {
        let (_d, mut config) = config_with("[benchmark]\nsamples = 10\n");
        let error = apply(&mut config).unwrap_err().to_string();
        assert!(error.contains("needs a `program`"), "{error}");
    }

    #[test]
    fn malformed_toml_names_the_file() {
        let (_d, mut config) = config_with("[sweep\nopt-level = ");
        let error = apply(&mut config).unwrap_err().to_string();
        assert!(error.contains(FILE), "{error}");
    }
}
