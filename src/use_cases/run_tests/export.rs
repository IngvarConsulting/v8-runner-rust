//! Export only results from the JUnit report already accepted for this run.
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{open_junit, RunArtifacts, TestArgs, TestReport, TestStatus};
use crate::domain::artifact::{
    ArtifactKind, ArtifactRef, ArtifactSet, ARTIFACT_ROLE_ALLURE, ARTIFACT_ROLE_REPORT,
};
use crate::domain::runner::RunnerKind;
mod native;
use crate::domain::test::{AllureSource, TestCase, TestProblem, TestSuite};
use crate::support::allure::{validate, Kind};
use crate::support::path::{absolute_from_current_dir, nearest_existing_canonical_path};

pub(super) fn combine(
    args: &TestArgs,
    mut retained: ArtifactSet,
    exported: ArtifactSet,
) -> ArtifactSet {
    // With --junit-dir only the published copy may claim the report role.
    if args.junit_dir.is_some() {
        retained
            .items
            .retain(|item| item.role.as_deref() != Some(ARTIFACT_ROLE_REPORT));
    }
    retained.items.extend(exported.items);
    retained
}

pub(super) fn publish(
    args: &TestArgs,
    artifacts: &RunArtifacts,
    report: &TestReport,
    xml: Option<&[u8]>,
    version: Option<&str>,
    exported: &mut ArtifactSet,
    warnings: &mut Vec<String>,
) -> io::Result<Option<AllureSource>> {
    if args.junit_dir.is_none() && args.allure_dir.is_none() {
        return Ok(None);
    }
    if artifacts.parsed_report.is_none() || open_junit(artifacts)?.is_none() {
        return Err(io::Error::other("cannot confirm the parsed JUnit report"));
    }
    let prepare = |path: &Path| -> io::Result<PathBuf> {
        if path.as_os_str().is_empty() {
            return Err(io::Error::other("empty report directory"));
        }
        let path = absolute_from_current_dir(path)?;
        if nearest_existing_canonical_path(&path)?.starts_with(&artifacts.canonical_run_dir) {
            return Err(io::Error::other(
                "report directory is inside the temporary run",
            ));
        }
        std::fs::create_dir_all(&path)?;
        Ok(path)
    };
    let junit = args.junit_dir.as_deref().map(prepare).transpose()?;
    let allure = args.allure_dir.as_deref().map(prepare).transpose()?;
    // Inspect the exact bytes selected for publication before writing either report.
    let mut native_batch = None;
    if let Some(dir) = &allure {
        match native::load(artifacts, report, &args.execution.profile.kind) {
            Ok(mut batch) => {
                batch.stage(dir, warnings)?;
                native_batch = Some(batch);
            }
            Err(reason)
                if artifacts.privacy.protected
                    && reason.kind() == io::ErrorKind::PermissionDenied =>
            {
                return Err(reason)
            }
            Err(reason) => warnings.push(format!(
                "Native Allure unavailable ({reason}), generated from JUnit"
            )),
        }
    }
    if let (Some(dir), Some(bytes)) = (junit, xml) {
        let path = dir.join(format!("{}.xml", Uuid::new_v4()));
        write_new(&path, bytes)?;
        exported.push(ArtifactRef::new(ArtifactKind::Report, path).with_role(ARTIFACT_ROLE_REPORT));
    }
    if let Some(dir) = allure {
        let engine = match args.execution.profile.kind {
            RunnerKind::YaXUnit => "YaXUnit",
            RunnerKind::Vanessa => "Vanessa",
            _ => return Err(io::Error::other("unknown test engine")),
        };
        let writer = Allure {
            engine,
            version: version.unwrap_or("unknown"),
            dir: &dir,
        };
        let source = if let Some(batch) = native_batch {
            batch.publish(&dir)?;
            AllureSource::Native
        } else {
            for suite in &report.suites {
                writer.suite(suite)?;
            }
            AllureSource::Generated
        };
        exported.push(ArtifactRef::new(ArtifactKind::Report, dir).with_role(ARTIFACT_ROLE_ALLURE));
        return Ok(Some(source));
    }
    Ok(None)
}

// CI can collect a directory while other processes are still adding results.
fn write_new(path: &Path, mut bytes: &[u8]) -> io::Result<()> {
    stage_file(path, &mut bytes)?.persist_noclobber(path)?;
    Ok(())
}

fn stage_file(path: &Path, input: &mut impl io::Read) -> io::Result<tempfile::TempPath> {
    let mut temp = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| io::Error::other("missing report directory"))?,
    )?;
    io::copy(input, temp.as_file_mut())?;
    Ok(temp.into_temp_path())
}

struct Allure<'a> {
    engine: &'a str,
    version: &'a str,
    dir: &'a Path,
}

fn status(value: &TestStatus) -> &'static str {
    match value {
        TestStatus::Passed => "passed",
        TestStatus::Failed => "failed",
        TestStatus::Skipped => "skipped",
        TestStatus::Error => "broken",
    }
}

fn details(problems: &[TestProblem], message: Option<&str>, trace: Option<&str>) -> Value {
    let messages = problems
        .iter()
        .filter_map(|p| p.message.as_deref().or(p.kind.as_deref()))
        .collect::<Vec<_>>();
    let traces = problems
        .iter()
        .filter_map(|p| p.stack_trace.as_deref())
        .collect::<Vec<_>>();
    json!({
        "message": if messages.is_empty() { message.unwrap_or_default().to_owned() } else { messages.join("\n") },
        "trace": if traces.is_empty() { trace.unwrap_or_default().to_owned() } else { traces.join("\n") }
    })
}

impl Allure<'_> {
    fn suite(&self, suite: &TestSuite) -> io::Result<()> {
        let mut children = Vec::new();
        for case in &suite.cases {
            let id = Uuid::new_v4().to_string();
            let result = self.result(suite, case, &id)?;
            validate(&result, Kind::Result)?;
            write_new(
                &self.dir.join(format!("{id}-result.json")),
                &serde_json::to_vec(&result)?,
            )?;
            if !suite.problems.is_empty() {
                children.push(id);
            }
        }
        // Suite problems are fixtures. They must not add test cases to the summary.
        if !suite.problems.is_empty() {
            let id = Uuid::new_v4().to_string();
            let fixtures: Vec<_> = suite
                .problems
                .iter()
                .map(|p| {
                    json!({
                        "name": suite.name, "status": status(&p.status),
                        "statusDetails": details(std::slice::from_ref(p), None, None),
                        "stage": "finished"
                    })
                })
                .collect();
            let container =
                json!({"uuid": id, "name": suite.name, "children": children, "befores": fixtures});
            validate(&container, Kind::Container)?;
            write_new(
                &self.dir.join(format!("{id}-container.json")),
                &serde_json::to_vec(&container)?,
            )?;
        }
        Ok(())
    }

    fn result(&self, suite: &TestSuite, case: &TestCase, id: &str) -> io::Result<Value> {
        let os = std::env::consts::OS;
        let identity = serde_json::to_vec(&(
            self.engine,
            &suite.package,
            &suite.name,
            &suite.class_name,
            &suite.context,
            &case.class_name,
            &case.name,
            &case.context,
        ))?;
        let test_id = format!("{:x}", Sha256::digest(identity));
        let history = format!(
            "{:x}",
            Sha256::digest(format!("{test_id}:{os}:{}", self.version))
        );
        let mut labels = vec![
            json!({"name":"framework", "value":self.engine}),
            json!({"name":"parentSuite", "value":self.engine}),
            json!({"name":"suite", "value":suite.name}),
        ];
        for (name, value) in [
            ("package", suite.package.as_ref()),
            (
                "testClass",
                case.class_name.as_ref().or(suite.class_name.as_ref()),
            ),
        ] {
            if let Some(value) = value {
                labels.push(json!({"name":name,"value":value}));
            }
        }
        for tag in suite.tags.iter().chain(&case.tags) {
            labels.push(json!({"name":"tag","value":tag}));
        }
        let mut parameters = vec![
            json!({"name":"OS","value":os}),
            json!({"name":"1C","value":self.version}),
        ];
        for (name, value) in [("suiteContext", &suite.context), ("context", &case.context)] {
            if let Some(value) = value {
                parameters.push(json!({"name":name,"value":value}));
            }
        }
        let full_name = [
            Some(self.engine),
            suite.package.as_deref(),
            Some(&suite.name),
            suite.class_name.as_deref(),
            case.class_name.as_deref(),
            Some(&case.name),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("::");
        let stop = chrono::Utc::now().timestamp_millis().unsigned_abs();
        Ok(json!({
            "uuid":id, "testCaseId":test_id, "historyId":history,
            "fullName":full_name,
            "name":case.name, "status":status(&case.status), "stage":"finished",
            "statusDetails":details(&case.problems, case.failure_message.as_deref(), case.stack_trace.as_deref()),
            "labels":labels, "parameters":parameters,
            "start":stop.saturating_sub(case.duration_ms), "stop":stop
        }))
    }
}
