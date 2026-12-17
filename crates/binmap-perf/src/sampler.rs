//! A sampling profiler (`F3.1`).
//!
//! `perf` needs `kernel.perf_event_paranoid ≤ 1` and this machine has 4, so
//! the design's default source is unavailable without root. But a sampling
//! profiler is not a mysterious thing: it is an unwinder run a thousand times
//! a second, and Phase 2 already built the unwinder. This stops the process
//! periodically, reads its registers, walks its stack with the same CFI code
//! the crash analyser uses, and lets it go.
//!
//! **It profiles a process it spawned itself.** `kernel.yama.ptrace_scope` is
//! 1 on most distributions, which permits tracing a descendant and forbids
//! anything else — so attaching to something already running is not available
//! and is not attempted. That is a real limitation, and the honest way to have
//! it is by construction rather than by a runtime failure.
//!
//! The cost of stopping a process to look at it is real and is why `perf`
//! exists: each sample costs two context switches and a few reads. At a
//! hundred samples a second on a program doing real work that is tolerable,
//! and a profile is an approximation anyway — but it is why the sampling rate
//! here is conservative rather than the 999Hz a hardware profiler uses.

use crate::managed::Looks;
use crate::sample::{Profile, Source, Stack};
use binmap_core::error::{Error, Result};
use binmap_crash::memory::Memory;
use binmap_crash::modules::Modules;
use binmap_crash::registers::{PtraceSlot, Registers};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A live process's memory, read through `/proc/PID/mem`.
///
/// `/proc/PID/mem` rather than `PTRACE_PEEKDATA`: peek reads a word per
/// syscall, and a stack walk reads dozens per sample. Reading the file is one
/// syscall for the whole span.
pub struct LiveMemory {
    file: std::fs::File,
    /// What the process has mapped, read once per sample from
    /// `/proc/PID/maps`.
    mapped: Vec<(u64, u64)>,
}

impl LiveMemory {
    pub fn attach(pid: i32) -> Result<Self> {
        let file = std::fs::File::open(format!("/proc/{pid}/mem")).map_err(|error| {
            Error::Other(format!("could not read process {pid}'s memory: {error}"))
        })?;
        Ok(Self { file, mapped: read_maps(pid) })
    }

    /// Re-read the mappings. A process that loads a library mid-run changes
    /// them, and a stale table rejects real return addresses.
    pub fn refresh(&mut self, pid: i32) {
        self.mapped = read_maps(pid);
    }
}

impl Memory for LiveMemory {
    fn read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        use std::os::unix::fs::FileExt;
        let mut buffer = vec![0u8; length];
        // `read_exact_at` rather than seek-then-read: the seek and the read
        // are separate syscalls, and between them the process has moved on.
        self.file.read_exact_at(&mut buffer, address).ok()?;
        Some(buffer)
    }

    fn is_mapped(&self, address: u64) -> bool {
        self.mapped.iter().any(|(start, end)| (*start..*end).contains(&address))
    }
}

/// What a process has mapped, from `/proc/PID/maps`.
fn read_maps(pid: i32) -> Vec<(u64, u64)> {
    let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) else {
        return Vec::new();
    };
    maps.lines()
        .filter_map(|line| {
            let range = line.split_whitespace().next()?;
            let (start, end) = range.split_once('-')?;
            Some((u64::from_str_radix(start, 16).ok()?, u64::from_str_radix(end, 16).ok()?))
        })
        .collect()
}

/// How often to sample, and for how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub interval: Duration,
    pub duration: Duration,
}

impl Default for Plan {
    /// A hundred samples a second for two seconds.
    ///
    /// Conservative on purpose. Each sample stops a thread, so the
    /// sampling rate is a tax on the thing being measured — a hardware
    /// profiler can afford 999Hz because it does not stop anything, and this
    /// cannot.
    fn default() -> Self {
        Self { interval: Duration::from_millis(10), duration: Duration::from_secs(2) }
    }
}

impl Plan {
    /// How many samples this asks for.
    pub fn expected_samples(&self) -> u64 {
        (self.duration.as_secs_f64() / self.interval.as_secs_f64()) as u64
    }
}

/// What to run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Workload {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
    /// Where to run it. `None` is wherever we are.
    pub directory: Option<PathBuf>,
}

/// Everything one capture saw.
#[derive(Debug)]
pub struct Capture {
    /// Stacks of threads that were on a CPU.
    pub profile: Profile,
    pub modules: Modules,
    /// What is still to be walked, where the program was a .NET one.
    pub looks: Option<Looks>,
    /// What it said when it was asked, just before it was ended.
    pub said: Option<Vec<u8>>,
    /// Looks that found a thread waiting.
    ///
    /// Counted and kept out of the profile. A program whose main thread joins
    /// its workers spends every sample of that thread in `futex_wait`, and a
    /// profile that counted those would report the join as the hot function.
    pub waiting: u64,
    /// How many threads were seen over the whole capture.
    pub threads: usize,
    pub elapsed: Duration,
    /// Whether the program finished before the plan did.
    pub exited: bool,
    /// How it failed, if it finished and did not succeed. A profile of a
    /// program refusing its arguments is a profile of the refusal, and nothing
    /// in the samples would say so.
    pub failure: Option<String>,
}

/// Profile a program by running it.
///
/// Spawns `program` with `arguments`, samples it, and returns what it saw.
/// The process is killed when the plan's duration elapses, so this profiles a
/// *window* of a program rather than a whole run — which is what a profiler of
/// a long-running program does anyway.
pub fn profile(program: &Path, arguments: &[String], plan: Plan) -> Result<(Profile, Modules)> {
    profile_with(program, arguments, &[], plan)
}

/// Profile a program with extra environment variables.
///
/// The environment is how a regression is injected without rebuilding, which
/// matters: the same binary profiled twice is the only way to know a
/// difference came from the change rather than from the compiler.
pub fn profile_with(
    program: &Path,
    arguments: &[String],
    environment: &[(String, String)],
    plan: Plan,
) -> Result<(Profile, Modules)> {
    let workload = Workload {
        program: program.to_path_buf(),
        arguments: arguments.to_vec(),
        environment: environment.to_vec(),
        directory: None,
    };
    let capture = capture(&workload, plan, &mut |_, _| true)?;
    Ok((capture.profile, capture.modules))
}

/// Profile a workload, reporting as it goes.
///
/// `observe` is told how long it has been and how many samples there are, a
/// few times a second, and returns whether to go on. Returning `false` stops
/// the capture and keeps what it has.
pub fn capture(
    workload: &Workload,
    plan: Plan,
    observe: &mut dyn FnMut(Duration, u64) -> bool,
) -> Result<Capture> {
    capture_with(workload, plan, None, observe)
}

/// Asks a running process for something, given its number.
pub type Ask<'a> = &'a (dyn Fn(u32) -> Option<Vec<u8>> + Sync);

/// Profile a program that .NET runs.
///
/// Its stacks are copied and not walked, and [`crate::managed::walk`] has to
/// be given the methods there were. Where the program is still running at the
/// end, `ask` is called before it is ended.
pub fn capture_managed(
    workload: &Workload,
    plan: Plan,
    ask: Ask,
    observe: &mut dyn FnMut(Duration, u64) -> bool,
) -> Result<Capture> {
    capture_with(workload, plan, Some(ask), observe)
}

fn capture_with(
    workload: &Workload,
    plan: Plan,
    ask: Option<Ask>,
    observe: &mut dyn FnMut(Duration, u64) -> bool,
) -> Result<Capture> {
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    let mut command = std::process::Command::new(&workload.program);
    command.args(&workload.arguments);
    command.envs(workload.environment.iter().map(|(name, value)| (name, value)));
    if let Some(directory) = &workload.directory {
        command.current_dir(directory);
    }
    // A group of its own, so that whatever it starts can be ended with it.
    command.process_group(0);
    // A program that reads its terminal would wait on ours forever.
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::null());
    // Kept, so a program that refuses to run can say why. A file rather than a
    // pipe: nobody reads while it runs, and a full pipe would stop it.
    let complaints = Scratch::new();
    command.stderr(complaints.as_ref().map_or_else(std::process::Stdio::null, Scratch::writer));

    // `PTRACE_TRACEME` in the child, before exec. This is what makes us the
    // tracer under yama's descendant rule, rather than attaching afterwards —
    // which `ptrace_scope = 1` forbids.
    //
    // SAFETY: the closure runs between fork and exec, where only
    // async-signal-safe calls are allowed. It makes one raw syscall, and reads
    // `errno` without allocating.
    unsafe {
        command.pre_exec(|| {
            if ptrace(PTRACE_TRACEME, 0, 0, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = command.spawn().map_err(|error| {
        Error::Other(format!("could not start {}: {error}", workload.program.display()))
    })?;
    let pid = child.id() as i32;

    let mut traced = Traced {
        pid,
        threads: BTreeSet::new(),
        seen: 0,
        exited: false,
        reaped: false,
        status: None,
    };
    let mut result = sample_loop(&mut traced, plan, ask, observe);

    // Whatever happened, do not leave a stopped process behind. Every traced
    // thread is reaped before the process: the kernel holds the leader's exit
    // back until the others have been waited for, so `child.wait` alone would
    // never return for a program with threads.
    if !traced.reaped {
        let _ = kill(pid);
    }
    for thread in traced.threads.iter().copied().filter(|thread| *thread != pid) {
        reap(thread);
    }
    while !traced.reaped && traced.reap_strangers() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let waited = child.wait().ok();
    // What it started itself, which would go on running after it.
    let _ = kill(-pid);

    if let Ok(capture) = &mut result
        && capture.exited
    {
        let status = traced.status.map(std::process::ExitStatus::from_raw).or(waited);
        // `SIGKILL` is how this function ends things, so one that was not seen
        // while sampling says nothing about the program. One that was is the
        // kernel's, out of memory, or somebody else's.
        let ours = traced.status.is_none();
        capture.failure = status
            .filter(|status| !status.success() && !(ours && status.signal() == Some(SIGKILL)))
            .map(|status| describe_failure(status, complaints.map(Scratch::read)));
    }
    result
}

fn describe_failure(status: std::process::ExitStatus, said: Option<String>) -> String {
    // The last line is the error; what comes before it is usually progress.
    // .NET says what went wrong first, and where after it.
    let said = said.as_deref().unwrap_or_default();
    let last = said
        .lines()
        .rfind(|line| line.starts_with("Unhandled exception. "))
        .or_else(|| said.lines().rfind(|line| !line.trim().is_empty()));
    match last {
        Some(line) => format!("{status}: {}", line.trim().trim_end_matches('.')),
        None => format!("{status}, and it printed no error"),
    }
}

/// An unnamed temporary file.
struct Scratch(std::fs::File);

impl Scratch {
    fn new() -> Option<Self> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("binmap-{}-{serial}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let file =
            std::fs::File::options().read(true).write(true).create_new(true).open(&path).ok()?;
        // Open and nameless: it goes when the last handle does.
        std::fs::remove_file(&path).ok()?;
        Some(Self(file))
    }

    fn writer(&self) -> std::process::Stdio {
        self.0.try_clone().map_or_else(|_| std::process::Stdio::null(), Into::into)
    }

    /// The end of what was written.
    fn read(mut self) -> String {
        use std::io::{Read, Seek, SeekFrom};
        const END: u64 = 8 * 1024;
        let length = self.0.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        let mut text = Vec::new();
        let _ = self.0.seek(SeekFrom::Start(length.saturating_sub(END)));
        let _ = self.0.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    }
}

/// The threads of the process being sampled.
struct Traced {
    pid: i32,
    /// Every thread still alive.
    threads: BTreeSet<i32>,
    seen: usize,
    exited: bool,
    /// Whether the process itself has been waited for. Its number is free for
    /// anybody from then on, so it must not be signalled again.
    reaped: bool,
    /// What it was waited for with.
    status: Option<i32>,
}

/// What became of a thread that was asked to stop.
enum Stopped {
    /// It is stopped and can be read.
    Ready,
    Gone,
}

impl Traced {
    fn adopt(&mut self, thread: i32) {
        if self.threads.insert(thread) {
            self.seen += 1;
        }
    }

    fn lose(&mut self, thread: i32) {
        self.threads.remove(&thread);
        if thread == self.pid || self.threads.is_empty() {
            self.exited = true;
        }
    }

    /// Let a stopped thread go, delivering `signal` if it was stopped by one.
    ///
    /// The signal has to be passed on. Continuing with zero swallows it, and a
    /// program that relies on `SIGCHLD` or a timer then behaves differently
    /// under the profiler than without it.
    fn resume(&mut self, thread: i32, signal: i32) {
        if ptrace(PTRACE_CONT, thread, 0, signal as u64) < 0 {
            self.lose(thread);
        }
    }

    /// Deal with one stop that was not asked for. Returns whether it was our
    /// own `SIGSTOP` after all.
    fn handle(&mut self, thread: i32, status: i32) -> bool {
        if (status & 0xff) != 0x7f {
            if thread == self.pid {
                self.reaped = true;
                self.status = Some(status);
            }
            self.lose(thread);
            return false;
        }
        let signal = (status >> 8) & 0xff;
        if status >> 16 == PTRACE_EVENT_CLONE {
            let mut created = 0u64;
            let asked =
                ptrace(PTRACE_GETEVENTMSG, thread, 0, std::ptr::from_mut(&mut created) as u64);
            if asked >= 0 && created != 0 {
                // A traced thread is born stopped, and stays that way until
                // somebody says otherwise.
                let created = created as i32;
                if wait(created, 0).is_some_and(|status| (status & 0xff) == 0x7f) {
                    self.adopt(created);
                    self.resume(created, 0);
                }
            }
            self.resume(thread, 0);
            return false;
        }
        if signal == SIGSTOP {
            return true;
        }
        // A bare SIGTRAP is ptrace talking to us rather than a signal the
        // program should see.
        self.resume(thread, if signal == SIGTRAP { 0 } else { signal });
        false
    }

    /// Attend to whatever has stopped since the last look, without waiting.
    ///
    /// Between samples a thread can stop for a signal of its own or to report
    /// a new thread, and it stays stopped until it is attended to. Left until
    /// the next sample, a program that starts many threads would run at the
    /// sampling rate.
    fn service(&mut self) {
        let threads: Vec<i32> = self.threads.iter().copied().collect();
        for thread in threads {
            while let Some(status) = wait(thread, WNOHANG) {
                if self.handle(thread, status) {
                    // Somebody else's SIGSTOP. Nothing here asked for one.
                    self.resume(thread, 0);
                }
                if !self.threads.contains(&thread) {
                    break;
                }
            }
        }
        if !self.exited && has_ended(self.pid, self.pid) {
            self.reap_strangers();
        }
    }

    /// Wait for the threads that ended before anybody said they were there.
    ///
    /// One that is started in the moment its process ends is traced, and the
    /// event that names it never comes. The process does not count as ended
    /// until it has been waited for. Returns whether there are others left.
    fn reap_strangers(&mut self) -> bool {
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{}/task", self.pid)) else {
            return false;
        };
        let tasks = tasks.flatten().filter_map(|task| task.file_name().to_str()?.parse().ok());
        let mut left = false;
        for thread in tasks.filter(|thread| *thread != self.pid && !self.threads.contains(thread)) {
            left |= !has_ended(self.pid, thread) || wait(thread, WNOHANG).is_none();
        }
        left
    }

    fn stop(&mut self, thread: i32) -> Stopped {
        if signal_thread(self.pid, thread, SIGSTOP) < 0 {
            self.lose(thread);
            return Stopped::Gone;
        }
        loop {
            // The process's first thread is not reported as ended before all
            // the others were waited for, and that happens between looks.
            if thread == self.pid && has_ended(self.pid, thread) {
                return Stopped::Gone;
            }
            let options = if thread == self.pid { WNOHANG } else { 0 };
            let Some(status) = wait(thread, options) else {
                if options == WNOHANG && is_running(self.pid, thread).is_some() {
                    std::thread::yield_now();
                    continue;
                }
                self.lose(thread);
                return Stopped::Gone;
            };
            if self.handle(thread, status) {
                return Stopped::Ready;
            }
            if !self.threads.contains(&thread) {
                return Stopped::Gone;
            }
        }
    }
}

/// Whether a thread is on a CPU, or queued for one, right now.
///
/// Read before stopping it, because a stopped thread reports `t` whatever it
/// was doing. The state follows the command name in `stat`, and the name is in
/// parentheses and may contain anything, including more parentheses.
fn is_running(pid: i32, thread: i32) -> Option<bool> {
    Some(state(pid, thread)? == 'R')
}

/// Whether a thread has ended and nobody has waited for it yet.
fn has_ended(pid: i32, thread: i32) -> bool {
    matches!(state(pid, thread), Some('Z' | 'X'))
}

fn state(pid: i32, thread: i32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/task/{thread}/stat")).ok()?;
    stat.rsplit_once(')')?.1.trim_start().chars().next()
}

/// Whether .NET named a thread, which it does with those it starts itself.
fn is_dotnets(pid: i32, thread: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/task/{thread}/comm"))
        .is_ok_and(|name| name.starts_with(".NET "))
}

/// The sampling loop.
fn sample_loop(
    traced: &mut Traced,
    plan: Plan,
    ask: Option<Ask>,
    observe: &mut dyn FnMut(Duration, u64) -> bool,
) -> Result<Capture> {
    let pid = traced.pid;

    // The child stops at exec, which is where its mappings first exist.
    if wait(pid, 0).is_none_or(|status| (status & 0xff) != 0x7f) {
        traced.reaped = true;
        return Err(Error::Other("the program exited before it could be sampled".into()));
    }
    traced.adopt(pid);

    // Follow new threads, and never outlive us: a tracee whose tracer died
    // stopped would stay stopped.
    ptrace(PTRACE_SETOPTIONS, pid, 0, PTRACE_O_TRACECLONE | PTRACE_O_EXITKILL);

    let mut memory = LiveMemory::attach(pid)?;
    let mut mapped = read_named_maps(pid).len();
    let mut modules = modules_of(pid);
    let mut profile = Profile::new(Source::Internal, format!("binmap sample pid {pid}"));
    let mut waiting = 0u64;
    let mut looks_taken = ask.map(|_| Looks::default());
    let read_all = || std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();

    if ptrace(PTRACE_CONT, pid, 0, 0) < 0 {
        return Err(Error::Other("could not resume the process to be profiled".into()));
    }

    let started = Instant::now();
    let mut looks = 0u32;
    let mut next = jittered(plan.interval, 0);
    let mut last_observed = Duration::ZERO;
    let mut stopped_by_user = false;

    while started.elapsed() < plan.duration && !traced.exited {
        // Attend to the process between samples, a millisecond at a time.
        let due = started.elapsed() + next;
        while started.elapsed() < due && !traced.exited {
            std::thread::sleep(due.saturating_sub(started.elapsed()).min(Duration::from_millis(1)));
            traced.service();
        }
        if traced.exited {
            break;
        }
        looks += 1;
        next = jittered(plan.interval, looks);

        // The first stop is at exec, before the loader has mapped a single
        // library, so the table read there names only the program itself. It is
        // re-read while the program is starting and occasionally after, and the
        // files are only parsed again when the count says something changed.
        if looks <= 20 || looks.is_multiple_of(50) {
            memory.refresh(pid);
            if let Some(taken) = &mut looks_taken {
                taken.refresh(&read_all());
            }
            let now = read_named_maps(pid).len();
            if now != mapped && now > 0 {
                mapped = now;
                modules = modules_of(pid);
            }
        }

        let threads: Vec<i32> = traced.threads.iter().copied().collect();
        for thread in threads {
            match is_running(pid, thread) {
                Some(true) => {}
                Some(false) => {
                    // .NET keeps threads of its own that mostly wait. That
                    // says nothing about the program.
                    waiting += u64::from(ask.is_none() || !is_dotnets(pid, thread));
                    continue;
                }
                None => continue,
            }
            if matches!(traced.stop(thread), Stopped::Gone) {
                continue;
            }
            let registers = read_registers(thread);
            if let (Some(taken), Some(registers)) = (&mut looks_taken, &registers) {
                // A thread just started has a stack that was not there yet.
                let places = [registers.instruction_pointer(), registers.stack_pointer()];
                if !places.into_iter().flatten().all(|place| taken.knows(place)) {
                    taken.refresh(&read_all());
                }
                taken.take(registers.clone(), &memory);
            } else if let Some(stack) = registers.and_then(|registers| {
                binmap_crash::unwind::walk(&memory, &modules, &registers).ok()
            }) {
                let addresses = addresses(&stack);
                if !addresses.is_empty() {
                    profile.record(Stack { addresses }, 1);
                }
            }
            traced.resume(thread, 0);
        }

        if started.elapsed() - last_observed >= Duration::from_millis(250) {
            last_observed = started.elapsed();
            let so_far = looks_taken.as_ref().map_or(profile.total(), |taken| taken.len() as u64);
            if !observe(last_observed, so_far) {
                stopped_by_user = true;
                break;
            }
        }
    }
    let (elapsed, exited) = (started.elapsed(), traced.exited);
    let said = ask.filter(|_| !exited && !stopped_by_user).and_then(|ask| {
        std::thread::scope(|scope| {
            let asking = scope.spawn(|| ask(pid as u32));
            // It cannot answer while one of its threads is stopped.
            while !asking.is_finished() {
                std::thread::sleep(Duration::from_millis(1));
                traced.service();
            }
            asking.join().ok().flatten()
        })
    });

    Ok(Capture {
        profile,
        modules,
        looks: looks_taken,
        said,
        waiting,
        threads: traced.seen,
        elapsed,
        exited,
        failure: None,
    })
}

/// Every address on a stack, innermost first. All but that one are return
/// addresses, and the line that matters is the call before it.
pub(crate) fn addresses(stack: &binmap_crash::unwind::Stack) -> Vec<u64> {
    let frames = stack.frames.iter().enumerate();
    frames.map(|(index, frame)| frame.runtime_address - u64::from(index > 0)).collect()
}

/// The interval, moved by up to a quarter either way.
///
/// A program with its own rhythm — a frame, a tick — sampled at a fixed one
/// can be caught in the same place every time. The sequence is fixed rather
/// than random because all it has to be is out of step.
fn jittered(interval: Duration, look: u32) -> Duration {
    let step = look.wrapping_mul(2_654_435_761) >> 24;
    interval.mul_f64(0.75 + 0.5 * f64::from(step) / 255.0)
}

/// The modules a live process has mapped.
///
/// Built from `/proc/PID/maps` in the shape `Modules::load` expects, so the
/// same per-module CFI the crash analyser uses applies here unchanged.
fn modules_of(pid: i32) -> Modules {
    let dump = binmap_crash::dump::CoreDump {
        threads: Vec::new(),
        mappings: read_named_maps(pid),
        segments: Vec::new(),
        executable: None,
        arguments: Vec::new(),
        auxv_phdr: None,
        auxv_entry: None,
    };
    Modules::load(&dump, None)
}

/// Named file mappings from `/proc/PID/maps`.
fn read_named_maps(pid: i32) -> Vec<binmap_crash::dump::Mapping> {
    let Ok(maps) = std::fs::read_to_string(format!("/proc/{pid}/maps")) else {
        return Vec::new();
    };
    maps.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let range = fields.next()?;
            let _permissions = fields.next()?;
            let offset = fields.next()?;
            // The rest of the line, for a path may have spaces in it. Nothing
            // before it has a slash.
            let path = &line[line.find('/')?..];
            let (start, end) = range.split_once('-')?;
            Some(binmap_crash::dump::Mapping {
                path: path.to_string(),
                start: u64::from_str_radix(start, 16).ok()?,
                end: u64::from_str_radix(end, 16).ok()?,
                file_offset: u64::from_str_radix(offset, 16).ok()?,
            })
        })
        .collect()
}

// --- the small amount of libc this needs ------------------------------------

const PTRACE_TRACEME: i32 = 0;
const PTRACE_CONT: i32 = 7;
const PTRACE_GETREGS: i32 = 12;
const PTRACE_SETOPTIONS: i32 = 0x4200;
const PTRACE_GETEVENTMSG: i32 = 0x4201;
const PTRACE_O_TRACECLONE: u64 = 1 << 3;
const PTRACE_O_EXITKILL: u64 = 1 << 20;
const PTRACE_EVENT_CLONE: i32 = 3;
const SIGSTOP: i32 = 19;
const SIGTRAP: i32 = 5;
const SIGKILL: i32 = 9;
const WNOHANG: i32 = 1;
/// Wait for a thread as well as a process. Without it `waitpid` on a thread
/// id fails with `ECHILD`.
const WALL: i32 = 0x4000_0000;
const SYS_TGKILL: i64 = 234;

unsafe extern "C" {
    #[link_name = "ptrace"]
    fn ptrace_raw(request: i32, pid: i32, address: u64, data: u64) -> i64;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    #[link_name = "kill"]
    fn kill_raw(pid: i32, signal: i32) -> i32;
    fn syscall(number: i64, ...) -> i64;
}

fn ptrace(request: i32, pid: i32, address: u64, data: u64) -> i64 {
    unsafe { ptrace_raw(request, pid, address, data) }
}

/// Signal one thread, rather than whichever the kernel picks.
fn signal_thread(pid: i32, thread: i32, signal: i32) -> i64 {
    // SAFETY: `tgkill` takes three integers and touches no memory of ours.
    unsafe { syscall(SYS_TGKILL, i64::from(pid), i64::from(thread), i64::from(signal)) }
}

/// End a process that was started in a group of its own, and everything it
/// started.
pub fn end_group(pid: u32) {
    if let Ok(pid @ 1..) = i32::try_from(pid) {
        let _ = kill(-pid);
    }
}

fn kill(pid: i32) -> i32 {
    unsafe { kill_raw(pid, SIGKILL) }
}

/// Wait for one thread. `None` when there is nothing to report, or nobody.
///
/// Always a specific thread and never `-1`: this runs inside an application
/// with child processes of its own, and waiting for any of them would reap
/// somebody else's.
fn wait(thread: i32, options: i32) -> Option<i32> {
    let mut status = 0i32;
    // SAFETY: `status` is a live local for the whole call.
    let result = unsafe { waitpid(thread, &mut status, options | WALL) };
    (result > 0).then_some(status)
}

/// Wait until a killed thread is gone.
fn reap(thread: i32) {
    while wait(thread, 0).is_some_and(|status| (status & 0xff) == 0x7f) {}
}

/// `PTRACE_GETREGS` into a `user_regs_struct`.
///
/// The layout is the same one `registers.rs` decodes out of a core's
/// `NT_PRSTATUS` note — which is the point: the register numbering trap is
/// solved once, and neither reader indexes the array itself.
fn read_registers(pid: i32) -> Option<Registers> {
    let mut slots = [0u64; PtraceSlot::COUNT];
    let result = ptrace(PTRACE_GETREGS, pid, 0, slots.as_mut_ptr() as u64);
    (result >= 0).then(|| Registers::from_slots(slots.to_vec()))
}
