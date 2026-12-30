use super::args::QualityCommand;
use crate::domain::quality::Plan;
use crate::output::presenter::Presenter;
use crate::output::quality as render;
pub(crate) use crate::use_cases::quality::Summary;
use crate::use_cases::quality::{execution, import};
use crate::use_cases::quality::{model, package, Saved};
use crate::use_cases::result::UseCaseError;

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
    config: Option<&str>,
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
            let runner = execution::Runner {
                config: config.map(Into::into),
                validate: validate_native,
                execute: crate::app::run_step,
            };
            let cancel = tokio_util::sync::CancellationToken::new();
            let _signals =
                (!dry_run).then(|| super::signal::CliSignalGuard::install(cancel.clone()));
            let response = execution::run(
                root,
                plan,
                out,
                &runner,
                crate::use_cases::context::ExecutionContext::cli(
                    crate::use_cases::context::CommandName::QualityRun,
                )
                .with_cancellation(cancel),
                |plan, dir| build(plan, dir, 65536).map(|v| v.0),
                dry_run,
            )?;
            let code = response.summary.as_ref().map_or(0, Summary::exit_code);
            if presenter.is_json() {
                let duration = response.summary.as_ref().map_or(0, |s| s.duration_ms);
                let make = if code == 0 {
                    Envelope::ok
                } else {
                    Envelope::err
                };
                presenter.print_envelope(&make("quality run", duration, response));
            } else if let (Some(output), Some(summary)) = (response.report, response.summary) {
                presenter.print_bare(&format!(
                    "Quality Gate {} · {}",
                    summary.decision,
                    output.display()
                ));
            } else {
                for (i, row) in response.levels.iter().enumerate() {
                    presenter.print_bare(&format!("{}  {}", i + 1, row.join(" | ")))
                }
            }
            return Ok(code);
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
    let mut input: Plan = serde_json::from_slice(&bytes)
        .map_err(|e| invalid(&format!("invalid plan at {}:{}", e.line(), e.column())))?;
    drop(bytes);
    import::bind(&mut input, root, cli, sarif).map_err(invalid)?;
    let (summary, md) = build(input, &output, *markdown_bytes)?;
    let code = summary.exit_code();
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
    let views = tempfile::tempdir_in(parent).map_err(publish_error)?;
    let md = match render::write(&mut report, views.path(), limit) {
        Ok(md) => md,
        Err(e) => {
            // Keep only the canonical result. A partial HTML must never look published.
            fs::rename(stage.path(), output).map_err(publish_error)?;
            if e.kind() == std::io::ErrorKind::InvalidInput {
                return Err(invalid("Markdown budget too small; results.json saved"));
            }
            return Err(UseCaseError::new(
                UseCaseErrorKind::Runtime,
                "quality report: cannot render views; results.json saved",
            ));
        }
    };
    fs::rename(
        stage.path().join("results.json"),
        views.path().join("results.json"),
    )
    .map_err(publish_error)?;
    fs::rename(views.path(), output).map_err(publish_error)?;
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

fn validate_native(args: &[String]) -> Result<bool, &'static str> {
    use crate::cli::args::{Cli, Command};
    use clap::Parser;
    let child =
        Cli::try_parse_from(std::iter::once("v8-runner").chain(args.iter().map(String::as_str)))
            .map_err(|_| "invalid runner arguments")?;
    crate::app::validate_step(&child)?;
    Ok(match child.command {
        Command::Launch(args) => {
            if !args.launch.wait_for_exit {
                return Err("launch requires --wait-for-exit in a plan");
            }
            args.launch.common.execute.is_some()
        }
        _ => false,
    })
}
