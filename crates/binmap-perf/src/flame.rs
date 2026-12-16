//! The inlining-aware flamegraph (`F3.3`, `U3.1`).
//!
//! A flamegraph is a prefix tree of stacks, where a node's width is how many
//! samples passed through it. The part `F3.3` asks for and most tools do not
//! give is **logical** call structure: with inline frames expanded, so the
//! function you wrote appears even though the machine never called it.
//!
//! Both views are real and the difference matters. The physical tree is what
//! the processor did; the logical tree is what the program says. A reader
//! looking for "why is my code slow" wants the logical one, and a reader
//! asking "why did inlining not help" wants the physical one — so the tree
//! carries the distinction rather than picking a side.

use crate::attribute::Attributed;
use crate::sample::Profile;
pub use binmap_core::profile::Change;
use binmap_crash::symbolize::Resolved;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One node in the flamegraph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub function: String,
    /// Samples that passed through here, including through children.
    pub samples: u64,
    /// Samples that stopped here — this node's own width in the graph.
    pub self_samples: u64,
    /// `F3.3`: inline frames visually distinct. An inlined function had no
    /// call overhead, so "stop calling it" is advice that cannot help.
    pub inlined: bool,
    /// Callees, widest first, so the eye lands on the hot path.
    pub children: Vec<Node>,
}

impl Node {
    pub fn share(&self, total: u64) -> f64 {
        if total == 0 {
            return 0.0;
        }
        self.samples as f64 / total as f64
    }

    /// Every node, depth-first, with its depth.
    pub fn walk(&self) -> Vec<(usize, &Node)> {
        let mut out = Vec::new();
        self.walk_into(0, &mut out);
        out
    }

    fn walk_into<'a>(&'a self, depth: usize, out: &mut Vec<(usize, &'a Node)>) {
        out.push((depth, self));
        for child in &self.children {
            child.walk_into(depth + 1, out);
        }
    }

    /// The widest path from here down — the hot path.
    ///
    /// What a reader wants first: not the hottest *function*, but the chain
    /// that leads to it.
    pub fn hot_path(&self) -> Vec<&str> {
        let mut path = vec![self.function.as_str()];
        let mut current = self;
        while let Some(widest) = current.children.first() {
            path.push(widest.function.as_str());
            current = widest;
        }
        path
    }

    /// How deep the tree goes.
    pub fn depth(&self) -> usize {
        1 + self.children.iter().map(Node::depth).max().unwrap_or(0)
    }
}

/// A whole flamegraph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flamegraph {
    pub root: Node,
    pub total_samples: u64,
    /// Whether inline frames were expanded.
    pub logical: bool,
}

impl Flamegraph {
    /// The one-line summary above the graph.
    pub fn describe(&self) -> String {
        format!(
            "{} samples, {} deep, {} call structure",
            self.total_samples,
            self.root.depth(),
            if self.logical { "logical" } else { "physical" }
        )
    }
}

/// Build a flamegraph.
///
/// `logical` expands inline frames, so a function the compiler inlined appears
/// as its own node. `false` gives the physical tree the processor actually
/// walked.
pub fn build<F>(profile: &Profile, logical: bool, mut resolve: F) -> Flamegraph
where
    F: FnMut(u64) -> Resolved,
{
    let mut cache: BTreeMap<u64, Resolved> = BTreeMap::new();
    for stack in profile.stacks.keys() {
        for address in &stack.addresses {
            cache.entry(*address).or_insert_with(|| resolve(*address));
        }
    }

    /// A node under construction, keyed by function name.
    #[derive(Default)]
    struct Building {
        samples: u64,
        self_samples: u64,
        inlined: bool,
        children: BTreeMap<String, Building>,
    }

    let mut root = Building::default();

    for (stack, count) in &profile.stacks {
        // A stack is sampled innermost first; a flamegraph reads outermost
        // first, so it is reversed. Getting this backwards produces a graph
        // that is upside down and looks perfectly plausible.
        let mut path: Vec<(String, bool)> = Vec::new();
        for address in stack.addresses.iter().rev() {
            let Some(resolved) = cache.get(address) else { continue };
            if resolved.is_empty() {
                continue;
            }
            if logical {
                // Outermost inline frame first, matching the outer-to-inner
                // direction the rest of the path runs in.
                for location in resolved.locations.iter().rev() {
                    if let Some(function) = &location.function {
                        path.push((function.clone(), location.inlined));
                    }
                }
            } else if let Some(function) =
                resolved.physical().and_then(|physical| physical.function.as_ref())
            {
                path.push((function.clone(), false));
            }
        }

        root.samples += count;
        let mut current = &mut root;
        for (function, inlined) in path {
            let child = current.children.entry(function).or_default();
            child.samples += count;
            child.inlined = inlined;
            current = child;
        }
        // The last node on the path is where the samples stopped.
        current.self_samples += count;
    }

    fn finish(function: String, building: Building) -> Node {
        let mut children: Vec<Node> =
            building.children.into_iter().map(|(name, child)| finish(name, child)).collect();
        // Widest first, so the eye lands on the hot path.
        children.sort_by(|left, right| {
            right.samples.cmp(&left.samples).then(left.function.cmp(&right.function))
        });
        Node {
            function,
            samples: building.samples,
            self_samples: building.self_samples,
            inlined: building.inlined,
            children,
        }
    }

    Flamegraph { total_samples: profile.total(), root: finish("all".to_string(), root), logical }
}

/// Differential profiling (`F3.4`).
///
/// The discipline is the sweep's: a difference smaller than the measurement's
/// own error is not a difference. A profiler that ranks two functions three
/// samples apart out of four hundred is inventing an ordering, and a
/// regression hunt that starts from an invented ordering wastes a day.
pub fn compare(
    before: &Profile,
    after: &Profile,
    left: &Attributed,
    right: &Attributed,
) -> Vec<Change> {
    // Compared by *owner*, not by innermost location. "Which function
    // regressed" is a question about a function someone can edit, and time
    // spent in an inlined stdlib helper belongs to the function that inlined
    // it. Comparing by innermost location made a real injected regression in
    // `hotloop::transform` invisible, because every sample of it was
    // attributed to `<u64>::rotate_left`.
    // Samples taken for a fixed time, so only shares of them compare.
    binmap_core::profile::compare(
        binmap_core::profile::Basis::Share,
        &left.by_owner(),
        before.total(),
        &right.by_owner(),
        after.total(),
    )
}
