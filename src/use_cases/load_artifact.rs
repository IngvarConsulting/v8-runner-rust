mod cfe_target;
mod vendor_update;

use std::path::{Path, PathBuf};
use std::time::Instant;

use tracing::debug;

use crate::config::model::{AppConfig, SourceFormat};
use crate::domain::artifact::{ArtifactKind, ArtifactRef, ArtifactSet, ARTIFACT_ROLE_PLATFORM_LOG};
use crate::domain::artifacts::ArtifactBuildMode;
use crate::domain::capability::{Operation, Provider};
use crate::domain::execution::{
    ExecutionError, ExecutionInterruptionDetails, ExecutionInterruptionPhase, ExecutionOutcome,
    ExecutionStatus,
};
use crate::domain::load::{
    CompatibilityState, LoadExecutionMetadata, LoadMode, LoadResult, LoadTargetKind,
    UploadArtifactType,
};
use crate::domain::progress::ProgressPhase;
use crate::platform::designer::DesignerDsl;
use crate::platform::extension_inventory::parse_extension_inventory;
use crate::platform::locator::UtilityType;
use crate::platform::process::ProcessRunner;
use crate::platform::result::PlatformCommandResult;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::{AppError, CancelledAt};
use crate::support::path::normalize_windows_verbatim_path;
use crate::support::temp::platform_logs_dir;
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;
use crate::use_cases::extension_identity::upload_extension_name;
use crate::use_cases::ibcmd_diagnostics::format_ibcmd_failure_details;
use crate::use_cases::interruption::{
    cancelled_outcome, deferred_process_interruption, SafePoint, SafePointCancel,
};
use crate::use_cases::progress::log_live_stage;
use crate::use_cases::provider_selection::stamp_session;
use crate::use_cases::request::{ApplyPolicy, LoadRequest};
use crate::use_cases::result::{stamp_dispatch, UseCaseFailure, UseCaseResult};

const SUPPORTED_LOAD_ERROR: &str =
    "load currently supports only the Designer provider and format=DESIGNER";
const UNSUPPORTED_EXTERNAL_ARTIFACTS_ERROR: &str =
    "load currently supports only .cf and .cfe artifacts";
const CFE_REQUIRES_EXTENSION_ERROR: &str = ".cfe artifacts require --ref <name>";
const UPDATE_REQUIRES_MAIN: &str =
    "upload --mode update requires a main-configuration distribution .cf or update .cfu; use --mode combine --ref <name> for extensions";

pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &LoadRequest,
) -> UseCaseResult<LoadResult> {
    debug!(
        command = context.command().as_str(),
        mode = ?args.mode,
        artifact = args.artifact_path.as_str(),
        extension = args.extension.as_deref().unwrap_or("<none>"),
        "executing load use case"
    );
    stamp_dispatch(
        stamp_session(run_load(context, config, args), context),
        context.work(),
    )
}

type LoadExecutionFailure = UseCaseFailure<LoadResult>;

#[derive(Debug, Clone)]
struct ResolvedLoadRequest {
    mode: LoadMode,
    artifact_path: PathBuf,
    artifact_type: UploadArtifactType,
    target_kind: LoadTargetKind,
    settings: Option<ResolvedSettings>,
    extension: Option<String>,
    /// Name of the vendor configuration, when the caller stated it.
    vendor_name: Option<String>,
}

#[derive(Debug, Clone)]
enum ResolvedSettings {
    Merge(PathBuf),
    Update { source: PathBuf, bytes: Vec<u8> },
}

impl ResolvedLoadRequest {
    /// The name the platform needs before it will compare the target with its counterpart.
    ///
    /// An extension names itself; a configuration is named by its vendor counterpart, and the
    /// platform refuses the comparison without that name (measured on 8.3.27.2074). No name,
    /// no probe — and no guess either.
    fn comparison_name(&self) -> Option<&str> {
        if self.mode == LoadMode::Update {
            return None;
        }
        match self.target_kind {
            LoadTargetKind::Configuration => self.vendor_name.as_deref(),
            LoadTargetKind::Extension => self.extension.as_deref(),
            LoadTargetKind::Unknown => None,
        }
    }
}

fn run_load(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &LoadRequest,
) -> UseCaseResult<LoadResult> {
    let started = Instant::now();
    let request_snapshot = request_snapshot_for_failure_payload(args);

    if let Err(error) = refuse_a_transfer_file(&args.artifact_path) {
        let message = error.to_string();
        return Err(LoadExecutionFailure::with_payload(
            error,
            empty_result_from_resolved(
                &request_snapshot,
                CompatibilityState::NotProbed,
                started,
                Some(message),
                None,
                false,
            ),
        ));
    }

    if let Some(error) = validate_supported_matrix(config) {
        return Err(LoadExecutionFailure::with_payload(
            error,
            empty_result(
                args.mode,
                PathBuf::from(&args.artifact_path),
                request_snapshot.artifact_type,
                request_snapshot.target_kind,
                CompatibilityState::NotProbed,
                request_snapshot.extension,
                started,
                Some(SUPPORTED_LOAD_ERROR.to_owned()),
                None,
                false,
            ),
        ));
    }

    let resolved = match resolve_request(config, args) {
        Ok(resolved) => resolved,
        Err(error) => {
            let message = error.to_string();
            return Err(LoadExecutionFailure::with_payload(
                error,
                empty_result(
                    args.mode,
                    PathBuf::from(&args.artifact_path),
                    request_snapshot.artifact_type,
                    request_snapshot.target_kind,
                    CompatibilityState::NotProbed,
                    request_snapshot.extension,
                    started,
                    Some(message),
                    None,
                    false,
                ),
            ));
        }
    };

    if let Some(cancel) = SafePointCancel::noticed(context, SafePoint::Before("load probe")) {
        let result = interrupted_result_from_resolved(
            &resolved,
            CompatibilityState::NotProbed,
            started,
            // Безопасная точка: фаза записи — `command_boundary`, работа не оборвана.
            CancelledAt::Boundary,
            ExecutionInterruptionPhase::CommandBoundary,
            cancel.message().to_owned(),
            None,
        );
        return Err(LoadExecutionFailure::with_payload(
            cancel.into_error(),
            result,
        ));
    }

    let mut utilities = PlatformUtilities::from_config(config);
    let selected = match crate::use_cases::provider_selection::select_from(
        Some(context),
        config,
        &mut utilities,
        crate::domain::capability::Operation::Load,
        config.provider_plan(crate::domain::capability::Operation::Load),
    ) {
        Ok(selected) => selected,
        Err((error, receipt)) => {
            let mut result = failed_result_from_resolved(
                &resolved,
                CompatibilityState::NotProbed,
                started,
                &error,
                ExecutionInterruptionPhase::CommandBoundary,
                None,
                false,
            );
            result.provider = Some(receipt);
            return Err(LoadExecutionFailure::with_payload(error, result));
        }
    };
    let receipt = selected.receipt.clone();
    let outcome = run_load_selected(
        context, config, args, started, resolved, utilities, selected,
    );
    crate::use_cases::provider_selection::attach(outcome, &receipt)
}

fn run_load_selected(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &LoadRequest,
    started: Instant,
    resolved: ResolvedLoadRequest,
    mut utilities: PlatformUtilities,
    selected: crate::use_cases::provider_selection::SelectedProvider,
) -> UseCaseResult<LoadResult> {
    let Some(location) = selected.location else {
        return Err(UseCaseFailure::without_payload(
            crate::use_cases::unimplemented_provider(
                crate::domain::capability::Operation::Load,
                selected.provider,
            ),
        ));
    };

    if args.dry_run {
        crate::use_cases::progress::log_live_stage(
            ProgressPhase::Preview,
            None,
            "load: preview",
            "[Load] preview only, nothing probed or applied",
        );
        // The next step is the compatibility probe, and the probe is a Designer run against
        // the infobase. A preview must not dispatch it, so the compatibility state stays
        // `not_probed` — a named case, not a guess — and nothing is reported as applied.
        let diagnostic = if let Some(ResolvedSettings::Update { source, .. }) = &resolved.settings {
            let designer = DesignerDsl::new(
                location.path.clone(),
                config.v8_connection(),
                utilities.runner_for(UtilityType::V8),
                None,
                context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None),
            );
            format!(
                "would run {}; Designer reads a private copy of the validated settings, made in a new directory under {}; then /UpdateDBCfg only after a confirmed version change",
                designer.preview_update_cfg(&resolved.artifact_path, source),
                crate::support::temp::temp_root_path(&config.work_path).display(),
            )
        } else {
            format!(
                "would load {} via {}{}; compatibility not probed and nothing applied",
                target_label(&resolved),
                location.path.display(),
                if args.apply == ApplyPolicy::Defer {
                    " without /UpdateDBCfg"
                } else {
                    ""
                }
            )
        };
        let execution = ExecutionOutcome::new(ExecutionStatus::Succeeded)
            .with_payload(LoadExecutionMetadata {
                applied: false,
                target_kind: resolved.target_kind,
                compatibility_state: CompatibilityState::NotProbed,
                update_db_cfg_ran: false,
            })
            .with_diagnostics(vec![diagnostic]);
        return Ok(LoadResult {
            provider: None,
            provider_dispatched: false,
            mode: resolved.mode,
            artifact_path: resolved.artifact_path,
            artifact_type: resolved.artifact_type,
            extension: resolved.extension,
            duration_ms: started.elapsed().as_millis() as u64,
            execution,
        });
    }

    if resolved.mode != LoadMode::Update {
        log_live_stage(
            ProgressPhase::Inspect,
            None,
            "load: compatibility probe",
            "[Конфигуратор] comparing infobase compatibility",
        );
    }
    let probe_result = match probe_compatibility(
        context,
        config,
        location.path.as_path(),
        &mut utilities,
        &resolved,
    ) {
        Ok(result) => result,
        Err((error, platform_log_path)) => {
            // Проба, которую успели запустить, спросила и ответа не получила; `not_probed` —
            // только когда не спрашивал никто.
            let state = if context.work().given() {
                CompatibilityState::NotEstablished
            } else {
                CompatibilityState::NotProbed
            };
            let result = failed_result_from_resolved(
                &resolved,
                state,
                started,
                &error,
                ExecutionInterruptionPhase::ProviderCommand,
                platform_log_path,
                false,
            );
            return Err(LoadExecutionFailure::with_payload(error, result));
        }
    };

    let compatibility_state = probe_result.state;
    let probe_log_path = probe_result.platform_log_path;
    let probe_evidence = probe_result.diagnostic;
    if let Some(error) =
        validate_probe_mode_compatibility(&resolved, compatibility_state, probe_evidence.as_deref())
    {
        let message = error.to_string();
        return Err(LoadExecutionFailure::with_payload(
            error,
            empty_result_from_resolved(
                &resolved,
                compatibility_state,
                started,
                Some(message),
                probe_log_path,
                false,
            ),
        ));
    }

    let read_version = |stage| {
        let dsl = build_designer_dsl(
            context,
            config,
            &location.path,
            utilities.runner_for(UtilityType::V8),
            stage,
            InterruptionSafetyClass::GracefulThenKill,
        )
        .map_err(|(error, _)| error)?;
        vendor_update::read_working_version(&config.work_path, &dsl)
    };
    let version_before = if resolved.mode == LoadMode::Update {
        Some(read_version("update-version-before").map_err(|error| {
            let error = error.with_context(
                "cannot establish the working configuration version before /UpdateCfg",
            );
            let result = failed_result_from_resolved(
                &resolved,
                compatibility_state,
                started,
                &error,
                ExecutionInterruptionPhase::ProviderCommand,
                None,
                false,
            );
            LoadExecutionFailure::with_payload(error, result)
        })?)
    } else {
        None
    };

    let checked_cfe =
        if let (LoadMode::Load, Some(name)) = (resolved.mode, resolved.extension.as_deref()) {
            Some(
                cfe_target::check(
                    context,
                    &config.work_path,
                    &location.path,
                    utilities.runner_for(UtilityType::V8),
                    &resolved.artifact_path,
                    name,
                )
                .map_err(|error| {
                    let result = failed_result_from_resolved(
                        &resolved,
                        compatibility_state,
                        started,
                        &error,
                        ExecutionInterruptionPhase::ProviderCommand,
                        probe_log_path.clone(),
                        false,
                    );
                    LoadExecutionFailure::with_payload(error, result)
                })?,
            )
        } else {
            None
        };

    let (apply_action, apply_stage) = match resolved.mode {
        LoadMode::Load => ("load", "load: apply"),
        LoadMode::Merge => ("merge", "load: merge"),
        LoadMode::Update => ("update", "load: update"),
    };
    let apply_dsl = match build_designer_dsl(
        context,
        config,
        location.path.as_path(),
        utilities.runner_for(UtilityType::V8),
        apply_action,
        InterruptionSafetyClass::CriticalNonAbortable,
    ) {
        Ok(dsl) => dsl,
        Err((error, platform_log_path)) => {
            let result = failed_result_from_resolved(
                &resolved,
                compatibility_state,
                started,
                &error,
                ExecutionInterruptionPhase::Apply,
                platform_log_path.or(probe_log_path),
                false,
            );
            return Err(LoadExecutionFailure::with_payload(error, result));
        }
    };

    log_live_stage(
        ProgressPhase::Load,
        None,
        apply_stage,
        "[Конфигуратор] applying artifact",
    );
    let apply_result = match (resolved.mode, &resolved.settings) {
        (LoadMode::Load, None) => apply_dsl
            .load_cfg(
                checked_cfe.as_ref().map_or(
                    resolved.artifact_path.as_path(),
                    cfe_target::CheckedCfe::path,
                ),
                resolved.extension.as_deref(),
            )
            .map_err(|error| (AppError::from(error), None)),
        (LoadMode::Merge, Some(ResolvedSettings::Merge(settings))) => apply_dsl
            .merge_cfg(
                &resolved.artifact_path,
                settings,
                resolved.extension.as_deref(),
            )
            .map_err(|error| (AppError::from(error), None)),
        (LoadMode::Update, Some(ResolvedSettings::Update { bytes, .. })) => vendor_update::apply(
            &config.work_path,
            &apply_dsl,
            &resolved.artifact_path,
            bytes,
        )
        .map_err(|error| (error, None)),
        _ => Err((
            AppError::Runtime("upload settings do not match its validated mode".into()),
            None,
        )),
    };

    drop(checked_cfe);
    let apply_result = match apply_result {
        Ok(result) => result,
        Err((error, platform_log_path)) => {
            let result = failed_result_from_resolved(
                &resolved,
                compatibility_state,
                started,
                &error,
                ExecutionInterruptionPhase::Apply,
                platform_log_path.or(probe_log_path),
                false,
            );
            return Err(LoadExecutionFailure::with_payload(error, result));
        }
    };

    if let Err(error) = ensure_platform_success(apply_action, &resolved, &apply_result) {
        let mut result = failed_result_from_resolved(
            &resolved,
            compatibility_state,
            started,
            &error,
            ExecutionInterruptionPhase::Apply,
            apply_result.platform_log_path.clone().or(probe_log_path),
            false,
        );
        name_deferral(
            &mut result,
            deferred_process_interruption(
                ExecutionInterruptionPhase::Apply,
                &format!("{apply_action} ended"),
                apply_result.process.interruption,
            ),
        );
        return Err(LoadExecutionFailure::with_payload(error, result));
    }

    let apply_deferral = deferred_process_interruption(
        ExecutionInterruptionPhase::Apply,
        "apply completed successfully",
        apply_result.process.interruption,
    );
    let version_confirmation = if let Some(before) = version_before {
        let confirmation = crate::use_cases::interruption::pending_interruption_error(
            context,
            "the configuration version after /UpdateCfg",
        )
        .map_or_else(|| read_version("update-version-after"), Err)
        .and_then(|after| {
            if before == after {
                Err(AppError::Platform(format!(
                    "the working configuration version stayed at '{before}'"
                )))
            } else {
                Ok(format!(
                    "working configuration version changed from '{before}' to '{after}'"
                ))
            }
        });
        Some(confirmation.map_err(|error| {
            let error = error.with_context(
                "/UpdateCfg returned success but the change is unconfirmed; the working configuration may have changed; /UpdateDBCfg was not run",
            );
            let mut result = failed_result_from_resolved(
                &resolved,
                compatibility_state,
                started,
                &error,
                ExecutionInterruptionPhase::ProviderCommand,
                apply_result.platform_log_path.clone(),
                false,
            );
            name_deferral(&mut result, apply_deferral.clone());
            LoadExecutionFailure::with_payload(error, result)
        })?)
    } else {
        None
    };

    let after_load = match args.apply {
        ApplyPolicy::Apply => SafePoint::Before("update_db_cfg"),
        ApplyPolicy::Defer => SafePoint::Named("after loading the package"),
    };
    if let Some(cancel) = SafePointCancel::noticed(context, after_load) {
        let mut result = with_loaded_artifact(interrupted_result_from_resolved(
            &resolved,
            compatibility_state,
            started,
            // Безопасная точка: фаза записи — `command_boundary`, работа не оборвана.
            CancelledAt::Boundary,
            ExecutionInterruptionPhase::CommandBoundary,
            cancel.message().to_owned(),
            apply_result.platform_log_path.or(probe_log_path),
        ));
        // Если отмена пришла во время загрузки, загрузка её отложила и довела дело до конца;
        // ответ называет это раньше остановки на безопасной точке.
        name_deferral(&mut result, apply_deferral);
        return Err(LoadExecutionFailure::with_payload(
            cancel.into_error(),
            result,
        ));
    }

    let update_result = if args.apply == ApplyPolicy::Defer {
        None
    } else {
        let update_dsl = match build_designer_dsl(
            context,
            config,
            location.path.as_path(),
            utilities.runner_for(UtilityType::V8),
            "update-db-cfg",
            InterruptionSafetyClass::CriticalNonAbortable,
        ) {
            Ok(dsl) => dsl,
            Err((error, platform_log_path)) => {
                let result = with_loaded_artifact(failed_result_from_resolved(
                    &resolved,
                    compatibility_state,
                    started,
                    &error,
                    ExecutionInterruptionPhase::UpdateDbCfg,
                    platform_log_path
                        .or(apply_result.platform_log_path)
                        .or(probe_log_path),
                    false,
                ));
                return Err(LoadExecutionFailure::with_payload(error, result));
            }
        };

        log_live_stage(
            ProgressPhase::UpdateDb,
            None,
            "load: update_db_cfg",
            "[Конфигуратор] updating database configuration",
        );
        let update_result = update_dsl
            .update_db_cfg(
                resolved.extension.as_deref(),
                crate::platform::session_list::SessionTerminate::Keep,
            )
            .map_err(AppError::from);

        let update_result = match update_result {
            Ok(result) => result,
            Err(error) => {
                let result = with_loaded_artifact(failed_result_from_resolved(
                    &resolved,
                    compatibility_state,
                    started,
                    &error,
                    ExecutionInterruptionPhase::UpdateDbCfg,
                    apply_result.platform_log_path.or(probe_log_path),
                    false,
                ));
                return Err(LoadExecutionFailure::with_payload(error, result));
            }
        };

        if let Err(error) = ensure_platform_success("update_db_cfg", &resolved, &update_result) {
            let mut result = with_loaded_artifact(failed_result_from_resolved(
                &resolved,
                compatibility_state,
                started,
                &error,
                ExecutionInterruptionPhase::UpdateDbCfg,
                update_result
                    .platform_log_path
                    .clone()
                    .or(apply_result.platform_log_path)
                    .or(probe_log_path),
                true,
            ));
            name_deferral(
                &mut result,
                deferred_process_interruption(
                    ExecutionInterruptionPhase::UpdateDbCfg,
                    "update_db_cfg ended",
                    update_result.process.interruption,
                ),
            );
            return Err(LoadExecutionFailure::with_payload(error, result));
        }

        Some(update_result)
    };
    let update_deferral = update_result.as_ref().and_then(|result| {
        deferred_process_interruption(
            ExecutionInterruptionPhase::UpdateDbCfg,
            "update_db_cfg completed successfully",
            result.process.interruption,
        )
    });
    let (mut diagnostics, deferred_interruptions): (Vec<_>, Vec<_>) =
        [apply_deferral, update_deferral]
            .into_iter()
            .flatten()
            .unzip();
    let mut execution =
        ExecutionOutcome::new(ExecutionStatus::Succeeded).with_payload(LoadExecutionMetadata {
            applied: true,
            target_kind: resolved.target_kind,
            compatibility_state,
            update_db_cfg_ran: update_result.is_some(),
        });
    diagnostics.extend(version_confirmation);
    if !diagnostics.is_empty() {
        execution = execution.with_diagnostics(diagnostics);
    }
    if !deferred_interruptions.is_empty() {
        execution = execution.with_interruptions(deferred_interruptions);
    }
    Ok(LoadResult {
        provider: None,
        provider_dispatched: false,
        mode: resolved.mode,
        artifact_path: resolved.artifact_path,
        artifact_type: resolved.artifact_type,
        extension: resolved.extension,
        duration_ms: started.elapsed().as_millis() as u64,
        execution: with_platform_log_artifact(
            execution,
            update_result
                .and_then(|result| result.platform_log_path)
                .or(apply_result.platform_log_path)
                .or(probe_log_path),
        ),
    })
}

struct ProbeResult {
    state: CompatibilityState,
    platform_log_path: Option<PathBuf>,
    /// What the platform said about a probe that did not run — carried, never interpreted.
    diagnostic: Option<String>,
}

fn probe_compatibility(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    utilities: &mut PlatformUtilities,
    resolved: &ResolvedLoadRequest,
) -> Result<ProbeResult, (AppError, Option<PathBuf>)> {
    // An extension needs no comparison at all. The decision only asks whether there is
    // something to merge into, and the infobase answers that structurally: `ibcmd config
    // extension list` prints keyed records whose field names and values are the same in every
    // interface language. Comparing the extension with its database copy told us nothing more
    // and told it in prose.
    if resolved.target_kind == LoadTargetKind::Extension {
        let presence = installed_extension_state(context, config, utilities, resolved)
            .map_err(|error| (error, None))?;
        let (state, diagnostic) = match presence {
            ExtensionPresence::Absent => (CompatibilityState::Absent, None),
            ExtensionPresence::Present => (CompatibilityState::Supported, None),
            ExtensionPresence::NotEstablished(reason) => {
                (CompatibilityState::NotEstablished, Some(reason))
            }
        };
        return Ok(ProbeResult {
            state,
            platform_log_path: None,
            diagnostic,
        });
    }
    let Some(comparison_name) = resolved.comparison_name() else {
        // Nothing to ask with: the platform will not compare a configuration without the
        // vendor configuration's name. Saying "not asked" is the honest answer; guessing the
        // support state from the refusal text is what DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES forbids.
        return Ok(ProbeResult {
            state: CompatibilityState::NotProbed,
            platform_log_path: None,
            diagnostic: None,
        });
    };
    let report_dir = config.work_path.join("load-probe");
    std::fs::create_dir_all(&report_dir).map_err(|error| {
        (
            AppError::Runtime(format!("failed to prepare load probe dir: {error}")),
            None,
        )
    })?;
    let report_file = report_dir.join(match resolved.target_kind {
        LoadTargetKind::Configuration => "configuration-compare.txt",
        LoadTargetKind::Extension => "extension-compare.txt",
        LoadTargetKind::Unknown => "unknown-compare.txt",
    });

    let dsl = build_designer_dsl(
        context,
        config,
        binary,
        utilities.runner_for(UtilityType::V8),
        "probe",
        InterruptionSafetyClass::GracefulThenKill,
    )?;
    let result = match resolved.target_kind {
        LoadTargetKind::Configuration => dsl.compare_cfg(
            "MainConfiguration",
            None,
            "VendorConfiguration",
            Some(comparison_name),
            &report_file,
        ),
        LoadTargetKind::Extension => dsl.compare_cfg(
            "ExtensionConfiguration",
            Some(comparison_name),
            "ExtensionDBConfiguration",
            Some(comparison_name),
            &report_file,
        ),
        LoadTargetKind::Unknown => unreachable!("unknown targets are rejected during validation"),
    }
    .map_err(|error| (AppError::from(error), None))?;

    // The whole classification: the comparison either ran or it did not. Exit zero is the
    // platform's own guarantee, and exactly then it writes the comparison report; every other
    // outcome leaves the state unestablished, whatever sentence the log carries.
    let state = match result.process.outcome() {
        Ok(()) => CompatibilityState::Supported,
        Err(_code) => CompatibilityState::NotEstablished,
    };
    let diagnostic = probe_evidence(&result);
    Ok(ProbeResult {
        state,
        platform_log_path: result.platform_log_path,
        diagnostic,
    })
}

enum ExtensionPresence {
    Present,
    Absent,
    /// The list could not be read. Asked and not proven, so no change is permitted. Whether
    /// `ibcmd` had started is the command's work mark, not this answer.
    NotEstablished(String),
}

/// Asks the infobase whether the extension is installed, by its own keyed list: `ibcmd` at a
/// file base, the `extensions list` executor of the target elsewhere (#431).
///
/// `NotEstablished` is kept for one case only: the platform was asked and did not answer.
/// Everything that stops the question before it is asked keeps its own kind as `Err` — a
/// missing or unsuitable `ibcmd` or agent is the environment's
/// (INV.WIRE.A-MISSING-TOOL-IS-AN-ENVIRONMENT-FAILURE), an incomplete connection config and an
/// unnamed extension are the request's — and so does a cancellation of the list read.
fn installed_extension_state(
    context: &ExecutionContext,
    config: &AppConfig,
    utilities: &mut PlatformUtilities,
    resolved: &ResolvedLoadRequest,
) -> Result<ExtensionPresence, AppError> {
    // `resolve_request` already refuses a `.cfe` without `--ref`; this keeps the same
    // answer should that ever change.
    let Some(name) = resolved.extension.as_deref() else {
        return Err(AppError::Validation(
            CFE_REQUIRES_EXTENSION_ERROR.to_owned(),
        ));
    };
    // У кластера и автономного сервера `ibcmd` в строке `extensions` нет
    // (`INV.USE-CASES.A-CLUSTER-ROW-DOES-NOT-NAME-IBCMD`): список спрашивает исполнитель
    // `extensions list` этой цели (#431, #428).
    if config.target_kind() != crate::domain::capability::TargetKind::File {
        let (_, read) = crate::use_cases::extension_inventory::read_installed(context, config);
        return match read {
            Ok(extensions) => Ok(
                if extensions.iter().any(|extension| extension.name() == name) {
                    ExtensionPresence::Present
                } else {
                    ExtensionPresence::Absent
                },
            ),
            // Исполнитель получил вопрос и не ответил — наличие не установлено, как у
            // `ibcmd` ниже; отказ до вопроса и отмена сохраняют свой род.
            Err(error) if context.work().given() && error.cancellation().is_none() => {
                Ok(ExtensionPresence::NotEstablished(error.to_string()))
            }
            Err(error) => Err(error),
        };
    }
    let binary = utilities.locate(UtilityType::Ibcmd)?.path;
    let dsl = build_ibcmd_dsl(
        context,
        config,
        &binary,
        utilities.runner_for(UtilityType::Ibcmd),
        InterruptionSafetyClass::GracefulThenKill,
    )?;
    let result = match dsl.infobase_extension_list() {
        Ok(result) => result,
        // Refused before the start or stopped after it: the runner has already marked the
        // work if `ibcmd` started. A cancellation keeps its type — it is not an answer.
        Err(error) => {
            let error = AppError::from(error);
            if error.file_access_was_refused() || error.cancellation().is_some() {
                return Err(error);
            }
            return Ok(ExtensionPresence::NotEstablished(error.to_string()));
        }
    };
    if let Err(code) = result.process.outcome() {
        return Ok(ExtensionPresence::NotEstablished(format!(
            "reading the extension list exited with {code}"
        )));
    }
    Ok(match parse_extension_inventory(&result.process.stdout) {
        Ok(extensions) => {
            if extensions.iter().any(|extension| extension.name == name) {
                ExtensionPresence::Present
            } else {
                ExtensionPresence::Absent
            }
        }
        Err(error) => ExtensionPresence::NotEstablished(error),
    })
}

/// The platform's own words about a probe that did not run, kept as evidence for a human.
///
/// Evidence is not a decision: nothing reads this back. It exists so the caller can see which
/// sentence the runner deliberately refused to interpret.
fn probe_evidence(result: &PlatformCommandResult) -> Option<String> {
    result.process.outcome().err()?;
    crate::support::fs::evidence_lines(result.platform_log.as_deref()?)
}

/// The whole decision, enumerated: target kind, requested mode, and what was established.
///
/// No default-permit arm (DEC.2026-09-02.LOAD-COMPATIBILITY-STATES-ARE-CLOSED-AND-FAIL-CLOSED): a new target kind, mode or state cannot slip
/// through as "allowed" by falling into a wildcard. Nothing here reads a platform message —
/// `evidence` only travels into the refusal text so a human can see what was not interpreted.
fn validate_probe_mode_compatibility(
    resolved: &ResolvedLoadRequest,
    state: CompatibilityState,
    evidence: Option<&str>,
) -> Option<AppError> {
    use CompatibilityState::{Absent, NotEstablished, NotProbed, Supported};
    use LoadMode::{Load, Merge, Update};
    use LoadTargetKind::{Configuration, Extension, Unknown};

    let unproven_message = || {
        format!(
            "{} state was asked and not established, so nothing is changed{}",
            target_label(resolved),
            evidence
                .map(|line| format!(". The platform said: {line}"))
                .unwrap_or_default()
        )
    };
    let unproven = || Some(AppError::Validation(unproven_message()));

    match (resolved.target_kind, resolved.mode, state) {
        (Configuration, Update, NotProbed) => None,
        (Configuration, Update, Supported | Absent) => unproven(),
        (Configuration, Update, NotEstablished) => Some(AppError::Platform(unproven_message())),
        (Extension | Unknown, Update, _) => Some(AppError::Validation(UPDATE_REQUIRES_MAIN.into())),
        // Asked and not proven permits no change, in either mode and for either target
        // (DEC.2026-09-02.LOAD-COMPATIBILITY-STATES-ARE-CLOSED-AND-FAIL-CLOSED). The request was
        // right and the platform did not answer — the infobase did not open or the extension
        // list did not read — so the refusal is the platform's, not the request's
        // (INV.USE-CASES.AN-UNESTABLISHED-COMPATIBILITY-IS-A-PLATFORM-FAILURE).
        (Configuration | Extension, Load | Merge, NotEstablished) => {
            Some(AppError::Platform(unproven_message()))
        }
        // An extension the infobase does not list is a first installation; merging into
        // nothing is the caller's mistake.
        (Extension, Load, Absent) => None,
        (Extension, Merge, Absent) => Some(AppError::Validation(format!(
            "{} is absent from the infobase; use --mode load for the first installation",
            target_label(resolved)
        ))),
        // A listed extension may be replaced wholesale or merged into. Both are legitimate and
        // which one is right is the caller's decision.
        (Extension, Load | Merge, Supported) => None,
        // Unreachable today — an extension is always asked — but a refusal is the safe answer
        // if that ever changes, and it keeps the matrix free of a permitting wildcard.
        (Extension, Load, NotProbed) => None,
        (Extension, Merge, NotProbed) => unproven(),
        // A configuration proven to be on support would silently lose that support to a full
        // load, so the caller is steered to the mode that preserves it.
        (Configuration, Load, Supported) => Some(AppError::Validation(format!(
            "{} is already compatible with merge; use --mode merge instead",
            target_label(resolved)
        ))),
        // Nobody asked, because the platform will not compare a configuration without naming
        // its vendor counterpart. That is not an unknown answer: `--mode load` is the caller's
        // stated fact, and a first installation is never blocked by an unasked question.
        (Configuration, Load, NotProbed) => None,
        // A configuration has no list to be absent from; the state is about support only.
        (Configuration, Load | Merge, Absent) => unproven(),
        (Configuration, Merge, Supported) => None,
        (Configuration, Merge, NotProbed) => Some(AppError::Validation(format!(
            "{} support state cannot be asked without the vendor configuration name; pass \
             --vendor-name to merge, or use --mode load for a first installation",
            target_label(resolved)
        ))),
        (Unknown, _, _) => unproven(),
    }
}

fn validate_supported_matrix(config: &AppConfig) -> Option<AppError> {
    if let Some(undeclared) = config.undeclared_way(Operation::Load) {
        return Some(AppError::Validation(undeclared));
    }
    if config.default_provider(Operation::Load) == Some(Provider::Designer)
        && config.format == SourceFormat::Designer
    {
        None
    } else {
        Some(AppError::Validation(SUPPORTED_LOAD_ERROR.to_owned()))
    }
}

fn request_snapshot_for_failure_payload(args: &LoadRequest) -> ResolvedLoadRequest {
    let artifact_type = infer_artifact_type(&args.artifact_path)
        .unwrap_or(UploadArtifactType::Package(ArtifactBuildMode::Unknown));
    let extension = trim_optional(args.extension.clone());
    let target_kind = match artifact_type {
        UploadArtifactType::Package(ArtifactBuildMode::ExtensionCfe) => LoadTargetKind::Extension,
        UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf)
        | UploadArtifactType::VENDOR_UPDATE_CFU => LoadTargetKind::Configuration,
        UploadArtifactType::Package(ArtifactBuildMode::ExternalDataProcessorEpf)
        | UploadArtifactType::Package(ArtifactBuildMode::ExternalReportErf) => {
            LoadTargetKind::Unknown
        }
        UploadArtifactType::Package(ArtifactBuildMode::Unknown) => LoadTargetKind::Unknown,
    };

    ResolvedLoadRequest {
        mode: args.mode,
        vendor_name: args.vendor_name.clone(),
        artifact_path: PathBuf::from(&args.artifact_path),
        artifact_type,
        target_kind,
        settings: None,
        extension,
    }
}

fn resolve_request(
    config: &AppConfig,
    args: &LoadRequest,
) -> Result<ResolvedLoadRequest, AppError> {
    if args.apply == ApplyPolicy::Defer && args.mode != LoadMode::Load {
        return Err(AppError::Validation(
            "--no-apply is only available with upload --mode load".to_owned(),
        ));
    }
    let artifact_path = resolve_existing_file(config, &args.artifact_path, "--path")?;
    let artifact_type = infer_artifact_type(&args.artifact_path)
        .ok_or_else(|| AppError::Validation(UNSUPPORTED_EXTERNAL_ARTIFACTS_ERROR.to_owned()))?;
    if matches!(
        artifact_type,
        UploadArtifactType::Package(ArtifactBuildMode::ExternalDataProcessorEpf)
            | UploadArtifactType::Package(ArtifactBuildMode::ExternalReportErf)
    ) {
        return Err(AppError::Validation(
            UNSUPPORTED_EXTERNAL_ARTIFACTS_ERROR.to_owned(),
        ));
    }

    if args.mode == LoadMode::Update
        && !matches!(
            artifact_type,
            UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf)
                | UploadArtifactType::VENDOR_UPDATE_CFU
        )
    {
        return Err(AppError::Validation(UPDATE_REQUIRES_MAIN.into()));
    }
    if args.mode != LoadMode::Update && artifact_type == UploadArtifactType::VENDOR_UPDATE_CFU {
        return Err(AppError::Validation(
            ".cfu files require --mode update".into(),
        ));
    }

    let extension = trim_optional(args.extension.clone());
    let settings = match args.mode {
        LoadMode::Merge => Some(ResolvedSettings::Merge(resolve_existing_file(
            config,
            args.settings_path.as_deref().ok_or_else(|| {
                AppError::Validation("load --mode merge requires --settings <file>".to_owned())
            })?,
            "--settings",
        )?)),
        LoadMode::Load => {
            if args.settings_path.is_some() {
                return Err(AppError::Validation(
                    "--settings is supported only with --mode combine or --mode update".to_owned(),
                ));
            }
            None
        }
        LoadMode::Update => {
            let settings = resolve_existing_file(
                config,
                args.settings_path.as_deref().ok_or_else(|| {
                    AppError::Validation("upload --mode update requires --settings <file>".into())
                })?,
                "--settings",
            )?;
            Some(ResolvedSettings::Update {
                bytes: vendor_update::read_settings(&settings)?,
                source: settings,
            })
        }
    };

    let (target_kind, extension) = match artifact_type {
        UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf)
        | UploadArtifactType::VENDOR_UPDATE_CFU => {
            if extension.is_some() {
                return Err(AppError::Validation(
                    "main-configuration packages do not support --ref".to_owned(),
                ));
            }
            (LoadTargetKind::Configuration, None)
        }
        UploadArtifactType::Package(ArtifactBuildMode::ExtensionCfe) => {
            let reference = extension
                .ok_or_else(|| AppError::Validation(CFE_REQUIRES_EXTENSION_ERROR.to_owned()))?;
            (
                LoadTargetKind::Extension,
                Some(upload_extension_name(config, reference)),
            )
        }
        UploadArtifactType::Package(ArtifactBuildMode::ExternalDataProcessorEpf)
        | UploadArtifactType::Package(ArtifactBuildMode::ExternalReportErf) => {
            unreachable!("external artifacts are rejected above")
        }
        UploadArtifactType::Package(ArtifactBuildMode::Unknown) => {
            unreachable!("unknown artifacts are rejected above")
        }
    };

    Ok(ResolvedLoadRequest {
        mode: args.mode,
        artifact_path,
        artifact_type,
        target_kind,
        settings,
        extension,
        vendor_name: args.vendor_name.clone(),
    })
}

fn resolve_existing_file(
    config: &AppConfig,
    raw_path: &str,
    flag: &str,
) -> Result<PathBuf, AppError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(AppError::Validation(format!(
            "{flag} requires a non-empty file path"
        )));
    }
    let candidate = crate::support::path::resolve_from(&config.base_path, Path::new(trimmed));
    if !candidate.exists() {
        return Err(AppError::Validation(format!(
            "{flag} file does not exist: {}",
            candidate.display()
        )));
    }
    if !candidate.is_file() {
        return Err(AppError::Validation(format!(
            "{flag} must point to a file: {}",
            candidate.display()
        )));
    }
    std::fs::canonicalize(&candidate)
        .map(|canonical| normalize_windows_verbatim_path(&canonical))
        .map_err(|error| {
            AppError::Runtime(format!(
                "failed to canonicalize '{}': {error}",
                candidate.display()
            ))
        })
}

/// Образ базы — не пакет конфигурации: отказ называет команду, которая такой файл
/// принимает. Спрашивается первым, до матрицы исполнителей: ответ о соседней команде верен
/// при любом формате проекта.
fn refuse_a_transfer_file(raw_path: &str) -> Result<(), AppError> {
    let is_transfer_file = Path::new(raw_path)
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("dt"));
    if is_transfer_file {
        return Err(AppError::Validation(format!(
            "'{raw_path}' is a .dt transfer file of the whole infobase; upload takes a .cf or .cfe package, a .dt file is loaded by `infobase restore`"
        )));
    }
    Ok(())
}

fn infer_artifact_type(raw_path: &str) -> Option<UploadArtifactType> {
    let extension = Path::new(raw_path)
        .extension()
        .and_then(|value| value.to_str())?
        .to_ascii_lowercase();
    match extension.as_str() {
        "cf" => Some(UploadArtifactType::Package(
            ArtifactBuildMode::ConfigurationCf,
        )),
        "cfu" => Some(UploadArtifactType::VENDOR_UPDATE_CFU),
        "cfe" => Some(UploadArtifactType::Package(ArtifactBuildMode::ExtensionCfe)),
        "epf" => Some(UploadArtifactType::Package(
            ArtifactBuildMode::ExternalDataProcessorEpf,
        )),
        "erf" => Some(UploadArtifactType::Package(
            ArtifactBuildMode::ExternalReportErf,
        )),
        _ => None,
    }
}

fn trim_optional(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn build_designer_dsl<'a>(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    runner: &'a dyn ProcessRunner,
    action: &str,
    safety: InterruptionSafetyClass,
) -> Result<DesignerDsl<'a>, (AppError, Option<PathBuf>)> {
    let log_dir = platform_logs_dir(&config.work_path).map_err(|error| {
        (
            AppError::Runtime(format!("failed to create platform logs dir: {error}")),
            None,
        )
    })?;
    let log_file = log_dir.join(format!("load-{action}.log"));
    Ok(DesignerDsl::new(
        binary.to_path_buf(),
        config.v8_connection(),
        runner,
        Some(log_file),
        context.process_policy(safety, None),
    ))
}

fn ensure_platform_success(
    action: &str,
    resolved: &ResolvedLoadRequest,
    result: &PlatformCommandResult,
) -> Result<(), AppError> {
    let Err(code) = result.process.outcome() else {
        return Ok(());
    };
    Err(AppError::Platform(format_ibcmd_failure_details(
        action,
        match resolved.target_kind {
            LoadTargetKind::Configuration => "configuration",
            LoadTargetKind::Extension => "extension",
            LoadTargetKind::Unknown => "unknown",
        },
        resolved.extension.as_deref().unwrap_or("main"),
        code.get(),
        &result.process.stdout,
        &result.process.stderr,
        result.platform_log.as_deref(),
        result.platform_log_path.as_deref(),
    )))
}

fn target_label(resolved: &ResolvedLoadRequest) -> String {
    match resolved.target_kind {
        LoadTargetKind::Configuration => "configuration".to_owned(),
        LoadTargetKind::Extension => format!(
            "extension '{}'",
            resolved.extension.as_deref().unwrap_or("<unknown>")
        ),
        LoadTargetKind::Unknown => "unknown".to_owned(),
    }
}

/// Итог загрузки, остановленной отменой в `at`, с её текстом `message` в диагностике.
/// Статус, ошибку `cancelled` и запись о прерывании — с фазой `work_phase` у оборванной
/// работы — ставит владелец, `cancelled_outcome`. Получил ли исполнитель работу, ставит
/// отметка команды на выходе `execute`; что пакет уже загружен, отмечает
/// `with_loaded_artifact` у места вызова.
fn interrupted_result_from_resolved(
    resolved: &ResolvedLoadRequest,
    compatibility_state: CompatibilityState,
    started: Instant,
    at: CancelledAt,
    work_phase: ExecutionInterruptionPhase,
    message: String,
    platform_log_path: Option<PathBuf>,
) -> LoadResult {
    LoadResult {
        provider: None,
        provider_dispatched: false,
        mode: resolved.mode,
        artifact_path: resolved.artifact_path.clone(),
        artifact_type: resolved.artifact_type,
        extension: resolved.extension.clone(),
        duration_ms: started.elapsed().as_millis() as u64,
        execution: with_platform_log_artifact(
            cancelled_outcome(at, work_phase, message.clone())
                .with_diagnostics(vec![message])
                .with_payload(LoadExecutionMetadata {
                    applied: false,
                    target_kind: resolved.target_kind,
                    compatibility_state,
                    update_db_cfg_ran: false,
                }),
            platform_log_path,
        ),
    }
}

/// Отказ загрузки. Отмена — прерывание: статус `cancelled` и запись о нём, фазу которой
/// называет ошибка — безопасная точка или оборванная работа `work_phase`. Прочий отказ —
/// `failed`, как был.
fn failed_result_from_resolved(
    resolved: &ResolvedLoadRequest,
    compatibility_state: CompatibilityState,
    started: Instant,
    error: &AppError,
    work_phase: ExecutionInterruptionPhase,
    platform_log_path: Option<PathBuf>,
    update_db_cfg_ran: bool,
) -> LoadResult {
    let message = error.to_string();
    match error.cancellation() {
        Some(at) => interrupted_result_from_resolved(
            resolved,
            compatibility_state,
            started,
            at,
            work_phase,
            message,
            platform_log_path,
        ),
        None => empty_result_from_resolved(
            resolved,
            compatibility_state,
            started,
            Some(message),
            platform_log_path,
            update_db_cfg_ran,
        ),
    }
}

/// Отмену, которую процесс отложил и пережил, ответ называет первой — и тогда, когда процесс
/// потом не удался: оператор просил остановить, и ответ говорит, почему его не послушали.
fn name_deferral(
    result: &mut LoadResult,
    deferral: Option<(String, ExecutionInterruptionDetails)>,
) {
    if let Some((warning, details)) = deferral {
        result.execution.diagnostics.insert(0, warning);
        result.execution.interruptions.insert(0, details);
    }
}

// The artifact has already been loaded. A later database update failure, or an interruption
// before the update, must not erase that effect from the receipt.
fn with_loaded_artifact(mut result: LoadResult) -> LoadResult {
    result
        .execution
        .payload
        .as_mut()
        .expect("load failure always carries execution metadata")
        .applied = true;
    result
}

fn empty_result_from_resolved(
    resolved: &ResolvedLoadRequest,
    compatibility_state: CompatibilityState,
    started: Instant,
    message: Option<String>,
    platform_log_path: Option<PathBuf>,
    update_db_cfg_ran: bool,
) -> LoadResult {
    empty_result(
        resolved.mode,
        resolved.artifact_path.clone(),
        resolved.artifact_type,
        resolved.target_kind,
        compatibility_state,
        resolved.extension.clone(),
        started,
        message,
        platform_log_path,
        update_db_cfg_ran,
    )
}

// Принятый waiver: пустой результат перечисляет поля отчёта поимённо, потому что
// собирается до того, как появилась хоть одна его часть. Структура-аргумент здесь
// была бы копией самого результата.
#[allow(clippy::too_many_arguments)]
fn empty_result(
    mode: LoadMode,
    artifact_path: PathBuf,
    artifact_type: UploadArtifactType,
    target_kind: LoadTargetKind,
    compatibility_state: CompatibilityState,
    extension: Option<String>,
    started: Instant,
    message: Option<String>,
    platform_log_path: Option<PathBuf>,
    update_db_cfg_ran: bool,
) -> LoadResult {
    let error_message = message
        .clone()
        .unwrap_or_else(|| "artifact load failed".to_owned());
    LoadResult {
        provider: None,
        provider_dispatched: false,
        mode,
        artifact_path,
        artifact_type,
        extension,
        duration_ms: started.elapsed().as_millis() as u64,
        execution: with_platform_log_artifact(
            ExecutionOutcome::new(ExecutionStatus::Failed)
                .with_errors(vec![ExecutionError::new(
                    "artifact_load_failed",
                    error_message,
                )])
                .with_payload(LoadExecutionMetadata {
                    applied: false,
                    target_kind,
                    compatibility_state,
                    update_db_cfg_ran,
                }),
            platform_log_path,
        ),
    }
}

fn with_platform_log_artifact(
    execution: ExecutionOutcome<LoadExecutionMetadata>,
    platform_log_path: Option<PathBuf>,
) -> ExecutionOutcome<LoadExecutionMetadata> {
    let Some(platform_log_path) = platform_log_path else {
        return execution;
    };
    let mut artifacts = ArtifactSet::default();
    artifacts.push(
        ArtifactRef::new(ArtifactKind::PlatformLog, platform_log_path)
            .with_role(ARTIFACT_ROLE_PLATFORM_LOG),
    );
    execution.with_artifacts(artifacts)
}

#[cfg(test)]
mod tests {
    use super::{execute, resolve_request, ResolvedLoadRequest};
    use crate::config::model::{
        AppConfig, PlatformToolConfig, SourceFormat, TestsConfig, ToolsConfig,
    };
    use crate::domain::artifacts::ArtifactBuildMode;
    use crate::domain::execution::{
        ExecutionInterruptionKind, ExecutionInterruptionPhase, ExecutionStatus,
    };
    use crate::domain::load::{
        CompatibilityState, LoadExecutionMetadata, LoadMode, LoadResult, LoadTargetKind,
        UploadArtifactType,
    };
    #[cfg(unix)]
    use crate::platform::process::HeldCommand;
    use crate::platform::process::ProcessResult;
    use crate::platform::result::PlatformCommandResult;
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use crate::use_cases::request::{ApplyPolicy, LoadRequest};
    use crate::use_cases::result::UseCaseErrorKind;
    use std::fs;
    use std::path::{Path, PathBuf};
    #[cfg(unix)]
    use std::thread;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    fn load_payload(result: &LoadResult) -> &LoadExecutionMetadata {
        result.execution.payload.as_ref().expect("payload")
    }

    fn load_message(result: &LoadResult) -> &str {
        result
            .execution
            .errors
            .first()
            .map(|error| error.message.as_str())
            .or_else(|| result.execution.diagnostics.first().map(String::as_str))
            .expect("message")
    }

    fn probe_result(
        stdout: &str,
        stderr: &str,
        platform_log: Option<&str>,
        platform_log_read_error: Option<&str>,
    ) -> PlatformCommandResult {
        PlatformCommandResult {
            process: ProcessResult {
                exit_code: 19,
                stdout: stdout.to_owned(),
                stderr: stderr.to_owned(),
                interruption: None,
            },
            platform_log_path: None,
            platform_log: platform_log.map(str::to_owned),
            platform_log_read_error: platform_log_read_error.map(str::to_owned),
        }
    }

    #[test]
    fn a_probe_that_ran_is_the_only_proof_of_support() {
        // The whole classification, and the reason the four prose tests that used to stand
        // here are gone (DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES): exit zero means the comparison ran, and nothing else is
        // guaranteed. The platform's sentence is carried as evidence, never read.
        let ran = PlatformCommandResult {
            process: ProcessResult {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
                interruption: None,
            },
            platform_log_path: None,
            platform_log: None,
            platform_log_read_error: None,
        };
        assert!(super::probe_evidence(&ran).is_none());

        let refused = probe_result(
            "",
            "",
            Some("\u{feff}Конфигурация 'Конфигурация поставщика' недоступна\r\n"),
            None,
        );
        assert_eq!(
            super::probe_evidence(&refused).as_deref(),
            Some("Конфигурация 'Конфигурация поставщика' недоступна"),
            "the platform's words travel as evidence, with BOM and CRLF stripped"
        );
    }

    /// Матрица «цель — режим — состояние» перебирается целиком: у каждой пары есть
    /// названный исход, и ни одно неустановленное состояние не разрешает изменение.
    /// Разрешающая ветка по умолчанию провалила бы именно этот перебор.
    #[test]
    fn the_compatibility_matrix_answers_every_combination_and_never_permits_an_unproven_one() {
        use CompatibilityState::{Absent, NotEstablished, NotProbed, Supported};
        use LoadMode::{Load, Merge, Update};
        use LoadTargetKind::{Configuration, Extension, Unknown};

        let states = [Supported, Absent, NotEstablished, NotProbed];
        let modes = [Load, Merge, Update];
        let kinds = [Configuration, Extension, Unknown];

        for kind in kinds {
            for mode in modes {
                for state in states {
                    let resolved = ResolvedLoadRequest {
                        mode,
                        artifact_path: PathBuf::from("dist/main.cf"),
                        artifact_type: UploadArtifactType::Package(
                            ArtifactBuildMode::ConfigurationCf,
                        ),
                        target_kind: kind,
                        settings: None,
                        extension: None,
                        vendor_name: None,
                    };
                    let verdict = super::validate_probe_mode_compatibility(&resolved, state, None);

                    if matches!(state, NotEstablished) || matches!(kind, Unknown) {
                        assert!(
                            verdict.is_some(),
                            "{kind:?}/{mode:?}/{state:?} must refuse: an unproven state permits no change"
                        );
                    }
                    if mode == Update {
                        assert_eq!(
                            verdict.is_none(),
                            kind == Configuration && state == NotProbed,
                            "{kind:?}/{mode:?}/{state:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn an_unestablished_state_refuses_a_merge_and_lets_a_first_load_through() {
        let configuration = ResolvedLoadRequest {
            mode: LoadMode::Load,
            artifact_path: PathBuf::from("dist/main.cf"),
            artifact_type: UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf),
            target_kind: LoadTargetKind::Configuration,
            settings: None,
            extension: None,
            vendor_name: None,
        };

        // Asked and not proven permits no change, in either mode (DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES).
        assert!(
            super::validate_probe_mode_compatibility(
                &configuration,
                CompatibilityState::NotEstablished,
                Some("Vendor configuration is not available"),
            )
            .is_some(),
            "an unproven state must not permit a load either"
        );
        // A question nobody could ask is not an unknown answer: the caller's stated mode is
        // the fact, and `--mode load` says "install or replace".
        assert!(
            super::validate_probe_mode_compatibility(
                &configuration,
                CompatibilityState::NotProbed,
                None,
            )
            .is_none(),
            "a first installation of a configuration is never blocked by an unasked question"
        );
        // A proven absence is the first installation of an extension.
        assert!(super::validate_probe_mode_compatibility(
            &ResolvedLoadRequest {
                target_kind: LoadTargetKind::Extension,
                extension: Some("SalesAddon".to_owned()),
                ..configuration.clone()
            },
            CompatibilityState::Absent,
            None,
        )
        .is_none());

        let merge = ResolvedLoadRequest {
            mode: LoadMode::Merge,
            ..configuration.clone()
        };
        let refusal = super::validate_probe_mode_compatibility(
            &merge,
            CompatibilityState::NotEstablished,
            Some("Vendor configuration is not available"),
        )
        .expect("merge must be refused on an unproven state")
        .to_string();
        assert!(refusal.contains("not established"), "{refusal}");
        assert!(
            refusal.contains("Vendor configuration is not available"),
            "the evidence reaches the caller: {refusal}"
        );

        let refusal =
            super::validate_probe_mode_compatibility(&merge, CompatibilityState::NotProbed, None)
                .expect("merge without a name must be refused")
                .to_string();
        assert!(
            refusal.contains("--vendor-name"),
            "the refusal names the missing input: {refusal}"
        );

        assert!(super::validate_probe_mode_compatibility(
            &merge,
            CompatibilityState::Supported,
            None
        )
        .is_none());
        let refusal = super::validate_probe_mode_compatibility(
            &configuration,
            CompatibilityState::Supported,
            None,
        )
        .expect("a proven support state steers a load to merge")
        .to_string();
        assert!(refusal.contains("--mode merge"), "{refusal}");
    }

    #[test]
    fn a_configuration_without_a_vendor_name_is_never_asked() {
        // The platform refuses to compare a configuration with its vendor counterpart unless
        // the counterpart is named (measured on 8.3.27.2074), so there is no question to ask
        // and `NotProbed` is the honest answer.
        let configuration = ResolvedLoadRequest {
            mode: LoadMode::Merge,
            artifact_path: PathBuf::from("dist/main.cf"),
            artifact_type: UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf),
            target_kind: LoadTargetKind::Configuration,
            settings: None,
            extension: None,
            vendor_name: None,
        };
        assert_eq!(configuration.comparison_name(), None);
        assert_eq!(
            ResolvedLoadRequest {
                vendor_name: Some("УправлениеТорговлей".to_owned()),
                ..configuration.clone()
            }
            .comparison_name(),
            Some("УправлениеТорговлей")
        );
        // An extension names itself, so it is always askable.
        assert_eq!(
            ResolvedLoadRequest {
                target_kind: LoadTargetKind::Extension,
                extension: Some("SalesAddon".to_owned()),
                ..configuration
            }
            .comparison_name(),
            Some("SalesAddon")
        );
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    #[cfg(unix)]
    fn write_designer_script(path: &Path, calls_log: &Path) {
        write_designer_script_with(path, calls_log, "");
    }

    /// Подставной Конфигуратор; `extra` — строки оболочки перед его успешным выходом.
    #[cfg(unix)]
    fn write_designer_script_with(path: &Path, calls_log: &Path, extra: &str) {
        let body = format!(
            "args=\"$*\"\nout=\"\"\nreport=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  if [ \"$prev\" = \"-ReportFile\" ]; then report=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf '%s\\n' \"$args\" >> \"{}\"\nif [ -n \"$out\" ]; then mkdir -p \"$(dirname \"$out\")\"; : > \"$out\"; fi\nif printf '%s' \"$args\" | grep -F -q -- '/CompareCfg'; then\n  if printf '%s' \"$args\" | grep -F -q -- 'VendorConfiguration'; then\n    printf 'Configuration Vendor configuration is not available\\n' > \"$out\"\n    exit 17\n  fi\n  if printf '%s' \"$args\" | grep -F -q -- 'ExtensionDBConfiguration'; then\n    if printf '%s' \"$args\" | grep -F -q -- 'ExistingExt'; then\n      : > \"$report\"\n      exit 0\n    fi\n    if printf '%s' \"$args\" | grep -F -q -- 'UnsupportedExt'; then\n      printf 'Configuration extension is not supported\\n' > \"$out\"\n      exit 18\n    fi\n    printf 'extension not found\\n' > \"$out\"\n    exit 19\n  fi\nfi\n{extra}exit 0",
            calls_log.display()
        );
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(path);
    }

    #[cfg(unix)]
    fn write_cfe_probe_designer(path: &Path, calls: &Path, name: &str) {
        let extra = format!(
            r#"prev=""
for arg in "$@"; do
  if [ "$prev" = /DumpConfigToFiles ]; then
    printf '%s\n' '<MetaDataObject><Configuration><Properties><Name>{name}</Name></Properties></Configuration></MetaDataObject>' > "$arg/Configuration.xml"
  fi
  prev="$arg"
done
"#
        );
        write_designer_script_with(path, calls, &extra);
    }

    fn sample_config(root: &Path, binary: &Path) -> AppConfig {
        AppConfig {
            local_path: root.join(".local"),
            base_path: root.to_path_buf(),
            work_path: root.join("work"),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: Some(binary.to_path_buf()),
                    strict: false,
                    version: None,
                },
                enterprise: Default::default(),
                edt_cli: Default::default(),
                ..Default::default()
            },
            tests: TestsConfig::default(),
        }
    }

    /// A fake `ibcmd` that answers the one structural question the load path asks: which
    /// extensions the infobase lists. The records are written to a file and the script only
    /// `cat`s it — shell escaping differs between `bash` and `dash`, and an escaped quote that
    /// survives on one and not the other turned a listed extension into an absent one on Linux.
    #[cfg(unix)]
    fn write_extension_list_ibcmd(path: &Path, installed: &[&str]) {
        let records = installed
            .iter()
            .map(|name| {
                format!(
                    "name                         : \"{name}\"\nversion                      : \nactive                       : yes\npurpose                      : customization\nsafe-mode                    : yes\nsecurity-profile-name        : \nunsafe-action-protection     : yes\nused-in-distributed-infobase : no\nscope                        : infobase\nhash-sum                     : \"{name}-hash\"\n\n"
                )
            })
            .collect::<String>();
        let records_path = path.with_extension("records");
        fs::write(&records_path, records).expect("write records");
        fs::write(
            path,
            format!("#!/bin/sh\ncat \"{}\"\nexit 0\n", records_path.display()),
        )
        .expect("write ibcmd");
        make_executable(path);
    }

    #[cfg(unix)]
    fn write_absent_extension_designer_script(
        path: &Path,
        calls_log: &Path,
        extra_stdout: Option<&str>,
        extra_stderr: Option<&str>,
        extra_log_line: Option<&str>,
    ) {
        let extra_stdout = extra_stdout.unwrap_or_default();
        let extra_stderr = extra_stderr.unwrap_or_default();
        let extra_log_line = extra_log_line.unwrap_or_default();
        let body = format!(
            "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf '%s\\n' \"$args\" >> \"{}\"\nif printf '%s' \"$args\" | grep -F -q -- '/CompareCfg'; then\n  printf \"Конфигурация 'Расширение конфигурации' недоступна\\n{}\" > \"$out\"\n  printf '{}'\n  printf '{}' >&2\n  exit 19\nfi\nif [ -n \"$out\" ]; then : > \"$out\"; fi\nexit 0",
            calls_log.display(), extra_log_line, extra_stdout, extra_stderr
        );
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(path);
    }

    /// https://github.com/IngvarConsulting/unica/issues/355
    #[cfg(unix)]
    #[test]
    fn execute_first_load_of_absent_extension_uses_distinct_state_and_applies_artifact() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        write_cfe_probe_designer(&binary, &calls, "FirstExt");
        write_extension_list_ibcmd(&root.join("ibcmd"), &[]);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: Some("FirstExt".to_owned()),
        };

        let result = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect("first load should succeed");

        assert_eq!(
            load_payload(&result).compatibility_state,
            CompatibilityState::Absent
        );
        assert_eq!(
            serde_json::to_value(load_payload(&result)).expect("json")["compatibility_state"],
            "absent"
        );
        let calls = fs::read_to_string(calls).expect("calls");
        assert!(
            !calls.contains("/CompareCfg"),
            "absence is established from the infobase's own list, so nothing is compared: \
             {calls}"
        );
        let ordered =
            ["/LoadCfg", "/UpdateDBCfg"].map(|needle| calls.find(needle).expect("expected call"));
        assert!(ordered[0] < ordered[1]);
    }

    /// Загрузка расширения в базу, которую нельзя спросить: перечень расширений не читается,
    /// и о расширении ничего не установлено. Возвращает отказ сценария.
    #[cfg(unix)]
    fn load_an_extension_whose_presence_cannot_be_read(
        root: &Path,
        calls: &Path,
    ) -> super::LoadExecutionFailure {
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        write_absent_extension_designer_script(&binary, calls, None, None, None);
        // The infobase cannot be asked, so nothing about the extension is established.
        let ibcmd = root.join("ibcmd");
        fs::write(&ibcmd, "#!/bin/sh\nexit 7\n").expect("write ibcmd");
        make_executable(&ibcmd);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: Some("ListedExt".to_owned()),
        };

        execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("an unproven state must not permit a change")
    }

    /// Four tests used to stand here, each proving that a particular mix of stdout, stderr and
    /// `/Out` lines kept the state `unknown` and blocked the load. They classified the
    /// platform's prose, which DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES forbids, so the rule they protected is proven with a
    /// structural input instead: the infobase cannot be asked at all, and nothing is applied.
    #[cfg(unix)]
    #[test]
    fn an_extension_whose_presence_cannot_be_read_blocks_the_load() {
        let dir = tempdir().expect("tempdir");
        let calls = dir.path().join("calls.log");
        let failure = load_an_extension_whose_presence_cannot_be_read(dir.path(), &calls);
        let payload = failure.payload.expect("payload");
        assert_eq!(
            load_payload(&payload).compatibility_state,
            CompatibilityState::NotEstablished
        );
        assert!(
            !calls.exists(),
            "nothing may be applied, or even started, on an unproven state"
        );
    }

    /// Совместимость спросили и не установили — отказ рода `platform`, а не `validation`:
    /// запрос верен, не ответила платформа. Перебор закрывает каждую цель и каждый режим.
    #[test]
    fn an_unestablished_compatibility_answers_a_platform_failure() {
        for target_kind in [LoadTargetKind::Configuration, LoadTargetKind::Extension] {
            for mode in [LoadMode::Load, LoadMode::Merge] {
                let resolved = ResolvedLoadRequest {
                    mode,
                    artifact_path: PathBuf::from("dist/main.cf"),
                    artifact_type: UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf),
                    target_kind,
                    settings: None,
                    extension: None,
                    vendor_name: None,
                };
                let refusal = super::validate_probe_mode_compatibility(
                    &resolved,
                    CompatibilityState::NotEstablished,
                    None,
                )
                .expect("an unproven state permits no change");
                let error = crate::use_cases::result::UseCaseError::from(refusal);
                assert_eq!(
                    error.kind(),
                    UseCaseErrorKind::Platform,
                    "{target_kind:?}/{mode:?}: {error}"
                );
            }
        }
    }

    /// Прогон сценария: род `platform` неустановленной совместимости доезжает до вызывающего.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_extension_list_answers_a_platform_failure() {
        let dir = tempdir().expect("tempdir");
        let failure = load_an_extension_whose_presence_cannot_be_read(
            dir.path(),
            &dir.path().join("calls.log"),
        );
        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Platform,
            "{}",
            failure.error
        );
        assert_eq!(failure.error.exit_code(), 4);
        let payload = failure.payload.expect("payload");
        assert_eq!(
            load_payload(&payload).compatibility_state,
            CompatibilityState::NotEstablished
        );
    }

    /// Загрузка расширения, у которой вопрос о его наличии не задан: `ibcmd` не нашёлся
    /// или конфигурация подключения к базе неполна. Конфигуратор подставной и записывает вызовы.
    #[cfg(unix)]
    fn load_an_extension_without_asking(
        root: &Path,
        calls: &Path,
        infobase: crate::config::model::InfobaseConfig,
    ) -> super::LoadExecutionFailure {
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        write_absent_extension_designer_script(&binary, calls, None, None, None);
        let mut config = sample_config(root, &binary);
        config.infobase = infobase;
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: Some("ListedExt".to_owned()),
        };

        execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("a question that was never asked permits no change")
    }

    /// Неполная установка без server tools — норма: `ibcmd` нет рядом с Конфигуратором, и
    /// отказ несёт род `environment`, а не `platform` — платформу ни о чём не спрашивали
    /// (INV.WIRE.A-MISSING-TOOL-IS-AN-ENVIRONMENT-FAILURE).
    #[cfg(unix)]
    #[test]
    fn an_extension_load_without_ibcmd_answers_an_environment_failure() {
        let dir = tempdir().expect("tempdir");
        let calls = dir.path().join("calls.log");
        let failure = load_an_extension_without_asking(
            dir.path(),
            &calls,
            crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
        );

        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Environment(crate::use_cases::result::EnvironmentReason::Unavailable),
            "{}",
            failure.error
        );
        assert_eq!(failure.error.exit_code(), 2);
        assert!(
            failure.error.message().contains("ibcmd"),
            "{}",
            failure.error
        );
        let payload = failure.payload.expect("payload");
        assert_eq!(
            load_payload(&payload).compatibility_state,
            CompatibilityState::NotProbed,
            "nobody asked the infobase"
        );
        assert!(!calls.exists(), "nothing may be applied: {calls:?}");
    }

    #[cfg(unix)]
    #[test]
    fn merge_of_absent_extension_returns_first_installation_hint() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        fs::write(root.join("merge.xml"), "<settings/>").expect("settings");
        write_absent_extension_designer_script(&binary, &calls, None, None, None);
        write_extension_list_ibcmd(&root.join("ibcmd"), &[]);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Merge,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: Some("merge.xml".to_owned()),
            extension: Some("FirstExt".to_owned()),
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("merge requires an installed extension");
        let payload = failure.payload.expect("payload");

        assert_eq!(
            load_payload(&payload).compatibility_state,
            CompatibilityState::Absent
        );
        assert_eq!(
            load_message(&payload),
            "validation error: extension 'FirstExt' is absent from the infobase; use --mode load for the first installation"
        );
        // The infobase answered the question, so Designer was never started at all.
        assert!(
            !calls.exists(),
            "a refusal established from the infobase list must dispatch no platform command"
        );
    }

    #[test]
    fn update_requires_readable_settings_with_the_platform_xml_structure() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("release.cfu"), "package").expect("write");
        let config = sample_config(root, &root.join("1cv8"));
        let mut request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: true,
            mode: LoadMode::Update,
            artifact_path: "release.cfu".to_owned(),
            settings_path: None,
            extension: None,
        };
        assert!(resolve_request(&config, &request)
            .expect_err("missing settings")
            .to_string()
            .contains("requires --settings"));
        request.settings_path = Some("settings.xml".to_owned());
        let settings = root.join("settings.xml");
        for bad in [
            "<Settings/>",
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"/>"#,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects/></Settings><extra/>"#,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects><Configuration></Objects></Settings>"#,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects><Configuration><MergeRule>bogus</MergeRule></Configuration></Objects></Settings>"#,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects>unexpected text</Objects></Settings>"#,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects><Configuration><MergeRule>DoNotMerge</MergeRule><MergeRule>GetFromSecondConfiguration</MergeRule></Configuration></Objects></Settings>"#,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects><Object><Properties/></Object></Objects></Settings>"#,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects><Configuration><Subsystem configuration="Main" includeObjectsFromSubordinateSubsystems="false"/></Configuration></Objects></Settings>"#,
            r#"<?xml version="1.0"?><?xml version="1.0"?><Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects/></Settings>"#,
        ] {
            fs::write(&settings, bad).expect("write");
            let error = resolve_request(&config, &request).expect_err("invalid settings");
            assert!(error.to_string().contains("--settings"), "{error}");
        }
        fs::write(
            &settings,
            r#"<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2"><Objects><Configuration><MergeRule>GetFromSecondConfiguration</MergeRule></Configuration></Objects></Settings>"#,
        )
        .expect("write");
        let resolved = resolve_request(&config, &request).expect("valid update request");
        assert_eq!(resolved.mode, LoadMode::Update);
        assert_eq!(resolved.target_kind, LoadTargetKind::Configuration);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_request_rejects_unsupported_artifacts_and_missing_flags() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("tool.epf"), "epf").expect("write");
        fs::write(root.join("ext.cfe"), "cfe").expect("write");
        let config = sample_config(root, &root.join("1cv8"));

        let unsupported = resolve_request(
            &config,
            &LoadRequest {
                apply: ApplyPolicy::Apply,
                vendor_name: None,
                dry_run: false,
                mode: LoadMode::Load,
                artifact_path: "tool.epf".to_owned(),
                settings_path: None,
                extension: None,
            },
        )
        .expect_err("epf should fail");
        assert!(unsupported.to_string().contains("only .cf and .cfe"));

        let missing_extension = resolve_request(
            &config,
            &LoadRequest {
                apply: ApplyPolicy::Apply,
                vendor_name: None,
                dry_run: false,
                mode: LoadMode::Load,
                artifact_path: "ext.cfe".to_owned(),
                settings_path: None,
                extension: None,
            },
        )
        .expect_err("cfe without extension should fail");
        assert!(missing_extension.to_string().contains("require --ref"));
    }

    /// `std::fs::canonicalize` returns a `\\?\`-prefixed extended-length path on Windows.
    /// Passed straight to `1cv8.exe /LoadCfg`, that prefix makes the platform build a
    /// malformed `file://\\?\C:\...` URI and report "Файл не обнаружен" for a file that is
    /// physically present. `resolve_existing_file` must strip the prefix, the way every
    /// other canonicalize call site in this codebase already does.
    #[cfg(windows)]
    #[test]
    fn resolve_request_strips_windows_verbatim_prefix_from_the_artifact_path() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("main.cf"), "cf").expect("write");
        let config = sample_config(root, &root.join("1cv8.exe"));

        let resolved = resolve_request(
            &config,
            &LoadRequest {
                apply: ApplyPolicy::Apply,
                vendor_name: None,
                dry_run: false,
                mode: LoadMode::Load,
                artifact_path: "main.cf".to_owned(),
                settings_path: None,
                extension: None,
            },
        )
        .expect("load of an existing .cf must resolve");

        let resolved_path = resolved.artifact_path.display().to_string();
        assert!(
            !resolved_path.starts_with(r"\\?\"),
            "the resolved artifact path must not carry the Windows verbatim prefix, \
             or the platform builds a malformed file:// URI from it: {resolved_path}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn execute_load_cf_loads_and_updates_without_asking() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        write_designer_script(&binary, &calls);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "main.cf".to_owned(),
            settings_path: None,
            extension: None,
        };

        let result = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect("load result");

        assert!(result.execution.is_ok());
        assert_eq!(
            result.artifact_type,
            UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf)
        );
        assert_eq!(
            load_payload(&result).compatibility_state,
            CompatibilityState::NotProbed
        );
        assert!(load_payload(&result).update_db_cfg_ran);
        let calls_text = fs::read_to_string(calls).expect("calls");
        assert!(
            !calls_text.contains("/CompareCfg"),
            "without --vendor-name there is no question to ask, so nothing is compared: \
             {calls_text}"
        );
        assert!(calls_text.contains("/LoadCfg"));
        assert!(calls_text.contains("/UpdateDBCfg"));
    }

    #[cfg(unix)]
    #[test]
    fn execute_rejects_unsupported_matrix_with_real_cfe_metadata() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        let mut config = sample_config(root, &root.join("1cv8"));
        // Валидация конфига такого ключа не пропустит: у `load` один исполнитель. Здесь
        // проверяется вторая линия — сценарий отказывает сам, если матрицу обошли.
        config.providers = [(
            crate::domain::capability::Operation::Load,
            crate::domain::capability::Provider::Ibcmd,
        )]
        .into();

        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: Some("ExistingExt".to_owned()),
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("matrix should reject");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Validation);
        let payload = failure.payload.expect("payload");
        assert!(!payload.execution.is_ok());
        assert_eq!(
            payload.artifact_type,
            UploadArtifactType::Package(ArtifactBuildMode::ExtensionCfe)
        );
        assert_eq!(
            load_payload(&payload).target_kind,
            LoadTargetKind::Extension
        );
        assert_eq!(payload.extension.as_deref(), Some("ExistingExt"));
        assert!(load_message(&payload).contains("the Designer provider and format=DESIGNER"));
    }

    #[cfg(unix)]
    #[test]
    fn execute_reports_cancelled_status_before_load_probe() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        write_designer_script(&binary, &calls);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "main.cf".to_owned(),
            settings_path: None,
            extension: None,
        };
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let context = ExecutionContext::cli(CommandName::Load).with_cancellation(cancellation);

        let failure = execute(&context, &config, &request).expect_err("cancelled");
        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(crate::support::error::CancelledAt::Boundary)
        );
        let payload = failure.payload.expect("payload");

        assert_eq!(payload.execution.status, ExecutionStatus::Cancelled);
        crate::use_cases::interruption::assert_stopped_at_a_safe_point(&payload.execution);
        assert!(payload.execution.errors[0]
            .message
            .contains("before entering load probe"));
        // До проверки базы исполнитель не выбран и ничего не загружено.
        let [interruption] = payload.execution.interruptions.as_slice() else {
            panic!(
                "one interruption expected: {:?}",
                payload.execution.interruptions
            );
        };
        assert!(!interruption.deferred);
        assert_eq!(
            interruption.phase,
            Some(ExecutionInterruptionPhase::CommandBoundary)
        );
        assert!(!payload.provider_dispatched);
        assert!(!load_payload(&payload).applied);
    }

    /// Отмена, пришедшая во время загрузки, её не рвёт: пакет догружается, ответ называет
    /// отложенное прерывание, и команда останавливается на безопасной точке перед обновлением
    /// конфигурации базы данных. Порядок задан рукопожатиями: отмена приходит, когда загрузка
    /// уже идёт, а загрузка кончается, когда раннер уже отложил отмену
    /// (`HeldCommand::interrupt_during`).
    #[cfg(unix)]
    #[test]
    fn execute_reports_cancelled_status_at_update_db_cfg_safe_point() {
        check_cancellation_after_load(
            ApplyPolicy::Apply,
            "before entering update_db_cfg safe point",
        );
    }

    #[cfg(unix)]
    #[test]
    fn deferred_upload_reports_cancellation_after_loading_the_package() {
        check_cancellation_after_load(ApplyPolicy::Defer, "after loading the package");
    }

    #[cfg(unix)]
    fn check_cancellation_after_load(apply: ApplyPolicy, expected_boundary: &str) {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        let held = HeldCommand::in_dir(root);
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        write_designer_script_with(&binary, &calls, &held.script_branch("/LoadCfg", 0));
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "main.cf".to_owned(),
            settings_path: None,
            extension: None,
        };
        let cancellation = CancellationToken::new();

        let failure = held
            .interrupt_during(cancellation.clone(), || {
                execute(
                    &ExecutionContext::cli(CommandName::Load).with_cancellation(cancellation),
                    &config,
                    &request,
                )
            })
            .expect_err("the command stops before update_db_cfg");
        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(crate::support::error::CancelledAt::Boundary)
        );
        let payload = failure.payload.expect("payload");

        assert_eq!(payload.execution.status, ExecutionStatus::Cancelled);
        crate::use_cases::interruption::assert_stopped_at_a_safe_point(&payload.execution);
        assert!(payload.execution.errors[0]
            .message
            .contains(expected_boundary));
        // Сначала отложенная отмена загрузки, затем остановка на безопасной точке.
        let [deferred, boundary] = payload.execution.interruptions.as_slice() else {
            panic!(
                "two interruptions expected: {:?}",
                payload.execution.interruptions
            );
        };
        assert!(deferred.deferred);
        assert_eq!(deferred.kind, ExecutionInterruptionKind::Cancelled);
        assert_eq!(deferred.phase, Some(ExecutionInterruptionPhase::Apply));
        assert!(!boundary.deferred);
        assert_eq!(
            boundary.phase,
            Some(ExecutionInterruptionPhase::CommandBoundary)
        );
        assert!(
            payload.execution.diagnostics[0].contains(
                "apply completed successfully after cancellation request during critical phase"
            ),
            "{:?}",
            payload.execution.diagnostics
        );
        // Платформа запускалась, и пакет уже загружен; до обновления базы дело не дошло.
        assert!(payload.provider_dispatched);
        assert!(load_payload(&payload).applied);
        assert!(!load_payload(&payload).update_db_cfg_ran);
        let calls_text = fs::read_to_string(&calls).expect("calls");
        assert!(calls_text.contains("/LoadCfg"), "{calls_text}");
        assert!(!calls_text.contains("/UpdateDBCfg"), "{calls_text}");
    }

    /// Загрузка, отложившая отмену и потом не удавшаяся, остаётся отказом, а не отменой: сигнал
    /// отказа не переписывает. Но отложенную отмену ответ называет — оператор просил
    /// остановить, и ответ говорит, почему его не послушали (как у `infobase restore`).
    #[cfg(unix)]
    #[test]
    fn a_failed_load_after_a_deferred_cancellation_still_names_it() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        let held = HeldCommand::in_dir(root);
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        write_designer_script_with(&binary, &calls, &held.script_branch("/LoadCfg", 5));
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "main.cf".to_owned(),
            settings_path: None,
            extension: None,
        };
        let cancellation = CancellationToken::new();

        let failure = held
            .interrupt_during(cancellation.clone(), || {
                execute(
                    &ExecutionContext::cli(CommandName::Load).with_cancellation(cancellation),
                    &config,
                    &request,
                )
            })
            .expect_err("the load failed");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let payload = failure.payload.expect("payload");
        assert_eq!(payload.execution.status, ExecutionStatus::Failed);
        let [deferred] = payload.execution.interruptions.as_slice() else {
            panic!(
                "the deferred cancellation must be named: {:?}",
                payload.execution.interruptions
            );
        };
        assert!(deferred.deferred);
        assert_eq!(deferred.kind, ExecutionInterruptionKind::Cancelled);
        assert_eq!(deferred.phase, Some(ExecutionInterruptionPhase::Apply));
        assert!(
            payload.execution.diagnostics[0]
                .contains("load ended after cancellation request during critical phase"),
            "{:?}",
            payload.execution.diagnostics
        );
        assert!(!load_payload(&payload).applied);
        assert!(!fs::read_to_string(&calls)
            .expect("calls")
            .contains("/UpdateDBCfg"));
    }

    /// Отмена ещё не означает, что исполнитель её заметил: проба остаётся
    /// удержанной, пока выполняется проверяемый вызов.
    #[cfg(unix)]
    #[test]
    fn cancellation_operator_keeps_the_probe_held_for_the_runner() {
        let dir = tempdir().expect("tempdir");
        let started = dir.path().join("started");
        let release = dir.path().join("release");
        let (cancellation, operator) = cancel_once_started(&started);
        fs::write(&started, "").expect("mark probe start");
        assert!(operator.join().expect("operator"));
        assert!(cancellation.is_cancelled());
        assert!(
            !release.exists(),
            "operator released the probe before the runner observed cancellation"
        );
    }

    /// Подставная программа, которая отмечается, что запущена, и ждёт, пока её не отпустят.
    #[cfg(unix)]
    fn write_waiting_program(path: &Path, started: &Path, release: &Path, when: &str) {
        let held = crate::platform::process::HeldCommand::with_markers(
            started.to_owned(),
            release.to_owned(),
        );
        fs::write(
            path,
            format!(
                "#!/bin/sh\nargs=\"$*\"\n{}\nexit 0\n",
                held.script_branch(when, 0)
            ),
        )
        .expect("write program");
        make_executable(path);
    }

    /// Отменяет начавшуюся пробу, оставляя её удержанной для исполнителя.
    /// Оператор не выпускает процесс: при отмене его снимает сам раннер.
    #[cfg(unix)]
    fn cancel_once_started(started: &Path) -> (CancellationToken, thread::JoinHandle<bool>) {
        let cancellation = CancellationToken::new();
        let operator = crate::platform::process::cancel_when_started(started, cancellation.clone());
        (cancellation, operator)
    }

    /// Проба списка расширений, отменённая уже после запуска `ibcmd`, работу получила, и ответ
    /// говорит `provider_dispatched: true` (#309: прежде он отвечал `false`). Отмена остаётся
    /// отменой, а не ответом о расширении: команда прервана в фазе `provider_command`, и
    /// совместимость не установлена — спросили, а ответа нет (#308).
    #[cfg(unix)]
    #[test]
    fn an_extension_probe_cancelled_after_its_start_reports_the_work() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        write_designer_script(&binary, &root.join("calls.log"));
        let (started, release) = (root.join("started"), root.join("release"));
        write_waiting_program(&root.join("ibcmd"), &started, &release, "extension");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: Some("ExistingExt".to_owned()),
        };
        let (cancellation, operator) = cancel_once_started(&started);

        let failure = execute(
            &ExecutionContext::cli(CommandName::Load).with_cancellation(cancellation),
            &sample_config(root, &binary),
            &request,
        )
        .expect_err("the cancelled probe stops the command");
        assert!(
            operator.join().expect("operator"),
            "the command never marked its start"
        );

        assert_cancelled_probe(failure);
    }

    /// Проба совместимости конфигурации, отменённая после запуска Конфигуратора, — тоже
    /// работа (#309) и тоже прерывание в фазе `provider_command` (#308).
    #[cfg(unix)]
    #[test]
    fn a_configuration_probe_cancelled_after_its_start_reports_the_work() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let (started, release) = (root.join("started"), root.join("release"));
        write_waiting_program(&binary, &started, &release, "/CompareCfg");
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: Some("Vendor".to_owned()),
            dry_run: false,
            mode: LoadMode::Merge,
            artifact_path: "main.cf".to_owned(),
            settings_path: Some("merge.xml".to_owned()),
            extension: None,
        };
        fs::write(root.join("merge.xml"), "<settings/>").expect("settings");
        let (cancellation, operator) = cancel_once_started(&started);

        let failure = execute(
            &ExecutionContext::cli(CommandName::Load).with_cancellation(cancellation),
            &sample_config(root, &binary),
            &request,
        )
        .expect_err("the cancelled probe stops the command");
        assert!(
            operator.join().expect("operator"),
            "the command never marked its start"
        );

        assert_cancelled_probe(failure);
    }

    #[cfg(unix)]
    fn assert_cancelled_probe(failure: crate::use_cases::result::UseCaseFailure<LoadResult>) {
        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(crate::support::error::CancelledAt::Work)
        );
        let payload = failure.payload.expect("the refusal carries the form");
        assert!(payload.provider_dispatched, "the probe had started");
        assert_eq!(payload.execution.status, ExecutionStatus::Cancelled);
        let [interruption] = payload.execution.interruptions.as_slice() else {
            panic!(
                "one interruption expected: {:?}",
                payload.execution.interruptions
            );
        };
        assert!(!interruption.deferred);
        assert_eq!(
            interruption.phase,
            Some(ExecutionInterruptionPhase::ProviderCommand)
        );
        let [error] = payload.execution.errors.as_slice() else {
            panic!(
                "a cut probe is one cancelled error: {:?}",
                payload.execution.errors
            );
        };
        assert_eq!(error.code, "cancelled");
        assert_eq!(
            interruption.message.as_deref(),
            Some(error.message.as_str())
        );
        assert_eq!(
            load_payload(&payload).compatibility_state,
            CompatibilityState::NotEstablished,
            "the probe was asked and did not answer"
        );
        assert!(!load_payload(&payload).applied);
    }

    /// Отказ до первого процесса работы не дал, даже если проба не шла и прежде признак
    /// ставился заранее (#309): рабочий каталог — файл, и журнал платформы некуда писать.
    #[cfg(unix)]
    #[test]
    fn a_load_refused_before_its_first_process_reports_no_work() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("work"), "not a directory").expect("work is a file");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        write_designer_script(&binary, &calls);
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "main.cf".to_owned(),
            settings_path: None,
            extension: None,
        };

        let failure = execute(
            &ExecutionContext::cli(CommandName::Load),
            &sample_config(root, &binary),
            &request,
        )
        .expect_err("no platform log directory");

        let payload = failure.payload.expect("the refusal carries the form");
        assert!(!payload.provider_dispatched, "no process was started");
        assert!(!calls.exists(), "the platform never ran");
    }

    /// У кластера список расширений перед `upload .cfe` спрашивает агент, а не `ibcmd`
    /// (#431): без платформы для агента — отказ выбора, `ibcmd` не запускается.
    #[cfg(unix)]
    #[test]
    fn an_extension_upload_on_a_cluster_never_runs_ibcmd() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        let ibcmd_calls = root.join("ibcmd.calls.log");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        write_designer_script(&binary, &calls);
        let ibcmd = root.join("ibcmd");
        fs::write(
            &ibcmd,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n",
                ibcmd_calls.display()
            ),
        )
        .expect("ibcmd script");
        std::fs::set_permissions(&ibcmd, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        let mut config = sample_config(root, &binary);
        config.infobase = crate::config::model::InfobaseConfig::server(
            "Srvr=cluster:1541;Ref=demo",
            crate::config::model::InfobaseDbmsConfig::new("PostgreSQL", "localhost", "demo")
                .with_credentials(Some("postgres".to_owned()), Some("pg-secret".to_owned())),
        );
        // Недоступная точка входа прерывает чтение списка расширений до загрузки.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = socket.local_addr().unwrap();
        config.tools.designer_agent.attach = Some(address.to_string());
        config.tools.designer_agent.base_dir = Some(root.to_path_buf());
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: Some("ExistingExt".to_owned()),
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("no agent: the list is not read");

        assert!(
            !ibcmd_calls.exists(),
            "ibcmd must not run against a cluster infobase"
        );
        let calls = fs::read_to_string(&calls).unwrap_or_default();
        assert!(!calls.contains("/LoadCfg"), "nothing is loaded: {calls}");
        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Environment(crate::use_cases::result::EnvironmentReason::Unavailable),
            "{}",
            failure.error
        );
    }

    #[cfg(unix)]
    #[test]
    fn execute_merge_cfe_merges_and_updates_after_the_list() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        fs::write(root.join("merge.xml"), "<settings/>").expect("settings");
        write_designer_script(&binary, &calls);
        write_extension_list_ibcmd(&root.join("ibcmd"), &["ExistingExt"]);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Merge,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: Some("merge.xml".to_owned()),
            extension: Some("ExistingExt".to_owned()),
        };

        let result = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect("merge result");

        assert!(result.execution.is_ok());
        assert_eq!(
            load_payload(&result).compatibility_state,
            CompatibilityState::Supported
        );
        let calls_text = fs::read_to_string(calls).expect("calls");
        assert!(
            !calls_text.contains("/CompareCfg"),
            "an extension is answered by the infobase list, not by a comparison: {calls_text}"
        );
        assert!(calls_text.contains("/MergeCfg"));
        assert!(calls_text.contains("-Settings"));
        assert!(calls_text.contains("-Extension ExistingExt"));
        assert!(calls_text.contains("/UpdateDBCfg -Extension ExistingExt"));
    }

    #[cfg(unix)]
    #[test]
    fn execute_load_cfe_with_unsupported_extension_runs_load_path() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        write_cfe_probe_designer(&binary, &calls, "UnsupportedExt");
        write_extension_list_ibcmd(&root.join("ibcmd"), &["UnsupportedExt"]);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: Some("UnsupportedExt".to_owned()),
        };

        let result = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect("load result");

        assert!(result.execution.is_ok());
        assert_eq!(
            load_payload(&result).compatibility_state,
            CompatibilityState::Supported
        );
        let calls_text = fs::read_to_string(calls).expect("calls");
        assert!(!calls_text.contains("/CompareCfg"), "{calls_text}");
        assert!(calls_text.contains("/LoadCfg"));
        assert!(calls_text.contains("/UpdateDBCfg -Extension UnsupportedExt"));
    }

    #[cfg(unix)]
    #[test]
    fn execute_merge_cf_without_a_vendor_name_is_refused_before_the_platform_starts() {
        // The state that used to stand here — "extension is not supported" — was recognised by
        // a sentence the platform writes in no language, so it never occurred. This is the
        // refusal that does: a configuration merge cannot even be asked about without the
        // vendor configuration's name.
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        fs::write(root.join("merge.xml"), "<settings/>").expect("settings");
        write_designer_script(&binary, &calls);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Merge,
            artifact_path: "main.cf".to_owned(),
            settings_path: Some("merge.xml".to_owned()),
            extension: None,
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("merge without a vendor name must be refused");
        assert_eq!(failure.error.kind(), UseCaseErrorKind::Validation);
        let payload = failure.payload.expect("payload");
        assert_eq!(
            load_payload(&payload).compatibility_state,
            CompatibilityState::NotProbed
        );
        assert!(load_message(&payload).contains("--vendor-name"));
        assert!(
            !fs::read_to_string(&calls)
                .unwrap_or_default()
                .contains("/MergeCfg"),
            "nothing is merged when the question could not be asked"
        );
    }

    #[cfg(unix)]
    #[test]
    fn execute_merge_failure_message_uses_merge_action_name() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        let calls = root.join("calls.log");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        fs::write(root.join("merge.xml"), "<settings/>").expect("settings");
        write_designer_script(&binary, &calls);
        write_extension_list_ibcmd(&root.join("ibcmd"), &["ExistingExt"]);
        fs::write(
            &binary,
            format!(
                "#!/bin/sh\nif printf '%s' \"$*\" | grep -F -q -- '/MergeCfg'; then\n  echo 'merge failed' >&2\n  exit 23\nfi\n{}\n",
                fs::read_to_string(&binary).expect("script")
            ),
        )
        .expect("rewrite script");
        make_executable(&binary);
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Merge,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: Some("merge.xml".to_owned()),
            extension: Some("ExistingExt".to_owned()),
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("merge should fail");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let payload = failure.payload.expect("payload");
        assert!(!payload.execution.is_ok());
        assert_eq!(
            load_payload(&payload).compatibility_state,
            CompatibilityState::Supported
        );
        assert!(load_message(&payload).contains("merge failed for extension"));
    }

    #[cfg(unix)]
    #[test]
    fn execute_rejects_cf_with_extension_payload_keeps_configuration_target_kind() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        let config = sample_config(root, &root.join("1cv8"));

        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "main.cf".to_owned(),
            settings_path: None,
            extension: Some("Ignored".to_owned()),
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("cf with extension should fail");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Validation);
        let payload = failure.payload.expect("payload");
        assert_eq!(
            payload.artifact_type,
            UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf)
        );
        assert_eq!(
            load_payload(&payload).target_kind,
            LoadTargetKind::Configuration
        );
        assert_eq!(payload.extension.as_deref(), Some("Ignored"));
    }

    #[cfg(unix)]
    #[test]
    fn execute_rejects_cfe_without_extension_payload_keeps_extension_target_kind() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        fs::write(root.join("ext.cfe"), "cfe").expect("artifact");
        let config = sample_config(root, &root.join("1cv8"));

        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "ext.cfe".to_owned(),
            settings_path: None,
            extension: None,
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("cfe without extension should fail");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Validation);
        let payload = failure.payload.expect("payload");
        assert_eq!(
            payload.artifact_type,
            UploadArtifactType::Package(ArtifactBuildMode::ExtensionCfe)
        );
        assert_eq!(
            load_payload(&payload).target_kind,
            LoadTargetKind::Extension
        );
        assert_eq!(payload.extension.as_deref(), None);
    }

    #[cfg(unix)]
    #[test]
    fn execute_rejects_unknown_artifact_payload_marks_unknown_metadata() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("release.zip"), "zip").expect("artifact");
        let config = sample_config(root, &root.join("1cv8"));

        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "release.zip".to_owned(),
            settings_path: None,
            extension: None,
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("zip should fail");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Validation);
        let payload = failure.payload.expect("payload");
        assert_eq!(
            payload.artifact_type,
            UploadArtifactType::Package(ArtifactBuildMode::Unknown)
        );
        assert_eq!(load_payload(&payload).target_kind, LoadTargetKind::Unknown);
        assert_eq!(payload.extension.as_deref(), None);
        assert!(load_message(&payload).contains("only .cf and .cfe"));
    }

    #[cfg(unix)]
    #[test]
    fn execute_rejects_external_artifact_payload_marks_unknown_target_kind() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("tool.epf"), "epf").expect("artifact");
        let config = sample_config(root, &root.join("1cv8"));

        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "tool.epf".to_owned(),
            settings_path: None,
            extension: None,
        };

        let failure = execute(&ExecutionContext::cli(CommandName::Load), &config, &request)
            .expect_err("epf should fail");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Validation);
        let payload = failure.payload.expect("payload");
        assert_eq!(
            payload.artifact_type,
            UploadArtifactType::Package(ArtifactBuildMode::ExternalDataProcessorEpf)
        );
        assert_eq!(load_payload(&payload).target_kind, LoadTargetKind::Unknown);
        assert_eq!(payload.extension.as_deref(), None);
        assert!(load_message(&payload).contains("only .cf and .cfe"));
    }

    #[test]
    fn upload_stops_at_provider_selection() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("work")).expect("work");
        let binary = root.join("1cv8");
        fs::write(root.join("main.cf"), "cf").expect("artifact");
        let config = sample_config(root, &binary);
        let request = LoadRequest {
            apply: ApplyPolicy::Apply,
            vendor_name: None,
            dry_run: false,
            mode: LoadMode::Load,
            artifact_path: "main.cf".to_owned(),
            settings_path: None,
            extension: None,
        };
        let mut context = ExecutionContext::cli(CommandName::Load);
        context.cancel_at_selection = true;

        let failure = execute(&context, &config, &request).expect_err("cancelled");
        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(crate::support::error::CancelledAt::Boundary)
        );
        let payload = failure.payload.expect("payload");
        crate::use_cases::interruption::assert_stopped_at_a_safe_point(&payload.execution);
        assert!(payload.execution.errors[0]
            .message
            .contains("during provider selection"));
        assert!(!payload.provider_dispatched);
        assert!(payload.provider.expect("receipt").selected.is_none());
    }
}
