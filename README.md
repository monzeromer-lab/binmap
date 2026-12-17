# Binmap

A source-aware artifact analysis tool for Rust. One GPUI desktop application,
Linux x86-64.

Build-profile advice is folklore until somebody measures it on the code in
front of them. Binmap builds your crate across the profile matrix — opt-level,
lto, codegen-units, panic, strip, overflow-checks — measures size, runtime and
build time for each, verifies every one against your own tests, and derives the
Pareto frontier over what it measured.

**Status: Phases 0, 1, 2, 3 and 4 pass their own acceptance criteria, measured
by the harness. Parts of the plan are not built, and
[they are listed below](#what-is-not-built).**

| | Backend | What it does |
|---|---|---|
| Phase 0–1 | Rust | Configuration sweeps, size attribution, monomorphization, collapse strategies |
| Phase 1.5 | JS/TS | Source maps, bundler metadata, three-number size, per-chunk initial load |
| Phase 2 | Rust | Core dumps, CFI unwinding across modules, crash classification; an MCP server |
| Phase 2.5 | C# | What a native program is made of, why an item is in it, and trim and AOT warnings. The last two from the harness only |
| Phase 3.5 | C# | Partly: what a published program is made of, what each other way to publish it would save and cost, where its time goes, and what it crashed on |
| Phase 3 | all | Sampling, flamegraphs, differential profiling, V8 profiles |
| Phase 4 | Rust | Records a crash in gdb and follows the bad value back to the line that set it |
| Beyond the plan | any built page | How long it takes to load in Chrome, and what on |

```
Phase 1   PASS  top three generics identified · 25.0% smaller · grounding 1.000
Phase 2   PASS  correct line in top three for 90% (needs 70%)
                deterministic layer symbolized 99% of frames (needs 95%)
Phase 3   PASS  responsible function in top three for 100% (needs 70%)
Phase 4   PASS  the line that set the bad value named for 65% (needs 60%)
```

**What has and has not met real artifacts.** Everything Rust, JavaScript and
TypeScript is tested against output from real toolchains — cargo, esbuild,
gdb, node. So is what a published C# program is made of: .NET's own reader
gives the same size for every type in the SDK's assemblies, and for every type
in what the native compiler says it made. The size it gives each function fits
the program's own symbols, for all 15,585 in two programs. Where a C# program's
time goes is held against its own clock: five kinds of work, each within five
points of the share the program says it took. Where one crashed is held against
what .NET prints as it happens, on the same lines in the same order for six
kinds of crash, with a stack overflow and one that stops itself besides. Both are
done again with programs that were compiled before they ran, and the crashes with
three kinds of single file. It was all done with
SDK 10.0.405 on Linux, and no other version of the native compiler has been
tried.

**Phase 4's 65% is on our own programs.** The twenty crashes in
`corpus/culprit` and the search that solves them were written by the same
hand, so expect less from a program neither has met. It records with gdb and
not `rr`, which needs a kernel setting only root can change: the crash is run
again thousands of times slower, the last five million instructions are kept,
and a line that set a value to what it already was is passed by.

**On the web, size is three numbers.** Raw bytes are nearly irrelevant to a
web user; what costs them latency is what crosses the network, and the two do
not move together. On this repository's own corpus, code splitting removes 106
raw bytes and *adds* 10 transfer bytes, because two chunks means two
compression contexts. Every measurement records the gzip level and brotli
quality that produced it, and the sweep names every configuration where the
raw and transfer rankings disagree.

**Profiling needs no elevated permissions.** `perf` wants
`kernel.perf_event_paranoid ≤ 1`; binmap's sampler profiles a process it
spawned itself, so it works wherever you can run the program. `binmap-eval
ready` reports what your machine can do and the exact command for what it
cannot.

The model layer is real but optional. A reasoning loop drives any
OpenAI-compatible provider, including a local runner, and it will not run a
tool until the model has said what it believes and what would refute it.
Claude, OpenAI, DeepSeek, Kimi and Z.ai are table entries over two wire
shapes. **Every analysis works with no model at all**, which is why "None" is listed in the reasoner picker beside the others
rather than hidden in settings — and why the entire test suite runs on the null
backend.

Each criterion is measured rather than asserted, on every CI run:

```
cargo run --release -p binmap-eval -- acceptance1 corpus/stress
cargo run --release -p binmap-eval -- acceptance2
cargo run --release -p binmap-eval -- acceptance3
cargo run --release -p binmap-eval -- acceptance4
```

And the web backend runs against two corpus projects, one clean and one
deliberately badly configured with real npm packages:

```
cargo run --release -p binmap-eval -- web corpus/web-heavy
```

## What is not built

The plan asks for these and they are not here.

- **C#.** A published program is measured however it was published, and the ways
  to publish it are compared, in the application too. A native one is measured
  if it was published with `-p:IlcGenerateMstatFile=true`, by the code of each
  type. Its names and constants are one area, because the compiler packs them
  together. The settings tried on a native program are the three that made a real
  one smaller, each alone and all together. Comparing does not run the program
  unless you [say how](#configuring-the-rest), and downloads nothing, so a way that needs a
  package you do not have is reported as that. Why something is in a native
  program, and a build log's warnings, are read from the harness only. Where the
  time goes is for a program that .NET runs, as you published it; a native one is
  refused. Time that .NET spends on itself is one line, because its libraries
  name nothing, and a method that was put inside its caller is counted there. A
  crash is read from the core dump .NET writes with `DOTNET_DbgEnableMiniDump=1`:
  the error, the errors around it and every call, but not what the variables
  held. That needs .NET 10. A program that carries .NET inside its one file needs
  `DOTNET_DbgMiniDumpType=4` as well, because .NET writes no smaller dump of it, and
  none at all when it ran out of stack. A native program is read from the core dump
  Linux saves after `ulimit -c unlimited`, with the `.dbg` file beside it that
  publishing puts there. It writes down its own error, in 8 KB: with more than that,
  only the first ten calls of each are there. After a stack overflow or
  `Environment.FailFast` the calls have the names the compiler gave them. Where that
  wrote no line down, which is so for failed checks of an index, there is none, and
  the report says where to look.
  Native programs for Windows and macOS are refused.
- **Web builds by anything but esbuild, Vite and webpack.** Sizes are read from
  an esbuild metafile or from source maps, whoever wrote them. Trying other
  settings needs a build script that calls one of the three directly; a
  framework whose plugin puts the build where it likes is refused. For Vite the
  target, minifying and a source map written into the file are tried, and
  nothing else its settings file can say. For webpack (5 and later, one build
  and not several) it is the browsers, given as a browserslist because that is
  what Babel and the like go by, a source map written into the file, and
  production mode where the script asks for development. A build webpack makes
  for older browsers is read back, and is no use if it has code they cannot
  read. What is read is the syntax: a function those browsers lack, which needs
  a polyfill, is not noticed. Vite and esbuild read no browserslist, so
  something a project adds that does, such as Autoprefixer, goes on using the
  project's own.
- **Writing a change for you.** A change to the source that somebody else wrote
  can be tried: `binmap-eval patch <project> <change.diff>` builds and tests a
  copy without it and with it, and says what it did to the size, and to the
  speed where `binmap.toml` has a benchmark. With `--make`, and
  `allow_source_patches = true` at the top of `binmap.toml`, one that passed
  with its tests run is made in the project. Nothing writes such a change,
  nothing opens a pull request with it, and it is for Rust only. The
  application tries one too (Try a change, under the list) and shows all of it
  before anything in it is run. It does not make it: it gives you the command
  that does.
- **Agents over ACP.** The message shapes are there; nothing starts an agent.
  An agent can reach Binmap the other way, over MCP.
- **Keys anywhere but a Linux keyring.** A model's key is kept in the desktop's
  keyring (`binmap-eval keys`, or Keys in the Ask panel), or read from the
  environment. Tested with GNOME's keyring and not with KDE's. How a key ends,
  four characters, is filed beside it and can be read without unlocking.
- **In a crash:** a value the compiler dropped is worked out from the
  instructions where only one answer is possible, and marked ◈ with the ones it
  follows from. That covers what a caller passed, and what was overwritten with
  a copy left on the stack. It stops where two paths meet, and in code rustc did
  not compile, so many are still reported as optimised away. A recording can be followed back from the bad value, or through
  every change to one variable you choose, and not stepped through freely. gdb
  17.1 does not record a few instructions, so a value that passed through one,
  such as `popcnt` or `bsf`, can be lost on the way back.
- **In a profile:** no hardware counters, so no cache or branch misses.
- **Pictures of every state.** `scripts/pictures.sh` draws twenty-seven
  pages with made-up results and compares each with the picture kept of it: a
  few of them failing, running or empty, and five in the smallest window.
  Hovering, scrolling and larger windows are not compared.

## What it will not do

**It will not tell you something it did not measure.** Every claim carries its
evidence — the command, its arguments, the verbatim output and a digest — and a
finding cannot be constructed without at least one. The three provenances are
distinct and never paraphrased:

| | Means | Ceiling |
|---|---|---|
| ● Measured | A tool ran | Certain |
| ◈ Derived | A named rule of ours concluded it from measured inputs | High |
| ◆ Inferred | A model concluded it, under the finding gate | Probable |

**It will not report noise as a win.** The machine's noise floor is measured
once by timing one unchanged binary repeatedly. A difference inside it is
reported inconclusive — never coloured green, and never allowed to decide which
configuration you are shown.

**It will not touch your `Cargo.toml` or your `target/` directory** during a
sweep. Configurations reach cargo as environment variables, and every build goes
into Binmap's own directory. Writing a configuration into your manifest is a
separate act behind the Tune tier, and it refuses a configuration whose tests
failed however good its size looked.

**It will not hide a candidate that failed.** A rejected configuration stays in
the table, greyed, with the gate that rejected it named. A near miss is
informative.

**It will not present an inferred size as a measured one.** ELF symbol sizes
are frequently zero, so some are derived from the next symbol's address — only
ever within one section. What fraction of an attribution rests on that is shown
beside the numbers, not in a footnote.

## Running it

```bash
cargo run --release -p binmap -- path/to/your/crate
```

The path may be a Rust project or a web one. Nothing is measured until you ask.
What has been measured becomes one list, in one order: broken, then slower,
then what could be better. Reopening a project restores it.

A session exported with `Ctrl E` opens the same way, from the start page or by
its path. It shows what was measured and by which commit, and nothing can be
run or changed from it: there is a file and no project.

A crash is read out of a core dump: the calls, what each was holding, what a
panic said, and the instructions each call had reached. Those come from
`objdump`, and a page without it says so. The values need a build with `debug = 2`; one without says so.
They are pieces of the program's memory, so none of them goes into an export
or to a model. A panic's message does, with anything that looks like a
credential taken out.

**To do** is that list. **Browse** is a map of the program by size, by time, or
by what a crash passed through. The Summary says where it stands and what
changed.

Keyboard: `Ctrl K` finds or does anything, the arrow keys move through the
list, `Escape` closes or cancels. Every action the interface offers is under
`Ctrl K`; a control that exists only as a click is a bug.

## Configuring a sweep

Optional. Without it you get a sensible default matrix of 96 configurations.

```toml
# binmap.toml, in your project root
[sweep]
opt-level = ["3", "s", "z"]
lto = [false, "thin", "fat"]
overflow-checks = [false, true]
parallelism = 4

# Runtime is only an objective if you declare how to measure it.
# {artifact} is substituted with the binary each configuration produced.
[benchmark]
program = "{artifact}"
arguments = ["--bench"]
samples = 10
```

`panic = ["abort", "immediate-abort"]` also tries building the standard library
again without the code that words a panic. On one small program here that took
the file from 287 kB to 23 kB. It is never tried unless you ask. It needs nightly with
`rust-src`, cargo downloads what the standard library is built from the first
time, and the program then dies without a message. `Cargo.toml` cannot hold all
of it, so Binmap gives you the command instead of writing it.

An axis value Binmap does not recognise is refused by name rather than dropped:
sweeping a matrix you did not ask for and reporting results you would read as
covering it is worse than refusing to start.

## Configuring the rest

Also optional, and in the same file.

```toml
# What to run when measuring speed.
[perf]
arguments = ["build"]
seconds = 20
# For a web project these are what Node is given, and it has to end by itself:
# arguments = ["bench.js"]

# What to run when recording a crash. Otherwise what the core dump was given.
[replay]
arguments = ["bad-input.txt"]
seconds = 300

# What to load, and as if on what. These are the defaults.
[load]
folder = "dist"        # otherwise where the bundler puts it
page = "/"
network = "slow-4g"    # or "fast-4g", "local"
cpu = 4                # times slower
loads = 9
# limit-ms = 2500      # off unless set: no two loads take the same time
```

Two more settings are for the gates and for the model:

```toml
# How your tests are run. Otherwise `cargo test --release`.
[test]
program = "cargo"
arguments = ["nextest", "run", "--release"]
# For C# this is run on each way to publish that worked, with the folder it is
# in as BINMAP_PUBLISHED. Without it Binmap starts none of them. Such as:
# program = "sh"
# arguments = ["-c", "\"$BINMAP_PUBLISHED/Shop\" --version"]

# Off unless set: a question to a cloud model sends it the names of your
# functions and the figures measured about them.
[models]
allow-cloud = true
```

A section or a setting Binmap does not know is refused by name.

Each analysis has a command that needs no window: `binmap-eval profile`,
`replay` and `load`. `replay --watch total` lists every change to a variable
instead of following the bad value. `load` blocks every server but its own, so nothing leaves your machine,
and lists what the page asked others for.

## The gates

Every configuration is verified before it is offered, **under its own profile**
— not against a fixed build.

| Gate | Passes when |
|---|---|
| `Builds` | The build succeeds |
| `TestsPass` | Your test suite passes |
| `NoNewWarnings` | It adds no warnings the baseline did not have |
| `SizeNotWorse` | The size change is measured and recorded — in either direction |
| `BenchmarkNotWorse` | No significant regression against the measured noise floor |
| `MiriClean` | Sanitizers are clean, when unsafe is touched |

`SizeNotWorse` asks whether the cost is *known*, not whether it is zero: a
configuration chosen for runtime may cost bytes, out loud.

`MiriClean` carries a caveat on the pass itself where a project makes
substantial foreign-function calls. A clean run says much less there than it
sounds, and a tool implying otherwise is misleading you about safety.

## Requirements

Linux x86-64 and a Rust toolchain. Everything else is optional and the
app's This computer page says what each missing thing costs, with the command
that fixes it:

- To build it: the headers of fontconfig, Wayland, xkbcommon and xcb.
  `.github/workflows/ci.yml` has the packages' names for Ubuntu.
- `hyperfine` — runtime measurement. Without it runtime is not an objective.
- `bloaty` — a cross-check on size attribution.
- `miri` — the sanitizer gate.
- `gdb` — following a crash back to the line that set the bad value. It cannot
  record a C library built for newer processors, as in Ubuntu's `amd64v3`
  packages, and Binmap says so when it meets one.
- Chrome or Chromium — load time.

## Development

```bash
cargo test --workspace      # no model calls
cargo clippy --workspace --all-targets
cargo deny check bans       # the architectural boundary, enforced
```

`binmap-eval` is a development-only harness — never packaged, never a supported
surface. Every acceptance criterion is measured through it rather than through
the interface, because an engine feature that cannot be exercised without a
window is a layering violation.

```bash
cargo run --release -p binmap-eval -- doctor corpus/tiny
cargo run --release -p binmap-eval -- targets corpus/tiny
cargo run --release -p binmap-eval -- sweep corpus/generics --jobs 4
cargo run --release -p binmap-eval -- size corpus/stress
cargo run --release -p binmap-eval -- diff before/app after/app --own myapp
cargo run --release -p binmap-eval -- acceptance corpus/tiny
```

`corpus/` holds the reference projects, each there to make one claim testable.
[corpus/README.md](corpus/README.md) says which.

### Layout

| Crate | Responsibility |
|---|---|
| `binmap-core` | Types, the Finding and Evidence model, backend traits, the `Engine` facade |
| `binmap-verify` | The gate harness |
| `binmap-measure` | Size, sections, hyperfine, significance, the Pareto frontier |
| `binmap-binary` | ELF symbol tables, demangling, attribution, diffing, DWARF |
| `binmap-crash` | Core dumps, unwinding, reconstructed values, crash classification |
| `binmap-perf` | The sampler, flamegraphs, what got slower |
| `binmap-replay` | Recording in gdb, and the search back for the line at fault |
| `binmap-web` | Source maps, bundler metadata, the web sweep, load time in Chrome |
| `binmap-dotnet` | What a published C# program is made of, the ILC dependency graph, trim and AOT warnings |
| `binmap-agent` | The tool registry, the model loop, the finding gate, the MCP server |
| `binmap-build` | Cargo integration, the sweep, the environment probe, the engine |
| `binmap-session` | `binmap.json`, redaction, import |
| `binmap-gui` | The GPUI application — the only product surface |
| `binmap-eval` | The headless harness. Development only |

`binmap-gui` may depend on `binmap-core` and `binmap-session` and nothing else.
The interface may not compute, and `cargo deny check bans` is what holds that
rather than convention.

## Licence

MIT or Apache-2.0, at your option.
