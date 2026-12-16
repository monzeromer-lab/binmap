//! What an attribution *is*, separately from how it is computed.
//!
//! The vocabulary lives here for the same reason the gate vocabulary does: the
//! interface renders it and the session artifact carries it, and neither may
//! depend on `binmap-binary`, which reads ELF files and would drag the whole
//! binary layer across the boundary §2.4 draws. Computing it is
//! `binmap-binary`'s; this is the shape.

use serde::{Deserialize, Serialize};

/// What a symbol's bytes are spent on.
///
/// The categories are `F1.4`'s list, and they are the ones that recur across
/// almost every Rust binary. A category is a claim about *why* bytes exist,
/// which is more useful than a claim about where they sit — "formatting
/// machinery" tells a user what to change; ".text" does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Driver {
    /// The user's own code.
    Yours,
    /// A dependency's code.
    Dependency,
    /// `core::fmt` and everything it drags in. Usually the largest single
    /// category, and usually a surprise.
    Formatting,
    /// Panic machinery and the messages it prints.
    Panic,
    /// Unwinding tables. `panic = "abort"` removes them.
    Unwinding,
    /// `Drop` implementations the compiler generated.
    DropGlue,
    /// Vtables for trait objects.
    Vtable,
    /// Static data: tables, string literals, constants.
    StaticData,
    /// The standard library, where it is none of the above.
    StandardLibrary,
    /// Runtime support that is not Rust's: `libc` shims, compiler intrinsics.
    Runtime,
}

impl Driver {
    /// What this category is, in the words the interface uses.
    pub fn label(self) -> &'static str {
        match self {
            Driver::Yours => "your code",
            Driver::Dependency => "dependencies",
            Driver::Formatting => "formatting machinery",
            Driver::Panic => "panic strings and machinery",
            Driver::Unwinding => "unwinding tables",
            Driver::DropGlue => "Drop glue",
            Driver::Vtable => "vtables",
            Driver::StaticData => "static data",
            Driver::StandardLibrary => "the standard library",
            Driver::Runtime => "runtime support",
        }
    }

    /// What a user could do about it, where there is something.
    ///
    /// `None` where the honest answer is "nothing directly" — and saying
    /// nothing is better than inventing advice.
    pub fn remedy(self) -> Option<&'static str> {
        match self {
            Driver::Formatting => Some(
                "Reachable formatting pulls in core::fmt. Removing the last `{}` from a \
                 reachable path removes the machinery with it.",
            ),
            Driver::Panic => Some(
                "panic = \"abort\" drops the unwinding half; panic = \"immediate-abort\", \
                 which needs nightly, drops the messages too.",
            ),
            Driver::Unwinding => Some("panic = \"abort\" removes these entirely."),
            Driver::Vtable => {
                Some("A trait object that is only ever one concrete type can be made generic.")
            }
            Driver::DropGlue => Some(
                "Types with no Drop of their own do not generate glue; check for a Drop \
                      on a widely-used wrapper.",
            ),
            Driver::Yours
            | Driver::Dependency
            | Driver::StaticData
            | Driver::StandardLibrary
            | Driver::Runtime => None,
        }
    }
}

/// Bytes, grouped by something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub key: String,
    pub bytes: u64,
    /// How many symbols rolled into this figure.
    pub symbols: u32,
    /// A few of them, for the interface to show without holding the rest.
    pub examples: Vec<String>,
}

/// One generic, and every instantiation of it (`F1.3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monomorphization {
    /// The path with generic arguments stripped — what they have in common.
    pub generic_path: String,
    /// Total bytes across every instantiation. The number that decides whether
    /// collapsing is worth doing.
    pub total_bytes: u64,
    /// How many instantiations there are.
    pub instantiations: u32,
    /// The type arguments seen, in size order, largest first.
    pub arguments: Vec<(String, u64)>,
}

impl Monomorphization {
    /// What collapsing every instantiation to one would save, at most.
    ///
    /// The largest instantiation has to stay, so this is the total less that.
    /// An upper bound and labelled as one: collapsing usually costs an
    /// indirection, and two instantiations that differ only in a type
    /// parameter may still differ in what the optimiser did to them.
    pub fn collapsible_bytes(&self) -> u64 {
        let largest = self.arguments.first().map(|(_, bytes)| *bytes).unwrap_or(0);
        self.total_bytes.saturating_sub(largest)
    }
}

/// Who put a region's bytes in the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    Yours,
    Dependency,
    Std,
    /// Nobody wrote it: the compiler and the linker made it out of everything
    /// else.
    Compiler,
}

impl Owner {
    pub const ALL: [Owner; 4] = [Owner::Yours, Owner::Dependency, Owner::Std, Owner::Compiler];

    pub fn label(self) -> &'static str {
        match self {
            Owner::Yours => "Your code",
            Owner::Dependency => "Dependencies",
            Owner::Std => "Standard library",
            Owner::Compiler => "Added by the compiler",
        }
    }
}

/// One area of the program.
///
/// Unlike [`Attribution::crates`] and [`Attribution::drivers`], which each
/// divide the whole program their own way, these do not overlap: every byte is
/// in exactly one. That is what makes them fit to draw as a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub name: String,
    pub owner: Owner,
    pub bytes: u64,
    /// The largest things in it. The rest is the difference from `bytes`.
    pub largest: Vec<(String, u64)>,
    /// What brought it in, where the build recorded that: each file imports
    /// the next.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brought_in_by: Vec<String>,
}

/// What crosses the network, for what is served rather than run from disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivered {
    /// Compressed bytes a first visit waits for.
    pub first: u64,
    /// Compressed bytes fetched only when something asks for them.
    pub later: u64,
    /// How they were compressed.
    pub compression: String,
}

/// Something a named rule noticed about what is in there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remark {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// What acting on it gives up.
    pub cost: String,
    /// The most it could save, before compression. Where what ships is a
    /// folder, the size of the files it is about.
    pub saves_at_most: u64,
    pub rule: String,
    /// The area it is about.
    pub area: Option<String>,
}

/// Everything the attribution layer produces from one symbol table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attribution {
    /// Bytes per crate, largest first.
    pub crates: Vec<Group>,
    /// Bytes per category, largest first.
    pub drivers: Vec<(Driver, u64)>,
    /// The program cut up once, largest first. Empty in a session written
    /// before there was a map.
    #[serde(default)]
    pub regions: Vec<Region>,
    /// Generics with more than one instantiation, by aggregate cost.
    pub monomorphizations: Vec<Monomorphization>,
    /// What the rules for this kind of program noticed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remarks: Vec<Remark>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<Delivered>,
    /// How many files it is, where what ships is a folder and not one file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u32>,
    /// Bytes the symbol table accounts for.
    pub attributed_bytes: u64,
    /// How much of the attribution rests on inferred sizes.
    pub inferred_fraction: f64,
    /// `false` where the binary used legacy mangling, in which case generic
    /// grouping is prefix matching and worth less.
    pub generic_arguments_available: bool,
}

/// The npm package a file belongs to, where its path says so.
///
/// Scoped packages are the case a naive split gets wrong:
/// `node_modules/@scope/name/file.js` is `@scope/name`, not `@scope`.
pub fn package_of(module: &str) -> Option<String> {
    let after = module.rsplit_once("node_modules/").map(|(_, rest)| rest)?;
    let mut parts = after.split('/');
    let first = parts.next()?;
    if first.starts_with('@') {
        let second = parts.next()?;
        return Some(format!("{first}/{second}"));
    }
    (!first.is_empty()).then(|| first.to_string())
}

/// The file in `src/format.ts::formatRow`, which is how a JavaScript function
/// is named here. Two files often have a function of one name.
pub fn script_of(function: &str) -> Option<&str> {
    const ENDINGS: [&str; 10] =
        [".js", ".ts", ".mjs", ".cjs", ".mts", ".cts", ".jsx", ".tsx", ".vue", ".svelte"];
    let (file, _) = function.rsplit_once("::")?;
    (file.starts_with("node:") || ENDINGS.iter().any(|ending| file.ends_with(ending)))
        .then_some(file)
}

/// The crate a function belongs to, read from its demangled name.
///
/// `None` where the name has no crate in it: C, assembly, and linker tables.
pub fn crate_of(function: &str) -> Option<&str> {
    let Some(rest) = function.strip_prefix('<') else { return leading_crate(function) };
    let (subject, implements, _) = split_qualified(rest);
    // `<[T] as serde::Serialize>::serialize`: a built-in type belongs to no
    // crate, and only the trait's own crate may implement a trait for it.
    leading_crate(subject).or_else(|| leading_crate(implements?))
}

/// `<Type as Trait>::item` as its three parts, given what follows the first
/// `<`.
pub fn split_qualified(rest: &str) -> (&str, Option<&str>, &str) {
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut split = None;
    let mut end = bytes.len();
    for (index, byte) in bytes.iter().enumerate() {
        match byte {
            b'<' => depth += 1,
            // The arrow of a function type closes nothing.
            b'>' if index > 0 && bytes[index - 1] == b'-' => {}
            b'>' if depth == 0 => {
                end = index;
                break;
            }
            b'>' => depth -= 1,
            b' ' if depth == 0 && split.is_none() && bytes[index..].starts_with(b" as ") => {
                split = Some(index);
            }
            _ => {}
        }
    }
    let item = rest.get(end + 1..).unwrap_or_default();
    match split {
        Some(at) => (&rest[..at], Some(&rest[at + 4..end]), item),
        None => (&rest[..end], None, item),
    }
}

/// `&mut app::Thing` is `app`'s. `&str` and `[u8; 4]` are nobody's.
fn leading_crate(path: &str) -> Option<&str> {
    let mut path = path;
    loop {
        let shorter = path.trim_start_matches(['<', '&', '*', '(', '[', ' ']);
        let shorter = ["mut ", "dyn ", "const "]
            .iter()
            .fold(shorter, |text, word| text.strip_prefix(word).unwrap_or(text));
        if shorter == path {
            break;
        }
        path = shorter;
    }
    let end = path.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(path.len());
    (end > 0 && path[end..].starts_with("::")).then(|| &path[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_filed_under_the_crate_that_had_to_write_it() {
        for (function, expected) in [
            ("app::router::dispatch", Some("app")),
            ("<app::Thing as core::fmt::Debug>::fmt", Some("app")),
            ("<&mut app::Thing as Iterator>::next", Some("app")),
            ("<app::Thing>::new::{closure#0}", Some("app")),
            ("<&str as core::fmt::Debug>::fmt", Some("core")),
            ("<[u8; 4] as serde_core::ser::Serialize>::serialize", Some("serde_core")),
            ("<fn(u8) -> bool as regex::Predicate>::test", Some("regex")),
            ("<app::Map<fn(u8) -> u8> as core::ops::Index>::index", Some("app")),
            ("memcpy", None),
            ("GCC_except_table12", None),
        ] {
            assert_eq!(crate_of(function), expected, "{function}");
        }
    }
}
