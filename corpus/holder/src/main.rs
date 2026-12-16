//! Dies in one of several ways, holding values the tests know.
//!
//! `values` faults with one variable of every kind a reader has to be able to
//! show. The others panic, each reaching the panic machinery by another door.

use std::hint::black_box;

#[derive(Debug)]
enum Level {
    Low = -1,
    High = 7,
}

#[derive(Debug)]
#[allow(dead_code)]
enum Shape {
    Dot,
    Circle(f64),
    Box { w: u16, h: u16 },
}

#[derive(Debug)]
struct Order {
    id: u64,
    name: String,
    lines: Vec<u32>,
    level: Level,
    note: Option<String>,
}

#[inline(always)]
fn inner(pointer: *const u64, scale: i32) -> u64 {
    let twice = scale * 2;
    unsafe { pointer.read_volatile() + twice as u64 }
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn save(
    order: &Order,
    shapes: &[Shape],
    text: &str,
    pair: (i8, char),
    flag: bool,
    big: i128,
    raw: *const u64,
) -> u64 {
    let total: u32 = order.lines.iter().sum();
    let grid = [[1u8, 2], [3, 4]];
    let empty: Option<u32> = None;
    let nested = Some(Some(total));
    black_box((&grid, &empty, &nested, &text, &pair, &flag, &big, shapes));
    let got = inner(raw, total as i32);
    black_box((&grid, &empty, &nested, &text, &pair, &big, shapes, order));
    got
}

fn values() {
    let order = Order {
        id: 42,
        name: "ağ 1".into(),
        lines: (1..=12).collect(),
        level: Level::Low,
        note: None,
    };
    let shapes = [Shape::Dot, Shape::Circle(1.5), Shape::Box { w: 3, h: 4 }];
    let got = save(
        black_box(&order),
        black_box(&shapes),
        black_box("héllo"),
        black_box((-3, 'ß')),
        black_box(true),
        black_box(-5),
        black_box(std::ptr::null()),
    );
    black_box((&order.id, &order.name, &order.level, &order.note, got, Level::High));
}

#[inline(never)]
fn index(items: &[u32], at: usize) -> u32 {
    items[black_box(at)]
}

/// Faults while two values are only in floating-point registers.
#[inline(never)]
fn weigh(price: f64, rate: f32, at: *const f64) -> f64 {
    let cost = price * 3.0;
    let half = rate / 2.0;
    unsafe { at.read_volatile() + cost + f64::from(half) }
}

/// Runs out of stack. The frame is large enough to notice and small enough
/// to need many of them.
#[allow(unconditional_recursion)]
#[inline(never)]
fn forever(depth: u64) -> u64 {
    let frame = black_box([depth; 32]);
    forever(depth + 1) + frame[(depth % 32) as usize]
}

fn main() {
    let how = std::env::args().nth(1).unwrap_or_default();
    match how.as_str() {
        "values" => values(),
        "floats" => {
            black_box(weigh(black_box(2.5), black_box(0.5), black_box(std::ptr::null())));
        }
        "overflow" => {
            black_box(forever(0));
        }
        "literal" => panic!("plain text only"),
        "formatted" => {
            let number = black_box(42);
            panic!("order {number} was not saved: {}", black_box("disk full"))
        }
        "index" => {
            black_box(index(&[1, 2, 3], 7));
        }
        "expect" => {
            black_box("x7".parse::<u32>().expect("the count in the header"));
        }
        // Says nothing on the way out, so the core is the only place it is.
        "silent" => {
            std::panic::set_hook(Box::new(|_| {}));
            panic!("silent {}", black_box(9))
        }
        // Carries a number and no text.
        "number" => std::panic::panic_any(black_box(5u32)),
        _ => {
            eprintln!("values, floats, overflow, literal, formatted, index, expect, silent or number");
            std::process::exit(2)
        }
    }
}
