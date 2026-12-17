use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::change_detection::analyzer::{self, AnalysisOutcome};
use crate::change_detection::hash_storage::HashStorage;
use crate::config::model::{
    AppConfig, SourceFormat, ToolExtensionConfig, ToolExtensionInput, ToolExtensionSourceConfig,
};
use crate::domain::build::{BuildMode, BuildStep};
use crate::domain::capability::{Operation, Provider};
use crate::domain::progress::ProgressPhase;
use crate::domain::source_set::SourceSetContext;
use crate::platform::designer::DesignerDsl;
use crate::platform::edt::EdtDsl;
use crate::platform::edt_session::{EdtSessionHostOptions, EdtSessionManager};
use crate::platform::locator::UtilityType;
use crate::platform::process::ProcessRunner;
use crate::platform::result::PlatformCommandResult;
use crate::platform::utilities::PlatformUtilities;
use crate::support::edt_project;
use crate::support::error::AppError;
use crate::support::temp::{platform_logs_dir, tool_extension_export_dir};
use crate::use_cases::apply::act::Applier;
use crate::use_cases::build_progress::{log_timeline_stage, TimelineStageStatus};
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;
use crate::use_cases::interruption::{self, append_warnings, collecting_deferrals, Deferrals};
use crate::use_cases::request::ApplyPolicy;

#[derive(Debug)]
pub(crate) struct ToolExtensionFailure {
    pub(crate) step: BuildStep,
    pub(crate) error: AppError,
}

pub(crate) fn client_mcp_extension(config: &AppConfig) -> Option<&ToolExtensionConfig> {
    config.tools.client_mcp.extension.as_ref()
}

pub(crate) fn client_mcp_build_hint(config: &AppConfig) -> Option<&'static str> {
    client_mcp_extension(config).map(|_| {
        "client MCP extension is configured; run `v8-runner build` before launch when the extension is missing or stale"
    })
}

pub(crate) fn client_mcp_edt_source_path(config: &AppConfig) -> Option<PathBuf> {
    let extension = client_mcp_extension(config)?;
    let source = extension.source()?;
    (source.format.unwrap_or(config.format) == SourceFormat::Edt).then(|| source.path.clone())
}

/// `provider` — исполнитель, выбранный для `push` этой команды: расширение ставит тот же, кто
/// грузит наборы (у полной отправки файловой базы без ключа это может быть `ibcmd`, #559).
pub(crate) fn prepare_client_mcp_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    provider: Provider,
    full_rebuild: bool,
    dry_run: bool,
    apply: ApplyPolicy,
) -> Result<Option<BuildStep>, ToolExtensionFailure> {
    let Some(extension) = client_mcp_extension(config) else {
        return Ok(None);
    };
    prepare_extension(
        context,
        config,
        provider,
        extension,
        full_rebuild,
        dry_run,
        apply,
    )
    .map(Some)
    .map_err(|error| {
        let message = error.to_string();
        ToolExtensionFailure {
            step: failed_build_step(extension, message),
            error,
        }
    })
}

fn prepare_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    provider: Provider,
    extension: &ToolExtensionConfig,
    full_rebuild: bool,
    dry_run: bool,
    apply: ApplyPolicy,
) -> Result<BuildStep, AppError> {
    let started = Instant::now();

    if let Some(error) = interruption_before_safe_point(context, extension, "tool extension load") {
        return Err(error);
    }

    let mut utilities = PlatformUtilities::from_config(config);
    // Превью отвечает раньше подготовки: она запускает платформу против базы, фиксирует
    // состояние обнаружения изменений, а при исходниках EDT ещё и сносит каталог экспорта.
    if dry_run {
        return preview_extension(
            context,
            config,
            provider,
            extension,
            &mut utilities,
            full_rebuild,
            started,
        );
    }
    // Отмены, которые критические команды отложили, ответ называет, чем бы подготовка ни
    // кончилась: удача — в сообщении шага, отказ — в начале своего текста.
    let (mut step, warnings) = collecting_deferrals(|deferrals| match &extension.input {
        ToolExtensionInput::Source(source) => prepare_source_extension(
            context,
            config,
            provider,
            extension,
            source,
            &mut utilities,
            started,
            full_rebuild,
            apply,
            deferrals,
        ),
        ToolExtensionInput::Artifact(artifact) => prepare_artifact_extension(
            context,
            config,
            extension,
            &artifact.path,
            &mut utilities,
            apply,
            deferrals,
        )
        .map(|()| {
            successful_build_step(
                extension,
                prepared(extension, "from .cfe artifact", apply),
                started.elapsed().as_millis() as u64,
                apply == ApplyPolicy::Apply,
            )
        }),
    })?;
    if !warnings.is_empty() {
        step.message = Some(append_warnings(
            step.message.take().unwrap_or_default(),
            &warnings,
        ));
    }
    Ok(step)
}

/// Превью подготовки расширения: тот же поиск утилиты и тот же разбор изменений, но ни
/// запуска, ни записи. Поиск обязателен — `INV.CLI.PREVIEW-RETURNS-AFTER-TOOL-LOOKUP`
/// требует, чтобы отсутствие платформы отказывало и превью, а не одобряло план, который
/// боевой прогон выполнить не сможет.
fn preview_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    provider: Provider,
    extension: &ToolExtensionConfig,
    utilities: &mut PlatformUtilities,
    full_rebuild: bool,
    started: Instant,
) -> Result<BuildStep, AppError> {
    let tools = locate_extension_tools(config, provider, extension, utilities)?;
    // Словарь тот же, что у соседнего шага набора исходников: в одном ответе шаги не
    // должны говорить о запланированном разными словами.
    let planned = |what: String| {
        Ok(successful_build_step(
            extension,
            format!(
                "would prepare extension '{}' {what} via {tools}; planned, nothing dispatched",
                extension.name
            ),
            started.elapsed().as_millis() as u64,
            false,
        ))
    };

    match &extension.input {
        ToolExtensionInput::Artifact(artifact) => {
            planned(format!("from artifact '{}'", artifact.path.display()))
        }
        ToolExtensionInput::Source(source) => {
            let source_context = tool_extension_source_context(config, extension, source)?;
            if full_rebuild {
                return planned("from sources in full".to_owned());
            }
            // Разбор изменений — чтение: снимок загружается, каталог обходится, ничего не
            // создаётся. Поэтому превью называет режим, который был бы применён, а не
            // отделывается общими словами. Так же поступает превью обычного набора.
            match analyzer::analyze_context(&source_context, &config.work_path, &mut || {
                crate::use_cases::interruption::pending_interruption_error(
                    context,
                    "during source analysis",
                )
                .is_some()
            })
            .outcome
            {
                Ok(AnalysisOutcome::NoChanges) => Ok(skipped_build_step(
                    extension,
                    "no changes".to_owned(),
                    started.elapsed().as_millis() as u64,
                )),
                Ok(AnalysisOutcome::Fallback | AnalysisOutcome::Changes { .. }) => {
                    planned("from sources".to_owned())
                }
                Err(analyzer::ChangeDetectionError::Interrupted) => {
                    Err(interruption::pending_interruption_error(
                        context,
                        "during tool-extension source analysis",
                    )
                    .unwrap_or_else(|| {
                        AppError::Runtime(
                            "source analysis interrupted without a command cancellation".to_owned(),
                        )
                    }))
                }
                Err(_error) if storage_needs_recovery(&source_context, &config.work_path) => {
                    planned("from sources after recovering its change-detection state".to_owned())
                }
                Err(error) => Err(AppError::Runtime(error.to_string())),
            }
        }
    }
}

/// Утилиты, которые выполнили бы подготовку. Набор тот же, что у боевого прогона, и в том
/// же порядке: при исходниках EDT сначала ищется EDT CLI, потом исполнитель сборки.
fn locate_extension_tools(
    config: &AppConfig,
    provider: Provider,
    extension: &ToolExtensionConfig,
    utilities: &mut PlatformUtilities,
) -> Result<String, AppError> {
    // Артефакт `.cfe` загружает Конфигуратор независимо от матрицы: своей ветки у этого
    // входа нет. Существование файла здесь не проверяется — этим владеет разбор конфига.
    if matches!(extension.input, ToolExtensionInput::Artifact(_)) {
        let binary = utilities
            .locate(UtilityType::V8)
            .map_err(AppError::from)?
            .path;
        return Ok(format!("Конфигуратор `{}`", binary.display()));
    }

    let mut named = Vec::new();
    if let ToolExtensionInput::Source(source) = &extension.input {
        if source.format.unwrap_or(config.format) == SourceFormat::Edt {
            let binary = utilities
                .locate(UtilityType::EdtCli)
                .map_err(AppError::from)?
                .path;
            named.push(format!("EDT CLI `{}`", binary.display()));
        }
    }
    match provider {
        other @ (Provider::Agent | Provider::IbcmdRs | Provider::Webinst) => {
            return Err(crate::use_cases::unimplemented_provider(
                Operation::Build,
                other,
            ))
        }
        Provider::Designer => {
            let binary = utilities
                .locate(UtilityType::V8)
                .map_err(AppError::from)?
                .path;
            named.push(format!("Конфигуратор `{}`", binary.display()));
        }
        Provider::Ibcmd => {
            let binary = utilities
                .locate(UtilityType::Ibcmd)
                .map_err(AppError::from)?
                .path;
            named.push(format!("ibcmd `{}`", binary.display()));
        }
    }
    Ok(named.join(" и "))
}

// Принятый waiver: девятый аргумент — признак применения (`push --no-apply`); подготовка
// расширения передаёт по цепочке те же параметры, что шаг набора в `build_project.rs`.
#[allow(clippy::too_many_arguments)]
fn prepare_source_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    provider: Provider,
    extension: &ToolExtensionConfig,
    source: &ToolExtensionSourceConfig,
    utilities: &mut PlatformUtilities,
    started: Instant,
    full_rebuild: bool,
    apply: ApplyPolicy,
    deferrals: &mut Deferrals,
) -> Result<BuildStep, AppError> {
    let source_context = tool_extension_source_context(config, extension, source)?;
    // Без применения память исходников расширения не фиксируется: следующая отправка
    // загрузит и применит его снова, а `apply` применит его сам. Иначе отправка без
    // изменений оставила бы его непринятым — записи поколения у расширения-инструмента нет.
    let loaded = |commit: &dyn Fn() -> Result<(), AppError>| {
        if apply == ApplyPolicy::Apply {
            commit()?;
        }
        Ok(successful_build_step(
            extension,
            prepared(extension, "from sources", apply),
            started.elapsed().as_millis() as u64,
            apply == ApplyPolicy::Apply,
        ))
    };
    if full_rebuild {
        prepare_source_extension_full(
            context, config, provider, extension, source, utilities, apply, deferrals,
        )?;
        return loaded(&|| {
            commit_tool_extension_full_rescan(&source_context, &config.work_path, true)
        });
    }

    let outcome = match analyzer::analyze_context(&source_context, &config.work_path, &mut || {
        crate::use_cases::interruption::pending_interruption_error(
            context,
            "during source analysis",
        )
        .is_some()
    })
    .outcome
    {
        Ok(outcome) => outcome,
        Err(analyzer::ChangeDetectionError::Interrupted) => {
            return Err(interruption::pending_interruption_error(
                context,
                "during tool-extension source analysis",
            )
            .unwrap_or_else(|| {
                AppError::Runtime(
                    "source analysis interrupted without a command cancellation".to_owned(),
                )
            }))
        }
        Err(_error) if storage_needs_recovery(&source_context, &config.work_path) => {
            prepare_source_extension_full(
                context, config, provider, extension, source, utilities, apply, deferrals,
            )?;
            return loaded(&|| {
                commit_tool_extension_full_rescan(&source_context, &config.work_path, true)
            });
        }
        Err(error) => return Err(AppError::Runtime(error.to_string())),
    };

    match outcome {
        AnalysisOutcome::NoChanges => Ok(skipped_build_step(
            extension,
            "no changes".to_owned(),
            started.elapsed().as_millis() as u64,
        )),
        AnalysisOutcome::Fallback => {
            prepare_source_extension_full(
                context, config, provider, extension, source, utilities, apply, deferrals,
            )?;
            loaded(&|| commit_tool_extension_full_rescan(&source_context, &config.work_path, false))
        }
        AnalysisOutcome::Changes { prepared, .. } => {
            prepare_source_extension_full(
                context, config, provider, extension, source, utilities, apply, deferrals,
            )?;
            loaded(&|| {
                analyzer::commit_success(&source_context, &config.work_path, &prepared)
                    .map_err(|error| AppError::Runtime(error.to_string()))
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_source_extension_full(
    context: &ExecutionContext,
    config: &AppConfig,
    provider: Provider,
    extension: &ToolExtensionConfig,
    source: &ToolExtensionSourceConfig,
    utilities: &mut PlatformUtilities,
    apply: ApplyPolicy,
    deferrals: &mut Deferrals,
) -> Result<(), AppError> {
    match source.format.unwrap_or(config.format) {
        SourceFormat::Designer => prepare_designer_source_extension(
            context,
            config,
            provider,
            extension,
            &source.path,
            utilities,
            apply,
            deferrals,
        ),
        SourceFormat::Edt => {
            let exported =
                export_edt_source_extension(context, config, extension, &source.path, utilities)?;
            prepare_designer_source_extension(
                context, config, provider, extension, &exported, utilities, apply, deferrals,
            )
        }
    }
}

fn tool_extension_source_context(
    config: &AppConfig,
    extension: &ToolExtensionConfig,
    source: &ToolExtensionSourceConfig,
) -> Result<SourceSetContext, AppError> {
    let base_path =
        crate::support::path::absolute_from_current_dir(&config.base_path).map_err(|error| {
            AppError::Runtime(format!("failed to resolve current directory: {error}"))
        })?;
    Ok(
        crate::change_detection::source_sets::SourceSetsService::new(config)
            .tool_extension_context(
                &extension.name,
                crate::support::path::resolve_from(&base_path, &source.path),
            ),
    )
}

fn log_tool_extension_stage(extension: &ToolExtensionConfig, phase: ProgressPhase, detail: &str) {
    log_timeline_stage(
        &format!("tool:{}", extension.name),
        phase,
        detail,
        TimelineStageStatus::Running,
    );
}

fn extension_stage_detail(executor: &str, action: &str, extension: &ToolExtensionConfig) -> String {
    format!("[{executor}] {action} расширения {}", extension.name)
}

fn commit_tool_extension_full_rescan(
    context: &SourceSetContext,
    work_path: &Path,
    recover_storage: bool,
) -> Result<(), AppError> {
    match analyzer::rescan_and_commit_full(context, work_path) {
        Ok(()) => Ok(()),
        Err(_error) if recover_storage && storage_needs_recovery(context, work_path) => {
            let Some(storage_path) = context.storage_path(work_path) else {
                return Ok(());
            };
            remove_storage_path(&storage_path).map_err(|remove_error| {
                AppError::Runtime(format!(
                    "failed to remove corrupt storage '{}': {remove_error}",
                    storage_path.display()
                ))
            })?;
            analyzer::rescan_and_commit_full(context, work_path)
                .map_err(|retry_error| AppError::Runtime(retry_error.to_string()))
        }
        Err(error) => Err(AppError::Runtime(error.to_string())),
    }
}

fn storage_needs_recovery(context: &SourceSetContext, work_path: &Path) -> bool {
    context
        .storage_path(work_path)
        .is_some_and(|path| HashStorage::new(path).needs_recovery())
}

fn remove_storage_path(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }

    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_designer_source_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    provider: Provider,
    extension: &ToolExtensionConfig,
    source_path: &Path,
    utilities: &mut PlatformUtilities,
    apply: ApplyPolicy,
    deferrals: &mut Deferrals,
) -> Result<(), AppError> {
    match provider {
        other @ (Provider::Agent | Provider::IbcmdRs | Provider::Webinst) => Err(
            crate::use_cases::unimplemented_provider(Operation::Build, other),
        ),
        Provider::Designer => {
            let binary = utilities
                .locate(UtilityType::V8)
                .map_err(AppError::from)?
                .path;
            let dsl = build_designer_dsl(
                context,
                config,
                &binary,
                utilities.runner_for(UtilityType::V8),
                extension,
                "load",
            )?;
            log_tool_extension_stage(
                extension,
                ProgressPhase::Load,
                &extension_stage_detail("Конфигуратор", "Загрузка", extension),
            );
            let load = dsl
                .load_config_from_files_full(source_path, Some(&extension.name))
                .map_err(AppError::from)?;
            ensure_written("load", extension, &load, deferrals)?;
            if apply == ApplyPolicy::Defer {
                return Ok(());
            }
            apply_extension(
                context,
                config,
                Applier::Designer {
                    binary: &binary,
                    runner: utilities.runner_for(UtilityType::V8),
                    log_file: designer_log_file(config, extension, "update")?,
                },
                extension,
                deferrals,
            )
        }
        Provider::Ibcmd => {
            let binary = utilities
                .locate(UtilityType::Ibcmd)
                .map_err(AppError::from)?
                .path;
            let dsl = build_ibcmd_dsl(
                context,
                config,
                &binary,
                utilities.runner_for(UtilityType::Ibcmd),
                InterruptionSafetyClass::CriticalNonAbortable,
            )?;
            log_tool_extension_stage(
                extension,
                ProgressPhase::Load,
                &extension_stage_detail("ibcmd", "Загрузка", extension),
            );
            let import = dsl
                .config_import_full(source_path, Some(&extension.name))
                .map_err(AppError::from)?;
            ensure_written("ibcmd_import", extension, &import, deferrals)?;
            if apply == ApplyPolicy::Defer {
                return Ok(());
            }
            apply_extension(
                context,
                config,
                Applier::Ibcmd {
                    binary: &binary,
                    runner: utilities.runner_for(UtilityType::Ibcmd),
                },
                extension,
                deferrals,
            )
        }
    }
}

/// Применение расширения-инструмента — тем же владельцем акта, что у наборов.
pub(crate) fn apply_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    applier: Applier<'_>,
    extension: &ToolExtensionConfig,
    deferrals: &mut Deferrals,
) -> Result<(), AppError> {
    let timeline = format!("tool:{}", extension.name);
    crate::use_cases::apply::act::apply(
        context,
        config,
        applier,
        &crate::use_cases::apply::act::Subject {
            kind: crate::use_cases::apply::act::SubjectKind::ToolExtension,
            name: &extension.name,
            extension: Some(&extension.name),
            timeline: &timeline,
        },
        deferrals,
    )
}

fn prepare_artifact_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    extension: &ToolExtensionConfig,
    artifact_path: &Path,
    utilities: &mut PlatformUtilities,
    apply: ApplyPolicy,
    deferrals: &mut Deferrals,
) -> Result<(), AppError> {
    let binary = utilities
        .locate(UtilityType::V8)
        .map_err(AppError::from)?
        .path;
    let dsl = build_designer_dsl(
        context,
        config,
        &binary,
        utilities.runner_for(UtilityType::V8),
        extension,
        "load-artifact",
    )?;
    log_tool_extension_stage(
        extension,
        ProgressPhase::Load,
        &extension_stage_detail("Конфигуратор", "Загрузка .cfe", extension),
    );
    let load = dsl
        .load_cfg(artifact_path, Some(&extension.name))
        .map_err(AppError::from)?;
    ensure_written("load_cfg", extension, &load, deferrals)?;
    if apply == ApplyPolicy::Defer {
        return Ok(());
    }
    apply_extension(
        context,
        config,
        Applier::Designer {
            binary: &binary,
            runner: utilities.runner_for(UtilityType::V8),
            log_file: designer_log_file(config, extension, "update-artifact")?,
        },
        extension,
        deferrals,
    )
}

fn export_edt_source_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    extension: &ToolExtensionConfig,
    source_path: &Path,
    utilities: &mut PlatformUtilities,
) -> Result<PathBuf, AppError> {
    if let Some(error) =
        interruption_before_safe_point(context, extension, "tool extension EDT export")
    {
        return Err(error);
    }
    let binary = utilities
        .locate(UtilityType::EdtCli)
        .map_err(AppError::from)?
        .path;
    let dsl = build_edt_dsl(context, config, &binary, utilities)?;
    let project_name = resolve_edt_project_name(extension, source_path)?;
    super::build_project::verify_push_registration(context, &dsl, &project_name, source_path)?;
    let target = tool_extension_export_dir(&config.work_path, &extension.name);
    recreate_directory(&target).map_err(|error| {
        AppError::Runtime(format!(
            "failed to prepare tool extension export directory '{}': {error}",
            target.display()
        ))
    })?;

    log_tool_extension_stage(
        extension,
        ProgressPhase::Convert,
        &extension_stage_detail("EDT", "Экспорт", extension),
    );
    let result = dsl
        .export_project(&project_name, &target)
        .map_err(AppError::from)?;
    let log_path = write_edt_export_log(config, extension, &project_name, &target, &result)?;
    ensure_tool_extension_success("edt_export", extension, &result).map_err(
        |error| match error {
            AppError::Platform(message) => AppError::Platform(format!(
                "{message}; edt export log path: {}",
                log_path.display()
            )),
            other => other,
        },
    )?;
    let expected = target.join("Configuration.xml");
    if !expected.is_file() {
        return Err(AppError::Platform(format!(
            "EDT export for tool extension '{}' completed but did not produce '{}'; edt export log path: {}",
            extension.name,
            expected.display(),
            log_path.display()
        )));
    }
    Ok(target)
}

fn build_designer_dsl<'a>(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    runner: &'a dyn ProcessRunner,
    extension: &ToolExtensionConfig,
    action: &str,
) -> Result<DesignerDsl<'a>, AppError> {
    let log_file = designer_log_file(config, extension, action)?;

    Ok(DesignerDsl::new(
        binary.to_path_buf(),
        config.v8_connection(),
        runner,
        Some(log_file),
        context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None),
    ))
}

/// Журнал Конфигуратора у расширения-инструмента: `build-tool-<имя>-<действие>.log`.
fn designer_log_file(
    config: &AppConfig,
    extension: &ToolExtensionConfig,
    action: &str,
) -> Result<PathBuf, AppError> {
    crate::use_cases::generation_reader::designer_log_file(
        config,
        &format!("build-tool-{}-{action}", extension.name),
    )
}

fn build_edt_dsl<'a>(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    utilities: &'a mut PlatformUtilities,
) -> Result<EdtDsl<'a>, AppError> {
    let workspace = config.work_path.join("edt-workspace");
    let policy = context.process_policy(InterruptionSafetyClass::GracefulThenKill, None);
    if config.tools.edt_cli.interactive_mode {
        let manager =
            EdtSessionManager::for_config(config, EdtSessionHostOptions::for_cli_command(config))
                .map_err(AppError::from)?;
        EdtDsl::new_shared_session(
            binary.to_path_buf(),
            workspace,
            Arc::new(manager),
            Duration::from_millis(config.tools.edt_cli.startup_timeout_ms),
            Duration::from_millis(config.tools.edt_cli.command_timeout_ms),
            policy,
        )
        .map_err(AppError::from)
    } else {
        Ok(EdtDsl::new(
            binary.to_path_buf(),
            workspace,
            utilities.runner_for(UtilityType::EdtCli),
            policy,
        ))
    }
}

fn resolve_edt_project_name(
    extension: &ToolExtensionConfig,
    source_path: &Path,
) -> Result<String, AppError> {
    edt_project::read_project_descriptor_from_dir(source_path)
        .map_err(AppError::Validation)?
        .map(|project| project.name)
        .ok_or_else(|| {
            AppError::Validation(format!(
                "tool extension '{}' source must contain a valid '.project' with projectDescription/name: {}",
                extension.name,
                source_path.display()
            ))
        })
}

fn write_edt_export_log(
    config: &AppConfig,
    extension: &ToolExtensionConfig,
    project_name: &str,
    export_target: &Path,
    result: &PlatformCommandResult,
) -> Result<PathBuf, AppError> {
    let log_dir = platform_logs_dir(&config.work_path).map_err(|error| {
        AppError::Runtime(format!("failed to create platform logs dir: {error}"))
    })?;
    let log_path = log_dir.join(format!("build-tool-{}-edt-export.log", extension.name));
    let contents = format!(
        "action: tool_extension_edt_export\nextension: {}\nproject-name: {project_name}\nexport-target: {}\nexit-code: {}\nstdout:\n{}\nstderr:\n{}\n",
        extension.name,
        export_target.display(),
        result.process.exit_code,
        result.process.stdout,
        result.process.stderr
    );
    std::fs::write(&log_path, contents).map_err(|error| {
        AppError::Runtime(format!(
            "failed to write EDT export log '{}': {error}",
            log_path.display()
        ))
    })?;
    Ok(log_path)
}

/// Итог критической команды: отмену, которую она отложила, учёт получает раньше проверки
/// итога, так что её не теряет и отказ.
fn ensure_written(
    action: &str,
    extension: &ToolExtensionConfig,
    result: &PlatformCommandResult,
    deferrals: &mut Deferrals,
) -> Result<(), AppError> {
    deferrals.note_result(action, result);
    ensure_tool_extension_success(action, extension, result)
}

fn ensure_tool_extension_success(
    action: &str,
    extension: &ToolExtensionConfig,
    result: &PlatformCommandResult,
) -> Result<(), AppError> {
    crate::use_cases::ibcmd_diagnostics::ensure_succeeded(
        action,
        "tool extension",
        &extension.name,
        result,
    )
}

fn interruption_before_safe_point(
    context: &ExecutionContext,
    extension: &ToolExtensionConfig,
    safe_point: &str,
) -> Option<AppError> {
    interruption::interruption_before_safe_point(
        context,
        format!("{safe_point} for tool extension '{}'", extension.name),
    )
}

/// Сообщение удачного шага: подготовлено и применено или только загружено.
fn prepared(extension: &ToolExtensionConfig, from: &str, apply: ApplyPolicy) -> String {
    if apply == ApplyPolicy::Apply {
        format!("prepared extension '{}' {from}", extension.name)
    } else {
        format!(
            "loaded extension '{}' {from} without apply: the next push loads it again, and apply applies it",
            extension.name
        )
    }
}

fn successful_build_step(
    extension: &ToolExtensionConfig,
    message: String,
    duration_ms: u64,
    applied: bool,
) -> BuildStep {
    BuildStep {
        source_set: format!("tool:{}", extension.name),
        mode: BuildMode::Full,
        ok: true,
        applied,
        message: Some(message),
        duration_ms,
    }
}

fn skipped_build_step(
    extension: &ToolExtensionConfig,
    message: String,
    duration_ms: u64,
) -> BuildStep {
    BuildStep {
        source_set: format!("tool:{}", extension.name),
        mode: BuildMode::Skipped,
        ok: true,
        applied: false,
        message: Some(message),
        duration_ms,
    }
}

fn failed_build_step(extension: &ToolExtensionConfig, message: String) -> BuildStep {
    BuildStep {
        source_set: format!("tool:{}", extension.name),
        mode: BuildMode::Full,
        ok: false,
        applied: false,
        message: Some(message),
        duration_ms: 0,
    }
}

fn recreate_directory(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        std::fs::remove_dir_all(path)?;
    }
    std::fs::create_dir_all(path)
}
