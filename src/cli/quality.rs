use super::args::QualityCommand;
use crate::output::presenter::Presenter;
use crate::use_cases::result::UseCaseError;
use serde::Serialize;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Summary {
    run_id: String,
    pub(crate) decision: String,
    duration_ms: u64,
    statuses: std::collections::BTreeMap<String, usize>,
    tests: u64,
    findings: u64,
    unavailable: usize,
}

pub(crate) mod execution;
mod import;
pub(crate) mod model;
pub(crate) mod package;
mod render;

use crate::command_envelope::Envelope;
use crate::use_cases::result::UseCaseErrorKind;
use std::{fs, path::Path};

pub fn run(
    args: &QualityCommand,
    presenter: &Presenter,
    workdir: Option<&str>,
    dry_run: bool,
) -> Result<i32, UseCaseError> {
    let root = Path::new(workdir.unwrap_or("."));
    let (plan, out, cli, sarif, markdown, markdown_bytes) = match args {
        QualityCommand::Export {
            report,
            out,
            attempt,
            kind,
            include_sources,
        } => {
            return package::present(
                "quality export",
                presenter,
                package::export(
                    &root.join(report),
                    &root.join(out),
                    *attempt,
                    *kind,
                    *include_sources,
                ),
            )
        }
        QualityCommand::Verify {
            package,
            run_id,
            revision,
            attempt,
            manifest_sha256,
        } => {
            return package::present(
                "quality verify",
                presenter,
                package::verify(
                    &root.join(package),
                    run_id,
                    revision,
                    *attempt,
                    manifest_sha256.as_deref(),
                ),
            )
        }
        QualityCommand::Run { plan, out } => {
            return execution::run(root, plan, out, presenter, dry_run)
        }
        QualityCommand::Report {
            plan,
            out,
            cli,
            sarif,
            markdown,
            markdown_bytes,
        } => (plan, out, cli, sarif, markdown, markdown_bytes),
    };
    let output = root.join(out);
    let bytes = fs::read(root.join(plan)).map_err(|_| invalid("cannot read plan"))?;
    let mut input: model::Plan = serde_json::from_slice(&bytes)
        .map_err(|e| invalid(&format!("invalid plan at {}:{}", e.line(), e.column())))?;
    import::bind(&mut input, root, cli, false).map_err(invalid)?;
    import::bind(&mut input, root, sarif, true).map_err(invalid)?;
    let (summary, md) = build(input, &output, *markdown_bytes)?;
    let code = match summary.decision.as_str() {
        "pass" => 0,
        "fail" => 1,
        _ => 4,
    };
    if presenter.is_json() {
        let make = if code == 0 {
            Envelope::ok
        } else {
            Envelope::err
        };
        presenter.print_envelope(&make("quality report", summary.duration_ms, summary));
    } else if *markdown {
        presenter.print_bare(md.trim_end_matches('\n'));
    } else {
        presenter.print_bare(&format!(
            "Quality Gate {} · {} · {} ms",
            summary.run_id, summary.decision, summary.duration_ms
        ));
    }
    Ok(code)
}

/// Shared end-of-run operation for saved inputs and in-process plans.
pub(crate) fn build(
    input: model::Plan,
    output: &Path,
    limit: usize,
) -> Result<(Summary, String), UseCaseError> {
    if output
        .try_exists()
        .map_err(|_| invalid("cannot inspect output"))?
    {
        return Err(invalid("choose a new output directory"));
    }
    let mut report = model::collect(input).map_err(invalid)?;
    let parent = output
        .parent()
        .ok_or_else(|| invalid("expected output directory"))?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    if report.allure.is_some() {
        let site = parent.join("allure");
        if !fs::symlink_metadata(&site).is_ok_and(|m| m.is_dir())
            || !fs::symlink_metadata(site.join("index.html"))
                .is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            report.allure = None;
        }
    }
    let publish_error = |_: std::io::Error| {
        UseCaseError::new(
            UseCaseErrorKind::Runtime,
            "quality report: cannot publish report",
        )
    };
    fs::create_dir_all(parent).map_err(publish_error)?;
    let stage = tempfile::tempdir_in(parent).map_err(publish_error)?;
    let md = render::write(&mut report, stage.path(), limit).map_err(|e| {
        if e.kind() == std::io::ErrorKind::InvalidInput {
            invalid("Markdown budget too small")
        } else {
            publish_error(e)
        }
    })?;
    fs::rename(stage.path(), output).map_err(publish_error)?;
    let summary = report.summary;
    Ok((summary, md))
}

fn invalid(message: &str) -> UseCaseError {
    UseCaseError::new(
        UseCaseErrorKind::Validation,
        format!("quality report: {message}"),
    )
}
