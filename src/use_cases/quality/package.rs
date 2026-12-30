//! Versioned results and package integrity checks.
mod allure;
use super::{model, privacy, Saved};
use crate::support::fs::{is_plain_filesystem_entry, open_regular_file_without_following_leaf};
pub(crate) use allure::capture;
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Diagnostics,
    Site,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Response {
    pub(crate) run_id: String,
    revision: String,
    attempt: NonZeroU32,
    kind: Kind,
    pub(crate) files: usize,
    pub(crate) manifest_sha256: String,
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

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Invalid(&'static str);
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
pub(crate) fn safe_name(name: &str) -> bool {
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
fn open(path: &Path) -> io::Result<fs::File> {
    let m = fs::symlink_metadata(path)?;
    require(
        m.is_file() && is_plain_filesystem_entry(&m),
        "expected a regular file",
    )?;
    let file = open_regular_file_without_following_leaf(OpenOptions::new().read(true), path)?;
    require(
        crate::support::path::single_link(&file)?,
        "unexpected hard link",
    )?;
    Ok(file)
}
fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = vec![];
    open(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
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

fn core(mut plan: model::Plan, sources: bool) -> io::Result<(model::Report, Files)> {
    require(
        plan.revision.as_deref().is_some_and(model::identifier),
        "a revision is required",
    )?;
    require(
        !plan.allure && plan.results.iter().all(|r| r.attachments.is_empty()),
        "unexpected plan content",
    )?;
    if !sources {
        plan.modules.clear();
    }
    privacy::prepare(&mut plan).map_err(invalid)?;
    // Keep the version 1 canonical JSON form, including the original omission of empty attachments.
    let mut wire = serde_json::to_value(&plan)?;
    for r in wire["results"].as_array_mut().unwrap() {
        r.as_object_mut().unwrap().remove("attachments");
    }
    let report = model::collect(plan).map_err(invalid)?;
    require(
        report.modules.len() == wire["modules"].as_array().unwrap().len(),
        "foreign module revision",
    )?;

    let mut files = Files::new();
    files.insert("plan.json".into(), ("plan", serde_json::to_vec(&wire)?));
    files.insert(
        "summary.json".into(),
        ("summary", serde_json::to_vec(&report.summary)?),
    );
    let finals: BTreeSet<_> = report
        .analyzers
        .iter()
        .filter(|a| a.findings.is_some())
        .filter_map(|a| a.steps.last().copied())
        .collect();
    for (i, row) in report.steps.iter().enumerate() {
        if row.result.status != model::Status::Completed
            || (row.step.analyzer.is_some() && !finals.contains(&i))
        {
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

pub(crate) fn export(
    dir: &Path,
    out: &Path,
    attempt: NonZeroU32,
    kind: Kind,
    sources: bool,
    attachments: bool,
) -> io::Result<Response> {
    directory(dir)?;
    require(
        fs::symlink_metadata(out).is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
        "choose a new output directory",
    )?;
    require(
        !attachments || kind == Kind::Site,
        "--include-attachments requires --kind site",
    )?;
    let saved: Saved = serde_json::from_slice(
        &read(&dir.join("results.json"))
            .map_err(|_| invalid("expected results.json from quality run or quality report"))?,
    )
    .map_err(|_| invalid("invalid saved results"))?;
    require(
        matches!(saved.schema_version, 1 | 2),
        "unsupported saved results version",
    )?;
    let (report, files) = core(saved.plan, sources)?;
    require(
        saved.schema_version == report.format_version(),
        "saved result version does not match plan",
    )?;
    require(
        report.summary == saved.summary,
        "quality summary changed during export",
    )?;
    let parent = out
        .parent()
        .filter(|v| !v.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let mut inventory = entries(&files);
    if kind == Kind::Site {
        let root = dir
            .parent()
            .ok_or_else(|| invalid("missing run directory"))?;
        let mut names = BTreeSet::new();
        for row in &report.steps {
            if let Some(batch) = saved.allure.get(&row.step.id) {
                require(
                    root.file_name().and_then(|s| s.to_str()) == Some(&report.summary.run_id),
                    "foreign Allure run",
                )?;
                allure::append(
                    root,
                    batch,
                    stage.path(),
                    attachments,
                    &mut inventory,
                    &mut names,
                )?;
            } else if has_tests(row) {
                return Err(invalid(
                    "test results require a registered Allure directory",
                ));
            }
        }
    }
    inventory.sort_by(|a, b| a.path.cmp(&b.path));
    let manifest = Manifest {
        schema_version: saved.schema_version,
        run_id: report.summary.run_id,
        revision: report.revision.unwrap(),
        attempt,
        kind,
        profile: report.profile,
        steps: report.steps.into_iter().map(|r| r.step.id).collect(),
        include_sources: sources,
        files: inventory,
    };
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

pub(crate) fn verify(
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
        matches!(m.schema_version, 1 | 2)
            && m.run_id == run
            && m.revision == revision
            && m.attempt == attempt,
        "unexpected version, run, revision or attempt",
    )?;
    // Enumerate actual entries. Never open a path supplied by the manifest.
    let mut names = BTreeSet::new();
    let mut site = vec![];
    for entry in fs::read_dir(root)? {
        let e = entry?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid filename"))?;
        if name == "allure-results" && m.kind == Kind::Site {
            site = allure::validate(&e.path())?;
        } else if name != "manifest.json" {
            names.insert(name);
        }
    }
    let plan = read(&root.join("plan.json"))?;
    let input: model::Plan = serde_json::from_slice(&plan).map_err(|_| invalid("invalid plan"))?;
    let (report, files) = core(input, m.include_sources)?;
    require(
        m.schema_version == report.format_version(),
        "package version does not match plan",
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
    }
    site.extend(entries(&files));
    site.sort_by(|a, b| a.path.cmp(&b.path));
    require(site == m.files, "file inventory or digest mismatch")?;
    Ok(Response {
        run_id: m.run_id,
        revision: m.revision,
        attempt,
        kind: m.kind,
        files: m.files.len(),
        manifest_sha256: digest,
    })
}
