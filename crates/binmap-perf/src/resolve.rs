//! From a runtime address to a function, through the modules that were mapped.
//!
//! One symbolizer per module, built from every address the profile visited in
//! it. The acceptance harness used to do this itself, which meant the product
//! would have needed a second copy — and the criterion would then have been
//! measured on code nobody ships.

use crate::sample::Profile;
use binmap_crash::modules::Modules;
use binmap_crash::symbolize::{Resolved, Symbolizer};
use std::collections::BTreeMap;
use std::path::Path;

pub struct Resolver<'a> {
    modules: &'a Modules,
    symbolizers: BTreeMap<String, Symbolizer>,
}

impl<'a> Resolver<'a> {
    /// Load the symbols for every module `profile` visited.
    ///
    /// A module that cannot be read is left out rather than failing the
    /// profile: its samples then count as unresolved, which is reported.
    pub fn for_profile(profile: &Profile, modules: &'a Modules) -> Self {
        let mut by_module: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for address in profile.stacks.keys().flat_map(|stack| &stack.addresses) {
            if let Some((module, link)) = locate(modules, *address) {
                by_module.entry(module.to_string()).or_default().push(link);
            }
        }
        let symbolizers = by_module
            .into_iter()
            .filter_map(|(module, mut addresses)| {
                addresses.sort_unstable();
                addresses.dedup();
                let symbolizer = Symbolizer::load(Path::new(&module), &addresses).ok()?;
                Some((module, symbolizer))
            })
            .collect();
        Self { modules, symbolizers }
    }

    pub fn resolve(&self, address: u64) -> Resolved {
        let Some((module, link)) = locate(self.modules, address) else {
            return Resolved::default();
        };
        let Some(symbolizer) = self.symbolizers.get(module) else { return Resolved::default() };
        let mut resolved = symbolizer.resolve(link);
        if let Some(library) = library_name(module) {
            for location in &mut resolved.locations {
                let name = location.function.take().filter(|_| symbolizer.is_named(link));
                location.function = Some(match name {
                    // A Rust path already says which crate it is from.
                    Some(name) if name.contains("::") => name,
                    Some(name) => format!("{name} [{library}]"),
                    None => format!("unnamed code [{library}]"),
                });
            }
        }
        resolved
    }
}

/// `libc.so.6` for a shared library, and nothing for the program itself.
fn library_name(module: &str) -> Option<&str> {
    let file = module.rsplit('/').next()?;
    file.contains(".so").then_some(file)
}

fn locate(modules: &Modules, address: u64) -> Option<(&str, u64)> {
    let module = modules.containing(address)?;
    Some((module.path.as_str(), module.to_link_time(address)?))
}
