//! The Binmap application.
//!
//! This binary exists to wire an engine to an interface and to do nothing
//! else. It is the only place that names both `binmap-build` and
//! `binmap-gui`, which is what makes §2.4's rule structural rather than
//! aspirational: the interface crate does not depend on anything that
//! computes, so a view cannot call an analysis even by accident. Keep this
//! file short, and keep that manifest shorter.

mod recent;

use binmap_build::engine::BinmapEngine;
use binmap_core::config::ProjectConfig;
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::Engine;
use binmap_verify::GatePlan;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn main() {
    // N8: not a command-line tool. The one argument is a project to open.
    // Started from inside one, that one; otherwise the window asks.
    let project = std::env::args().nth(1).map(PathBuf::from).or_else(|| {
        std::env::current_dir().ok().filter(|folder| {
            ["Cargo.toml", "package.json"].iter().any(|name| folder.join(name).is_file())
        })
    });
    binmap_gui::app::run(Arc::new(open), Arc::new(recent::RecentProjects::default()), project);
}

/// The interface only ever sees what this returns.
fn open(project: &Path) -> Result<Arc<dyn Engine>, String> {
    if binmap_build::engine::is_session(project) {
        let engine = BinmapEngine::open_shared(project).map_err(|error| error.to_string())?;
        return Ok(Arc::new(engine));
    }
    let gates = GatePlan::new(ToolInvocation::new("cargo", ["build", "--release", "--quiet"]))
        .testing_with(ToolInvocation::new("cargo", ["test", "--release", "--quiet"]));
    match BinmapEngine::open(ProjectConfig::new(project), gates) {
        Ok(engine) => Ok(Arc::new(engine.with_keyring())),
        Err(error) => Err(error.to_string()),
    }
}
