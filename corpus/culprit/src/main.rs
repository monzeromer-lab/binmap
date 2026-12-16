//! Twenty programs that crash in one place because of something done in
//! another.
//!
//! `crasher` next door is for finding where a program died. This one is for
//! finding why: each bug is marked `// cause: name` on the line a person would
//! change to fix it, which is never the line that crashes. `binmap-eval
//! acceptance4` reads the markers from this file.
//!
//! They are not chosen to be easy. Some lose the value in arithmetic, some
//! pass it through the allocator or the standard library, and some crash
//! because of a write that never happened.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hint::black_box;

/// Work between the cause and the crash, so the one is not just above the other.
#[inline(never)]
fn busy(rounds: u64) -> u64 {
    let mut total = 0u64;
    for round in 0..rounds {
        total = black_box(total.wrapping_mul(31).wrapping_add(round));
    }
    total
}

struct Frame {
    length: usize,
    kind: u8,
    next: *const u64,
}

static VALUE: u64 = 7;

#[inline(never)]
fn frame() -> Frame {
    Frame { length: 4, kind: 0, next: &VALUE }
}

#[inline(never)]
fn label(frame: &Frame, labels: &[u64]) -> u64 {
    labels[frame.length]
}

#[inline(never)]
fn set_length(frame: &mut Frame, length: usize) {
    frame.length = length;
}

fn constant_index(labels: &[u64]) -> u64 {
    let mut frame = frame();
    set_length(&mut frame, 64); // cause: constant_index
    busy(500);
    label(black_box(&frame), labels)
}

#[inline(never)]
fn forget(frame: &mut Frame) {
    frame.next = std::ptr::null(); // cause: cleared_pointer
}

#[inline(never)]
fn follow(frame: &Frame) -> u64 {
    unsafe { frame.next.read_volatile() }
}

fn cleared_pointer() -> u64 {
    let mut frame = frame();
    forget(&mut frame);
    busy(500);
    follow(black_box(&frame))
}

#[inline(never)]
fn shorten(text: &str) -> usize {
    text.len() - 9 // cause: wrapped_length
}

fn wrapped_length(labels: &[u64]) -> u64 {
    let mut frame = frame();
    frame.length = shorten(black_box("short"));
    busy(500);
    label(black_box(&frame), labels)
}

#[inline(never)]
fn parse(wire: &[u8]) -> Frame {
    let mut frame = frame();
    frame.kind = wire[1];
    frame.length = usize::from(wire[0]); // cause: unchecked_wire
    frame
}

fn unchecked_wire(labels: &[u64]) -> u64 {
    let wire = std::fs::read("/proc/self/stat").expect("linux");
    let frame = parse(&wire);
    busy(500);
    label(black_box(&frame), labels)
}

struct Config {
    buckets: u64,
}

#[inline(never)]
fn default_config() -> Config {
    Config { buckets: black_box(0) } // cause: zero_divisor
}

#[inline(never)]
fn bucket(config: &Config, key: u64) -> u64 {
    key % config.buckets
}

fn zero_divisor() -> u64 {
    let config = default_config();
    let key = busy(500);
    bucket(black_box(&config), key)
}

struct User {
    name: Option<String>,
}

#[inline(never)]
fn rename(user: &mut User, name: Option<String>) {
    user.name = name;
}

#[inline(never)]
fn greet(user: &User) -> usize {
    user.name.as_ref().unwrap().len()
}

fn missing_name() -> u64 {
    let mut user = User { name: Some("a".into()) };
    rename(black_box(&mut user), None); // cause: missing_name
    busy(500);
    greet(&user) as u64
}

struct Ring {
    slots: [u64; 8],
    head: usize,
}

#[inline(never)]
fn advance(ring: &mut Ring) {
    ring.head += 1; // cause: ring_never_wraps
}

#[inline(never)]
fn take(ring: &Ring) -> u64 {
    ring.slots[ring.head]
}

fn ring_never_wraps() -> u64 {
    let mut ring = Ring { slots: [1; 8], head: 0 };
    let mut total = 0;
    for _ in 0..20 {
        total += take(black_box(&ring));
        advance(&mut ring);
        busy(20);
    }
    total
}

#[inline(never)]
fn index_names() -> HashMap<u32, usize> {
    let mut names = HashMap::new();
    names.insert(1, 3);
    names.insert(2, 90); // cause: through_a_map
    names
}

fn through_a_map(labels: &[u64]) -> u64 {
    let names = index_names();
    busy(500);
    labels[black_box(names[&2])]
}

struct Node {
    value: u64,
    next: *mut Node,
}

#[inline(never)]
fn unlink(node: &mut Node) {
    node.next = std::ptr::null_mut(); // cause: broken_list
}

#[inline(never)]
fn third(node: *const Node) -> u64 {
    unsafe { (*(*(*node).next).next).value }
}

fn broken_list() -> u64 {
    let mut c = Node { value: 3, next: std::ptr::null_mut() };
    let mut b = Node { value: 2, next: &mut c };
    let a = Node { value: 1, next: &mut b };
    black_box(a.value + b.value);
    unlink(black_box(&mut b));
    busy(500);
    third(black_box(&a))
}

#[inline(never)]
fn offsets() -> Vec<u32> {
    let mut offsets = Vec::new();
    for step in 0..6u32 {
        offsets.push(step);
    }
    offsets[4] = 4000; // cause: copied_table
    offsets
}

fn copied_table(labels: &[u64]) -> u64 {
    let copy = black_box(offsets()).clone();
    busy(500);
    labels[black_box(&copy)[4] as usize]
}

#[inline(never)]
fn narrow(size: u64) -> u8 {
    size as u8 // cause: narrowed
}

fn narrowed(labels: &[u64]) -> u64 {
    let kept = narrow(black_box(1000));
    let mut frame = frame();
    frame.kind = kept;
    busy(500);
    labels[usize::from(black_box(&frame).kind)]
}

#[inline(never)]
fn area(width: usize, height: usize) -> usize {
    width * height // cause: multiplied
}

fn multiplied(labels: &[u64]) -> u64 {
    let mut frame = frame();
    frame.length = area(black_box(6), black_box(7));
    busy(500);
    label(black_box(&frame), labels)
}

#[inline(never)]
fn parse_number(text: &str) -> usize {
    text.parse().unwrap_or(usize::MAX) // cause: bad_default
}

fn bad_default(labels: &[u64]) -> u64 {
    let at = parse_number(black_box("12x"));
    busy(500);
    labels[black_box(at)]
}

struct Plugin {
    run: Option<extern "C" fn(u64) -> u64>,
}

extern "C" fn twice(value: u64) -> u64 {
    value * 2
}

#[inline(never)]
fn unload(plugin: &mut Plugin) {
    plugin.run = None; // cause: unloaded_plugin
}

#[inline(never)]
fn call(plugin: &Plugin) -> u64 {
    // What C code does with the same struct: no check, straight in.
    let run: extern "C" fn(u64) -> u64 = unsafe { plugin.run.unwrap_unchecked() };
    run(4) + 1
}

fn unloaded_plugin() -> u64 {
    let mut plugin = Plugin { run: Some(twice) };
    unload(black_box(&mut plugin));
    busy(500);
    call(black_box(&plugin))
}

#[inline(never)]
fn queue_jobs(queue: &mut VecDeque<usize>) {
    for job in [1, 2, 77, 3] {
        queue.push_back(job); // cause: queued_job
    }
}

fn queued_job(labels: &[u64]) -> u64 {
    let mut queue = VecDeque::new();
    queue_jobs(&mut queue);
    busy(500);
    let mut total = 0;
    while let Some(job) = queue.pop_front() {
        total += labels[black_box(job)];
    }
    total
}

#[inline(never)]
fn window(total: usize) -> (usize, usize) {
    let start = total - 2;
    (start, start + 8) // cause: slice_too_long
}

fn slice_too_long(labels: &[u64]) -> u64 {
    let (start, end) = black_box(window(labels.len()));
    busy(500);
    labels[start..end].iter().sum()
}

#[inline(never)]
fn settings() -> BTreeMap<&'static str, u64> {
    let mut settings = BTreeMap::new();
    settings.insert("width", 3);
    settings.insert("heigth", 4); // cause: misspelt_key
    settings
}

fn misspelt_key() -> u64 {
    let settings = settings();
    busy(500);
    *black_box(&settings).get("height").unwrap()
}

#[inline(never)]
fn average(values: &[u64]) -> u64 {
    values.iter().sum::<u64>() / values.len() as u64
}

#[inline(never)]
fn large_only(values: &[u64]) -> Vec<u64> {
    values.iter().copied().filter(|value| *value > 1000).collect() // cause: empty_average
}

fn empty_average(labels: &[u64]) -> u64 {
    let kept = large_only(labels);
    busy(500);
    average(black_box(&kept))
}

#[inline(never)]
fn tag(pointer: *const u64) -> usize {
    pointer as usize | 1 << 62 // cause: tagged_pointer
}

#[inline(never)]
fn untagged(address: usize) -> u64 {
    unsafe { (address as *const u64).read_volatile() }
}

fn tagged_pointer() -> u64 {
    let mut kept = [0usize; 4];
    kept[2] = tag(&VALUE);
    busy(500);
    untagged(black_box(&kept)[2])
}

#[inline(never)]
fn swap_in(slots: &mut [usize; 4], mut fresh: usize) {
    std::mem::swap(&mut slots[1], &mut fresh);
    black_box(fresh);
}

fn swapped_in(labels: &[u64]) -> u64 {
    let mut slots = [0, 1, 2, 3];
    swap_in(black_box(&mut slots), 300); // cause: swapped_in
    busy(500);
    labels[black_box(&slots)[1]]
}

fn main() {
    let labels: Vec<u64> = (0..16).collect();
    let labels = black_box(labels.as_slice());
    let how = std::env::args().nth(1).unwrap_or_default();
    let result = match how.as_str() {
        "constant_index" => constant_index(labels),
        "cleared_pointer" => cleared_pointer(),
        "wrapped_length" => wrapped_length(labels),
        "unchecked_wire" => unchecked_wire(labels),
        "zero_divisor" => zero_divisor(),
        "missing_name" => missing_name(),
        "ring_never_wraps" => ring_never_wraps(),
        "through_a_map" => through_a_map(labels),
        "broken_list" => broken_list(),
        "copied_table" => copied_table(labels),
        "narrowed" => narrowed(labels),
        "multiplied" => multiplied(labels),
        "bad_default" => bad_default(labels),
        "unloaded_plugin" => unloaded_plugin(),
        "queued_job" => queued_job(labels),
        "slice_too_long" => slice_too_long(labels),
        "misspelt_key" => misspelt_key(),
        "empty_average" => empty_average(labels),
        "tagged_pointer" => tagged_pointer(),
        "swapped_in" => swapped_in(labels),
        _ => busy(1000),
    };
    println!("{result}");
}
