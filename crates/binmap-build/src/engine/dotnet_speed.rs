//! Where a C# program spends its time.
//!
//! Orchestration only: the sampling is `binmap-perf`'s, and what .NET and the
//! debug files say about the code is read by `binmap-dotnet`.

use super::Inner;
use super::profile::workload_arguments;
use binmap_core::config::ProjectConfig;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EventSink, RunId};
use binmap_core::evidence::EvidenceId;
use binmap_core::profile::{ProfileReport, Unmeasured};
use binmap_core::traits::Target;
use binmap_crash::symbolize::{Location, Resolved};
use binmap_dotnet::ask;
use binmap_dotnet::compiled::Compiled;
use binmap_dotnet::pdb::{self, Lines};
use binmap_dotnet::project::discover;
use binmap_dotnet::published::{Runs, runs};
use binmap_dotnet::trace::{self, Method, Trace};
use binmap_perf::managed::Files;
use binmap_perf::report::assemble_with;
use binmap_perf::resolve::Resolver;
use binmap_perf::sampler::{Capture, Plan, Workload, capture_managed};
use binmap_perf::{Profile, Stack, managed};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What time is under that .NET spent on itself.
const RUNTIME: &str = ".NET itself [libcoreclr.so]";
/// A program that brings .NET along in its one file.
const INSIDE: &str = ".NET itself, in the program's file";
const COMPILER: &str = ".NET's compiler [libclrjit.so]";
/// Short pieces .NET makes while it runs, such as what keeps the collector
/// told of each stored reference. Nothing says which is which.
const HELPERS: &str = "a helper .NET made";

impl Inner {
    /// Run what was published, and see where its time goes.
    pub(super) fn published_profile(
        &self,
        run: &RunId,
        target: &Target,
        config: &ProjectConfig,
        plan: Plan,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<(ProfileReport, EvidenceId)> {
        let absolute = |path: &Path| path.canonicalize().map_err(|source| Error::io(path, source));
        let root = absolute(&config.root)?;
        let project = discover(&root)
            .into_iter()
            .find(|project| absolute(&target.manifest).is_ok_and(|it| project.manifest == it))
            .ok_or_else(|| Error::Other(format!("{} is no longer here", target.name)))?;
        let started = runs(&project)?;
        let folder = config.target_directory.join("profile");
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).map_err(|source| Error::io(&folder, source))?;
        let written = absolute(&folder)?.join("methods.nettrace");

        let given = workload_arguments(config, &target.name);
        let workload = Workload {
            program: started.program.clone(),
            arguments: started.arguments.iter().chain(&given).cloned().collect(),
            environment: trace::environment(&written),
            directory: Some(root.clone()),
        };
        let asked = |process| ask::compiled(process, Duration::from_secs(20)).ok();
        let (mut sampled, pending) =
            self.sample(run, target, &workload, events, cancellation, &|see| {
                capture_managed(&workload, plan, &asked, see)
            })?;
        let itself = std::fs::read(&written).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&folder);

        let said = sampled.said.take().unwrap_or_default();
        let parts: Vec<&[u8]> = [&itself, &said]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(Vec::as_slice)
            .collect();
        let methods = match trace::read(&parts) {
            Ok(methods) => methods,
            Err(why) => {
                let why = format!(
                    "{} ran, and .NET did not say what it compiled, so the time cannot be put to \
                     any method: {why}",
                    target.name
                );
                self.runner.store().complete(pending, why.clone(), -1);
                return Err(Error::Other(why));
            }
        };
        let ranges: Vec<_> =
            methods.methods.iter().map(|method| (method.start, method.size)).collect();
        let files = managed::walk(&mut sampled, &ranges);

        let resolver = Resolver::for_profile(&sampled.profile, &sampled.modules);
        let names = Names::new(&methods, &started, &root, (&resolver, &files), &sampled.profile);
        let once = once_each(&sampled.profile, &methods, &names);
        let sampled = Capture { profile: once, ..sampled };
        let context = self.context(target, &given, "as it was published".into(), config);
        let mut report = assemble_with(
            &sampled,
            plan,
            &context,
            &|address| names.resolve(address),
            &|function| names.yours.contains(function),
        );
        report.unmeasured.push(Unmeasured {
            metric: "Methods that were put inside others".into(),
            because: "When .NET compiles a small method into the one that calls it, it does not \
                      say so here. The time is under the caller, at the line of the call."
                .into(),
        });
        if names.no_lines > 0 {
            report.unmeasured.push(Unmeasured {
                metric: "Lines".into(),
                because: format!(
                    "{} of your assemblies came with no .pdb file that Binmap reads, so its time \
                     is by method only. Publishing with -p:DebugType=portable makes one.",
                    names.no_lines
                ),
            });
        }
        if names.unplaced > 0 {
            report.unmeasured.push(Unmeasured {
                metric: "Lines of some methods".into(),
                because: format!(
                    "Nothing Binmap reads says where the code of {} of your methods came from, so \
                     their time is by method only. It was compiled when the program was published, \
                     or made while it ran.",
                    names.unplaced
                ),
            });
        }
        let evidence = self.kept_if_seen(target, &report, pending)?;
        Ok((report, evidence))
    }
}

/// What each address in a profile is.
struct Names {
    known: BTreeMap<u64, Resolved>,
    /// The functions the user wrote.
    yours: BTreeSet<String>,
    /// How many of the user's assemblies nothing gives lines for.
    no_lines: usize,
    /// How many methods in the others.
    unplaced: usize,
}

impl Names {
    fn new(
        methods: &Trace,
        started: &Runs,
        root: &Path,
        others: (&Resolver, &Files),
        profile: &Profile,
    ) -> Self {
        let beside = match started.arguments.first() {
            Some(assembly) => Path::new(assembly).parent(),
            None => started.program.parent(),
        };
        let program = started.program.file_name().and_then(|name| name.to_str()).unwrap_or("");
        let mut names =
            Self { known: BTreeMap::new(), yours: BTreeSet::new(), no_lines: 0, unplaced: 0 };
        let mut lines: BTreeMap<String, Option<Lines>> = BTreeMap::new();
        let mut places: BTreeMap<String, String> = BTreeMap::new();
        let mut before: BTreeMap<String, Option<Before>> = BTreeMap::new();
        let mut unplaced = BTreeSet::new();
        let addresses: BTreeSet<u64> =
            profile.stacks.keys().flat_map(|stack| &stack.addresses).copied().collect();
        for address in addresses {
            let Some(method) = methods.at(address) else {
                names.known.insert(address, outside(others.0, others.1, program, address));
                continue;
            };
            let name = method.name();
            let file = methods.file(method).and_then(|file| file.rsplit(['/', '\\']).next());
            let mut location =
                Location { function: Some(name.clone()), file: None, line: None, inlined: false };
            if let Some(file) = file.filter(|file| started.yours.contains(*file)) {
                names.yours.insert(name);
                let lines = lines.entry(file.to_string()).or_insert_with(|| {
                    let file = beside?.join(file).with_extension("pdb");
                    pdb::read(&std::fs::read(file).ok()?)
                });
                let origin = method.origin((address - method.start) as u32).or_else(|| {
                    let before = before.entry(file.to_string()).or_insert_with(|| {
                        Before::read(
                            std::fs::read(beside?.join(file)).ok()?,
                            file,
                            methods,
                            others.1,
                        )
                    });
                    before.as_ref()?.origin(method, address)
                });
                if lines.is_some() && origin.is_none() {
                    unplaced.insert(method.start);
                }
                let place = lines.as_ref().and_then(|lines| lines.at(method.token, origin?));
                if let Some((file, line)) = place {
                    let file =
                        places.entry(file.to_string()).or_insert_with(|| here(file, root)).clone();
                    (location.file, location.line) = (Some(file), Some(line));
                }
            }
            names.known.insert(address, Resolved { locations: vec![location] });
        }
        names.no_lines = lines.values().filter(|lines| lines.is_none()).count();
        names.unplaced = unplaced.len();
        names
    }

    fn resolve(&self, address: u64) -> Resolved {
        self.known.get(&address).cloned().unwrap_or_default()
    }
}

/// An assembly with code that was compiled when it was made.
struct Before {
    data: Vec<u8>,
    /// Where it was in memory.
    base: u64,
    /// Where its methods begin that were not compiled again.
    used: BTreeSet<u64>,
}

impl Before {
    fn read(data: Vec<u8>, name: &str, methods: &Trace, files: &Files) -> Option<Self> {
        let compiled = Compiled::read(&data)?;
        let used: Vec<&Method> =
            methods.methods.iter().filter(|method| files.at(method.start) == Some(name)).collect();
        let mut bases = used.iter().filter_map(|method| {
            method.start.checked_sub(u64::from(compiled.method(method.token)?))
        });
        // Every method says the same, or this is another build of it.
        let base = bases.next().filter(|base| bases.all(|other| other == *base))?;
        let used = used.iter().map(|method| method.start).collect();
        Some(Self { data, base, used })
    }

    fn origin(&self, method: &Method, address: u64) -> Option<u32> {
        let inside = |address: u64| u32::try_from(address.checked_sub(self.base)?).ok();
        let start = self.used.contains(&method.start).then(|| inside(method.start))??;
        Compiled::read(&self.data)?.origin(start, inside(address)?)
    }
}

/// What an address is that is in no method.
fn outside(resolver: &Resolver, files: &Files, program: &str, address: u64) -> Resolved {
    let only = |name: &str| Location {
        function: Some(name.into()),
        file: None,
        line: None,
        inlined: false,
    };
    let location = match files.at(address) {
        Some("libcoreclr.so") => only(RUNTIME),
        Some("libclrjit.so") => only(COMPILER),
        Some(file) if file == program && !files.has("libcoreclr.so") => only(INSIDE),
        Some(file) => {
            let found = resolver.resolve(address);
            if !found.is_empty() {
                return found;
            }
            only(&format!("unnamed code [{file}]"))
        }
        None => only(HELPERS),
    };
    Resolved { locations: vec![location] }
}

/// The same stacks, from the first method on, and with several calls in a row
/// inside .NET as one. How .NET was started is the same ten calls for every
/// program, and its libraries name nothing, so a tower of one name is all they
/// would show.
fn once_each(profile: &Profile, methods: &Trace, names: &Names) -> Profile {
    let name = |address: &u64| names.known.get(address)?.locations.first()?.function.as_deref();
    let mut once = Profile::new(profile.source, profile.command.clone());
    for (stack, count) in &profile.stacks {
        let mut addresses = stack.addresses.clone();
        if let Some(first) = addresses.iter().rposition(|address| methods.at(*address).is_some()) {
            addresses.truncate(first + 1);
        }
        addresses.dedup_by(|caller, called| {
            let nobodys = name(caller).is_some_and(|name| {
                [RUNTIME, INSIDE, COMPILER, HELPERS].contains(&name)
                    || name.starts_with("unnamed code [")
            });
            nobodys && name(caller) == name(called)
        });
        once.record(Stack { addresses }, *count);
    }
    once
}

/// A source file as it is called in this project. Builds that are the same
/// wherever they are made write down a folder that does not exist.
pub(super) fn here(file: &str, root: &Path) -> String {
    let path = PathBuf::from(file.replace('\\', "/"));
    if let Ok(inside) = path.strip_prefix(root) {
        return inside.display().to_string();
    }
    let parts: Vec<_> = path.components().collect();
    (0..parts.len())
        .map(|skip| parts[skip..].iter().collect::<PathBuf>())
        .find(|rest| rest.is_relative() && root.join(rest).is_file())
        .unwrap_or(path)
        .display()
        .to_string()
}
