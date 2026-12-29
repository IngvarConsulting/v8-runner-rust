//! Only reconstructed report data and registered Allure results cross the CI boundary.
mod allure;
use super::{model, render, Envelope, Presenter, UseCaseError, UseCaseErrorKind};
use crate::support::fs::{is_plain_filesystem_entry, open_regular_file_without_following_leaf};
pub(super) use allure::{capture, Batch};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{self, Read},
    num::NonZeroU32,
    path::Path,
};

#[derive(
    Clone, Copy, Debug, clap::ValueEnum, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Diagnostics,
    Site,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Response {
    run_id: String,
    revision: String,
    attempt: NonZeroU32,
    kind: Kind,
    files: usize,
    manifest_sha256: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u8,
    run_id: String,
    revision: String,
    attempt: NonZeroU32,
    kind: Kind,
    profile: String,
    steps: Vec<String>,
    include_sources: bool,
    files: Vec<Entry>,
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Entry {
    role: String,
    path: String,
    size: u64,
    sha256: String,
}

pub(super) fn present(
    command: &'static str,
    presenter: &Presenter,
    result: io::Result<Response>,
) -> Result<i32, UseCaseError> {
    let data = result.map_err(|e| {
        let msg = if e.kind() == io::ErrorKind::InvalidData
            && e.get_ref().is_some_and(|v| v.is::<Invalid>())
        {
            e.to_string()
        } else {
            "cannot read or write package data".into()
        };
        UseCaseError::new(UseCaseErrorKind::Validation, format!("{command}: {msg}"))
    })?;
    if presenter.is_json() {
        presenter.print_envelope(&Envelope::ok(command, 0, data));
    } else {
        presenter.print_bare(&format!(
            "{} · {} files · SHA-256 {}",
            data.run_id, data.files, data.manifest_sha256
        ));
    }
    Ok(0)
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Invalid(&'static str);
fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, Invalid(message))
}
fn require(ok: bool, message: &'static str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(invalid(message))
    }
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub(super) fn safe_name(name: &str) -> bool {
    model::identifier(name)
        && !name.ends_with('.')
        && !matches!(
            name.split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase()
                .as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "LPT1"
        )
}
fn directory(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    require(
        m.is_dir() && is_plain_filesystem_entry(&m),
        "expected a plain directory",
    )
}
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let m = fs::symlink_metadata(path)?;
    require(
        m.is_file() && is_plain_filesystem_entry(&m),
        "expected a regular file",
    )?;
    let mut bytes = vec![];
    open_regular_file_without_following_leaf(OpenOptions::new().read(true), path)?
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn scrub(s: &mut String) {
    let original = s.clone();
    render::scrub(s);
    if *s != original {
        *s = "[скрыто]".into();
        return;
    }
    static PATH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
        r#"(?i)([a-z]:[\\/]|\\\\|(?:^|[\s"'=(,:])[/\\]|(?:^|[/\\])\.\.[/\\]|file:|(?:^|\s)--(?:pass|auth|key)\b)"#
    ).unwrap()
    });
    if PATH.is_match(s) {
        *s = "[скрыто]".into()
    }
}
fn sanitize(value: &mut Value) {
    match value {
        Value::String(s) => scrub(s),
        Value::Array(items) => items.iter_mut().for_each(sanitize),
        Value::Object(map) => map.values_mut().for_each(sanitize),
        _ => {}
    }
}

type Files = BTreeMap<String, (&'static str, Vec<u8>)>;
fn entries(files: &Files) -> Vec<Entry> {
    files
        .iter()
        .map(|(path, (role, bytes))| Entry {
            role: role.to_string(),
            path: path.clone(),
            size: bytes.len() as u64,
            sha256: hash(bytes),
        })
        .collect()
}

// Split the flattened report rows back into the two records accepted by quality report.
// Never follow paths in report attachments or serialize the original command arguments.
fn projection(report: &Value, sources: bool) -> io::Result<Value> {
    require(report["schema_version"] == 1, "unsupported report version")?;
    let mut input = json!({
        "run_id":report["run_id"],"revision":report["revision"],"profile":report["profile"],
        "started_at":report["started_at"],"duration_ms":report["duration_ms"],
        "modules":if sources {report["modules"].clone()}else{json!([])}
    });
    let mut steps = vec![];
    let mut results = vec![];
    for row in report["steps"]
        .as_array()
        .ok_or_else(|| invalid("missing steps"))?
    {
        let mut step = json!({});
        for key in [
            "id",
            "name",
            "group",
            "required",
            "analyzer",
            "source_set",
            "limits",
        ] {
            step[key] = row[key].clone();
        }
        let mut result = json!({"step_id":row["id"],"run_id":report["run_id"]});
        for key in [
            "status",
            "duration_ms",
            "reason",
            "dependency",
            "metrics",
            "cases",
            "findings",
        ] {
            result[key] = row[key].clone();
        }
        steps.push(step);
        results.push(result);
    }
    input["steps"] = Value::Array(steps);
    input["results"] = Value::Array(results);
    sanitize(&mut input);
    require(
        input["revision"] == report["revision"] && input["run_id"] == report["run_id"],
        "unsafe run identity",
    )?;
    Ok(input)
}

fn core(plan: Value, sources: bool) -> io::Result<(model::Report, Files)> {
    let parsed: model::Plan =
        serde_json::from_value(plan.clone()).map_err(|_| invalid("invalid saved plan"))?;
    require(
        parsed.revision.as_deref().is_some_and(model::identifier),
        "a revision is required",
    )?;
    for keys in parsed
        .steps
        .iter()
        .map(|s| s.limits.keys())
        .chain(parsed.results.iter().map(|r| r.metrics.keys()))
    {
        for key in keys {
            let mut checked = key.clone();
            scrub(&mut checked);
            require(checked == *key, "sensitive metric name")?;
        }
    }
    let report = model::collect(parsed).map_err(invalid)?;
    require(
        projection(&serde_json::to_value(&report)?, sources)? == plan,
        "unexpected plan content",
    )?;
    let mut files = Files::new();
    files.insert("plan.json".into(), ("plan", serde_json::to_vec(&plan)?));
    files.insert(
        "summary.json".into(),
        ("summary", serde_json::to_vec(&report.summary)?),
    );
    let finals: BTreeSet<_> = report
        .analyzers
        .iter()
        .filter_map(|a| a.steps.last().copied())
        .collect();
    for (i, row) in report.steps.iter().enumerate() {
        if row.step.analyzer.is_some() && !finals.contains(&i) {
            continue;
        }
        let Some(items) = &row.result.findings else {
            continue;
        };
        let results: Vec<_> = items.iter().map(sarif_result).collect();
        let sarif = json!({"version":"2.1.0","runs":[{"tool":{"driver":{"name":row.step.analyzer.as_ref().unwrap_or(&row.step.name)}},
            "properties":{"v8SourceSet":row.step.source_set},"results":results}]});
        files.insert(
            format!("final-{i}.sarif"),
            ("sarif", serde_json::to_vec(&sarif)?),
        );
    }
    Ok((report, files))
}

fn sarif_result(f: &model::Finding) -> Value {
    let level = match f.severity.as_str() {
        "error" | "warning" | "note" | "none" => &f.severity,
        _ => "warning",
    };
    let mut location = json!({"artifactLocation":{"uri":f.object}});
    if let Some(line) = f.line.filter(|n| *n > 0) {
        location["region"] = json!({"startLine":line});
        if let Some(col) = f.column.filter(|n| *n > 0) {
            location["region"]["startColumn"] = json!(col);
        }
    }
    let mut result = json!({"ruleId":f.rule,"level":level,"message":{"text":f.message},"locations":[{"physicalLocation":location}]});
    if let Some(reason) = &f.excluded {
        result["suppressions"] =
            json!([{"kind":"external","status":"accepted","justification":reason}]);
    }
    result
}

fn has_tests(row: &model::Row) -> bool {
    !row.result.cases.is_empty() || row.result.metrics.get("tests").is_some_and(|n| *n > 0)
}

pub(super) fn export(
    dir: &Path,
    out: &Path,
    attempt: NonZeroU32,
    kind: Kind,
    sources: bool,
) -> io::Result<Response> {
    directory(dir)?;
    require(
        fs::symlink_metadata(out).is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
        "choose a new output directory",
    )?;
    let raw: Value = serde_json::from_slice(&read(&dir.join("report.json"))?)
        .map_err(|_| invalid("invalid report"))?;
    let (report, mut files) = core(projection(&raw, sources)?, sources)?;
    if kind == Kind::Site {
        let root = dir
            .parent()
            .ok_or_else(|| invalid("missing run directory"))?;
        let mut names = BTreeSet::new();
        for (row, saved) in report.steps.iter().zip(raw["steps"].as_array().unwrap()) {
            if let Some(v) = saved.get("allure_batch") {
                require(
                    root.file_name().and_then(|s| s.to_str()) == Some(&report.summary.run_id),
                    "foreign Allure run",
                )?;
                let batch: Batch = serde_json::from_value(v.clone())
                    .map_err(|_| invalid("invalid Allure batch"))?;
                allure::append(root, &batch, &mut files, &mut names)?;
            } else if has_tests(row) {
                return Err(invalid(
                    "test results require a registered Allure directory",
                ));
            }
        }
    }
    let manifest = Manifest {
        schema_version: 1,
        run_id: report.summary.run_id,
        revision: report.revision.unwrap(),
        attempt,
        kind,
        profile: report.profile,
        steps: report.steps.into_iter().map(|r| r.step.id).collect(),
        include_sources: sources,
        files: entries(&files),
    };
    let parent = out
        .parent()
        .filter(|v| !v.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    for (name, (_, bytes)) in files {
        let path = stage.path().join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    fs::write(
        stage.path().join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    let response = verify(
        stage.path(),
        &manifest.run_id,
        &manifest.revision,
        attempt,
        None,
    )?;
    fs::rename(stage.path(), out)?;
    Ok(response)
}

pub(super) fn verify(
    root: &Path,
    run: &str,
    revision: &str,
    attempt: NonZeroU32,
    expected: Option<&str>,
) -> io::Result<Response> {
    directory(root)?;
    let bytes = read(&root.join("manifest.json"))?;
    let digest = hash(&bytes);
    require(
        expected.is_none_or(|s| s == digest),
        "manifest digest mismatch",
    )?;
    let m: Manifest = serde_json::from_slice(&bytes).map_err(|_| invalid("invalid manifest"))?;
    require(
        m.schema_version == 1 && m.run_id == run && m.revision == revision && m.attempt == attempt,
        "unexpected version, run, revision or attempt",
    )?;
    // Enumerate actual entries. Never open a path supplied by the manifest.
    let mut names = BTreeSet::new();
    let mut site = BTreeMap::new();
    let mut folded = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let e = entry?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid filename"))?;
        if name == "allure-results" && m.kind == Kind::Site {
            directory(&e.path())?;
            for item in fs::read_dir(e.path())? {
                let item = item?;
                let file = item
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid("invalid Allure filename"))?;
                require(
                    safe_name(&file) && folded.insert(file.to_lowercase()),
                    "unsafe or duplicate Allure filename",
                )?;
                site.insert(file, read(&item.path())?);
            }
            require(!site.is_empty(), "empty Allure directory")?;
        } else if name != "manifest.json" {
            names.insert(name);
        }
    }
    let plan = read(&root.join("plan.json"))?;
    let (report, mut files) = core(
        serde_json::from_slice(&plan).map_err(|_| invalid("invalid plan"))?,
        m.include_sources,
    )?;
    require(
        report.summary.run_id == run
            && report.revision.as_deref() == Some(revision)
            && report.profile == m.profile
            && report.steps.iter().map(|r| &r.step.id).eq(&m.steps),
        "unexpected plan identity",
    )?;
    require(names.iter().eq(files.keys()), "missing or extra files")?;
    for (name, (_, expected)) in &files {
        require(read(&root.join(name))? == *expected, "damaged result")?;
    }
    if m.kind == Kind::Site {
        require(
            !report.steps.iter().any(has_tests) || !site.is_empty(),
            "missing Allure results",
        )?;
        allure::validate(site, &mut files)?;
    }
    require(
        entries(&files) == m.files,
        "file inventory or digest mismatch",
    )?;
    Ok(Response {
        run_id: m.run_id,
        revision: m.revision,
        attempt,
        kind: m.kind,
        files: files.len(),
        manifest_sha256: digest,
    })
}
