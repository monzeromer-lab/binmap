//! The C# backend (Phase 2.5, Phase 3.5).
//!
//! Two more things here have no analogue in the Rust or web backends, and both are
//! why the backend is worth having rather than a third way to count bytes.
//!
//! The **ILC dependency graph** answers why the compiler kept an item — the
//! chain of references from a root that stopped trimming from removing it.
//! DWARF says what is in a binary and cannot say why.
//!
//! **Trim and AOT warnings** identify code that cannot be statically analysed:
//! reflection over types that might be trimmed, dynamic code generation that
//! AOT cannot support. Each is a finding with a source location, a
//! deterministic origin and a known class of remedy, which makes it the C#
//! answer to monomorphization findings.
//!
//! A program that runs on .NET is a folder, and [`published`] says what every
//! byte of it is. That is checked against the SDK's own output. The graph and
//! the warnings are not: see `corpus/dotnet/README.md`.
//!
//! Where its time goes is sampled by `binmap-perf`, which cannot know what code
//! that was made while running is. .NET says so itself, in a file ([`trace`]) or
//! when it is asked ([`ask`]), and [`pdb`] has the lines.
//!
//! What it crashed on is in its core dump, in .NET's own memory, and
//! [`runtime`] reads that by the description .NET carries of it. A native program
//! writes it down itself, for [`recorded`].
//!
//! `TOOLING-DOTNET §2`'s central instruction shapes both: **do not
//! reverse-engineer NativeAOT's symbol mangling.** The compiler emits
//! structured accounting already, and the mangling is not a stable interface.

pub mod ask;
pub mod assembly;
pub mod bundle;
pub mod compiled;
pub mod configuration;
pub mod dgml;
pub mod native;
pub mod pdb;
pub mod project;
pub mod publish;
pub mod published;
pub mod recorded;
pub mod runtime;
pub mod trace;
pub mod warnings;

pub use dgml::{Graph, Item, Reason};
pub use warnings::{Warning, Warnings};
