//! Export one binary external object through batch Designer, validating the entire
//! stage before making it visible under the requested new directory.

use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::config::model::AppConfig;
use crate::domain::capability::{Provider, ProviderOrigin, ProviderReceipt};
use crate::domain::convert::{ConvertDirection, ConvertOutput, ConvertResult, ConvertScope};
use crate::platform::locator::UtilityType;
use crate::platform::process::ProcessRunner;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::support::fs::publish_new_dir;
use crate::support::path::{
    absolute_from_current_dir, nearest_existing_canonical_path, normalize_windows_verbatim_path,
};
use crate::use_cases::context::{CriticalPhaseResult, ExecutionContext};
use crate::use_cases::interruption::interruption_before_safe_point;
use crate::use_cases::request::ConvertRequest;
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind, UseCaseResult};
use crate::use_cases::throwaway_infobase::{Builder, ThrowawayInfobase};

use super::{
    ensure_success_of, explicit_output_root, external_dump, merge_messages, result_snapshot,
    validate_convert_target, ConvertExecutionFailure,
};

pub(super) struct ExternalPaths {
    source: PathBuf,
    target: PathBuf,
    canonical_target: PathBuf,
}

fn io_failure(path: &Path, error: io::Error) -> AppError {
    AppError::Runtime(format!(
        "convert external object: {}: {error}",
        path.display()
    ))
}

fn occupied(path: &Path) -> AppError {
    AppError::Refused(Box::new(UseCaseError::new(
        UseCaseErrorKind::TargetExists,
        format!(
            "convert requires a new output directory: {}",
            path.display()
        ),
    )))
}

fn require_absent(path: &Path) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(occupied(path)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_failure(path, error)),
    }
}

pub(super) fn resolve(
    config: &AppConfig,
    request: &ConvertRequest,
    input: &str,
) -> Result<ExternalPaths, AppError> {
    let output = explicit_output_root(request)?.ok_or_else(|| {
        AppError::Validation("convert <FILE.epf|FILE.erf> requires --output <NEW_DIR>".to_owned())
    })?;
    let target = absolute_from_current_dir(&output).map_err(|e| io_failure(&output, e))?;
    require_absent(&target)?;
    if request.discard_uncommitted {
        return Err(AppError::Validation("convert <FILE.epf|FILE.erf> requires a new output directory and does not accept --force".to_owned()));
    }
    let input = Path::new(input);
    let source = absolute_from_current_dir(input).map_err(|e| io_failure(input, e))?;
    if !source.is_file() {
        return Err(AppError::Validation(format!(
            "external object must be a regular file: {}",
            source.display()
        )));
    }
    let canonical_target = validate_convert_target(config, &target, "external object", true)?;
    require_absent(&canonical_target)?;
    Ok(ExternalPaths {
        source,
        target,
        canonical_target,
    })
}

impl ExternalPaths {
    pub(super) fn protect_from_cleanup(&self, logs: &Path) -> Result<(), AppError> {
        if crate::support::path::cleanup_touches_input(logs, &self.source)
            .map_err(|error| io_failure(&self.source, error))?
        {
            return Err(AppError::Validation(format!(
                "--clean-before-execution would remove the external input or its path: {}",
                self.source.display()
            )));
        }
        Ok(())
    }

    fn output(&self, input: &Path) -> Result<ConvertOutput, AppError> {
        Ok(ConvertOutput {
            source_set: None,
            source_path: self.source.clone(),
            target_path: normalize_windows_verbatim_path(&self.canonical_target),
            input_sha256: Some(
                external_dump::file_digest(input)
                    .map_err(|e| io_failure(input, e))?
                    .1,
            ),
            dump: None,
        })
    }

    fn export(
        &self,
        context: &ExecutionContext,
        base: &ThrowawayInfobase,
        runner: &dyn ProcessRunner,
    ) -> Result<CriticalPhaseResult<ConvertOutput>, AppError> {
        // Place stage and snapshot under the resolved parent. Only the verified XML subtree
        // moves into the destination. Designer receives the private copy whose digest we report.
        let parent = self
            .canonical_target
            .parent()
            .ok_or_else(|| AppError::Validation("missing output parent".to_owned()))?;
        fs::create_dir_all(parent).map_err(|e| io_failure(parent, e))?;
        let stage = crate::support::temp::private_temp_dir_in(parent, ".convert-external-")
            .map_err(|e| io_failure(parent, e))?;
        let mut snapshot = stage.path().join("input");
        if let Some(extension) = self.source.extension() {
            snapshot.set_extension(extension);
        }
        let mut source = File::open(&self.source).map_err(|e| io_failure(&self.source, e))?;
        let mut copy = File::create_new(&snapshot).map_err(|e| io_failure(&snapshot, e))?;
        io::copy(&mut source, &mut copy).map_err(|e| io_failure(&snapshot, e))?;
        drop(copy);
        let mut output = self.output(&snapshot)?;
        let dump = stage.path().join("dump");
        fs::create_dir(&dump).map_err(|e| io_failure(&dump, e))?;
        let descriptor = dump.join("External.xml");
        let result = base.export_external(context, runner, &snapshot, &descriptor)?;
        ensure_success_of("external object", "external-to-designer", &result)?;
        output.dump = Some(external_dump::inspect(&dump, &descriptor)?);
        require_absent(&self.target)?;
        if nearest_existing_canonical_path(&self.target).map_err(|e| io_failure(&self.target, e))?
            != self.canonical_target
        {
            return Err(AppError::Validation(format!(
                "convert output path changed: {}",
                self.target.display()
            )));
        }
        if let Some(cancel) = interruption_before_safe_point(context, "external object publication")
        {
            return Err(cancel);
        }
        context.run_no_process_critical_phase(|| {
            publish_new_dir(&dump, &self.canonical_target).map_err(|e| {
                if e.kind() == ErrorKind::AlreadyExists {
                    occupied(&self.target)
                } else {
                    io_failure(&self.target, e)
                }
            })?;
            Ok(output)
        })
    }
}

pub(super) fn run(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ConvertRequest,
    path: &str,
    started: Instant,
) -> UseCaseResult<ConvertResult> {
    let mut result = result_snapshot(
        false,
        ConvertDirection::ExternalToDesigner,
        ConvertScope::External,
        None,
        None,
        Vec::new(),
        started,
        None,
    );
    let outcome: Result<(), AppError> = (|| {
        let paths = resolve(config, request, path)?;
        let mut utilities = PlatformUtilities::from_config(config);
        let binary = utilities.locate(UtilityType::V8)?.path;
        result.provider = Some(ProviderReceipt::new(
            Provider::Designer,
            ProviderOrigin::Default,
        ));
        let output = if request.dry_run {
            paths.output(&paths.source)?
        } else {
            let runner = utilities.runner_for(UtilityType::V8);
            let base = ThrowawayInfobase::create(
                context,
                &config.work_path,
                Builder {
                    provider: Provider::Designer,
                    binary,
                },
                runner,
                Some(&paths.source),
            )?;
            let exported = paths.export(context, &base, runner);
            let mut warnings = base.close();
            let output = exported.map(|published| {
                warnings.extend(super::deferred_interruption_warning(
                    published.deferred_interruption,
                ));
                published.value
            });
            result.message = merge_messages(warnings);
            output?
        };
        result.outputs.push(output);
        Ok(())
    })();
    result.duration_ms = started.elapsed().as_millis() as u64;
    match outcome {
        Ok(()) => {
            result.ok = true;
            Ok(result)
        }
        Err(error) => Err(ConvertExecutionFailure::with_payload(error, result)),
    }
}
