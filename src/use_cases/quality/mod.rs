//! Shared input for Quality Gate, portable results and deferred reports.
pub(crate) mod model;
pub(crate) mod package;
mod privacy;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub(crate) struct Summary {
    pub(crate) run_id: String,
    pub(crate) decision: String,
    pub(crate) duration_ms: u64,
    pub(crate) statuses: BTreeMap<String, usize>,
    pub(crate) tests: u64,
    pub(crate) findings: u64,
    pub(crate) unavailable: usize,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Registration {
    Ready {
        directory: String,
        files: BTreeMap<String, String>,
    },
    Incomplete,
}

// The same typed plan feeds the initial rendering and later export. Registrations
// are local receipts and never become executable arguments or portable paths.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Saved {
    schema_version: u8,
    plan: model::Plan,
    summary: Summary,
    allure: BTreeMap<String, Registration>,
}
impl Saved {
    pub(crate) fn prepare(mut plan: model::Plan) -> Result<(Self, model::Report), &'static str> {
        let mut allure = BTreeMap::new();
        for r in &mut plan.results {
            if let Some(batch) = r.allure_batch.take() {
                allure.insert(r.step_id.clone(), batch);
            }
        }
        plan.modules.retain(|m| {
            Some(&m.revision) == plan.revision.as_ref()
                && !m.revision.is_empty()
                && m.object.to_lowercase().ends_with(".bsl")
        });
        privacy::prepare(&mut plan)?;
        let report = model::collect(plan.clone())?;
        for r in &mut plan.results {
            r.attachments.clear();
        }
        plan.allure = false;
        let saved = Self {
            schema_version: 1,
            plan,
            summary: report.summary.clone(),
            allure,
        };
        Ok((saved, report))
    }
    pub(crate) fn write(&self, dir: &Path) -> io::Result<()> {
        let file = fs::File::create_new(dir.join("results.json"))?;
        serde_json::to_writer(file, self)?;
        Ok(())
    }
}
