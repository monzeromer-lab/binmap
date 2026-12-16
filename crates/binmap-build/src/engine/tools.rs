//! What a model may read: the measurements, as text.
//!
//! One answer for both callers, our own loop and an agent over MCP. Nothing
//! here measures. A model that could start a ninety-six build sweep by asking
//! would, so what was not measured is said to be missing instead.

use binmap_agent::registry::{ToolCall, ToolOutput, Tools};
use binmap_core::evidence::{EvidenceStore, ToolInvocation};
use binmap_core::facade::Engine;
use binmap_core::traits::Target;
use binmap_core::worklist::Holdings;
use binmap_session::redact::{RedactionReport, Redactor};
use serde_json::{Value, json};

/// What was held about one target when the question was asked.
pub struct Measured {
    target: String,
    holdings: Holdings,
    store: EvidenceStore,
}

impl Measured {
    pub fn of(engine: &super::BinmapEngine, target: &Target) -> Self {
        Self {
            target: target.name.clone(),
            holdings: engine.holdings(&target.id),
            store: engine.evidence_store().clone(),
        }
    }

    /// The answer, or what has not been measured.
    fn answer(&self, call: &ToolCall) -> Result<Value, String> {
        let held = &self.holdings;
        let limit = |default: u64| {
            call.arguments.get("limit").and_then(Value::as_u64).unwrap_or(default).clamp(1, 200)
                as usize
        };
        let missing = |what: &str| {
            format!("{what} has not been measured for {}. Only the user can do that.", self.target)
        };
        match call.tool.as_str() {
            "attribute_size" => {
                let sizes = held.attribution.as_ref().ok_or_else(|| missing("Size"))?;
                let crates = sizes.crates.iter().take(40);
                Ok(json!({
                    "attributed_bytes": sizes.attributed_bytes,
                    "share_of_sizes_worked_out_rather_than_declared": sizes.inferred_fraction,
                    "areas": sizes.regions.iter().take(40).map(|area| json!({
                        "name": area.name, "owner": area.owner.label(), "bytes": area.bytes,
                    })).collect::<Vec<_>>(),
                    "crates": crates.map(|c| json!({
                        "name": c.key, "bytes": c.bytes, "functions": c.symbols,
                    })).collect::<Vec<_>>(),
                    "kinds_of_cost": sizes.drivers.iter().map(|(driver, bytes)| json!({
                        "kind": driver.label(), "bytes": bytes,
                    })).collect::<Vec<_>>(),
                }))
            }
            "largest_items" => {
                let sizes = held.attribution.as_ref().ok_or_else(|| missing("Size"))?;
                let wanted = call.arguments.get("area").and_then(Value::as_str);
                let mut items: Vec<(&str, &str, u64)> = sizes
                    .regions
                    .iter()
                    .filter(|area| wanted.is_none_or(|wanted| area.name == wanted))
                    .flat_map(|area| {
                        area.largest.iter().map(|(name, bytes)| (&*area.name, &**name, *bytes))
                    })
                    .collect();
                if items.is_empty() {
                    return Err(format!("There is no area called `{}`.", wanted.unwrap_or("")));
                }
                items.sort_by_key(|(_, _, bytes)| std::cmp::Reverse(*bytes));
                items.truncate(limit(30));
                Ok(items
                    .iter()
                    .map(|(area, name, bytes)| json!({"area": area, "name": name, "bytes": bytes}))
                    .collect())
            }
            "list_instantiations" => {
                let sizes = held.attribution.as_ref().ok_or_else(|| missing("Size"))?;
                let copies = sizes.monomorphizations.iter().take(limit(20));
                Ok(copies
                    .map(|generic| {
                        json!({
                            "generic": generic.generic_path,
                            "copies": generic.instantiations,
                            "bytes": generic.total_bytes,
                            "bytes_beyond_the_largest_copy": generic.collapsible_bytes(),
                            "type_arguments": generic.arguments.iter().take(8).collect::<Vec<_>>(),
                        })
                    })
                    .collect())
            }
            "hot_functions" => {
                let profile = held.profile.as_ref().ok_or_else(|| missing("Speed"))?;
                let changes = profile.comparison.iter().flat_map(|compared| {
                    compared.significant().map(|change| change.describe()).collect::<Vec<_>>()
                });
                Ok(json!({
                    "ran": profile.command,
                    "samples": profile.samples,
                    "functions": profile.hot.iter().take(limit(20)).map(|hot| json!({
                        "function": hot.function,
                        "crate": hot.owner,
                        "file": hot.file,
                        "line": hot.line,
                        "share_in_itself": profile.share(hot.self_samples),
                        "share_with_what_it_called": profile.share(hot.total_samples),
                        "margin": profile.margin(hot.self_samples),
                    })).collect::<Vec<_>>(),
                    "changed_by_more_than_chance": changes.collect::<Vec<_>>(),
                    "not_measured": profile.unmeasured,
                }))
            }
            "crash_report" => {
                let crash = held.crash.as_ref().ok_or_else(|| missing("A crash"))?;
                Ok(json!({
                    // It may quote the program, and this may leave the machine.
                    "what": binmap_session::Redactor::from_environment()
                        .redact(&crash.title, &mut binmap_session::RedactionReport::default()),
                    "where_to_look": crash.what_to_look_at,
                    "signal": crash.signal,
                    "stack": crash.entries.iter().take(40).map(|entry| json!({
                        "function": entry.function,
                        "file": entry.file,
                        "line": entry.line,
                        "inlined": entry.inlined,
                    })).collect::<Vec<_>>(),
                }))
            }
            "value_history" => {
                let replay = held.replay.as_ref().ok_or_else(|| {
                    format!("No crash in {} has been recorded since it was opened.", self.target)
                })?;
                serde_json::to_value(replay).map_err(|error| error.to_string())
            }
            "load_time" => {
                let load = held.load.as_ref().ok_or_else(|| missing("Load time"))?;
                serde_json::to_value(load).map_err(|error| error.to_string())
            }
            "sweep_results" => {
                let sweep = held
                    .sweep
                    .as_ref()
                    .ok_or_else(|| missing("The effect of other build settings"))?;
                Ok(json!({
                    "default_release_bytes": sweep.baseline_bytes,
                    "ran_to_the_end": sweep.complete,
                    "timing_noise": sweep.noise_floor,
                    "builds": sweep.measured.iter().map(|build| json!({
                        "name": build.id,
                        "settings": build.settings,
                        "bytes": build.size_bytes,
                        "runtime_nanoseconds": build.runtime_nanos,
                        "build_nanoseconds": build.build_time_nanos,
                        "built": build.built,
                        "failed_check": build.gates.rejected_by().map(|gate| gate.to_string()),
                        "on_the_frontier": build.on_frontier,
                    })).collect::<Vec<_>>(),
                }))
            }
            other => Err(format!("`{other}` has nothing behind it.")),
        }
    }
}

impl Tools for Measured {
    fn call(&self, call: &ToolCall) -> ToolOutput {
        // Recorded before it is returned, like every tool: nothing can cite a
        // call that was never written down.
        let invocation = ToolInvocation::new(
            format!("binmap:{}", call.tool),
            [self.target.clone(), call.arguments.to_string()],
        );
        let pending = self.store.begin(invocation);
        let (text, failed) = match self.answer(call) {
            Ok(mut answer) => {
                // Read by a model, which is often on somebody else's computer.
                let mut report = RedactionReport::default();
                Redactor::from_environment().redact_value(&mut answer, &mut report);
                (answer.to_string(), false)
            }
            Err(missing) => (missing, true),
        };
        let evidence = self.store.complete(pending, text.clone(), i32::from(failed));
        ToolOutput { text, evidence: Some(evidence), failed }
    }
}
