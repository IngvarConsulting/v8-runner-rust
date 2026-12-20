use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;

use crate::config::model::{AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose};
use crate::domain::convert::{
    ConvertDirection, ConvertOutput, ConvertResult, ConvertScope, ExternalArtifactKind,
};
use crate::domain::progress::ProgressPhase;
use crate::platform::edt::EdtDsl;
use crate::platform::edt_session::{EdtSessionHostOptions, EdtSessionManager};
use crate::platform::locator::UtilityType;
use crate::platform::result::PlatformCommandResult;
use crate::platform::utilities::PlatformUtilities;
use crate::support::edt_project::{self, EdtProjectKind};
use crate::support::error::AppError;
use crate::support::fs::{
    ensure_dir, metadata_sidecar_path, remove_path_if_exists, replace_dir_atomically,
    write_temp_dir_metadata, TempDirKind,
};
use crate::support::path::{
    is_filesystem_root, nearest_existing_canonical_path, stable_path_identity,
};
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::destruction_guard::{
    discard_note, guard_replacement, losses_in, preview_note, Destruction, DestructionConsent,
    GuardStop, WaysOut,
};
use crate::use_cases::external_artifacts::{
    discover_designer_external_artifacts, parse_external_descriptor,
};
use crate::use_cases::interruption;
use crate::use_cases::progress::log_live_stage;
use crate::use_cases::request::{ConvertRequest, ConvertScopeRequest, ConvertTo};
use crate::use_cases::result::{stamp_dispatch, UseCaseFailure, UseCaseResult};
use crate::use_cases::source_inventory::SourceSetInventory;

mod external;
mod external_dump;
mod package;
mod workspace;

const CONVERT_BACKUP_PREFIX: &str = ".convert-backup";

type ConvertExecutionFailure = UseCaseFailure<ConvertResult>;

#[derive(Debug, Clone, Default)]
struct ConvertImportOptions {
    version: Option<String>,
    base_project_name: Option<String>,
    base_project_source: Option<ConvertBaseProjectSource>,
    build: bool,
}

#[derive(Debug, Clone)]
struct ConvertBaseProjectSource {
    source_set_name: String,
    source_path: PathBuf,
    target_path: PathBuf,
    stable_project_dir_name: String,
}

#[derive(Debug, Clone)]
struct ResolvedConvertItem {
    source_set_name: String,
    purpose: SourceSetPurpose,
    source_path: PathBuf,
    target_path: PathBuf,
    canonical_target_path: PathBuf,
    target_identity: String,
    stable_project_dir_name: String,
    import_options: ConvertImportOptions,
}

#[derive(Debug, Clone)]
struct ResolvedConvertRequest {
    direction: ConvertDirection,
    scope: ConvertScope,
    source_set: Option<String>,
    workspace_path: PathBuf,
    items: Vec<ResolvedConvertItem>,
    /// Разрешено ли уничтожить незафиксированную работу в каталоге цели.
    consent: DestructionConsent,
}

pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ConvertRequest,
) -> UseCaseResult<ConvertResult> {
    stamp_dispatch(
        run_convert_with_context(context, config, request),
        context.work(),
    )
}

pub fn preflight_validate(config: &AppConfig, request: &ConvertRequest) -> Result<(), AppError> {
    let direction = resolve_direction(config, request)?;
    if let ConvertScopeRequest::External { path } = &request.scope {
        return external::resolve(config, request, path).map(|_| ());
    }
    if direction.involves_a_package() {
        package::resolve(config, request, direction).map(|_| ())
    } else {
        resolve_request(config, request, direction).map(|_| ())
    }
}

/// Направление из `--to`, формата проекта и вида входа. У набора без `--to` — тот формат,
/// в котором проекта нет; у файла пакета — XML. Направление в тот же формат и из пакета в
/// EDT — отказ до замка, с выходом в тексте.
fn resolve_direction(
    config: &AppConfig,
    request: &ConvertRequest,
) -> Result<ConvertDirection, AppError> {
    if matches!(request.scope, ConvertScopeRequest::External { .. }) {
        return match request.to {
            None | Some(ConvertTo::Xml) => Ok(ConvertDirection::ExternalToDesigner),
            Some(ConvertTo::Package | ConvertTo::Edt) => Err(AppError::Validation(
                "convert <FILE.epf|FILE.erf> exports XML: use --to xml".to_owned(),
            )),
        };
    }
    let package_file = matches!(request.scope, ConvertScopeRequest::Package { .. });
    match (package_file, config.format, request.to) {
        (true, _, None | Some(ConvertTo::Xml)) => Ok(ConvertDirection::PackageToDesigner),
        (true, _, Some(ConvertTo::Package)) => Err(AppError::Validation(
            "convert <FILE> takes a package file, and --to package names a package again: use --to xml to get its Designer files".to_owned(),
        )),
        (true, _, Some(ConvertTo::Edt)) => Err(AppError::Validation(
            "convert <FILE> converts a package file to Designer files only: use --to xml".to_owned(),
        )),
        (false, SourceFormat::Designer, None | Some(ConvertTo::Edt)) => {
            Ok(ConvertDirection::DesignerToEdt)
        }
        (false, SourceFormat::Edt, None | Some(ConvertTo::Xml)) => {
            Ok(ConvertDirection::EdtToDesigner)
        }
        (false, SourceFormat::Designer, Some(ConvertTo::Package)) => {
            Ok(ConvertDirection::DesignerToPackage)
        }
        (false, SourceFormat::Edt, Some(ConvertTo::Package)) => Ok(ConvertDirection::EdtToPackage),
        (false, SourceFormat::Designer, Some(ConvertTo::Xml)) => Err(AppError::Validation(
            "the project sources are in Designer format already: use --to edt or --to package"
                .to_owned(),
        )),
        (false, SourceFormat::Edt, Some(ConvertTo::Edt)) => Err(AppError::Validation(
            "the project sources are in EDT format already: use --to xml or --to package"
                .to_owned(),
        )),
    }
}

fn run_convert_with_context(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ConvertRequest,
) -> UseCaseResult<ConvertResult> {
    let started = Instant::now();
    let scope = scope_from_request(request);
    let workspace_path = convert_workspace_path(config);
    // Отказ направления отвечает формой с направлением по умолчанию: другого у него нет.
    let resolved_direction = resolve_direction(config, request);
    let direction = match &resolved_direction {
        Ok(direction) => *direction,
        Err(_) if matches!(request.scope, ConvertScopeRequest::Package { .. }) => {
            ConvertDirection::PackageToDesigner
        }
        Err(_) if matches!(request.scope, ConvertScopeRequest::External { .. }) => {
            ConvertDirection::ExternalToDesigner
        }
        Err(_) => direction_from_format(config.format),
    };

    if let Some(cancel) =
        interruption::SafePointCancel::noticed(context, interruption::SafePoint::Command)
    {
        let error = cancel.into_error();
        let message = error.to_string();
        return Err(ConvertExecutionFailure::with_payload(
            error,
            result_snapshot(
                false,
                direction,
                scope,
                source_set_from_request(request),
                (direction != ConvertDirection::ExternalToDesigner).then_some(workspace_path),
                Vec::new(),
                started,
                Some(message),
            ),
        ));
    }

    if let Err(error) = resolved_direction {
        let message = error.to_string();
        return Err(ConvertExecutionFailure::with_payload(
            error,
            result_snapshot(
                false,
                direction,
                scope,
                source_set_from_request(request),
                None,
                Vec::new(),
                started,
                Some(message),
            ),
        ));
    }
    if let ConvertScopeRequest::External { path } = &request.scope {
        return external::run(context, config, request, path, started);
    }
    if direction.involves_a_package() {
        return package::run(context, config, request, direction, started);
    }

    let resolved = match resolve_request(config, request, direction) {
        Ok(resolved) => resolved,
        Err(error) => {
            let message = error.to_string();
            return Err(ConvertExecutionFailure::with_payload(
                error,
                result_snapshot(
                    false,
                    direction,
                    scope,
                    source_set_from_request(request),
                    Some(workspace_path),
                    Vec::new(),
                    started,
                    Some(message),
                ),
            ));
        }
    };

    let mut utilities = PlatformUtilities::from_config(config);
    let location = match utilities.locate(UtilityType::EdtCli) {
        Ok(location) => location,
        Err(error) => {
            let app_error = AppError::from(error);
            let message = app_error.to_string();
            return Err(ConvertExecutionFailure::with_payload(
                app_error,
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(resolved.workspace_path.clone()),
                    Vec::new(),
                    started,
                    Some(message),
                ),
            ));
        }
    };

    if request.dry_run {
        // The EDT CLI is already located above, so an absent platform refuses here rather
        // than after the caller approved the plan. Nothing has touched the filesystem yet:
        // resolution reads the config and the declared trees, and the EDT workspace is
        // created by the session below.
        let outputs = resolved
            .items
            .iter()
            .map(|item| ConvertOutput {
                source_set: Some(item.source_set_name.clone()),
                source_path: item.source_path.clone(),
                target_path: item.target_path.clone(),
                input_sha256: None,
                dump: None,
            })
            .collect();
        // Сторож спрашивается о каждом каталоге вывода так же, как перед заменой, но
        // ничего не трогает: превью называет потери поимённо.
        let mut message = format!(
            "previewed conversion via {}; EDT CLI not dispatched",
            location.path.display()
        );
        // Каталог раннера спрашивать не о чем — и превью гита не зовёт.
        if !matches!(resolved.consent, DestructionConsent::RunnerOwned) {
            for item in &resolved.items {
                let losses = losses_in(&item.target_path, &[]);
                if let Some(note) = preview_note(
                    context,
                    &item.target_path,
                    &resolved.consent,
                    &losses,
                    Destruction::Replace,
                    GuardStop::BeforeThePlatform,
                ) {
                    message.push_str("; ");
                    message.push_str(&note);
                }
            }
        }
        let preview = result_snapshot(
            true,
            resolved.direction,
            resolved.scope,
            resolved.source_set.clone(),
            Some(resolved.workspace_path.clone()),
            outputs,
            started,
            Some(message),
        );
        return Ok(preview);
    }

    let edt_started = Instant::now();
    let open = |workspace_path: PathBuf| -> Result<EdtDsl<'_>, AppError> {
        let remaining = context
            .edt_timeout()
            .map(|timeout| timeout.saturating_sub(edt_started.elapsed()));
        if remaining == Some(Duration::ZERO) {
            return Err(AppError::TimedOut(
                "convert EDT budget exhausted".to_owned(),
            ));
        }
        let policy = context.process_policy(InterruptionSafetyClass::GracefulThenKill, None);
        let dsl = if config.tools.edt_cli.interactive_mode {
            let manager = EdtSessionManager::for_config(
                config,
                convert_session_host_options(config, &workspace_path),
            )?;
            EdtDsl::new_shared_session(
                location.path.clone(),
                workspace_path,
                Arc::new(manager),
                Duration::from_millis(config.tools.edt_cli.startup_timeout_ms),
                Duration::from_millis(config.tools.edt_cli.command_timeout_ms),
                policy,
            )?
        } else {
            EdtDsl::new(
                location.path.clone(),
                workspace_path,
                utilities.runner_for(UtilityType::EdtCli),
                policy,
            )
        };
        let remaining = context
            .edt_timeout()
            .map(|timeout| timeout.saturating_sub(edt_started.elapsed()));
        Ok(dsl.with_timeout(remaining))
    };
    let primary = open(resolved.workspace_path.clone()).map_err(|error| {
        let message = error.to_string();
        ConvertExecutionFailure::with_payload(
            error,
            result_snapshot(
                false,
                resolved.direction,
                resolved.scope,
                resolved.source_set.clone(),
                Some(resolved.workspace_path.clone()),
                Vec::new(),
                started,
                Some(message),
            ),
        )
    })?;
    let mut workspace = workspace::ConvertWorkspace::new(primary, &open);
    execute_with_dsl(context, &mut workspace, &resolved, started)
}

fn execute_with_dsl(
    context: &ExecutionContext,
    workspace: &mut workspace::ConvertWorkspace<'_>,
    resolved: &ResolvedConvertRequest,
    started: Instant,
) -> UseCaseResult<ConvertResult> {
    let mut outputs = Vec::new();
    let mut messages = Vec::new();
    let mut processed_source_sets = HashSet::new();
    let mut base_project_names = HashMap::new();

    for item in &resolved.items {
        let import_options = resolve_runtime_import_options(
            workspace.primary(),
            item,
            &processed_source_sets,
            &mut base_project_names,
        )
        .map_err(|error| {
            let message = error.to_string();
            ConvertExecutionFailure::with_payload(
                error,
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(message),
                ),
            )
        })?;
        let target_parent = item.target_path.parent().ok_or_else(|| {
            ConvertExecutionFailure::with_payload(
                AppError::Validation(format!(
                    "convert output path has no parent: {}",
                    item.target_path.display()
                )),
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(format!(
                        "convert output path has no parent: {}",
                        item.target_path.display()
                    )),
                ),
            )
        })?;
        let stage_parent = ensure_dir(target_parent)
            .and_then(|()| std::fs::canonicalize(target_parent))
            .map_err(|error| {
                ConvertExecutionFailure::with_payload(
                    AppError::Runtime(format!(
                        "failed to prepare convert output parent '{}': {error}",
                        target_parent.display()
                    )),
                    result_snapshot(
                        false,
                        resolved.direction,
                        resolved.scope,
                        resolved.source_set.clone(),
                        Some(workspace.last_path().to_path_buf()),
                        outputs.clone(),
                        started,
                        Some(format!(
                            "failed to prepare convert output parent '{}': {error}",
                            target_parent.display()
                        )),
                    ),
                )
            })?;

        let run_id = make_run_id();
        let staging_root = stage_parent.join(format!(".convert-stage-{run_id}"));
        let staging_publish_dir = staging_publication_dir(resolved.direction, item, &staging_root);
        // После перенаправления родителя одноимённый каталог может оказаться чужим.
        let discard_stage = || {
            if !std::fs::canonicalize(&staging_root).is_ok_and(|path| path == staging_root) {
                return;
            }
            if remove_path_if_exists(&staging_root).is_ok() && staging_publish_dir == staging_root {
                let _ = std::fs::remove_file(metadata_sidecar_path(&staging_root));
            }
        };
        ensure_dir(&staging_root).map_err(|error| {
            ConvertExecutionFailure::with_payload(
                AppError::Runtime(format!(
                    "failed to create convert staging directory '{}': {error}",
                    staging_root.display()
                )),
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(format!(
                        "failed to create convert staging directory '{}': {error}",
                        staging_root.display()
                    )),
                ),
            )
        })?;
        ensure_dir(&staging_publish_dir).map_err(|error| {
            discard_stage();
            ConvertExecutionFailure::with_payload(
                AppError::Runtime(format!(
                    "failed to create convert staging directory '{}': {error}",
                    staging_publish_dir.display()
                )),
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(format!(
                        "failed to create convert staging directory '{}': {error}",
                        staging_publish_dir.display()
                    )),
                ),
            )
        })?;
        write_temp_dir_metadata(
            &staging_publish_dir,
            TempDirKind::Stage,
            &run_id,
            &item.target_path,
            &item.target_identity,
        )
        .map_err(|error| {
            discard_stage();
            ConvertExecutionFailure::with_payload(
                AppError::Runtime(format!(
                    "failed to write convert staging metadata '{}': {error}",
                    staging_publish_dir.display()
                )),
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(format!(
                        "failed to write convert staging metadata '{}': {error}",
                        staging_publish_dir.display()
                    )),
                ),
            )
        })?;

        run_platform_conversion(
            workspace,
            resolved.direction,
            item,
            &import_options,
            &staging_publish_dir,
        )
        .and_then(|()| validate_publish_target(&item.target_path, &item.canonical_target_path))
        .map_err(|error| {
            discard_stage();
            let message = error.to_string();
            ConvertExecutionFailure::with_payload(
                error,
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(message),
                ),
            )
        })?;

        validate_staging_output(
            resolved.direction,
            item,
            &import_options,
            &staging_publish_dir,
        )
        .map_err(|error| {
            discard_stage();
            let message = error.to_string();
            ConvertExecutionFailure::with_payload(
                error,
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(message),
                ),
            )
        })?;

        if let Some(error) =
            interruption::interruption_before_safe_point(context, "convert publication")
        {
            discard_stage();
            let message = error.to_string();
            return Err(ConvertExecutionFailure::with_payload(
                error,
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs,
                    started,
                    Some(message),
                ),
            ));
        }

        // Преобразование заменяет каталог исходников так же, как выгрузка.
        let discarded = guard_replacement(
            context,
            &item.target_path,
            &resolved.consent,
            &[],
            Destruction::Replace,
        )
        .map_err(|error| {
            let message = error.to_string();
            ConvertExecutionFailure::with_payload(
                error,
                result_snapshot(
                    false,
                    resolved.direction,
                    resolved.scope,
                    resolved.source_set.clone(),
                    Some(workspace.last_path().to_path_buf()),
                    outputs.clone(),
                    started,
                    Some(message),
                ),
            )
        })?;
        let publish_phase = context
            .run_no_process_critical_phase(|| {
                validate_publish_target(&item.target_path, &item.canonical_target_path)?;
                replace_dir_atomically(
                    &staging_publish_dir,
                    &item.target_path,
                    &run_id,
                    &item.target_identity,
                    CONVERT_BACKUP_PREFIX,
                )
                .map_err(|error| {
                    AppError::Runtime(format!("failed to publish convert output: {error}"))
                })
            })
            .map_err(|error| {
                let message = error.to_string();
                ConvertExecutionFailure::with_payload(
                    error,
                    result_snapshot(
                        false,
                        resolved.direction,
                        resolved.scope,
                        resolved.source_set.clone(),
                        Some(workspace.last_path().to_path_buf()),
                        outputs.clone(),
                        started,
                        Some(message),
                    ),
                )
            })?;
        if staging_root.exists() {
            if let Err(error) = remove_path_if_exists(&staging_root) {
                messages.push(format!(
                    "failed to remove convert staging wrapper '{}': {error}",
                    staging_root.display()
                ));
            }
        }

        if let Some(message) = discard_note(&item.target_path, &discarded) {
            messages.push(message);
        }
        if let Some(message) = publish_phase.value.cleanup_warning {
            messages.push(message);
        }
        if let Some(message) = deferred_interruption_warning(publish_phase.deferred_interruption) {
            messages.push(message);
        }
        outputs.push(ConvertOutput {
            source_set: Some(item.source_set_name.clone()),
            source_path: item.source_path.clone(),
            target_path: item.target_path.clone(),
            input_sha256: None,
            dump: None,
        });
        processed_source_sets.insert(item.source_set_name.clone());
    }

    Ok(result_snapshot(
        true,
        resolved.direction,
        resolved.scope,
        resolved.source_set.clone(),
        Some(workspace.last_path().to_path_buf()),
        outputs,
        started,
        merge_messages(messages),
    ))
}

fn resolve_request(
    config: &AppConfig,
    request: &ConvertRequest,
    direction: ConvertDirection,
) -> Result<ResolvedConvertRequest, AppError> {
    require_source_sets(config)?;

    let scope = scope_from_request(request);
    let source_set = source_set_from_request(request);
    let explicit_output_root = explicit_output_root(request)?;
    let selected = select_source_sets(config, request)?;
    let base_project_source = resolve_base_project_source(
        config,
        direction,
        &selected,
        source_set.as_deref(),
        explicit_output_root.as_deref(),
    )?;

    let mut items = Vec::new();
    for selected_source_set in selected {
        let source_path = selected_source_set.root_in(&config.base_path);
        validate_selected_source(selected_source_set, direction, &source_path)?;

        let target_path = convert_output_path(
            config,
            selected_source_set,
            direction,
            explicit_output_root.as_deref(),
        )?;
        let canonical_target_path = validate_convert_target(
            config,
            &target_path,
            &format!("source-set '{}'", selected_source_set.name),
            explicit_output_root.is_some(),
        )?;
        if is_filesystem_root(&canonical_target_path) {
            return Err(AppError::Validation(
                "convert output target must not equal filesystem root".to_owned(),
            ));
        }
        let target_identity = stable_path_identity(&canonical_target_path);

        items.push(ResolvedConvertItem {
            source_set_name: selected_source_set.name.clone(),
            purpose: selected_source_set.purpose,
            source_path,
            target_path,
            canonical_target_path,
            target_identity,
            stable_project_dir_name: stable_project_dir_name(config, selected_source_set),
            import_options: infer_import_options(
                config,
                selected_source_set,
                direction,
                base_project_source.as_ref(),
            )?,
        });
    }
    validate_convert_targets_do_not_overlap(&items)?;

    Ok(ResolvedConvertRequest {
        direction,
        scope,
        source_set,
        workspace_path: convert_workspace_path(config),
        items,
        // Вывод по умолчанию лежит под `workPath` — это место раннера для порождённого, и
        // спрашивать о нём систему контроля версий не о чем. Каталог, названный `--output`,
        // принадлежит человеку. Преобразование есть только в командной строке, а `--force`
        // у него ни с чем не спорит: совет — тот же вызов с ключом, со всеми его аргументами.
        consent: if explicit_output_root.is_none() {
            DestructionConsent::RunnerOwned
        } else if request.discard_uncommitted {
            DestructionConsent::Granted
        } else {
            DestructionConsent::AskFirst(WaysOut::SameCallWithForce)
        },
    })
}

fn require_source_sets(config: &AppConfig) -> Result<(), AppError> {
    if config.source_sets.is_empty() {
        return Err(AppError::Validation(
            "convert requires at least one source-set in v8project.yaml".to_owned(),
        ));
    }
    Ok(())
}

fn select_source_sets<'a>(
    config: &'a AppConfig,
    request: &ConvertRequest,
) -> Result<Vec<&'a SourceSetConfig>, AppError> {
    match &request.scope {
        ConvertScopeRequest::All => Ok(config.source_sets.iter().collect()),
        ConvertScopeRequest::SourceSet { name } => SourceSetInventory::new(config)
            .named(name)
            .map(|source_set| vec![source_set]),
        ConvertScopeRequest::External { path } | ConvertScopeRequest::Package { path } => Err(AppError::Validation(format!(
            "convert between EDT and Designer files takes source-sets, not the package file '{path}'"
        ))),
    }
}

fn resolve_base_project_source(
    config: &AppConfig,
    direction: ConvertDirection,
    selected: &[&SourceSetConfig],
    requested_source_set: Option<&str>,
    explicit_output_root: Option<&Path>,
) -> Result<Option<ConvertBaseProjectSource>, AppError> {
    if direction != ConvertDirection::DesignerToEdt
        || !selected
            .iter()
            .any(|source_set| source_set.purpose == SourceSetPurpose::Extension)
    {
        return Ok(None);
    }

    let configuration_source_sets = config
        .source_sets
        .iter()
        .filter(|source_set| source_set.purpose == SourceSetPurpose::Configuration)
        .collect::<Vec<_>>();
    if configuration_source_sets.len() != 1 {
        let candidates = configuration_source_sets
            .iter()
            .map(|source_set| source_set.name.as_str())
            .collect::<Vec<_>>();
        let selector = requested_source_set.unwrap_or("<all>");
        return Err(AppError::Validation(format!(
            "convert source-set '{selector}' requires exactly one configuration source-set to infer EDT base project name; found [{}]",
            candidates.join(", ")
        )));
    }

    let configuration_source_set = configuration_source_sets[0];
    let source_path = configuration_source_set.root_in(&config.base_path);
    validate_selected_source(configuration_source_set, direction, &source_path)?;

    Ok(Some(ConvertBaseProjectSource {
        source_set_name: configuration_source_set.name.clone(),
        source_path,
        target_path: convert_output_path(
            config,
            configuration_source_set,
            direction,
            explicit_output_root,
        )?,
        stable_project_dir_name: stable_project_dir_name(config, configuration_source_set),
    }))
}

fn infer_import_options(
    config: &AppConfig,
    source_set: &SourceSetConfig,
    direction: ConvertDirection,
    base_project_source: Option<&ConvertBaseProjectSource>,
) -> Result<ConvertImportOptions, AppError> {
    if direction != ConvertDirection::DesignerToEdt {
        return Ok(ConvertImportOptions::default());
    }

    Ok(ConvertImportOptions {
        version: crate::platform::utilities::edt_import_version(config),
        base_project_name: match source_set.purpose {
            SourceSetPurpose::Configuration => None,
            SourceSetPurpose::Extension => None,
            _ => None,
        },
        base_project_source: match source_set.purpose {
            SourceSetPurpose::Extension => Some(
                base_project_source
                    .ok_or_else(|| {
                        AppError::Validation(format!(
                            "source-set '{}' requires inferred EDT base project name",
                            source_set.name
                        ))
                    })?
                    .clone(),
            ),
            _ => None,
        },
        build: false,
    })
}

fn validate_selected_source(
    source_set: &SourceSetConfig,
    direction: ConvertDirection,
    path: &Path,
) -> Result<(), AppError> {
    validate_directory_path(path, "source-set path")?;

    match direction {
        ConvertDirection::EdtToDesigner | ConvertDirection::EdtToPackage => {
            if source_set.purpose.is_external() {
                discover_edt_external_projects(&source_set.name, source_set.purpose, path)
                    .map(|_| ())
            } else {
                validate_native_ordinary_edt_project(
                    &source_set.name,
                    source_set.purpose,
                    path,
                    "EDT source-set path",
                    None,
                )
            }
        }
        ConvertDirection::DesignerToEdt | ConvertDirection::DesignerToPackage => {
            if source_set.purpose.is_external() {
                validate_designer_external_source(&source_set.name, source_set.purpose, path)
            } else {
                validate_designer_layout(path, "Designer source-set path")
            }
        }
        ConvertDirection::ExternalToDesigner | ConvertDirection::PackageToDesigner => {
            Err(AppError::Validation(format!(
                "source-set '{}' is not the input of a package export",
                source_set.name
            )))
        }
    }
}

fn validate_publish_target(target: &Path, expected: &Path) -> Result<(), AppError> {
    let current = nearest_existing_canonical_path(target).map_err(|error| {
        AppError::Runtime(format!(
            "failed to re-canonicalize convert output '{}': {error}",
            target.display()
        ))
    })?;
    if current != expected {
        return Err(AppError::Validation(format!(
            "convert output path changed since the target was resolved: {}",
            target.display()
        )));
    }
    Ok(())
}

/// `subject` называет, чей это вывод: `source-set 'main'` или `package 'main.cf'`.
fn validate_convert_target(
    config: &AppConfig,
    target_path: &Path,
    subject: &str,
    is_explicit_output: bool,
) -> Result<PathBuf, AppError> {
    let target = nearest_existing_canonical_path(target_path).map_err(|error| {
        AppError::Runtime(format!(
            "failed to canonicalize convert output '{}': {error}",
            target_path.display()
        ))
    })?;

    for source_set in &config.source_sets {
        let source_path = source_set.root_in(&config.base_path);
        let source = nearest_existing_canonical_path(&source_path).map_err(|error| {
            AppError::Runtime(format!(
                "failed to canonicalize convert source-set '{}' path '{}': {error}",
                source_set.name,
                source_path.display()
            ))
        })?;
        if paths_overlap(&source, &target) {
            return Err(AppError::Validation(format!(
                "convert output for {subject} overlaps source-set '{}' path: source={}, target={}",
                source_set.name,
                source_path.display(),
                target_path.display()
            )));
        }
    }

    if is_explicit_output {
        validate_explicit_convert_target_roots(config, target_path, &target)?;
    }

    Ok(target)
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

fn validate_explicit_convert_target_roots(
    config: &AppConfig,
    target_path: &Path,
    canonical_target_path: &Path,
) -> Result<(), AppError> {
    let canonical_base_path =
        nearest_existing_canonical_path(&config.base_path).map_err(|error| {
            AppError::Runtime(format!("failed to canonicalize project base path: {error}"))
        })?;
    if canonical_target_path == canonical_base_path
        || canonical_target_path.starts_with(&canonical_base_path)
    {
        return Err(AppError::Validation(format!(
            "convert --output target must not be inside project base path: project_base_path={}, target={}",
            config.base_path.display(),
            target_path.display()
        )));
    }

    // Выход не пересекается с каталогами раннера ни в какую сторону: внутри них он лёг бы в
    // состояние раннера, а над ними — заменил бы его (`INV.CHANGE-DETECTION.RUNNER-DIRECTORIES-ARE-NOT-SOURCES`).
    if crate::change_detection::runner_dirs::overlaps_a_runner_dir(
        canonical_target_path,
        crate::change_detection::runner_dirs::RunnerDirs::of(config),
    ) {
        return Err(AppError::Validation(format!(
            "convert --output target must not overlap workPath or localPath: workPath={}, localPath={}, target={}",
            config.work_path.display(),
            config.local_path.display(),
            target_path.display()
        )));
    }

    Ok(())
}

fn validate_directory_path(path: &Path, label: &str) -> Result<(), AppError> {
    if !path.exists() {
        return Err(AppError::Validation(format!(
            "convert {label} does not exist: {}",
            path.display()
        )));
    }
    if !path.is_dir() {
        return Err(AppError::Validation(format!(
            "convert {label} is not a directory: {}",
            path.display()
        )));
    }
    Ok(())
}

fn validate_native_ordinary_edt_project(
    source_set_name: &str,
    purpose: SourceSetPurpose,
    path: &Path,
    label: &str,
    expected_base_project: Option<&str>,
) -> Result<(), AppError> {
    let expected_kind = match purpose {
        SourceSetPurpose::Configuration => EdtProjectKind::Configuration,
        SourceSetPurpose::Extension => EdtProjectKind::Extension,
        _ => {
            return Err(AppError::Validation(format!(
                "{label} for source-set '{source_set_name}' must resolve to an ordinary EDT project: {}",
                path.display()
            )));
        }
    };
    edt_project::validate_native_ordinary_project(path, expected_kind, expected_base_project)
        .map(|_| ())
        .map_err(|error| {
            AppError::Validation(format!(
                "{label} for source-set '{source_set_name}' is not a valid native EDT project: {error}"
            ))
        })
}

fn validate_designer_layout(path: &Path, label: &str) -> Result<(), AppError> {
    if path.join("Configuration.xml").exists() {
        return Ok(());
    }

    let has_top_level_xml = std::fs::read_dir(path)
        .map_err(|error| {
            AppError::Runtime(format!(
                "failed to inspect Designer files '{}': {error}",
                path.display()
            ))
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .any(|entry_path| {
            entry_path.is_file()
                && entry_path
                    .extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| value.eq_ignore_ascii_case("xml"))
        });

    if has_top_level_xml {
        Ok(())
    } else {
        Err(AppError::Validation(format!(
            "{label} must contain 'Configuration.xml' or a top-level XML descriptor: {}",
            path.display()
        )))
    }
}

fn validate_designer_external_source(
    source_set_name: &str,
    purpose: SourceSetPurpose,
    path: &Path,
) -> Result<(), AppError> {
    discover_designer_external_artifacts(
        source_set_name,
        path,
        external_artifact_kind(purpose).ok_or_else(|| {
            AppError::Validation(format!("source-set '{source_set_name}' is not external"))
        })?,
    )
    .map(|_| ())
}

fn discover_edt_external_projects(
    source_set_name: &str,
    purpose: SourceSetPurpose,
    path: &Path,
) -> Result<Vec<PathBuf>, AppError> {
    let expected_kind = external_artifact_kind(purpose).ok_or_else(|| {
        AppError::Validation(format!("source-set '{source_set_name}' is not external"))
    })?;
    let mut projects = Vec::new();
    for entry in std::fs::read_dir(path).map_err(|error| {
        AppError::Runtime(format!(
            "failed to read EDT external source-set '{source_set_name}': {error}"
        ))
    })? {
        let entry = entry.map_err(|error| {
            AppError::Runtime(format!(
                "failed to read EDT external source-set entry for '{source_set_name}': {error}"
            ))
        })?;
        let file_type = entry.file_type().map_err(|error| {
            AppError::Runtime(format!(
                "failed to inspect EDT external source-set entry for '{source_set_name}': {error}"
            ))
        })?;
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }
        let child = entry.path();
        if !edt_project::project_descriptor_path(&child).is_file() {
            continue;
        }
        edt_project::validate_native_external_project(&child).map_err(|error| {
            AppError::Validation(format!(
                "external EDT child project '{}' in source-set '{}' is invalid: {error}",
                child.display(),
                source_set_name
            ))
        })?;
        let descriptor =
            parse_external_descriptor(&edt_project::external_root_descriptor_path(&child))
                .map_err(|error| match error {
                    AppError::Validation(message) => AppError::Validation(format!(
                        "external EDT child project '{}' in source-set '{}' is invalid: {message}",
                        child.display(),
                        source_set_name
                    )),
                    other => other,
                })?;
        if descriptor.artifact_type != expected_kind {
            return Err(AppError::Validation(format!(
                "external EDT child project '{}' in source-set '{}' resolves to {}, expected {}",
                child.display(),
                source_set_name,
                descriptor.artifact_type.root_tag(),
                expected_kind.root_tag()
            )));
        }
        projects.push(child);
    }

    if projects.is_empty() {
        return Err(AppError::Validation(format!(
            "external EDT source-set '{source_set_name}' must contain at least one valid native EDT child project"
        )));
    }

    Ok(projects)
}

fn merge_directory_contents(source: &Path, target: &Path) -> Result<(), AppError> {
    for entry in std::fs::read_dir(source).map_err(|error| {
        AppError::Runtime(format!(
            "failed to read convert export directory '{}': {error}",
            source.display()
        ))
    })? {
        let entry = entry.map_err(|error| {
            AppError::Runtime(format!(
                "failed to read convert export entry in '{}': {error}",
                source.display()
            ))
        })?;
        let source_path = entry.path();
        let target_path = target.join(entry.file_name());
        if target_path.exists() {
            return Err(AppError::Validation(format!(
                "convert external export produced duplicate path '{}'",
                target_path.display()
            )));
        }
        if source_path.is_dir() {
            copy_directory_recursively(&source_path, &target_path)?;
        } else {
            std::fs::copy(&source_path, &target_path).map_err(|error| {
                AppError::Runtime(format!(
                    "failed to copy convert external export '{}' to '{}': {error}",
                    source_path.display(),
                    target_path.display()
                ))
            })?;
        }
    }

    Ok(())
}

fn copy_directory_recursively(source: &Path, target: &Path) -> Result<(), AppError> {
    ensure_dir(target).map_err(|error| {
        AppError::Runtime(format!(
            "failed to create convert external target directory '{}': {error}",
            target.display()
        ))
    })?;
    for entry in std::fs::read_dir(source).map_err(|error| {
        AppError::Runtime(format!(
            "failed to read convert external source directory '{}': {error}",
            source.display()
        ))
    })? {
        let entry = entry.map_err(|error| {
            AppError::Runtime(format!(
                "failed to read convert external source entry in '{}': {error}",
                source.display()
            ))
        })?;
        let source_path = entry.path();
        let target_path = target.join(entry.file_name());
        if source_path.is_dir() {
            copy_directory_recursively(&source_path, &target_path)?;
        } else {
            std::fs::copy(&source_path, &target_path).map_err(|error| {
                AppError::Runtime(format!(
                    "failed to copy convert external file '{}' to '{}': {error}",
                    source_path.display(),
                    target_path.display()
                ))
            })?;
        }
    }

    Ok(())
}

fn resolve_runtime_import_options(
    dsl: &EdtDsl<'_>,
    item: &ResolvedConvertItem,
    processed_source_sets: &HashSet<String>,
    base_project_names: &mut HashMap<String, String>,
) -> Result<ConvertImportOptions, AppError> {
    let mut options = item.import_options.clone();
    let Some(base_project_source) = options.base_project_source.clone() else {
        return Ok(options);
    };

    if let Some(name) = base_project_names.get(&base_project_source.source_set_name) {
        options.base_project_name = Some(name.clone());
        return Ok(options);
    }

    let project_name = if processed_source_sets.contains(&base_project_source.source_set_name) {
        read_edt_project_name(
            &base_project_source.target_path,
            &format!(
                "convert output for source-set '{}'",
                base_project_source.source_set_name
            ),
        )?
    } else {
        infer_runtime_base_project_name(dsl, &base_project_source, options.version.as_deref())?
    };
    base_project_names.insert(
        base_project_source.source_set_name.clone(),
        project_name.clone(),
    );
    options.base_project_name = Some(project_name);
    Ok(options)
}

fn infer_runtime_base_project_name(
    dsl: &EdtDsl<'_>,
    base_project_source: &ConvertBaseProjectSource,
    version: Option<&str>,
) -> Result<String, AppError> {
    let temp_parent = base_project_source.target_path.parent().ok_or_else(|| {
        AppError::Validation(format!(
            "convert output path has no parent: {}",
            base_project_source.target_path.display()
        ))
    })?;
    ensure_dir(temp_parent).map_err(|error| {
        AppError::Runtime(format!(
            "failed to create temporary base project parent '{}': {error}",
            temp_parent.display()
        ))
    })?;

    let temp_root = temp_parent.join(format!(".convert-base-project-{}", make_run_id()));
    remove_path_if_exists(&temp_root).map_err(|error| {
        AppError::Runtime(format!(
            "failed to clean temporary base project directory '{}': {error}",
            temp_root.display()
        ))
    })?;
    ensure_dir(&temp_root).map_err(|error| {
        AppError::Runtime(format!(
            "failed to create temporary base project directory '{}': {error}",
            temp_root.display()
        ))
    })?;
    let temp_project_dir = temp_root.join(&base_project_source.stable_project_dir_name);
    ensure_dir(&temp_project_dir).map_err(|error| {
        AppError::Runtime(format!(
            "failed to create temporary base project directory '{}': {error}",
            temp_project_dir.display()
        ))
    })?;

    log_live_stage(
        ProgressPhase::Convert,
        None,
        "convert: base project import",
        "[EDT] importing Designer files for base project name",
    );
    let import_result = dsl
        .import_configuration_files(
            &temp_project_dir,
            &base_project_source.source_path,
            version,
            None,
            false,
        )
        .map_err(AppError::from);
    let outcome = (|| {
        let result = import_result?;
        ensure_platform_success(
            &base_project_source.source_set_name,
            "designer-to-edt-base-project",
            &result,
        )?;
        read_edt_project_name(
            &temp_project_dir,
            &format!(
                "temporary EDT import for source-set '{}'",
                base_project_source.source_set_name
            ),
        )
    })();
    let cleanup_result = remove_path_if_exists(&temp_root).map_err(|error| {
        AppError::Runtime(format!(
            "failed to cleanup temporary base project directory '{}': {error}",
            temp_root.display()
        ))
    });

    match (outcome, cleanup_result) {
        (Ok(project_name), Ok(())) => Ok(project_name),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

fn read_edt_project_name(path: &Path, label: &str) -> Result<String, AppError> {
    edt_project::read_project_name_from_dir(path).map_err(|error| {
        AppError::Validation(format!(
            "{label} must contain a valid EDT project name in '.project': {error}"
        ))
    })
}

fn run_platform_conversion(
    workspace: &mut workspace::ConvertWorkspace<'_>,
    direction: ConvertDirection,
    item: &ResolvedConvertItem,
    import_options: &ConvertImportOptions,
    staging_dir: &Path,
) -> Result<(), AppError> {
    match direction {
        ConvertDirection::EdtToDesigner => {
            if item.purpose.is_external() {
                let project_paths = discover_edt_external_projects(
                    &item.source_set_name,
                    item.purpose,
                    &item.source_path,
                )?;
                let expected_kind = external_artifact_kind(item.purpose).ok_or_else(|| {
                    AppError::Validation(format!(
                        "source-set '{}' is not external",
                        item.source_set_name
                    ))
                })?;
                for (index, project_path) in project_paths.iter().enumerate() {
                    let export_target = staging_dir.join(format!(".external-export-{index}"));
                    remove_path_if_exists(&export_target).map_err(|error| {
                        AppError::Runtime(format!(
                            "failed to clean convert external export target '{}': {error}",
                            export_target.display()
                        ))
                    })?;
                    ensure_dir(&export_target).map_err(|error| {
                        AppError::Runtime(format!(
                            "failed to create convert external export target '{}': {error}",
                            export_target.display()
                        ))
                    })?;
                    log_live_stage(
                        ProgressPhase::Convert,
                        None,
                        "convert: edt export",
                        "[EDT] exporting external project to Designer files",
                    );
                    workspace.export(&item.source_set_name, project_path, &export_target)?;
                    let discovered = discover_designer_external_artifacts(
                        &item.source_set_name,
                        &export_target,
                        expected_kind,
                    )?;
                    if discovered.len() != 1 {
                        return Err(AppError::Validation(format!(
                            "EDT export for source-set '{}' must produce exactly one external descriptor per project",
                            item.source_set_name
                        )));
                    }
                    merge_directory_contents(&export_target, staging_dir)?;
                    remove_path_if_exists(&export_target).map_err(|error| {
                        AppError::Runtime(format!(
                            "failed to cleanup convert external export target '{}': {error}",
                            export_target.display()
                        ))
                    })?;
                }
                let exported = discover_designer_external_artifacts(
                    &item.source_set_name,
                    staging_dir,
                    expected_kind,
                )?;
                if exported.len() != project_paths.len() {
                    return Err(AppError::Validation(format!(
                        "convert source-set '{}' exported {} external descriptors for {} EDT projects",
                        item.source_set_name,
                        exported.len(),
                        project_paths.len()
                    )));
                }
                Ok(())
            } else {
                log_live_stage(
                    ProgressPhase::Convert,
                    None,
                    "convert: edt export",
                    "[EDT] exporting project to Designer files",
                );
                workspace.export(&item.source_set_name, &item.source_path, staging_dir)
            }
        }
        ConvertDirection::DesignerToPackage
        | ConvertDirection::EdtToPackage
        | ConvertDirection::ExternalToDesigner
        | ConvertDirection::PackageToDesigner => Err(package_direction_without_edt(direction)),
        ConvertDirection::DesignerToEdt => {
            log_live_stage(
                ProgressPhase::Convert,
                None,
                "convert: designer import",
                "[EDT] importing Designer files",
            );
            let result = workspace
                .primary()
                .import_configuration_files(
                    staging_dir,
                    &item.source_path,
                    import_options.version.as_deref(),
                    import_options.base_project_name.as_deref(),
                    import_options.build,
                )
                .map_err(AppError::from)?;
            ensure_platform_success(&item.source_set_name, "designer-to-edt", &result)
        }
    }
}

fn ensure_platform_success(
    source_set_name: &str,
    direction_label: &str,
    result: &PlatformCommandResult,
) -> Result<(), AppError> {
    ensure_success_of(
        &format!("source-set '{source_set_name}'"),
        direction_label,
        result,
    )
}

/// Исход утилиты по коду выхода; `subject` называет вход: `source-set 'main'` или
/// `package 'main.cf'`.
fn ensure_success_of(
    subject: &str,
    direction_label: &str,
    result: &PlatformCommandResult,
) -> Result<(), AppError> {
    let Err(code) = result.process.outcome() else {
        return Ok(());
    };

    let mut details = vec![format!(
        "convert {subject} ({direction_label}) failed with exit code {code}"
    )];
    if !result.process.stdout.trim().is_empty() {
        details.push(format!("stdout: {}", result.process.stdout.trim()));
    }
    if !result.process.stderr.trim().is_empty() {
        details.push(format!("stderr: {}", result.process.stderr.trim()));
    }
    if let Some(log) = result
        .platform_log
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        details.push(format!("platform log: {}", log.trim()));
    }
    if let Some(path) = result.platform_log_path.as_ref() {
        details.push(format!("platform log path: {}", path.display()));
    }

    Err(AppError::Platform(details.join("; ")))
}

fn validate_staging_output(
    direction: ConvertDirection,
    item: &ResolvedConvertItem,
    import_options: &ConvertImportOptions,
    staging_dir: &Path,
) -> Result<(), AppError> {
    match direction {
        ConvertDirection::EdtToDesigner => {
            if item.purpose.is_external() {
                validate_designer_external_source(&item.source_set_name, item.purpose, staging_dir)
            } else {
                validate_designer_layout(staging_dir, "Designer convert output")
            }
        }
        ConvertDirection::DesignerToPackage
        | ConvertDirection::EdtToPackage
        | ConvertDirection::ExternalToDesigner
        | ConvertDirection::PackageToDesigner => Err(package_direction_without_edt(direction)),
        ConvertDirection::DesignerToEdt => {
            if item.purpose.is_external() {
                discover_edt_external_projects(&item.source_set_name, item.purpose, staging_dir)
                    .map(|_| ())
            } else {
                validate_native_ordinary_edt_project(
                    &item.source_set_name,
                    item.purpose,
                    staging_dir,
                    "EDT convert output",
                    import_options.base_project_name.as_deref(),
                )
            }
        }
    }
}

/// Направление с пакетом исполняет [`package`], а не `1cedtcli`: сюда оно не доходит.
fn package_direction_without_edt(direction: ConvertDirection) -> AppError {
    AppError::Runtime(format!(
        "convert direction {direction:?} is executed by the package chain, not by the EDT CLI"
    ))
}

fn result_snapshot(
    ok: bool,
    direction: ConvertDirection,
    scope: ConvertScope,
    source_set: Option<String>,
    workspace_path: Option<PathBuf>,
    outputs: Vec<ConvertOutput>,
    started: Instant,
    message: Option<String>,
) -> ConvertResult {
    ConvertResult {
        ok,
        provider_dispatched: false,
        direction,
        scope,
        source_set,
        workspace_path,
        outputs,
        provider: None,
        duration_ms: started.elapsed().as_millis() as u64,
        message,
    }
}

fn convert_workspace_path(config: &AppConfig) -> PathBuf {
    config.work_path.join("convert").join("edt-workspace")
}

fn convert_session_host_options(
    config: &AppConfig,
    workspace_path: &Path,
) -> EdtSessionHostOptions {
    let mut options = EdtSessionHostOptions::for_cli_command(config);
    options.workspace = workspace_path.to_path_buf();
    options
}

fn explicit_output_root(request: &ConvertRequest) -> Result<Option<PathBuf>, AppError> {
    let Some(output_root) = request.output_root.as_deref() else {
        return Ok(None);
    };
    let output_root = output_root.trim();
    if output_root.is_empty() {
        return Err(AppError::Validation(
            "convert requires non-empty --output".to_owned(),
        ));
    }
    let path = PathBuf::from(output_root);
    if is_filesystem_root(&path) {
        return Err(AppError::Validation(
            "convert --output must not equal filesystem root".to_owned(),
        ));
    }
    Ok(Some(path))
}

fn convert_output_path(
    config: &AppConfig,
    source_set: &SourceSetConfig,
    direction: ConvertDirection,
    explicit_output_root: Option<&Path>,
) -> Result<PathBuf, AppError> {
    if let Some(output_root) = explicit_output_root {
        return Ok(output_root.join(source_set_output_relative_path(config, source_set)?));
    }

    Ok(config
        .work_path
        .join("convert")
        .join("out")
        .join(&source_set.name)
        .join(match direction {
            ConvertDirection::EdtToDesigner
            | ConvertDirection::ExternalToDesigner
            | ConvertDirection::PackageToDesigner => "designer",
            ConvertDirection::DesignerToEdt => "edt",
            ConvertDirection::DesignerToPackage | ConvertDirection::EdtToPackage => "package",
        }))
}

fn source_set_output_relative_path(
    config: &AppConfig,
    source_set: &SourceSetConfig,
) -> Result<PathBuf, AppError> {
    let raw_path = source_set.path.as_path();
    let relative = if raw_path.is_absolute() {
        raw_path.strip_prefix(&config.base_path).map_err(|_| {
            AppError::Validation(format!(
                "convert --output requires source-set '{}' path to be relative to project base path",
                source_set.name
            ))
        })?
    } else {
        raw_path
    };

    normalize_relative_source_set_path(&source_set.name, relative)
}

fn normalize_relative_source_set_path(
    source_set_name: &str,
    relative: &Path,
) -> Result<PathBuf, AppError> {
    let mut normalized = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => normalized.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::Validation(format!(
                    "convert --output cannot mirror unsafe source-set '{}' path '{}'",
                    source_set_name,
                    relative.display()
                )));
            }
        }
    }
    Ok(normalized)
}

fn stable_project_dir_name(config: &AppConfig, source_set: &SourceSetConfig) -> String {
    let logical_path = source_set_output_relative_path(config, source_set).unwrap_or_else(|_| {
        source_set
            .path
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_default()
    });
    logical_path
        .file_name()
        .and_then(|value| value.to_str())
        .filter(|value| !value.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| source_set.name.clone())
}

fn validate_convert_targets_do_not_overlap(items: &[ResolvedConvertItem]) -> Result<(), AppError> {
    for (index, left) in items.iter().enumerate() {
        for right in items.iter().skip(index + 1) {
            if paths_overlap(&left.canonical_target_path, &right.canonical_target_path) {
                return Err(AppError::Validation(format!(
                    "convert output targets overlap: source-set '{}' -> {}, source-set '{}' -> {}",
                    left.source_set_name,
                    left.target_path.display(),
                    right.source_set_name,
                    right.target_path.display()
                )));
            }
        }
    }
    Ok(())
}

fn staging_publication_dir(
    direction: ConvertDirection,
    item: &ResolvedConvertItem,
    staging_root: &Path,
) -> PathBuf {
    match direction {
        ConvertDirection::DesignerToEdt => staging_root.join(&item.stable_project_dir_name),
        ConvertDirection::EdtToDesigner
        | ConvertDirection::DesignerToPackage
        | ConvertDirection::EdtToPackage
        | ConvertDirection::ExternalToDesigner
        | ConvertDirection::PackageToDesigner => staging_root.to_path_buf(),
    }
}

fn direction_from_format(format: SourceFormat) -> ConvertDirection {
    match format {
        SourceFormat::Edt => ConvertDirection::EdtToDesigner,
        SourceFormat::Designer => ConvertDirection::DesignerToEdt,
    }
}

fn scope_from_request(request: &ConvertRequest) -> ConvertScope {
    match request.scope {
        ConvertScopeRequest::All => ConvertScope::All,
        ConvertScopeRequest::SourceSet { .. } => ConvertScope::Single,
        ConvertScopeRequest::Package { .. } => ConvertScope::Package,
        ConvertScopeRequest::External { .. } => ConvertScope::External,
    }
}

fn source_set_from_request(request: &ConvertRequest) -> Option<String> {
    match &request.scope {
        ConvertScopeRequest::All
        | ConvertScopeRequest::External { .. }
        | ConvertScopeRequest::Package { .. } => None,
        ConvertScopeRequest::SourceSet { name } => Some(name.clone()),
    }
}

fn external_artifact_kind(purpose: SourceSetPurpose) -> Option<ExternalArtifactKind> {
    match purpose {
        SourceSetPurpose::ExternalDataProcessors => Some(ExternalArtifactKind::DataProcessor),
        SourceSetPurpose::ExternalReports => Some(ExternalArtifactKind::Report),
        _ => None,
    }
}

fn deferred_interruption_warning(
    interruption: Option<crate::use_cases::context::ExecutionInterruption>,
) -> Option<String> {
    interruption.map(|interruption| {
        interruption::deferred_interruption_warning(
            "convert publication completed successfully",
            interruption,
        )
    })
}

fn merge_messages(messages: Vec<String>) -> Option<String> {
    if messages.is_empty() {
        None
    } else {
        Some(messages.join("; "))
    }
}

fn make_run_id() -> String {
    let timestamp = Utc::now().timestamp_nanos_opt().unwrap_or_default();
    format!("{}-{timestamp:x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::config::model::{AppConfig, InfobaseConfig, SourceFormat, TestsConfig, ToolsConfig};

    use super::{convert_session_host_options, convert_workspace_path, execute};
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use crate::use_cases::request::{ConvertRequest, ConvertScopeRequest};

    fn sample_config() -> AppConfig {
        AppConfig {
            local_path: PathBuf::from("/tmp/project").join(".local"),
            base_path: PathBuf::from("/tmp/project"),
            work_path: PathBuf::from("/tmp/work"),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![],
            tools: ToolsConfig::default(),
            tests: TestsConfig::default(),
        }
    }

    /// Превью работы EDT CLI не даёт ни на одной ветке, и отказ превью тоже: признак ставит
    /// одно место, `execute`. Прерывание здесь — ветка, до которой доходит любой запрос,
    /// раньше поиска EDT CLI, так что проверка не зависит от машины.
    #[test]
    fn an_interrupted_preview_reports_no_work_for_the_edt_cli() {
        let cancellation = tokio_util::sync::CancellationToken::new();
        cancellation.cancel();
        let context = ExecutionContext::cli(CommandName::Convert).with_cancellation(cancellation);
        let request = ConvertRequest {
            scope: ConvertScopeRequest::All,
            to: None,
            output_root: None,
            dry_run: true,
            discard_uncommitted: false,
        };

        let failure = execute(&context, &sample_config(), &request)
            .expect_err("an interrupted preview refuses");
        let payload = failure.payload.expect("the refusal carries the form");
        assert!(!payload.provider_dispatched, "{payload:?}");
    }

    /// `tools.platform.version: sources` — настройка раннера, а не версия для EDT: импорт
    /// получает выпуск формата исходников, а без файла формата — ничего, но не `sources`.
    #[test]
    fn a_designer_to_edt_import_never_passes_sources_to_the_edt_cli() {
        use crate::config::model::{SourceSetConfig, SourceSetPurpose};
        use crate::platform::locator::PlatformVersionSetting;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = sample_config();
        config.base_path = dir.path().to_path_buf();
        config.tools.platform.version = Some(PlatformVersionSetting::Sources);
        let main = SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: "src".into(),
        };
        config.source_sets = vec![main.clone()];
        let import = |config: &AppConfig| {
            super::infer_import_options(config, &main, super::ConvertDirection::DesignerToEdt, None)
                .expect("options")
                .version
        };

        assert_eq!(import(&config), None, "no format file, no version");

        std::fs::create_dir_all(dir.path().join("src")).expect("src");
        std::fs::write(
            dir.path().join("src").join("Configuration.xml"),
            "<MetaDataObject xmlns=\"http://v8.1c.ru/8.3/MDClasses\" version=\"2.21\">\n</MetaDataObject>\n",
        )
        .expect("Configuration.xml");
        assert_eq!(import(&config).as_deref(), Some("8.5.1"));

        config.tools.platform.version = PlatformVersionSetting::parse("8.3.27");
        assert_eq!(import(&config).as_deref(), Some("8.3.27"));
    }

    /// Выход `convert --output` не пересекается с `localPath` ни в какую сторону: ни внутри него,
    /// ни над ним (`INV.CHANGE-DETECTION.RUNNER-DIRECTORIES-ARE-NOT-SOURCES`).
    #[test]
    fn a_convert_output_overlapping_the_local_path_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = sample_config();
        config.base_path = dir.path().join("project");
        config.work_path = dir.path().join("work");
        config.local_path = dir.path().join("out").join("personal");
        std::fs::create_dir_all(&config.base_path).expect("project");
        std::fs::create_dir_all(&config.local_path).expect("localPath");
        for target in [
            config.local_path.join("converted"),
            config.local_path.clone(),
            dir.path().join("out"),
        ] {
            let refused =
                super::validate_convert_target(&config, &target, "source-set 'main'", true)
                    .expect_err("overlapping output refused");
            assert!(
                refused
                    .to_string()
                    .contains("must not overlap workPath or localPath"),
                "{}: {refused}",
                target.display()
            );
        }
        super::validate_convert_target(
            &config,
            &dir.path().join("elsewhere"),
            "source-set 'main'",
            true,
        )
        .expect("an output beside the runner directories");
    }

    #[test]
    fn interactive_convert_uses_dedicated_workspace_host_options() {
        let config = sample_config();
        let workspace = convert_workspace_path(&config);

        let options = convert_session_host_options(&config, &workspace);

        assert_eq!(
            options.workspace,
            PathBuf::from("/tmp/work/convert/edt-workspace")
        );
    }
}
