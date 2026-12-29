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
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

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
        let tests = expected_tests(&plan)?.max(package_records(&path, &plan));
        (Some(plan), tests)
    } else {
        (None, 1)
    };
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(io_error)?;
    let stage = tempfile::tempdir_in(parent).map_err(io_error)?;
    let generated = if expected == 0 {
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
fn package_records(path: &Path, plan: &Value) -> u64 {
    let Some(manifest) = path
        .parent()
        .and_then(|dir| read_json(&dir.join("manifest.json")))
    else {
        return 0;
    };
    if manifest["kind"] != "site"
        || manifest["run_id"] != plan["run_id"]
        || manifest["revision"] != plan["revision"]
    {
        return 0;
    }
    manifest["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["path"].as_str())
        .filter(|p| p.starts_with("allure-results/") && p.ends_with("-result.json"))
        .count() as u64
}

// The site package records both native cases and aggregate-only external results.
fn expected_tests(plan: &Value) -> Result<u64, UseCaseError> {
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
    rows.iter().try_fold(0u64, |sum, r| {
        let count = r["cases"].as_array().map_or(0, |c| c.len() as u64);
        let tests = r["metrics"]
            .get("tests")
            .map(|n| n.as_u64().ok_or_else(bad))
            .transpose()?
            .unwrap_or(0);
        sum.checked_add(count.max(tests)).ok_or_else(bad)
    })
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

fn generate(results: &Path, history: Option<&Path>, stage: &Path, expected: u64) -> Check<u64> {
    // Keep the generator's input and any partial output outside the published tree.
    let temp = tempfile::tempdir_in(stage.parent().ok_or(GENERATOR)?).map_err(|_| GENERATOR)?;
    let input = temp.path().join("results");
    fs::create_dir(&input).map_err(|_| GENERATOR)?;
    let Batch {
        count,
        mut expected_totals,
        missing,
    } = copy_results(results, &input)?;
    if count < expected {
        return Err(RESULTS);
    }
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
            } else if !data.is_array() {
                return Err(HISTORY);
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

fn copy_results(src: &Path, dest: &Path) -> Check<Batch> {
    let mut batch = Batch::default();
    for entry in fs::read_dir(src).map_err(|_| RESULTS)? {
        let entry = entry.map_err(|_| RESULTS)?;
        let name = entry.file_name().into_string().map_err(|_| RESULTS)?;
        let case = name.ends_with("-result.json");
        if !case && !name.ends_with("-container.json") {
            continue;
        }
        let target = dest.join(&name);
        copy_file(&entry.path(), &target)?;
        let value = read_json(&target).filter(Value::is_object).ok_or(RESULTS)?;
        if case {
            if value["name"].as_str().is_none_or(str::is_empty) {
                return Err(RESULTS);
            }
            if let Some(id) = value["historyId"].as_str().filter(|s| !s.trim().is_empty()) {
                batch.expected_totals.insert(id.to_owned(), 1);
            } else {
                batch.missing += 1;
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
