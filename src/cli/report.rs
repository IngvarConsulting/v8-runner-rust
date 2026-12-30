//! Offline Allure report generation and handoff to Quality Gate.
use super::{args::ReportCommand, signal::CliSignalGuard};
use crate::{
    command_envelope::Envelope,
    output::presenter::Presenter,
    platform::process::{ProcessExecutor, ProcessRequest, ProcessRunner},
    support::path::resolve_from,
    use_cases::{
        context::{CommandName, ExecutionContext, InterruptionSafetyClass},
        result::{UseCaseError, UseCaseErrorKind},
    },
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Summary {
    Generated,
    Skipped,
}

fn invalid(reason: &str) -> UseCaseError {
    UseCaseError::new(
        UseCaseErrorKind::Validation,
        format!("report allure: {reason}"),
    )
}

fn io_error(_: std::io::Error) -> UseCaseError {
    UseCaseError::new(
        UseCaseErrorKind::Runtime,
        "report allure: cannot write report directory",
    )
}

pub(crate) fn run(
    args: &ReportCommand,
    presenter: &Presenter,
    workdir: Option<&str>,
) -> Result<i32, UseCaseError> {
    let start = Instant::now();
    let ReportCommand::Allure {
        results,
        out,
        history,
        plan,
    } = args;
    let root = Path::new(workdir.unwrap_or("."));
    let out = resolve_from(root, out);
    if out.try_exists().map_err(io_error)? {
        return Err(invalid("choose a new output directory"));
    }
    let (mut plan, expected) = if let Some(path) = plan {
        let path = resolve_from(root, path);
        let plan = read_json(&path).ok_or_else(|| invalid("cannot read plan"))?;
        let tests = expected_tests(&plan, &path)?;
        (Some(plan), tests)
    } else {
        (
            None,
            Expected {
                minimum: 1,
                ..Default::default()
            },
        )
    };
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(io_error)?;
    let stage = tempfile::tempdir_in(parent).map_err(io_error)?;
    let generated = if expected.minimum == 0 {
        Ok(Summary::Skipped)
    } else {
        generate(
            &resolve_from(root, results),
            history.as_ref().map(|p| resolve_from(root, p)).as_deref(),
            stage.path(),
            expected,
        )
        .map(|missing| {
            if missing > 0 {
                let warning = format!(
                    "Allure results without historyId: {missing}. These results lack history and retry grouping."
                );
                presenter.note_leading_warnings("report allure", &[warning]);
            }
            Summary::Generated
        })
    };
    let duration = start.elapsed().as_millis() as u64;
    if let Some(ref mut plan) = plan {
        plan["allure"] = json!(matches!(generated, Ok(Summary::Generated)));
        if let Err(reason) = generated {
            let steps = plan["steps"].as_array_mut().unwrap();
            let mut id = String::from("report-allure");
            let mut index = 1;
            while steps.iter().any(|s| s["id"] == id) {
                index += 1;
                id = format!("report-allure-{index}");
            }
            steps.push(json!({"id":id,"name":"Сборка Allure","group":"Отчёты","required":true}));
            let row = json!({"run_id":plan["run_id"],"step_id":id,"status":"unfinished","duration_ms":duration,"reason":reason});
            plan["results"].as_array_mut().unwrap().push(row);
        }
        fs::write(stage.path().join("plan.json"), plan.to_string()).map_err(io_error)?;
    }
    if generated.is_ok() || plan.is_some() {
        fs::rename(stage.path(), out).map_err(io_error)?;
    }
    let summary = generated.map_err(|reason| {
        UseCaseError::new(
            UseCaseErrorKind::Runtime,
            format!("report allure: {reason}"),
        )
    })?;
    if presenter.is_json() {
        presenter.print_envelope(&Envelope::ok("report allure", duration, summary));
    } else {
        presenter.print_bare(match summary {
            Summary::Generated => "Allure report generated",
            Summary::Skipped => "No tests in plan. Allure report skipped.",
        });
    }
    Ok(0)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

// An external producer can register results without reporting a test count.
// CI verifies the package first. Never open paths taken from the manifest.
fn package_records(path: &Path, plan: &Value) -> Option<(PathBuf, BTreeSet<String>)> {
    let dir = path.parent()?;
    let manifest = read_json(&dir.join("manifest.json"))?;
    if manifest["kind"] != "site"
        || manifest["run_id"] != plan["run_id"]
        || manifest["revision"] != plan["revision"]
    {
        return None;
    }
    let records = manifest["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["path"].as_str())
        .filter_map(|p| p.strip_prefix("allure-results/"))
        .filter(|p| p.ends_with("-result.json"))
        .map(str::to_owned)
        .collect();
    Some((dir.join("allure-results"), records))
}

#[derive(Default)]
struct Expected {
    minimum: u64,
    cases: BTreeMap<(String, String), u64>,
    package: Option<(PathBuf, BTreeSet<String>)>,
}

fn planned_case(row: &Value) -> Option<(String, String)> {
    let status = row["status"].as_str()?.to_ascii_lowercase();
    Some((
        row["name"].as_str()?.to_owned(),
        if status == "error" {
            "broken".into()
        } else {
            status
        },
    ))
}

// The site package records both native cases and aggregate-only external results.
fn expected_tests(plan: &Value, path: &Path) -> Result<Expected, UseCaseError> {
    let bad = || invalid("expected a saved Quality Gate plan with results");
    let steps = plan["steps"].as_array().ok_or_else(bad)?;
    let rows = plan["results"].as_array().ok_or_else(bad)?;
    if plan["run_id"].as_str().is_none_or(str::is_empty)
        || steps.is_empty()
        || steps.len() != rows.len()
        || steps.iter().any(|s| {
            !s["id"].is_string()
                || !rows
                    .iter()
                    .any(|r| r["step_id"] == s["id"] && r["run_id"] == plan["run_id"])
        })
    {
        return Err(bad());
    }
    let mut expected = Expected {
        package: package_records(path, plan),
        ..Default::default()
    };
    for r in rows {
        let cases = match r.get("cases") {
            Some(v) => v.as_array().ok_or_else(bad)?.as_slice(),
            None => &[],
        };
        for case in cases {
            *expected
                .cases
                .entry(planned_case(case).ok_or_else(bad)?)
                .or_default() += 1;
        }
        let tests = r["metrics"]
            .get("tests")
            .map(|n| n.as_u64().ok_or_else(bad))
            .transpose()?
            .unwrap_or(0);
        expected.minimum = expected
            .minimum
            .checked_add((cases.len() as u64).max(tests))
            .ok_or_else(bad)?;
    }
    if let Some((_, files)) = &expected.package {
        expected.minimum = expected.minimum.max(files.len() as u64);
    }
    Ok(expected)
}

type Check<T> = Result<T, &'static str>;
const RESULTS: &str = "missing or invalid Allure results";
const HISTORY: &str = "missing or invalid Allure history";
const GENERATOR: &str = "Allure 2 failed to generate a complete report";

fn allure_program() -> Check<std::path::PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["allure.bat", "allure.cmd", "allure.exe"]
    } else {
        &["allure"]
    };
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .flat_map(|dir| {
            names
                .iter()
                .map(move |name| resolve_from(&dir, Path::new(name)))
        })
        .find(|file| file.is_file())
        .ok_or("install Allure 2 on PATH")
}

// Allure 2 can discard the entire file after a malformed entry and still exit successfully.
fn history_totals(data: &Value) -> Check<BTreeMap<String, u64>> {
    let mut totals = BTreeMap::new();
    for (id, entry) in data.as_object().ok_or(HISTORY)? {
        let total = entry["statistic"]["total"].as_u64().ok_or(HISTORY)?;
        let items = entry["items"].as_array().ok_or(HISTORY)?;
        if items.is_empty()
            || items.len() as u64 > total
            || items
                .iter()
                .any(|item| !item["uid"].is_string() || !item["status"].is_string())
        {
            return Err(HISTORY);
        }
        totals.insert(id.clone(), total);
    }
    Ok(totals)
}

// Allure 2 writes the current launch first and retains at most 19 earlier points.
fn trend<'a>(name: &str, data: &'a Value) -> Check<&'a [Value]> {
    let required: &[&str] = match name {
        "history-trend.json" => &["total", "passed", "failed", "broken", "skipped", "unknown"],
        "duration-trend.json" => &["duration"],
        "retry-trend.json" => &["run", "retry"],
        "categories-trend.json" => &[],
        _ => return Err(HISTORY),
    };
    let points = data.as_array().ok_or(HISTORY)?;
    for point in points {
        let values = point["data"].as_object().ok_or(HISTORY)?;
        if required.iter().any(|key| !values.contains_key(*key))
            || values.values().any(|n| !n.is_u64())
        {
            return Err(HISTORY);
        }
    }
    Ok(points)
}

fn generate(
    results: &Path,
    history: Option<&Path>,
    stage: &Path,
    mut expected: Expected,
) -> Check<u64> {
    if let Some((dir, _)) = &expected.package {
        if dir.canonicalize().map_err(|_| RESULTS)?
            != results.canonicalize().map_err(|_| RESULTS)?
        {
            return Err(RESULTS);
        }
    }
    // Keep the generator's input and any partial output outside the published tree.
    let temp = tempfile::tempdir_in(stage.parent().ok_or(GENERATOR)?).map_err(|_| GENERATOR)?;
    let input = temp.path().join("results");
    fs::create_dir(&input).map_err(|_| GENERATOR)?;
    let Batch {
        count,
        mut expected_totals,
        missing,
    } = copy_results(results, &input, &mut expected)?;
    if count < expected.minimum
        || expected.cases.values().any(|n| *n > 0)
        || expected.package.is_some_and(|(_, files)| !files.is_empty())
    {
        return Err(RESULTS);
    }
    let mut trends = Vec::new();
    if let Some(previous) = history {
        let dest = input.join("history");
        fs::create_dir(&dest).map_err(|_| HISTORY)?;
        for name in [
            "history.json",
            "history-trend.json",
            "duration-trend.json",
            "categories-trend.json",
            "retry-trend.json",
        ] {
            let file = previous.join(name);
            if name != "history.json" && !file.try_exists().map_err(|_| HISTORY)? {
                continue;
            }
            copy_file(&file, &dest.join(name)).map_err(|_| HISTORY)?;
            let data = read_json(&dest.join(name)).ok_or(HISTORY)?;
            if name == "history.json" {
                for (id, total) in history_totals(&data)? {
                    // Preserve previous tests even when the current selection is different.
                    let minimum = expected_totals.entry(id).or_default();
                    *minimum = minimum.checked_add(total).ok_or(HISTORY)?;
                }
            } else {
                let points = trend(name, &data)?;
                trends.push((name, points[..points.len().min(19)].to_vec()));
            }
        }
    }
    let request = ProcessRequest {
        program: allure_program()?,
        args: ["generate", "results", "-o", "site"]
            .map(String::from)
            .to_vec(),
        workdir: Some(temp.path().to_owned()),
        stdout_log_path: None,
        stderr_log_path: None,
        startup_probe: None,
        windows_verbatim_args: vec![],
    };
    let ctx = ExecutionContext::cli(CommandName::ReportAllure);
    let _guard = CliSignalGuard::install(ctx.cancellation());
    let policy = ctx.process_policy(InterruptionSafetyClass::Interruptible, None);
    let result = ProcessExecutor
        .run_with_policy(&request, &policy)
        .map_err(|_| GENERATOR)?;
    let site = temp.path().join("site");
    if result.outcome().is_err()
        || result.interruption.is_some()
        || !site
            .join("index.html")
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
        || fs::read_dir(site.join("data/test-cases"))
            .map_err(|_| GENERATOR)?
            .count() as u64
            != count
    {
        return Err(GENERATOR);
    }
    // Retries count as one launch. Allure caps the items list, but not the statistic.
    let after = history_totals(&read_json(&site.join("history/history.json")).ok_or(GENERATOR)?)?;
    if expected_totals
        .iter()
        .any(|(id, minimum)| after.get(id).is_none_or(|total| total < minimum))
    {
        return Err("Allure 2 did not continue test history");
    }
    for (name, previous) in trends {
        let data = read_json(&site.join("history").join(name)).ok_or(HISTORY)?;
        let points = trend(name, &data)?;
        if points.len() != previous.len() + 1
            || points[1..].iter().zip(previous).any(|(new, old)| {
                new["data"] != old["data"] || new["buildOrder"] != old["buildOrder"]
            })
        {
            return Err("Allure 2 did not continue trend history");
        }
    }
    fs::rename(site, stage.join("allure")).map_err(|_| GENERATOR)?;
    Ok(missing)
}

fn copy_file(src: &Path, dest: &Path) -> Check<()> {
    if !src.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(RESULTS);
    }
    fs::copy(src, dest).map_err(|_| RESULTS)?;
    Ok(())
}

#[derive(Default)]
struct Batch {
    count: u64,
    expected_totals: BTreeMap<String, u64>,
    missing: u64,
}

fn copy_results(src: &Path, dest: &Path, expected: &mut Expected) -> Check<Batch> {
    let mut batch = Batch::default();
    for entry in fs::read_dir(src).map_err(|_| RESULTS)? {
        let entry = entry.map_err(|_| RESULTS)?;
        let name = entry.file_name().into_string().map_err(|_| RESULTS)?;
        let case = name.ends_with("-result.json");
        if !case && !name.ends_with("-container.json") {
            continue;
        }
        let target = dest.join(&name);
        if !entry.file_type().map_err(|_| RESULTS)?.is_file() {
            return Err(RESULTS);
        }
        // Give Allure the exact bytes we validated, without reopening the staged file.
        let bytes = fs::read(entry.path()).map_err(|_| RESULTS)?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| RESULTS)?;
        if !value.is_object() {
            return Err(RESULTS);
        }
        fs::write(target, bytes).map_err(|_| RESULTS)?;
        if case {
            if value["name"].as_str().is_none_or(str::is_empty) {
                return Err(RESULTS);
            }
            if let Some(id) = value["historyId"].as_str().filter(|s| !s.trim().is_empty()) {
                batch.expected_totals.insert(id.to_owned(), 1);
            } else {
                batch.missing += 1;
            }
            if let Some((_, files)) = &mut expected.package {
                if !files.remove(&name) {
                    return Err(RESULTS);
                }
            }
            // Each attempt can satisfy at most one declared case. Extra retries are allowed.
            if !expected.cases.is_empty() {
                let key = (
                    value["name"].as_str().ok_or(RESULTS)?.to_owned(),
                    value["status"].as_str().ok_or(RESULTS)?.to_owned(),
                );
                if let Some(n) = expected.cases.get_mut(&key) {
                    *n = n.saturating_sub(1);
                }
            }
            batch.count += 1;
        }
        attachments(&value, src, dest)?;
    }
    Ok(batch)
}

fn attachments(node: &Value, src: &Path, dest: &Path) -> Check<()> {
    if let Some(items) = node.get("attachments") {
        for item in items.as_array().ok_or(RESULTS)? {
            let name = item["source"].as_str().ok_or(RESULTS)?;
            if name.contains(['/', '\\', ':'])
                || Path::new(name).file_name() != Some(name.as_ref())
                || name.ends_with("-result.json")
                || name.ends_with("-container.json")
            {
                return Err(RESULTS);
            }
            copy_file(&src.join(name), &dest.join(name))?;
        }
    }
    for key in ["steps", "befores", "afters"] {
        if let Some(items) = node.get(key) {
            for item in items.as_array().ok_or(RESULTS)? {
                attachments(item, src, dest)?;
            }
        }
    }
    Ok(())
}
