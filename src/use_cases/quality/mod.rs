//! Shared input for Quality Gate, portable results and deferred reports.
pub(crate) mod execution;
pub(crate) mod import;
pub(crate) mod model;
pub(crate) mod package;
mod privacy;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path};

pub(crate) use crate::domain::quality::{Registration, Summary};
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
        // Source text can dominate the run. Share it until both files are written.
        let results = std::mem::take(&mut plan.results);
        let report = model::collect(model::Plan {
            results,
            ..plan.clone()
        })?;
        plan.results = report
            .steps
            .iter()
            .map(|row| {
                let mut result = row.result.clone();
                result.attachments.clear();
                result
            })
            .collect();
        plan.allure = false;
        let saved = Self {
            schema_version: report.format_version(),
            plan,
            summary: report.summary.clone(),
            allure,
        };
        Ok((saved, report))
    }
    pub(crate) fn write(&self, dir: &Path) -> io::Result<()> {
        let file = fs::File::create_new(dir.join("results.json"))?;
        use std::io::Write;
        let mut writer = std::io::BufWriter::with_capacity(65536, file);
        serde_json::to_writer(&mut writer, self)?;
        writer.flush()?;
        Ok(())
    }
}
