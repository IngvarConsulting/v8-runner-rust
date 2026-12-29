//! Static analysis of project sources. Reports remain independent of the infobase.
mod support;
mod wire;
use super::context::{ExecutionContext, InterruptionSafetyClass};
use crate::config::model::{Analyzer, AppConfig};
use crate::platform::process::{ProcessExecutor, ProcessRequest, ProcessRunner};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct Summary {
    pub failed: bool,
    reports: Vec<Report>,
    sets: BTreeMap<String, support::Stats>,
    output: PathBuf,
}
#[derive(serde::Serialize, schemars::JsonSchema)]
struct Report {
    set: String,
    tool: String,
    original: Option<PathBuf>,
    version: Option<String>,
    error: Option<String>,
}

impl Summary {
    pub fn describe(&self) -> String {
        let mut lines = vec![format!("Analysis: {}", self.output.display())];
        for (name, stats) in &self.sets {
            lines.push(format!("{name}: {stats}"));
        }
        for report in &self.reports {
            if let Some(err) = &report.error {
                lines.push(format!("{} / {}: {err}", report.set, report.tool));
            }
        }
        lines.join("\n")
    }
}

pub enum Input<'a> {
    Run(&'a [String]),
    Filter(&'a [String]),
}

fn invoke(
    ctx: &ExecutionContext,
    tool: &Analyzer,
    args: Vec<String>,
    dir: &Path,
) -> Result<String> {
    use super::interruption::{SafePoint, SafePointCancel};
    if let Some(cancel) = SafePointCancel::noticed(ctx, SafePoint::Before("analysis")) {
        return Err(cancel.into_error().into());
    }
    ensure!(
        tool.executable.is_absolute(),
        "absolute analyzer executable required"
    );
    let request = ProcessRequest {
        program: tool.executable.clone(),
        args,
        workdir: Some(dir.into()),
        stdout_log_path: None,
        stderr_log_path: None,
        startup_probe: None,
        windows_verbatim_args: vec![],
    };
    let policy = ctx.process_policy(
        InterruptionSafetyClass::GracefulThenKill,
        Some(Duration::from_millis(tool.timeout_ms.get().into())),
    );
    let result = ProcessExecutor.run_with_policy(&request, &policy)?;
    ensure!(result.interruption.is_none(), "analyzer interrupted");
    if let Err(code) = result.outcome() {
        anyhow::bail!("analyzer failed ({code})")
    }
    Ok(if result.stdout.trim().is_empty() {
        result.stderr
    } else {
        result.stdout
    }
    .trim()
    .to_owned())
}

fn launch(
    ctx: &ExecutionContext,
    tool: &Analyzer,
    root: &Path,
    dir: &Path,
    entry: &mut Report,
) -> Result<PathBuf> {
    ensure!(
        Path::new(&tool.report).file_name() == Some(tool.report.as_ref()),
        "report must be a file name"
    );
    ensure!(
        tool.args.iter().any(|a| a.contains("{source}")),
        "missing {{source}} argument"
    );
    fs::create_dir(dir)?;
    let version = invoke(ctx, tool, tool.version_args.clone(), dir)?;
    ensure!(!version.is_empty(), "empty analyzer version");
    entry.version = Some(version);
    let args = tool
        .args
        .iter()
        .map(|a| {
            a.replace("{output}", &dir.to_string_lossy())
                .replace("{source}", &root.to_string_lossy())
        })
        .collect();
    let report = dir.join(&tool.report);
    entry.original = Some(report.clone());
    invoke(ctx, tool, args, dir)?;
    Ok(report)
}

fn is_check(run: &Value) -> bool {
    run["tool"]["driver"]["name"] == "v8-runner check"
}

pub fn execute(
    ctx: &ExecutionContext,
    config: &AppConfig,
    input: Input<'_>,
    out: &Path,
) -> Result<Summary> {
    let policy = config.tools.analysis.clone().unwrap_or_default();
    let mut jobs = Vec::new();
    match input {
        Input::Run(sets) => {
            for (idx, name) in sets.iter().enumerate() {
                ensure!(!sets[..idx].contains(name), "duplicate source set {name}");
                for (label, tool) in [
                    ("bsl-analyzer", policy.bsl_analyzer.as_ref()),
                    ("bsl-language-server", policy.bsl_language_server.as_ref()),
                ] {
                    if let Some(tool) = tool {
                        jobs.push((Some(name.as_str()), label, Some(tool), None));
                    }
                }
            }
            ensure!(!jobs.is_empty(), "configure tools.analysis");
        }
        Input::Filter(inputs) => {
            for item in inputs {
                let (name, path) = match item.split_once('=') {
                    Some((name, path)) => (Some(name), path),
                    None => (None, item.as_str()),
                };
                jobs.push((name, "sarif", None, Some(PathBuf::from(path))));
            }
        }
    }
    let mut sets = BTreeMap::new();
    let prepare = |sets: &mut BTreeMap<String, support::Sources>, name: &str| -> Result<()> {
        if !sets.contains_key(name) {
            let mut candidates = config.source_sets.iter().filter(|s| s.name == name);
            let set = candidates
                .next()
                .with_context(|| format!("unknown source set {name}"))?;
            ensure!(candidates.next().is_none(), "ambiguous set {name}");
            let root = std::path::absolute(set.root_in(&config.base_path))?;
            sets.insert(name.to_owned(), support::Sources::new(root, &policy)?);
        }
        Ok(())
    };
    for &(name, ..) in &jobs {
        if let Some(name) = name {
            prepare(&mut sets, name)?;
        }
    }
    let mut unassigned = 0;
    let out = std::path::absolute(out)?;
    fs::create_dir(&out)
        .with_context(|| format!("new output directory required: {}", out.display()))?;
    let mut reports = vec![];
    let mut failed = false;
    let builder = &mut tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut output = builder.tempfile_in(&out)?;
    let mut writer = BufWriter::new(output.as_file_mut());
    let mut serializer = wire::serializer(&mut writer)?;
    let mut runs = wire::start(&mut serializer)?;
    for (index, (name, label, tool, path)) in jobs.into_iter().enumerate() {
        let mut entry = Report {
            set: name.unwrap_or_default().into(),
            tool: label.into(),
            original: path.clone(),
            version: None,
            error: None,
        };
        let attempt = (|| -> Result<()> {
            let path = match tool {
                Some(t) => {
                    let root = &sets
                        .get(name.context("missing source set")?)
                        .context("missing source set")?
                        .root;
                    launch(ctx, t, root, &out.join(index.to_string()), &mut entry)?
                }
                None => path.context("missing input")?,
            };
            let raw =
                fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
            let mut doc: wire::Document<'_> =
                serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
            ensure!(doc.version == "2.1.0", "expected SARIF 2.1.0");
            let batch = &mut doc.runs;
            ensure!(!batch.is_empty(), "empty runs");
            let single = batch.len() == 1;
            for run in batch.iter_mut() {
                ensure!(
                    run.pointer("/tool/driver/name")
                        .and_then(Value::as_str)
                        .is_some(),
                    "missing driver"
                );
                run.validate_results(single)?;
                ensure!(
                    run["properties"].is_null() || run["properties"].is_object(),
                    "invalid run properties"
                );
                let declared = &run["properties"]["v8SourceSet"];
                if let Some(expected) = name {
                    ensure!(
                        declared.is_null() || declared == expected,
                        "source set mismatch"
                    );
                } else if let Some(actual) = declared.as_str() {
                    prepare(&mut sets, actual)?;
                } else {
                    ensure!(
                        declared.is_null() && is_check(run),
                        "missing v8SourceSet: use SET=SARIF"
                    );
                }
            }
            for run in batch {
                if run["invocations"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|i| i["executionSuccessful"] == false))
                {
                    failed = true;
                    entry.error = Some("unsuccessful SARIF invocation".into());
                }
                let run = run.materialize()?;
                // A check run without a set can carry object diagnostics or a failed invocation.
                // Keep it verbatim instead of assigning it to an unrelated configuration.
                let declared = run["properties"]["v8SourceSet"].as_str();
                let selected = if is_check(run) {
                    declared
                } else {
                    name.or(declared)
                };
                let Some(name) = selected else {
                    unassigned += run["results"].as_array().context("missing results")?.len();
                    runs.push(run.take());
                    continue;
                };
                let set = sets.get_mut(name).context("missing source set")?;
                set.project_base = is_check(run)
                    .then(|| std::path::absolute(&config.base_path))
                    .transpose()?;
                run["properties"]["v8SourceSet"] = json!(name);
                set.filter(run, index);
                runs.push(run.take());
            }
            Ok(())
        })();
        runs.check()?;
        if let Err(err) = attempt {
            entry.error = Some(format!("{err:#}"));
            failed = true;
        }
        reports.push(entry);
    }
    let mut totals: BTreeMap<_, _> = sets
        .into_iter()
        .map(|(name, set)| (name, set.stats))
        .collect();
    if unassigned > 0 {
        totals.insert(String::new(), support::Stats::unassigned(unassigned));
    }
    let summary = Summary {
        failed,
        reports,
        sets: totals,
        output: out.clone(),
    };
    runs.finish()?;
    writer.write_all(b",\n  \"version\": \"2.1.0\"\n}")?;
    writer.flush()?;
    drop(writer);
    output.persist(out.join("filtered.sarif"))?;
    let mut summary_file = BufWriter::new(fs::File::create(out.join("summary.json"))?);
    serde_json::to_writer_pretty(&mut summary_file, &summary)?;
    summary_file.flush()?;
    Ok(summary)
}
