use super::args::QualityCommand;
use crate::output::presenter::Presenter;
pub(crate) use crate::use_cases::quality::Summary;
use crate::use_cases::quality::{model, package, Saved};
use crate::use_cases::result::UseCaseError;
pub(crate) mod execution;
mod import;
mod render;

use crate::command_envelope::Envelope;
use crate::use_cases::result::UseCaseErrorKind;
use std::{fs, path::Path};

impl clap::ValueEnum for package::Kind {
    fn value_variants<'a>() -> &'a [Self] {
        &[Self::Diagnostics, Self::Site]
    }

    fn to_possible_value(&self) -> Option<clap::builder::PossibleValue> {
        Some(clap::builder::PossibleValue::new(match self {
            Self::Diagnostics => "diagnostics",
            Self::Site => "site",
        }))
    }
}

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
            include_attachments,
        } => {
            return present(
                "quality export",
                presenter,
                package::export(
                    &root.join(report),
                    &root.join(out),
                    *attempt,
                    *kind,
                    *include_sources,
                    *include_attachments,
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
            return present(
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
    let (saved, mut report) = Saved::prepare(input).map_err(invalid)?;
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
    saved.write(stage.path()).map_err(publish_error)?;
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

fn present(
    command: &'static str,
    presenter: &Presenter,
    result: std::io::Result<package::Response>,
) -> Result<i32, UseCaseError> {
    let data = result.map_err(|e| {
        let msg = if e.kind() == std::io::ErrorKind::InvalidData
            && e.get_ref().is_some_and(|v| v.is::<package::Invalid>())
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
