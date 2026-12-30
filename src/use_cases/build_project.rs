use crate::use_cases::agent_session::EarlyAgent;
use crate::use_cases::provider_selection::stamp_session;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use crate::change_detection::analyzer;
use crate::change_detection::analyzer::AnalysisOutcome;
use crate::change_detection::partial_load;
use crate::config::model::{AppConfig, SourceFormat, SourceSetConfig};
use crate::domain::build::{BuildMode, BuildResult};
use crate::domain::capability::{Operation, OperationSize, Provider};
use crate::domain::progress::ProgressPhase;
use crate::domain::source_set::SourceSetContext;
use crate::platform::edt::EdtDsl;
use crate::platform::edt_session::{EdtSessionHostOptions, EdtSessionManager};
use crate::platform::locator::UtilityType;
use crate::platform::process::ProcessRunner;
use crate::platform::utilities::PlatformUtilities;
use crate::support::edt_project;
use crate::support::error::AppError;
use crate::support::temp::{partial_list_file, platform_logs_dir};
use crate::use_cases::build_progress::{
    log_build_step_timeline, log_timeline_stage, TimelineStageStatus,
};
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;
use crate::use_cases::extension_identity::build_extension_name as extension_name;
use crate::use_cases::external_artifacts::{
    discover_designer_external_artifacts, prepare_edt_external_artifacts, source_set_external_kind,
};
use crate::use_cases::request::{ApplyPolicy, BuildRequest as BuildArgs, PushMode};
use crate::use_cases::result::{stamp_dispatch, UseCaseFailure, UseCaseResult};
use crate::use_cases::source_inventory::SourceSetInventory;
use crate::use_cases::tool_extension;
use tempfile::{NamedTempFile, TempPath};
use tracing::debug;

mod agent;
mod coordinator;
mod helpers;
mod inputs;
pub(crate) use inputs::LoadInputs;

pub(crate) use self::helpers::ensure_platform_success;
use self::helpers::{
    apply_subject, build_designer_dsl, change_detection_failure, commit_step_state,
    designer_log_file, fail_from_source_set_index, interruption_before_safe_point, loads_whole,
    map_ibcmd_error, plan_configurator_load_step, plan_edt_export_step,
    plan_generated_designer_load_step, push_build_step, push_loaded_step, read_designer_generation,
    read_ibcmd_generation, remove_storage_path, AfterLoad, AnalysisByName, Loaded, StepCommit,
    StepPlan,
};
use crate::use_cases::interruption::{append_warnings, collecting_deferrals};

#[cfg(test)]
const BUILD_COMMAND: &str = crate::use_cases::context::CommandName::Build.as_str();
const SUPPORTED_DESIGNER_BUILD_ERROR: &str =
    "build currently supports only the Designer, ibcmd or agent provider with format=DESIGNER";
const SUPPORTED_EDT_BUILD_ERROR: &str =
    "build with format=EDT currently supports only the Designer or ibcmd provider";

/// Caller must ensure exclusive ownership of `config.work_path`.
pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
) -> UseCaseResult<BuildResult> {
    stamp_dispatch(
        stamp_session(execute_build(context, config, args), context),
        context.work(),
    )
}

fn execute_build(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
) -> UseCaseResult<BuildResult> {
    debug!(
        command = context.command().as_str(),
        "executing build use case"
    );
    crate::use_cases::apply::sessions::stamp_sessions(
        run_build_branch(context, config, args),
        context,
    )
}

/// Пути поиска изменений, которые отметил разбор этой команды (#575).
fn stamp_detection(
    mut outcome: UseCaseResult<BuildResult>,
    context: &ExecutionContext,
) -> UseCaseResult<BuildResult> {
    if let Some(result) = crate::use_cases::result::payload_mut(&mut outcome) {
        result.detection = context.detections();
    }
    outcome
}

pub(crate) type BuildExecutionFailure = UseCaseFailure<BuildResult>;

#[cfg(test)]
pub(crate) fn run_build(config: &AppConfig, args: &BuildArgs) -> UseCaseResult<BuildResult> {
    // Тесты сценария начинают с базы, которую раннер помнит пустой: отказ первого
    // знакомства проверяют свои тесты.
    crate::use_cases::exchange_guard::remember_unknown_sets(config);
    execute(
        &ExecutionContext::cli(crate::use_cases::context::CommandName::Build),
        config,
        args,
    )
}

fn run_build_branch(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
) -> UseCaseResult<BuildResult> {
    // Provider selection can release a managed agent. Refuse an invalid graph
    // before even picking a provider for this infobase.
    if config
        .source_sets
        .iter()
        .any(|set| !set.depends_on.is_empty())
    {
        let inventory = SourceSetInventory::new(config);
        let sets = selected_ordered_source_sets(&inventory, args.source_set.as_deref())
            .map_err(refused_before_work)?;
        if args.apply == ApplyPolicy::Defer && sets.iter().any(|set| !set.depends_on.is_empty()) {
            return Err(refused_before_work(AppError::Validation(
                "push --no-apply is unavailable for a plan with source-set dependencies; use push without --no-apply"
                    .into(),
            )));
        }
    }
    // Пока стоит признак копии, отправка полная у каждого набора: каталог с содержимым копии
    // сравнивать не с чем (`INV.USE-CASES.A-COPIED-BASE-STARTS-WITH-A-FULL-PUSH`).
    let promoted;
    let args = if args.load == PushMode::Changes
        && crate::use_cases::exchange_guard::copied_from(config).is_some()
    {
        promoted = BuildArgs {
            load: PushMode::Full,
            ..args.clone()
        };
        &promoted
    } else {
        args
    };
    let memory = require_memory(context, config, args);
    // Живой агент поднимается и подключается к базе, пока идёт разбор (#574, #644), а работу
    // получает, только когда разбор её нашёл. Без памяти о базе платформа не запускается.
    let mut early = match &memory {
        Ok(()) => agent::start_early(context, config, args),
        _ => None,
    };
    // Объём отправки выбирает исполнителя (#559), поэтому разбор изменений идёт до выбора, а
    // не внутри исполнителя: исходники хешируются один раз. Память о базе проверена раньше —
    // без неё разбор не нужен.
    let analysis = match &memory {
        Ok(()) => match analysis_before_selection(context, config, args) {
            Ok(analysis) => analysis,
            Err(error) => return Err(refused_before_work(error)),
        },
        Err(_) => None,
    };
    let (size, loads_extension) = push_scope(config, args, analysis.as_ref());
    // Сборка без изменений не запускает платформу, и раньше не требовала её: исполнитель
    // ищется лениво, по первому набору, которому есть что грузить. Поэтому отказ выбора
    // здесь не прерывает команду — он остаётся в квитанции, а нужна ли платформа,
    // решают шаги.
    let mut utilities = PlatformUtilities::from_config(config);
    let (mut plan, reason) = config.provider_plan_sized(Operation::Build, size);
    if loads_extension {
        config.prefer_loaded_extension_generation(&mut plan);
    }
    let fallback = plan
        .first()
        .unwrap_or_else(|| config.selected_provider(Operation::Build));
    let select = if args.dry_run {
        crate::use_cases::provider_selection::locate_from
    } else {
        crate::use_cases::provider_selection::select_from
    };
    let selection = select(None, config, &mut utilities, Operation::Build, plan);
    let (provider, receipt) = match selection {
        Err((error, _)) if error.cancellation().is_some() => {
            return Err(refused_before_work(error))
        }
        Ok(selected) => (selected.provider, selected.receipt),
        Err((_error, receipt)) => (fallback, receipt),
    };
    let receipt = receipt.with_reason(reason);
    // Выбран не агент: поднятый заранее агент отпускается до работы другого исполнителя.
    if provider != Provider::Agent {
        if let Some(early) = early.take() {
            early.release_before_another_executor();
        }
    }
    let outcome = match memory {
        Ok(()) => run_build_selected(context, config, args, provider, analysis, &mut early),
        Err(error) => Err(BuildExecutionFailure::with_payload(
            error,
            BuildResult {
                detection: Default::default(),
                provider: None,
                provider_dispatched: false,
                ok: false,
                steps: vec![],
                duration_ms: 0,
                sessions: None,
            },
        )),
    };
    // До передачи загрузчику ранним агентом владеет этот сценарий, затем AgentLoader.
    drop(early);
    let outcome = forget_copy_after_push(config, args, outcome);
    stamp_detection(
        crate::use_cases::provider_selection::attach(outcome, &receipt),
        context,
    )
}

/// Разбор изменений до выбора исполнителя — там, где объём выбирает исполнителя: у исходников
/// Конфигуратора, у отправки по изменившемуся и у цепочки, которую раннер упорядочивает по
/// объёму. Иначе `None`, и разбирает, как прежде, сам исполнитель. Неверно названный набор
/// тоже даёт `None`: его отказ — дело исполнителя, а разбор до него был бы лишней работой.
fn analysis_before_selection(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
) -> Result<Option<AnalysisByName>, AppError> {
    if config.format != SourceFormat::Designer
        || args.load.is_whole()
        || !config.orders_by_size(Operation::Build)
    {
        return Ok(None);
    }
    let inventory = SourceSetInventory::new(config);
    let Ok(source_sets) = selected_ordered_source_sets(&inventory, args.source_set.as_deref())
    else {
        return Ok(None);
    };
    let contexts = designer_contexts_for_source_sets(&inventory, &source_sets);
    analyze_contexts_by_name(context, &inventory, &contexts, args).map(Some)
}

/// Отказ до работы исполнителя с пустой формой ответа: без формы конверт `--json-message`
/// не печатается.
fn refused_before_work(error: AppError) -> BuildExecutionFailure {
    BuildExecutionFailure::with_payload(
        error,
        BuildResult {
            detection: Default::default(),
            provider: None,
            provider_dispatched: false,
            ok: false,
            steps: vec![],
            duration_ms: 0,
            sessions: None,
        },
    )
}

/// Объём отправки и нужна ли защищённая загрузка расширения. Даже если первый
/// набор идёт частично, расширение дальше в плане определяет исполнителя всей команды.
fn push_scope(
    config: &AppConfig,
    args: &BuildArgs,
    analysis: Option<&AnalysisByName>,
) -> (OperationSize, bool) {
    let default_size = match args.load {
        PushMode::Force => return (OperationSize::Whole, false),
        PushMode::Changes if analysis.is_none() => return (OperationSize::ByChanges, false),
        PushMode::Changes => OperationSize::ByChanges,
        PushMode::Full => OperationSize::Whole,
    };
    let inventory = SourceSetInventory::new(config);
    let Ok(source_sets) = selected_ordered_source_sets(&inventory, args.source_set.as_deref())
    else {
        return (default_size, false);
    };
    let mut whole = args.load.is_whole();
    let mut partial = false;
    let mut extension = false;
    for source_set in source_sets
        .iter()
        .filter(|set| coordinator::loads_into_the_base(set, args.load, analysis))
    {
        extension |= source_set.purpose == crate::config::model::SourceSetPurpose::Extension;
        if let Some(analysis) = analysis {
            match analysis.get(&source_set.name) {
                Some(Ok(outcome))
                    if loads_whole(outcome, inventory.designer_context(&source_set.name)) =>
                {
                    whole = true
                }
                _ => partial = true,
            }
        }
    }
    let size = if whole && !partial {
        OperationSize::Whole
    } else {
        OperationSize::ByChanges
    };
    (size, extension)
}

/// Память о базе у каждого набора, который пойдёт в неё, — до анализа изменений и до
/// платформы; у `--force` проверки нет. Превью называет тот же отказ: ему платформа не
/// нужна. Неверно названный набор здесь пропускается: отказ о нём — дело плана сборки.
fn require_memory(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
) -> Result<(), crate::use_cases::result::UseCaseError> {
    if args.load == PushMode::Force {
        return Ok(());
    }
    let inventory = SourceSetInventory::new(config);
    let Ok(source_sets) = selected_ordered_source_sets(&inventory, args.source_set.as_deref())
    else {
        return Ok(());
    };
    let contexts: Vec<SourceSetContext> = source_sets
        .iter()
        .filter(|source_set| !source_set.purpose.is_external())
        .filter_map(|source_set| inventory.designer_context(&source_set.name).cloned())
        .collect();
    crate::use_cases::exchange_guard::require_memory(
        context,
        config,
        &contexts,
        args.source_set.as_deref(),
    )
}

/// Снимаем признак копии после восстановления памяти всех наборов.
fn forget_copy_after_push(
    config: &AppConfig,
    args: &BuildArgs,
    outcome: UseCaseResult<BuildResult>,
) -> UseCaseResult<BuildResult> {
    let Ok(result) = &outcome else {
        return outcome;
    };
    let loaded = result
        .steps
        .iter()
        .any(|step| step.ok && matches!(step.mode, BuildMode::Full | BuildMode::Partial { .. }));
    if !args.dry_run && loaded {
        if let Some(warning) =
            crate::use_cases::exchange_guard::forget_copied_base_once_every_set_remembers(config)
        {
            tracing::warn!("{warning}");
        }
    }
    outcome
}

fn run_build_selected(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
    provider: Provider,
    analysis: Option<AnalysisByName>,
    early: &mut Option<EarlyAgent>,
) -> UseCaseResult<BuildResult> {
    let started = Instant::now();
    let mut build = context.clone();
    build.extension_targets = Default::default();
    let context = &build;
    let mut result = if config.format == SourceFormat::Edt {
        coordinator::run_build_edt(context, config, args, provider)?
    } else {
        if let Some(error) = validate_designer_supported_matrix(config, provider) {
            return Err(refused_before_work(error));
        }
        match provider {
            Provider::Designer => coordinator::run_build_designer(context, config, args, analysis)?,
            Provider::Ibcmd => coordinator::run_build_ibcmd(context, config, args, analysis)?,
            Provider::Agent => {
                coordinator::run_build_agent(context, config, args, analysis, early.take())?
            }
            other => {
                return Err(refused_before_work(
                    crate::use_cases::unimplemented_provider(Operation::Build, other),
                ));
            }
        }
    };
    append_client_mcp_extension_step(context, config, args, provider, started, &mut result)?;
    Ok(result)
}

/// До запроса поколений `status` проверяет поддержку формата проекта у исполнителя `push`.
pub(crate) fn unsupported_push_executor(config: &AppConfig) -> Option<AppError> {
    let provider = config.selected_provider(Operation::Build);
    match config.format {
        SourceFormat::Designer => validate_designer_supported_matrix(config, provider),
        SourceFormat::Edt => validate_edt_supported_matrix(config, provider),
    }
}

fn validate_designer_supported_matrix(config: &AppConfig, provider: Provider) -> Option<AppError> {
    if config.format == SourceFormat::Designer
        && matches!(
            provider,
            Provider::Designer | Provider::Ibcmd | Provider::Agent
        )
    {
        None
    } else {
        Some(AppError::Validation(
            SUPPORTED_DESIGNER_BUILD_ERROR.to_owned(),
        ))
    }
}

fn validate_edt_supported_matrix(config: &AppConfig, provider: Provider) -> Option<AppError> {
    if config.format == SourceFormat::Edt
        && matches!(provider, Provider::Designer | Provider::Ibcmd)
    {
        None
    } else {
        Some(AppError::Validation(SUPPORTED_EDT_BUILD_ERROR.to_owned()))
    }
}

fn append_client_mcp_extension_step(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
    provider: Provider,
    started: Instant,
    result: &mut BuildResult,
) -> Result<(), BuildExecutionFailure> {
    match tool_extension::prepare_client_mcp_extension(
        context,
        config,
        provider,
        args.load.is_whole(),
        args.dry_run,
        args.apply,
    ) {
        Ok(Some(step)) => {
            log_build_step_timeline(&step);
            result.steps.push(step);
            result.duration_ms = started.elapsed().as_millis() as u64;
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(failure) => {
            result.ok = false;
            log_build_step_timeline(&failure.step);
            result.steps.push(failure.step);
            result.duration_ms = started.elapsed().as_millis() as u64;
            Err(BuildExecutionFailure::with_payload(
                failure.error,
                result.clone(),
            ))
        }
    }
}

fn selected_ordered_source_sets<'a>(
    inventory: &'a SourceSetInventory<'a>,
    source_set_name: Option<&str>,
) -> Result<Vec<&'a SourceSetConfig>, AppError> {
    let selected = source_set_name
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if source_set_name.is_some() && selected.is_none() {
        return Err(AppError::Validation(
            "build source-set requires a non-empty name".to_owned(),
        ));
    }
    inventory.exchange_source_sets(selected)
}

fn designer_contexts_for_source_sets(
    inventory: &SourceSetInventory<'_>,
    source_sets: &[&SourceSetConfig],
) -> Vec<SourceSetContext> {
    inventory
        .designer_contexts()
        .iter()
        .filter(|context| {
            source_sets
                .iter()
                .any(|source_set| source_set.name == context.name())
        })
        .cloned()
        .collect()
}

fn edt_contexts_for_source_sets(
    inventory: &SourceSetInventory<'_>,
    source_sets: &[&SourceSetConfig],
) -> Vec<SourceSetContext> {
    inventory
        .edt_contexts()
        .iter()
        .filter(|context| {
            source_sets
                .iter()
                .any(|source_set| source_set.name == context.name())
        })
        .cloned()
        .collect()
}

fn analyze_contexts_by_name(
    context: &ExecutionContext,
    inventory: &SourceSetInventory<'_>,
    contexts: &[SourceSetContext],
    args: &BuildArgs,
) -> Result<AnalysisByName, AppError> {
    let analyses = inventory.analyze_contexts(context, contexts, args)?;
    if let Some(error) = crate::use_cases::interruption::pending_interruption_error(
        context,
        "during source analysis",
    ) {
        return Err(error);
    }
    Ok(analyses
        .into_iter()
        .map(|analysis| (analysis.context.name().to_owned(), analysis.outcome))
        .collect())
}

/// Шаг EDT: проект набора переводится `1cedtcli` в файлы Конфигуратора в `export_target`.
/// Один на `push` и `make`: `push` кладёт снимок под память выбранной базы (контекст
/// `designer-`), `make` — в свою временную базу. `log_label` начинает имя журнала шага.
pub(crate) enum EdtExportSource<'a> {
    Registered(&'a SourceSetContext),
    ProjectPath(&'a SourceSetContext),
}

impl<'a> From<&'a SourceSetContext> for EdtExportSource<'a> {
    fn from(context: &'a SourceSetContext) -> Self {
        Self::Registered(context)
    }
}

pub(super) fn verify_push_registration(
    context: &ExecutionContext,
    dsl: &EdtDsl<'_>,
    name: &str,
    source: &Path,
) -> Result<(), AppError> {
    use crate::support::path::filesystem_object_identity;
    if context.command() != crate::use_cases::context::CommandName::Build {
        return Ok(());
    }
    let location = dsl.registered_project_location(name)?;
    if let Some(error) = interruption_before_safe_point(context, "EDT project-info".to_owned()) {
        return Err(error);
    }
    let unknown = || {
        AppError::Runtime(format!(
            "EDT project-info could not confirm the directory of project '{name}' for '{}'",
            source.display()
        ))
    };
    let registered = location.ok_or_else(unknown)?;
    let identity = |path: &Path| {
        filesystem_object_identity(path)
            .ok()
            .filter(|id| id.reliable())
            .ok_or_else(unknown)
    };
    if identity(&registered)? != identity(source)? {
        return Err(AppError::Runtime(format!(
            "EDT project '{name}' is registered at a different directory '{}'; expected '{}'",
            registered.display(),
            source.display()
        )));
    }
    Ok(())
}

pub(crate) fn execute_edt_export_step<'a>(
    context: &ExecutionContext,
    config: &AppConfig,
    dsl: &EdtDsl<'_>,
    source_set: &SourceSetConfig,
    source: impl Into<EdtExportSource<'a>>,
    export_target: &Path,
    log_label: &str,
) -> Result<Vec<String>, AppError> {
    collecting_deferrals(|deferrals| {
        if let Some(error) = interruption_before_safe_point(
            context,
            format!("EDT export for source-set '{}'", source_set.name),
        ) {
            return Err(error);
        }
        let source = source.into();
        let project_name = match source {
            EdtExportSource::Registered(edt_context) => {
                let name = resolve_edt_project_name(source_set, edt_context)?;
                verify_push_registration(context, dsl, &name, edt_context.path())?;
                name
            }
            EdtExportSource::ProjectPath(edt_context) => edt_context.path().display().to_string(),
        };
        recreate_directory(export_target).map_err(|error| {
            AppError::Runtime(format!(
                "failed to prepare EDT export directory '{}': {error}",
                export_target.display()
            ))
        })?;
        let export_result = match source {
            EdtExportSource::Registered(_) => dsl.export_project(&project_name, export_target),
            EdtExportSource::ProjectPath(edt_context) => {
                dsl.export_project_path(edt_context.path(), export_target)
            }
        }
        .map_err(AppError::from)?;
        deferrals.note_result("edt_export", &export_result);
        let export_log_path = write_edt_export_log(
            config,
            source_set,
            log_label,
            &project_name,
            export_target,
            &export_result,
        )?;
        ensure_edt_export_success(source_set, &export_result, &export_log_path)?;
        ensure_edt_export_output(
            source_set,
            &project_name,
            export_target,
            &export_result,
            &export_log_path,
        )
    })
    .map(|((), warnings)| warnings)
}

fn write_edt_export_log(
    config: &AppConfig,
    source_set: &SourceSetConfig,
    log_label: &str,
    project_name: &str,
    export_target: &Path,
    result: &crate::platform::result::PlatformCommandResult,
) -> Result<PathBuf, AppError> {
    let log_dir = platform_logs_dir(&config.work_path).map_err(|error| {
        AppError::Runtime(format!("failed to create platform logs dir: {error}"))
    })?;
    let log_path = log_dir.join(format!("{log_label}-{}-edt-export.log", source_set.name));
    let contents = format!(
        "action: edt_export\nsource-set: {}\nproject-name: {project_name}\nexport-target: {}\nexit-code: {}\nstdout:\n{}\nstderr:\n{}\n",
        source_set.name,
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

fn ensure_edt_export_success(
    source_set: &SourceSetConfig,
    result: &crate::platform::result::PlatformCommandResult,
    export_log_path: &Path,
) -> Result<(), AppError> {
    ensure_platform_success("edt_export", source_set, result).map_err(|error| match error {
        AppError::Platform(message) => AppError::Platform(format!(
            "{message}; edt export log path: {}",
            export_log_path.display()
        )),
        other => other,
    })
}

fn ensure_edt_export_output(
    source_set: &SourceSetConfig,
    project_name: &str,
    export_target: &Path,
    result: &crate::platform::result::PlatformCommandResult,
    export_log_path: &Path,
) -> Result<(), AppError> {
    if !edt_export_requires_configuration_xml(source_set) {
        return Ok(());
    }

    let expected = export_target.join("Configuration.xml");
    if expected.is_file() {
        return Ok(());
    }

    let mut details = vec![
        format!(
            "EDT export for source-set '{}' completed with exit code 0 but did not produce required Designer file '{}'",
            source_set.name,
            expected.display()
        ),
        format!("EDT project: '{project_name}'"),
        format!("export target: {}", export_target.display()),
        format!("edt export log path: {}", export_log_path.display()),
    ];
    if !result.process.stdout.trim().is_empty() {
        details.push(format!("stdout: {}", result.process.stdout.trim()));
    }
    if !result.process.stderr.trim().is_empty() {
        details.push(format!("stderr: {}", result.process.stderr.trim()));
    }

    Err(AppError::Platform(details.join("; ")))
}

fn edt_export_requires_configuration_xml(source_set: &SourceSetConfig) -> bool {
    match source_set.purpose {
        crate::config::model::SourceSetPurpose::Configuration
        | crate::config::model::SourceSetPurpose::Extension => true,
        crate::config::model::SourceSetPurpose::ExternalDataProcessors
        | crate::config::model::SourceSetPurpose::ExternalReports => false,
    }
}

fn resolve_edt_project_name(
    source_set: &SourceSetConfig,
    edt_context: &SourceSetContext,
) -> Result<String, AppError> {
    edt_project::read_project_descriptor_from_dir(edt_context.path())
        .map_err(AppError::Validation)?
        .map(|project| project.name)
        .ok_or_else(|| {
            AppError::Validation(format!(
                "EDT source-set '{}' must contain a valid '.project' with projectDescription/name: {}",
                source_set.name,
                edt_context.path().display()
            ))
        })
}

fn recreate_directory(path: &Path) -> std::io::Result<()> {
    remove_storage_path(path)?;
    std::fs::create_dir_all(path)
}

// Принятый waiver: шаг сборки одного набора берёт контекст, конфиг, набор, его
// контекст, номер шага, пути частичной загрузки, фиксацию и исполнителя — десять
// значений без общего владельца. Группировка в структуру — отдельная правка
// оркестрации, её не делают попутно с включением линтера.
#[allow(clippy::too_many_arguments)]
fn execute_source_set_step(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    runner: &dyn ProcessRunner,
    source_set: &SourceSetConfig,
    load_context: &SourceSetContext,
    commit_context: &SourceSetContext,
    step_index: usize,
    partial_paths: Option<&[PathBuf]>,
    commit: &StepCommit,
    apply: ApplyPolicy,
    attempted: &mut bool,
) -> Result<Loaded, AppError> {
    // Отмену, которую отложила критическая команда, шаг отмечает сразу по её исходу, до
    // проверки итога: так её называет и отказ этой команды, и всё, что идёт после, —
    // безопасная точка, следующая команда, фиксация состояния.
    // Версия формата сверяется до запуска платформы: формат новее неё — отказ.
    let format_notice = crate::use_cases::version_file::check_load_format(
        load_context,
        crate::platform::locator::platform_version_of(UtilityType::V8, binary).as_ref(),
    )?;
    let inputs = LoadInputs::selected(context, config, load_context, partial_paths)?;
    crate::use_cases::extension_identity::check_load_target(context, source_set, inputs.root())?;
    let partial_paths = inputs.partial_paths();
    collecting_deferrals(|deferrals| {
        if let Some(error) = interruption_before_safe_point(
            context,
            format!("build load for source-set '{}'", source_set.name),
        ) {
            return Err(error);
        }
        if partial_paths.is_some() {
            log_timeline_stage(
                &source_set.name,
                ProgressPhase::Load,
                "[Конфигуратор] Загрузка изменений в базу",
                TimelineStageStatus::Running,
            );
        } else {
            log_timeline_stage(
                &source_set.name,
                ProgressPhase::Load,
                "[Конфигуратор] Загрузка в базу",
                TimelineStageStatus::Running,
            );
        }
        let mut load = |list: Option<&Path>| -> Result<(), AppError> {
            let designer = build_designer_dsl(
                context,
                config,
                binary,
                runner,
                &source_set.name,
                step_index,
                "load",
                InterruptionSafetyClass::CriticalNonAbortable,
            )?;
            let extension = extension_name(context, config, source_set)?;
            *attempted = true;
            let reply =
                designer.load_config_from_files(inputs.root(), list, extension.as_deref())?;
            deferrals.note_result("load", &reply.command);
            if let Some(refusal) = crate::use_cases::apply::sessions::batch_designer_refusal(
                context,
                config,
                reply.login_failure,
            ) {
                // Отказ при входе исключает запись. Сохраняем прежнее поколение.
                *attempted = false;
                return Err(refusal);
            }
            ensure_platform_success("load", source_set, &reply.command).map_err(|error| {
                crate::use_cases::apply::sessions::designer_busy_at_load(context, config, error)
            })
        };
        if let Some(paths) = partial_paths {
            let list_file = partial_list_file(&config.work_path).map_err(|error| {
                AppError::Runtime(format!("failed to create partial list file: {error}"))
            })?;
            let list_file = write_partial_load_list_or_preserve(paths, inputs.root(), list_file)?;
            if let Err(error) = load(Some(&list_file)) {
                let partial_list = preserve_partial_load_list(list_file);
                return Err(attach_partial_load_list_path(error, partial_list));
            }
        } else {
            load(None)?;
        }

        let apply = settle_apply(
            context,
            config,
            apply,
            commit_context,
            || read_designer_generation(context, config, binary, runner, source_set, step_index),
            || {
                crate::use_cases::apply::act::apply(
                    context,
                    config,
                    crate::use_cases::apply::act::Applier::Designer {
                        binary,
                        runner,
                        log_file: designer_log_file(
                            config,
                            &source_set.name,
                            step_index,
                            "update",
                        )?,
                    },
                    &apply_subject(
                        source_set,
                        extension_name(context, config, source_set)?.as_deref(),
                    ),
                    deferrals,
                )
            },
        );

        // Без применения память исходников фиксирует координатор — только вместе с записью
        // поколения `applied: false` (`remember_unapplied`).
        if apply.applied() {
            commit_step_state(context, commit_context, &config.work_path, commit)?;
        }
        Ok(apply)
    })
    .map(|(apply, mut warnings)| {
        warnings.extend(format_notice);
        Loaded { warnings, apply }
    })
}

/// Оба наблюдения делает один и тот же исполнитель для одного набора. Поколение до
/// загрузки здесь бесполезно: сама загрузка могла его изменить.
fn settle_apply(
    context: &ExecutionContext,
    config: &AppConfig,
    policy: ApplyPolicy,
    set: &SourceSetContext,
    mut read: impl FnMut() -> Result<Option<String>, AppError>,
    apply: impl FnOnce() -> Result<(), AppError>,
) -> AfterLoad {
    use crate::use_cases::exchange_guard::{changed_before_apply, GenerationGate};
    if policy != ApplyPolicy::Apply {
        return AfterLoad::Deferred;
    }
    if GenerationGate::generation_after_load_decides(set) {
        let mut observe = || match read() {
            Err(error) if error.cancellation().is_some() => Err(error),
            Err(error) => {
                debug!(%error, "the generation before apply is not known");
                Ok(None)
            }
            answer => answer,
        };
        match observe().and_then(|loaded| observe().map(|current| loaded.zip(current))) {
            Ok(Some((loaded, current))) if loaded != current => {
                return AfterLoad::Stopped {
                    error: changed_before_apply(context, config, set.name(), &loaded, current),
                    loaded: Some(loaded),
                };
            }
            Err(error) => {
                return AfterLoad::Stopped {
                    loaded: None,
                    error,
                }
            }
            Ok(_) => {}
        }
    }
    match apply() {
        Ok(()) => AfterLoad::Applied,
        Err(error) => AfterLoad::Failed(error),
    }
}

fn write_partial_load_list_or_preserve(
    paths: &[PathBuf],
    source_root: &Path,
    list_file: NamedTempFile,
) -> Result<TempPath, AppError> {
    // Designer on Windows rejects a list with a concurrent writer. Retain only
    // its cleanup path; write_list_file closes its own writer before returning.
    let list_file = list_file.into_temp_path();
    match partial_load::write_list_file(paths, source_root, &list_file) {
        Ok(()) => Ok(list_file),
        Err(error) => {
            let partial_list = preserve_partial_load_list(list_file);
            Err(attach_partial_load_list_path(
                AppError::Runtime(format!("failed to write partial load list: {error}")),
                partial_list,
            ))
        }
    }
}

fn preserve_partial_load_list(list_file: TempPath) -> Result<PathBuf, String> {
    let original_path = list_file.to_path_buf();
    list_file.keep().map_err(|error| {
        format!(
            "failed to preserve partial load list '{}': {}",
            original_path.display(),
            error.error
        )
    })
}

fn attach_partial_load_list_path(
    error: AppError,
    partial_list: Result<PathBuf, String>,
) -> AppError {
    let detail = match partial_list {
        Ok(path) => format!("partial load list path: {}", path.display()),
        Err(message) => message,
    };

    match error {
        AppError::Platform(message) => AppError::Platform(format!("{message}; {detail}")),
        other => other.with_context(detail),
    }
}

// Принятый waiver: ibcmd-вариант того же шага и по тем же причинам, что и выше.
#[allow(clippy::too_many_arguments)]
fn execute_source_set_step_ibcmd(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    runner: &dyn ProcessRunner,
    source_set: &SourceSetConfig,
    load_context: &SourceSetContext,
    commit_context: &SourceSetContext,
    partial_paths: Option<&[PathBuf]>,
    commit: &StepCommit,
    apply: ApplyPolicy,
    attempted: &mut bool,
) -> Result<Loaded, AppError> {
    // Версия формата сверяется до запуска платформы: формат новее неё — отказ.
    let format_notice = crate::use_cases::version_file::check_load_format(
        load_context,
        crate::platform::locator::platform_version_of(UtilityType::Ibcmd, binary).as_ref(),
    )?;
    let inputs = LoadInputs::selected(context, config, load_context, partial_paths)?;
    crate::use_cases::extension_identity::check_load_target(context, source_set, inputs.root())?;
    let partial_paths = inputs.partial_paths();
    collecting_deferrals(|deferrals| {
        if let Some(error) = interruption_before_safe_point(
            context,
            format!("ibcmd import for source-set '{}'", source_set.name),
        ) {
            return Err(error);
        }
        if partial_paths.is_some() {
            debug!(
                source_set = source_set.name.as_str(),
                "loading partial changes into infobase with ibcmd"
            );
        } else {
            debug!(
                source_set = source_set.name.as_str(),
                "loading source set into infobase with ibcmd"
            );
        }

        let import_dsl = build_ibcmd_dsl(
            context,
            config,
            binary,
            runner,
            InterruptionSafetyClass::CriticalNonAbortable,
        )?;
        let resolved_extension = extension_name(context, config, source_set)?;
        let extension = resolved_extension.as_deref();
        let load_result = if let Some(paths) = partial_paths {
            let rel_paths =
                partial_load::relative_paths(paths, inputs.root()).map_err(|error| {
                    AppError::Runtime(format!("failed to convert partial paths: {error}"))
                })?;
            log_timeline_stage(
                &source_set.name,
                ProgressPhase::Load,
                "[ibcmd] Загрузка изменений в базу",
                TimelineStageStatus::Running,
            );
            *attempted = true;
            import_dsl
                .config_import_partial(inputs.root(), &rel_paths, extension)
                .map_err(map_ibcmd_error)?
        } else {
            log_timeline_stage(
                &source_set.name,
                ProgressPhase::Load,
                "[ibcmd] Загрузка в базу",
                TimelineStageStatus::Running,
            );
            *attempted = true;
            import_dsl
                .config_import_full(inputs.root(), extension)
                .map_err(map_ibcmd_error)?
        };
        deferrals.note_result("ibcmd_import", &load_result);
        ensure_platform_success("load", source_set, &load_result).map_err(|error| {
            crate::use_cases::apply::sessions::designer_busy_at_load(context, config, error)
        })?;

        let apply = settle_apply(
            context,
            config,
            apply,
            commit_context,
            || read_ibcmd_generation(context, config, binary, runner, source_set),
            || {
                crate::use_cases::apply::act::apply(
                    context,
                    config,
                    crate::use_cases::apply::act::Applier::Ibcmd { binary, runner },
                    &apply_subject(
                        source_set,
                        extension_name(context, config, source_set)?.as_deref(),
                    ),
                    deferrals,
                )
            },
        );

        // Без применения память исходников фиксирует координатор — только вместе с записью
        // поколения `applied: false` (`remember_unapplied`).
        if apply.applied() {
            commit_step_state(context, commit_context, &config.work_path, commit)?;
        }
        Ok(apply)
    })
    .map(|(apply, mut warnings)| {
        warnings.extend(format_notice);
        Loaded { warnings, apply }
    })
}

#[cfg(test)]
mod tests {
    use super::{run_build, BUILD_COMMAND};
    use crate::change_detection::hash_storage::{commits_of, HashStorage, FILES_MTIME};
    use crate::change_detection::source_sets::SourceSetsService;
    use crate::config::model::{
        AppConfig, PlatformToolConfig, SourceFormat, SourceSetConfig, SourceSetPurpose,
        TestsConfig, ToolExtensionArtifactConfig, ToolExtensionConfig, ToolExtensionInput,
        ToolExtensionSourceConfig, ToolsConfig,
    };
    use crate::domain::build::BuildMode;
    #[cfg(unix)]
    use crate::platform::process::HeldCommand;
    #[cfg(unix)]
    use crate::support::error::CancelledAt;
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use crate::use_cases::request::{BuildRequest as BuildArgs, PushMode};
    use crate::use_cases::result::UseCaseErrorKind;
    use std::fs;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    /// Отмена, замеченная при чтении поколения после загрузки, останавливает шаг у всех
    /// исполнителей одинаково: и у `ibcmd` и EDT (`guarded_load`), не только у Конфигуратора
    /// и агента. Запись поколения стирается, и ответ это называет.
    #[test]
    fn a_cancellation_while_reading_the_generation_after_a_load_stops_the_step() {
        use crate::domain::capability::Provider;
        use crate::domain::status::GenerationAfter;
        use crate::use_cases::agent_session::{GenerationLedger, Recorded};
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        create_source_tree(&base);
        let config = build_config(
            &base,
            &dir.path().join("work"),
            &dir.path().join("1cv8"),
            SourceFormat::Designer,
            Default::default(),
        );
        let set = SourceSetsService::new(&config)
            .designer_contexts()
            .into_iter()
            .find(|set| set.name() == "main")
            .expect("main");
        let ledger = GenerationLedger::of(&set).expect("ledger");
        ledger
            .record(Provider::Ibcmd, &"1".repeat(40), GenerationAfter::Build)
            .expect("record");
        let context = ExecutionContext::cli(CommandName::Build);
        let gate = crate::use_cases::exchange_guard::GenerationGate::new(
            &context,
            &config,
            PushMode::Changes,
        );

        // Отмена в каждом из новых чтений также останавливает уже удачную загрузку.
        for cancel_at in [1, 2] {
            let mut calls = 0;
            let loaded = super::coordinator::guarded_load(
                &gate,
                &set,
                Provider::Ibcmd,
                || Ok(Some("1".repeat(40))),
                |attempted| {
                    *attempted = true;
                    let apply = super::settle_apply(
                        &context,
                        &config,
                        super::ApplyPolicy::Apply,
                        &set,
                        || {
                            calls += 1;
                            if calls == cancel_at {
                                Err(crate::support::error::AppError::Cancelled {
                                    message: "stopped".to_owned(),
                                    at: crate::support::error::CancelledAt::Work,
                                })
                            } else {
                                Ok(Some("2".repeat(40)))
                            }
                        },
                        || panic!("apply after cancellation"),
                    );
                    Ok(super::Loaded {
                        warnings: Vec::new(),
                        apply,
                    })
                },
                || panic!("commit after cancellation"),
            )
            .expect("load succeeded");
            let error = super::coordinator::settle_loaded(
                &context,
                set.name(),
                loaded.warnings,
                loaded.apply,
            )
            .expect_err("the cancellation stops apply");
            assert!(error.cancellation().is_some(), "{error}");
            assert!(
                error.to_string().contains("previous record is erased"),
                "{error}"
            );
            assert_eq!(calls, cancel_at);
            assert_eq!(ledger.read(), Recorded::Nothing);
            ledger
                .record(Provider::Ibcmd, &"1".repeat(40), GenerationAfter::Build)
                .expect("record");
        }

        let error = super::coordinator::generation_after_load(
            &gate,
            &set,
            Provider::Ibcmd,
            vec!["loaded".to_owned()],
            &super::AfterLoad::Applied,
            || {
                Err(crate::support::error::AppError::Cancelled {
                    message: "stopped".to_owned(),
                    at: crate::support::error::CancelledAt::Work,
                })
            },
        )
        .expect_err("a cancellation stops the step");

        assert!(error.cancellation().is_some(), "{error}");
        assert!(
            error.to_string().contains("previous record is erased"),
            "{error}"
        );
        assert_eq!(ledger.read(), Recorded::Nothing);
    }

    #[test]
    fn a_generation_conflict_survives_a_failure_to_remember_the_loaded_sources() {
        use crate::domain::capability::Provider;
        use crate::support::error::AppError;
        use crate::use_cases::exchange_guard::GenerationGate;
        use crate::use_cases::result::UseCaseError;
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        create_source_tree(&base);
        let config = build_config(
            &base,
            &dir.path().join("work"),
            &dir.path().join("1cv8"),
            SourceFormat::Designer,
            Default::default(),
        );
        let sets = SourceSetsService::new(&config).designer_contexts();
        let set = &sets[0];
        let context = ExecutionContext::cli(CommandName::Build);
        let gate = GenerationGate::new(&context, &config, PushMode::Force);
        let mut tokens = ["1".repeat(40), "2".repeat(40)].into_iter();
        let loaded = super::coordinator::guarded_load(
            &gate,
            set,
            Provider::Designer,
            || panic!("no other reads on forced conflict"),
            |attempted| {
                *attempted = true;
                let apply = super::settle_apply(
                    &context,
                    &config,
                    super::ApplyPolicy::Apply,
                    set,
                    || Ok(tokens.next()),
                    || panic!("apply after conflict"),
                );
                Ok(super::Loaded {
                    warnings: Vec::new(),
                    apply,
                })
            },
            || Err(AppError::Runtime("test commit failed".to_owned())),
        )
        .expect("load succeeded");
        let error = UseCaseError::from(
            super::coordinator::settle_loaded(&context, set.name(), loaded.warnings, loaded.apply)
                .expect_err("the conflict stops apply"),
        );
        assert_eq!(error.kind(), UseCaseErrorKind::NonFastForward);
        assert!(error.message().contains("test commit failed"), "{error:?}");
        let generations = error.generations().expect("both tokens");
        assert_eq!(generations.local, "1".repeat(40));
        assert_eq!(generations.base, "2".repeat(40));
    }

    #[test]
    fn designer_login_refusal_preserves_pending_generation_for_full_and_partial_loads() {
        use crate::domain::{capability::Provider, status::GenerationAfter};
        use crate::platform::process::{
            ProcessError, ProcessExecutionPolicy, ProcessRequest, ProcessResult, ProcessRunner,
            SpawnResult, WorkGiven,
        };
        use crate::use_cases::agent_session::{ApplyMark, GenerationLedger, Recorded};
        use crate::use_cases::result::UseCaseError;

        struct RejectLoad(&'static str, bool);
        impl ProcessRunner for RejectLoad {
            fn run_with_policy(
                &self,
                request: &ProcessRequest,
                policy: &ProcessExecutionPolicy,
            ) -> Result<ProcessResult, ProcessError> {
                assert!(request.args.iter().any(|arg| arg == "/LoadConfigFromFiles"));
                for key in ["-partial", "-listFile"] {
                    assert_eq!(request.args.iter().any(|arg| arg == key), self.1);
                }
                policy.mark_started_for_test();
                let log = request
                    .args
                    .windows(2)
                    .find(|args| args[0] == "/Out")
                    .expect("log");
                fs::write(&log[1], self.0).expect("write log");
                Ok(ProcessResult {
                    exit_code: 1,
                    stdout: self.0.into(),
                    stderr: self.0.into(),
                    interruption: None,
                })
            }

            fn spawn(
                &self,
                _: &ProcessRequest,
                _: &WorkGiven,
            ) -> Result<SpawnResult, ProcessError> {
                panic!("unexpected background command")
            }
        }

        let dir = tempdir().unwrap();
        let base = dir.path().join("base");

        let binary = dir.path().join("1cv8");
        let mut config = build_config(
            &base,
            &dir.path().join("work"),
            &binary,
            SourceFormat::Designer,
            Default::default(),
        );
        config.infobase = crate::config::model::InfobaseConfig::file("Srvr=host;Ref=ib");
        config.infobase.unlock_code = Some("Конфигуратор".to_owned());
        config.infobase.password = Some("блокировки".to_owned());
        let set = &SourceSetsService::new(&config).designer_contexts()[0];
        let ledger = GenerationLedger::of(set).expect("ledger");
        let context = ExecutionContext::cli(CommandName::Build);
        let gate = crate::use_cases::exchange_guard::GenerationGate::new(
            &context,
            &config,
            PushMode::Force,
        );
        ledger
            .record_as(
                Provider::Designer,
                &"1".repeat(40),
                GenerationAfter::Build,
                ApplyMark::Unapplied,
            )
            .expect("record");
        let pending = ledger.read();
        let root = set.path();
        let module = root.join("CommonModules/Tools/Ext/Module.bsl");
        fs::create_dir_all(module.parent().unwrap()).unwrap();
        fs::write(root.join("Configuration.xml"), "<MetaDataObject><Configuration><ChildObjects><CommonModule>Tools</CommonModule></ChildObjects></Configuration></MetaDataObject>").unwrap();
        fs::write(root.join("CommonModules/Tools.xml"), "owner").unwrap();
        fs::write(&module, "A0").unwrap();
        crate::change_detection::analyzer::rescan_and_commit_full(set, &config.work_path).unwrap();
        fs::write(&module, "A1").unwrap();
        crate::use_cases::source_changes::analyze(
            &context,
            std::slice::from_ref(set),
            &config.work_path,
            None,
            true,
        )
        .unwrap();
        let paths = [module];
        let load = |reply, partial: Option<&[PathBuf]>| {
            let failure = super::coordinator::guarded_load(
                &gate,
                set,
                Provider::Designer,
                || Ok(None),
                |attempted| {
                    super::execute_source_set_step(
                        &context,
                        &config,
                        &binary,
                        &RejectLoad(reply, partial.is_some()),
                        &config.source_sets[0],
                        set,
                        set,
                        0,
                        partial,
                        &super::StepCommit::Selected,
                        super::ApplyPolicy::Defer,
                        attempted,
                    )
                },
                || panic!("unexpected commit"),
            );
            UseCaseError::from(failure.err().expect("refused"))
        };
        let busy = "Ошибка блокировки информационной базы для конфигурирования.\nВозможно, информационная база уже открыта Конфигуратором.\nС этой информационной базой уже работает конфигуратор:\nкомпьютер: private-host, сеанс: 1, начат: test, приложение: Конфигуратор";
        for partial in [None, Some(paths.as_slice())] {
            let failure = load(busy, partial);
            assert_eq!(
                failure.kind(),
                UseCaseErrorKind::InfobaseDesignerBusy,
                "{failure:?}"
            );
            assert!(!failure.message().contains("private-host"));
            assert_eq!(
                failure.message().contains("partial load list path"),
                partial.is_some()
            );
            assert_eq!(ledger.read(), pending);
            assert!(gate.failed_load_note().is_empty());
        }
        let other = load("Ошибка загрузки Конфигуратор блокировки", None);
        assert_ne!(other.kind(), UseCaseErrorKind::InfobaseDesignerBusy);
        assert!(other.message().contains("Ошибка загрузки"));
        assert!(!other.message().contains("Конфигуратор"));
        assert!(!other.message().contains("блокировки"));
        assert!(
            matches!(ledger.read(), Recorded::Ours(record) if record.after == GenerationAfter::FailedBuild)
        );
    }

    #[test]
    fn preparation_refusals_preserve_the_pending_generation_until_dispatch() {
        use crate::domain::{capability::Provider, status::GenerationAfter};
        use crate::support::error::{AppError, CancelledAt};
        use crate::use_cases::agent_session::{ApplyMark, GenerationLedger, Recorded};

        let dir = tempdir().unwrap();
        let base = dir.path().join("base");
        create_source_tree(&base);
        let config = build_config(
            &base,
            &dir.path().join("work"),
            &dir.path().join("1cv8"),
            SourceFormat::Designer,
            Default::default(),
        );
        let set = &SourceSetsService::new(&config).designer_contexts()[0];
        let ledger = GenerationLedger::of(set).unwrap();
        let context = ExecutionContext::cli(CommandName::Build);
        let gate = crate::use_cases::exchange_guard::GenerationGate::new(
            &context,
            &config,
            PushMode::Force,
        );
        ledger
            .record_as(
                Provider::Ibcmd,
                &"2".repeat(40),
                GenerationAfter::Build,
                ApplyMark::Unapplied,
            )
            .unwrap();
        let pending = ledger.read();
        assert!(
            matches!(&pending, Recorded::Ours(record) if record.mark() == ApplyMark::Unapplied)
        );
        for error in [
            AppError::Validation("source root changed".into()),
            AppError::Cancelled {
                message: "preparing files".into(),
                at: CancelledAt::Boundary,
            },
        ] {
            let failure = super::coordinator::guarded_load(
                &gate,
                set,
                Provider::Ibcmd,
                || Ok(None),
                |_| Err(error),
                || panic!("no commit"),
            );
            assert!(matches!(
                failure,
                Err(AppError::Validation(_) | AppError::Cancelled { .. })
            ));
            assert_eq!(ledger.read(), pending);
            assert!(gate.failed_load_note().is_empty());
        }
    }

    /// Загрузка спрашивает поколение после себя, только когда ответ что-то решает (#637): у
    /// набора с журналом поколений ответ записывается
    /// (`INV.USE-CASES.A-LOAD-RECORDS-ITS-GENERATION-OR-ERASES-THE-RECORD`), у набора без
    /// журнала — исполнителю без восстановления файла версий — второй запрос не уходит.
    #[test]
    fn a_load_asks_the_generation_after_itself_only_when_the_answer_decides_something() {
        use crate::domain::capability::Provider;
        use crate::use_cases::agent_session::{GenerationLedger, Recorded};
        use std::cell::Cell;
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        create_source_tree(&base);
        let config = build_config(
            &base,
            &dir.path().join("work"),
            &dir.path().join("1cv8"),
            SourceFormat::Designer,
            Default::default(),
        );
        let remembered = SourceSetsService::new(&config)
            .designer_contexts()
            .into_iter()
            .find(|set| set.name() == "main")
            .expect("main");
        let unremembered = remembered.clone().without_memory();
        let context = ExecutionContext::cli(CommandName::Build);
        let applied = super::settle_apply(
            &context,
            &config,
            super::ApplyPolicy::Apply,
            &unremembered,
            || panic!("no generation reads without a ledger"),
            || Ok(()),
        );
        assert!(applied.applied());
        let gate = crate::use_cases::exchange_guard::GenerationGate::new(
            &context,
            &config,
            PushMode::Changes,
        );
        let token = "2".repeat(40);

        for (set, asked) in [(&unremembered, 0), (&remembered, 1)] {
            let reads = Cell::new(0);
            super::coordinator::guarded_load(
                &gate,
                set,
                Provider::Ibcmd,
                || {
                    reads.set(reads.get() + 1);
                    Ok(Some(token.clone()))
                },
                |_| {
                    Ok(super::helpers::Loaded {
                        warnings: Vec::new(),
                        apply: super::helpers::AfterLoad::Applied,
                    })
                },
                || Ok(()),
            )
            .expect("load");
            assert_eq!(reads.get(), asked, "{}", set.name());
        }
        let Recorded::Ours(record) = GenerationLedger::of(&remembered).expect("ledger").read()
        else {
            panic!("the generation after the load was not recorded");
        };
        assert_eq!(record.token, token);
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    /// Поколение, которым отвечают поддельные утилиты `*_answering`: то же, что пишет
    /// `remember_unknown_sets`, — сверка перед загрузкой проходит.
    #[cfg(unix)]
    const ZERO_GENERATION: &str = "0000000000000000000000000000000000000000";

    /// Конфигуратор, который отвечает поколением, и отказывает на `fail_pattern`.
    #[cfg(unix)]
    fn write_designer_script_answering(path: &Path, calls_log: &Path, fail_pattern: Option<&str>) {
        let fail = fail_pattern
            .map(|pattern| {
                format!("if printf '%s' \"$args\" | grep -F -q -- '{pattern}'; then exit 17; fi\n")
            })
            .unwrap_or_default();
        write_designer_script_with(
            path,
            calls_log,
            &format!(
                "{fail}case \"$args\" in *GetConfigGenerationID*) printf '{ZERO_GENERATION}' > \"$out\" ;; esac"
            ),
        );
    }

    /// `ibcmd`, который отвечает поколением, и отказывает на `fail_pattern`.
    #[cfg(unix)]
    fn write_ibcmd_script_answering(path: &Path, calls_log: &Path, fail_pattern: Option<&str>) {
        let fail = fail_pattern
            .map(|pattern| {
                format!("if printf '%s' \"$args\" | grep -F -q -- '{pattern}'; then exit 17; fi\n")
            })
            .unwrap_or_default();
        write_ibcmd_script_with(
            path,
            calls_log,
            &format!("{fail}case \"$args\" in *generation-id*) echo '{ZERO_GENERATION}' ;; esac"),
        );
    }

    #[cfg(unix)]
    fn write_designer_script(path: &Path, calls_log: &Path, fail_pattern: Option<&str>) {
        let pattern_branch = fail_pattern
            .map(|pattern| {
                format!(
                    "if printf '%s' \"$args\" | grep -F -q -- '{}'; then exit 17; fi",
                    pattern
                )
            })
            .unwrap_or_default();
        write_designer_script_with(path, calls_log, &pattern_branch);
    }

    #[cfg(unix)]
    fn write_designer_script_with(path: &Path, calls_log: &Path, branch: &str) {
        let body = format!(
            "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$out\" ]; then printf 'designer log for %s\\n' \"$args\" > \"$out\"; fi\nprintf '%s\\n' \"$args\" >> \"{}\"\n{}\nexit 0",
            calls_log.display(),
            branch
        );

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create dirs");
        }
        let body = body.replace("exit 0", "case \"$*\" in *DumpDBCfgList*) printf 'ext\\nclient_mcp\\n' > \"$out\" ;; esac\nexit 0");
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(path);
    }

    #[cfg(unix)]
    fn write_ibcmd_script(path: &Path, calls_log: &Path, fail_pattern: Option<&str>) {
        let pattern_branch = fail_pattern
            .map(|pattern| {
                format!(
                    "if printf '%s' \"$args\" | grep -F -q -- '{}'; then exit 17; fi",
                    pattern
                )
            })
            .unwrap_or_default();
        write_ibcmd_script_with(path, calls_log, &pattern_branch);
    }

    #[cfg(unix)]
    fn write_ibcmd_script_with(path: &Path, calls_log: &Path, branch: &str) {
        let body = format!(
            "args=\"$*\"\nprintf '%s\\n' \"$args\" >> \"{}\"\n{}\nexit 0",
            calls_log.display(),
            branch
        );
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create dirs");
        }
        let body = body.replace(
            "exit 0",
            r#"case "$*" in *'extension list'*) cat <<'INVENTORY'
name : "ext"
version :
active : yes
purpose : add-on
safe-mode : yes
security-profile-name :
unsafe-action-protection : yes
used-in-distributed-infobase : no
scope : infobase
hash-sum : "AAAAAAAAAAAAAAAAAAAAAAAAAAA="

name : "client_mcp"
version :
active : yes
purpose : add-on
safe-mode : yes
security-profile-name :
unsafe-action-protection : yes
used-in-distributed-infobase : no
scope : infobase
hash-sum : "AAAAAAAAAAAAAAAAAAAAAAAAAAA="
INVENTORY
;; esac
exit 0"#,
        );
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(path);
    }

    #[cfg(unix)]
    fn create_edt_extension(base: &Path) {
        let dir = base.join("exts/client-mcp/src/Configuration");
        fs::create_dir_all(&dir).expect("ext dir");
        fs::write(
            dir.join("Configuration.mdo"),
            "<Configuration><name>client_mcp</name></Configuration>",
        )
        .unwrap();
    }

    #[cfg(unix)]
    fn write_edt_fixture(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let script = r#"#!/bin/sh
if [ "$4" = project-info ]; then
  case "$5" in
    client_mcp) dir=exts/client-mcp ;;
    client-mcp-project) dir=tool-client-mcp ;;
    'Processor One') dir=processors/ProcessorOne ;;
    *) dir="$5" ;;
  esac
  printf 'Name %s\nLocation %s\n' "$5" "$(dirname "$0")/../base/$dir"
  exit 0
fi
"#;
        fs::write(path, format!("{script}{body}\n")).unwrap();
        make_executable(path);
    }

    #[cfg(unix)]
    fn write_edt_script(path: &Path, calls_log: &Path, fail_pattern: Option<&str>) {
        let pattern_branch = fail_pattern
            .map(|pattern| {
                format!(
                    "if printf '%s' \"$args\" | grep -F -q -- '{}'; then exit 19; fi",
                    pattern
                )
            })
            .unwrap_or_default();
        let body = format!(
            "args=\"$*\"\nproject=\"\"\ntarget=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--project-name\" ]; then project=\"$arg\"; fi\n  if [ \"$prev\" = \"--configuration-files\" ]; then target=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$target\" ]; then mkdir -p \"$target\"; printf 'exported from %s\\n' \"$project\" > \"$target/exported.txt\"; printf '<Configuration />\\n' > \"$target/Configuration.xml\"; fi\nprintf '%s\\n' \"$args\" >> \"{}\"\n{}\nexit 0",
            calls_log.display(),
            pattern_branch
        );

        write_edt_fixture(path, &body);
    }

    #[cfg(unix)]
    fn write_edt_script_without_configuration(path: &Path, calls_log: &Path) {
        let body = format!(
            "args=\"$*\"\ntarget=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--configuration-files\" ]; then target=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$target\" ]; then mkdir -p \"$target\"; printf 'diagnostic marker\\n' > \"$target/exported.txt\"; fi\nprintf 'edt stdout detail\\n'\nprintf 'edt stderr detail\\n' >&2\nprintf '%s\\n' \"$args\" >> \"{}\"\nexit 0",
            calls_log.display()
        );

        write_edt_fixture(path, &body);
    }

    #[cfg(unix)]
    fn write_edt_external_processor_script(path: &Path, calls_log: &Path) {
        let body = format!(
            "args=\"$*\"\ntarget=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--configuration-files\" ]; then target=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$target\" ]; then mkdir -p \"$target\"; printf '<ExternalDataProcessor><Properties><Name>Processor One</Name></Properties></ExternalDataProcessor>\\n' > \"$target/Processor One.xml\"; fi\nprintf '%s\\n' \"$args\" >> \"{}\"\nexit 0",
            calls_log.display()
        );

        write_edt_fixture(path, &body);
    }

    #[cfg(unix)]
    fn write_interactive_edt_script(path: &Path, calls_log: &Path) {
        let body = format!(
            "set -eu\n\
             prompt() {{ printf '1C:EDT>'; }}\n\
             current_dir=\"\"\n\
             prev=\"\"\n\
             for arg in \"$@\"; do\n\
               if [ \"$prev\" = \"-data\" ]; then current_dir=\"$arg\"; fi\n\
               prev=\"$arg\"\n\
             done\n\
             printf 'START\\n' >> '{}'\n\
             trap 'printf \"EXIT\\\\n\" >> \"{}\"' EXIT\n\
             prompt\n\
             while IFS= read -r line; do\n\
               printf '%s\\n' \"$line\" >> '{}'\n\
               eval \"set -- $line\"\n\
               cmd=\"${{1:-}}\"\n\
               if [ \"$#\" -gt 0 ]; then shift; fi\n\
               case \"$cmd\" in\n\
                 cd)\n\
                   if [ \"$#\" -eq 0 ]; then\n\
                     printf '%s\\n' \"$current_dir\"\n\
                   else\n\
                     current_dir=\"$1\"\n\
                   fi\n\
                   prompt\n\
                   ;;\n\
                 project-info)\n\
                   printf 'Name %s\\nLocation %s\\n' \"$1\" \"$(dirname \"$0\")/../base/$1\"\n\
                   prompt\n\
                   ;;\n\
                 export)\n\
                   project=\"\"\n\
                   target=\"\"\n\
                   prev=\"\"\n\
                   for arg in \"$@\"; do\n\
                     if [ \"$prev\" = \"--project-name\" ]; then project=\"$arg\"; fi\n\
                     if [ \"$prev\" = \"--configuration-files\" ]; then target=\"$arg\"; fi\n\
                     prev=\"$arg\"\n\
                   done\n\
                   if [ -n \"$target\" ]; then mkdir -p \"$target\"; printf 'exported from %s\\n' \"$project\" > \"$target/exported.txt\"; printf '<Configuration />\\n' > \"$target/Configuration.xml\"; fi\n\
                   prompt\n\
                   ;;\n\
                 *)\n\
                   printf 'unknown:%s\\n' \"$line\"\n\
                   prompt\n\
                   ;;\n\
               esac\n\
             done\n",
            calls_log.display(),
            calls_log.display(),
            calls_log.display()
        );

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create dirs");
        }
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(path);
    }

    fn build_config(
        base_path: &Path,
        work_path: &Path,
        platform_path: &Path,
        format: SourceFormat,
        providers: std::collections::BTreeMap<
            crate::domain::capability::Operation,
            crate::domain::capability::Provider,
        >,
    ) -> AppConfig {
        // Без ключей тесты грузят Конфигуратором: агент, первый в цепочке умолчаний, здесь
        // не поднимается.
        let providers = if providers.is_empty() {
            [(
                crate::domain::capability::Operation::Build,
                crate::domain::capability::Provider::Designer,
            )]
            .into()
        } else {
            providers
        };
        AppConfig {
            local_path: base_path.join(".local"),
            base_path: base_path.to_path_buf(),
            work_path: work_path.to_path_buf(),
            format,
            providers,
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: Some("origin".to_owned()),
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "main".to_owned(),
                    purpose: SourceSetPurpose::Configuration,
                    path: PathBuf::from("main"),
                },
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "ext".to_owned(),
                    purpose: SourceSetPurpose::Extension,
                    path: PathBuf::from("ext"),
                },
            ],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: Some(platform_path.to_path_buf()),
                    strict: false,
                    version: None,
                },
                ..ToolsConfig::default()
            },
            tests: TestsConfig::default(),
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_managed_agent_refusal_distinguishes_a_held_designer_lock() {
        use crate::platform::agent::AgentError;
        use crate::platform::file_base_hold::DESIGNER_FILE;
        use crate::support::error::{AppError, EnvironmentLayer};
        use crate::use_cases::result::UseCaseError;
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let base = root.join("ib");
        fs::create_dir(&base).expect("infobase directory");
        let lock = base.join(DESIGNER_FILE);
        fs::write(&lock, "").expect("Designer lock file");
        let config = AppConfig {
            infobase: crate::config::model::InfobaseConfig::file("File=ib"),
            ..build_config(
                root,
                &root.join("work"),
                root,
                SourceFormat::Designer,
                Default::default(),
            )
        };
        let context = ExecutionContext::cli(CommandName::Build);
        let rejected = || {
            AppError::from(AgentError::AuthenticationRejected {
                endpoint: "127.0.0.1:1543".to_owned(),
                user: "Synthetic".to_owned(),
            })
        };
        let loader = super::agent::AgentLoader::new(&config, None);
        let designer = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&lock)
            .expect("exclusive Designer handle");

        let refused = UseCaseError::from(loader.opening_refusal(&context, &config, rejected()));
        assert_eq!(refused.kind(), UseCaseErrorKind::InfobaseDesignerBusy);
        let sessions = refused.sessions().expect("session evidence");
        assert!(!sessions.terminable);
        assert!(sessions.list.is_none());

        let other = AppError::environment_at(EnvironmentLayer::AgentStart, "agent did not start");
        let refused = loader.opening_refusal(&context, &config, other);
        assert_eq!(
            refused.environment_layer(),
            Some(EnvironmentLayer::AgentStart)
        );

        drop(designer);
        let refused = loader.opening_refusal(&context, &config, rejected());
        assert_eq!(
            refused.environment_layer(),
            Some(EnvironmentLayer::InfobaseUser)
        );
    }

    fn build_edt_config(
        base_path: &Path,
        work_path: &Path,
        platform_path: &Path,
        edt_cli_path: &Path,
    ) -> AppConfig {
        AppConfig {
            local_path: base_path.join(".local"),
            base_path: base_path.to_path_buf(),
            work_path: work_path.to_path_buf(),
            format: SourceFormat::Edt,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: Some("origin".to_owned()),
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "main".to_owned(),
                    purpose: SourceSetPurpose::Configuration,
                    path: PathBuf::from("main"),
                },
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "ext".to_owned(),
                    purpose: SourceSetPurpose::Extension,
                    path: PathBuf::from("ext"),
                },
            ],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: Some(platform_path.to_path_buf()),
                    strict: false,
                    version: None,
                },
                enterprise: Default::default(),
                edt_cli: crate::config::model::EdtCliConfig {
                    path: Some(edt_cli_path.to_path_buf()),
                    ..Default::default()
                },
                ..Default::default()
            },
            tests: TestsConfig::default(),
        }
    }

    #[cfg(unix)]
    fn forced_build_args() -> BuildArgs {
        BuildArgs {
            load: PushMode::Force,
            ..build_args(true)
        }
    }

    fn build_args(full_rebuild: bool) -> BuildArgs {
        BuildArgs {
            dry_run: false,
            load: if full_rebuild {
                PushMode::Full
            } else {
                PushMode::Changes
            },
            source_set: None,
            apply: crate::use_cases::request::ApplyPolicy::Apply,
        }
    }

    #[cfg(unix)]
    #[test]
    fn execute_build_honors_interruption_before_load_safe_point() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("1cv8");
        let calls_log = dir.path().join("designer.calls.log");
        fs::create_dir_all(base.join("main")).expect("main");
        fs::create_dir_all(base.join("ext")).expect("ext");
        fs::create_dir_all(&work).expect("work");
        fs::write(base.join("main").join("Catalogs.xml"), "<Catalogs />").expect("catalog");
        write_designer_script(&platform, &calls_log, None);
        let config = build_config(
            &base,
            &work,
            &platform,
            SourceFormat::Designer,
            Default::default(),
        );
        let cancellation = CancellationToken::new();
        cancellation.cancel();

        crate::use_cases::exchange_guard::remember_unknown_sets(&config);
        let failure = super::execute(
            &ExecutionContext::cli(CommandName::Build).with_cancellation(cancellation),
            &config,
            &build_args(true),
        )
        .expect_err("build must stop before load");

        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(CancelledAt::Boundary)
        );
        assert!(failure.error.message().contains("during source analysis"));
        assert!(
            !calls_log.exists()
                || fs::read_to_string(&calls_log)
                    .expect("calls")
                    .trim()
                    .is_empty()
        );
    }

    /// Push через `ibcmd`: отмена, пришедшая во время импорта, его не рвёт, а команда
    /// останавливается на безопасной точке перед применением и называет отложенную отмену.
    #[cfg(unix)]
    #[test]
    fn execute_ibcmd_build_honors_interruption_before_apply_safe_point() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let ibcmd = dir.path().join("ibcmd");
        let calls_log = dir.path().join("ibcmd.calls.log");
        fs::create_dir_all(base.join("main")).expect("main");
        fs::create_dir_all(base.join("ext")).expect("ext");
        fs::create_dir_all(&work).expect("work");
        fs::write(base.join("main").join("Catalogs.xml"), "<Catalogs />").expect("catalog");
        let held = HeldCommand::in_dir(dir.path());
        fs::write(
            base.join("ext/Configuration.xml"),
            "<Configuration><Properties><Name>ext</Name></Properties></Configuration>",
        )
        .unwrap();
        write_ibcmd_script_with(&ibcmd, &calls_log, &held.script_branch("config import", 0));
        let config = build_config(
            &base,
            &work,
            &ibcmd,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );

        let failure = push_interrupted_while_held(&config, &held, &forced_build_args())
            .expect_err("build must stop before ibcmd apply");

        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(CancelledAt::Boundary)
        );
        let message = failure.error.message();
        assert!(
            message.contains("before entering ibcmd apply for source-set 'main' safe point"),
            "{message}"
        );
        assert!(
            message.contains(
                "ibcmd_import completed successfully after cancellation request during critical phase"
            ),
            "{message}"
        );
        let calls = fs::read_to_string(&calls_log).expect("calls");
        assert!(calls.contains("config import"));
        assert!(!calls.contains("config apply"));
        // Поколения после отмены нет, и записи «не применено» нет: память исходников не
        // фиксируется, следующая отправка загрузит и применит набор снова.
        let storage = SourceSetsService::new(&config)
            .designer_contexts()
            .into_iter()
            .find(|context| context.name() == "main")
            .expect("designer context")
            .storage_path(&config.work_path)
            .expect("memory path");
        assert!(!storage.exists(), "{}", storage.display());
    }

    /// Применение через `ibcmd`, отложившее отмену и потом не удавшееся, остаётся отказом,
    /// а не отменой, но отложенную отмену ответ называет: оператор просил остановить, и ответ
    /// говорит, почему его не послушали.
    #[cfg(unix)]
    #[test]
    fn an_ibcmd_apply_that_fails_after_a_deferred_cancellation_names_it() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let ibcmd = dir.path().join("ibcmd");
        let calls_log = dir.path().join("ibcmd.calls.log");
        create_source_tree(&base);
        let held = HeldCommand::in_dir(dir.path());
        write_ibcmd_script_with(&ibcmd, &calls_log, &held.script_branch("config apply", 17));
        let config = build_config(
            &base,
            &work,
            &ibcmd,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );

        let failure = push_interrupted_while_held(&config, &held, &forced_build_args())
            .expect_err("the apply failed");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let message = failure.error.message();
        assert!(
            message.starts_with("apply ended after cancellation request during critical phase"),
            "{message}"
        );
        assert!(message.contains("exit code 17"), "{message}");
        // Загрузка удалась, не удалось применение: загруженное запомнено, и выход — `apply`
        // (`INV.USE-CASES.A-PUSH-WHOSE-APPLY-FAILED-KEEPS-THE-LOAD`).
        assert!(
            message.contains("is loaded into the main configuration but not applied"),
            "{message}"
        );
        assert_eq!(
            failure.error.next().map(|next| next.command.as_str()),
            Some("apply")
        );
        let step = failed_step_message(failure.payload.expect("payload"));
        assert!(step.starts_with(failure.error.message()), "{step}");
    }

    /// Загрузка через Конфигуратор, отложившая отмену и потом не удавшаяся, остаётся
    /// отказом, но отложенную отмену ответ называет, и до обновления базы дело не доходит.
    #[cfg(unix)]
    #[test]
    fn a_push_load_that_fails_after_a_deferred_cancellation_names_it() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("1cv8");
        let calls_log = dir.path().join("designer.calls.log");
        create_source_tree(&base);
        let held = HeldCommand::in_dir(dir.path());
        write_designer_script_with(
            &platform,
            &calls_log,
            &held.script_branch("/LoadConfigFromFiles", 5),
        );
        let config = build_config(
            &base,
            &work,
            &platform,
            SourceFormat::Designer,
            Default::default(),
        );

        let failure = push_interrupted_while_held(&config, &held, &forced_build_args())
            .expect_err("the load failed");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let message = failure.error.message();
        assert!(
            message.starts_with("load ended after cancellation request during critical phase"),
            "{message}"
        );
        // Шаг называет ещё, что поколение после неудачной загрузки не записано.
        let step = failed_step_message(failure.payload.expect("payload"));
        assert!(step.starts_with(&failure.error.to_string()), "{step}");
        assert!(
            step.contains("is not recorded after the failed load"),
            "{step}"
        );
        let calls = fs::read_to_string(&calls_log).expect("calls");
        assert!(calls.contains("/LoadConfigFromFiles"), "{calls}");
        assert!(!calls.contains("/UpdateDBCfg"), "{calls}");
    }

    /// Загрузка через Конфигуратор, отложившая отмену, догружается, а команда
    /// останавливается перед обновлением базы — и называет отмену, которую загрузка отложила.
    #[cfg(unix)]
    #[test]
    fn a_push_stopped_before_the_update_names_the_deferred_load() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("1cv8");
        let calls_log = dir.path().join("designer.calls.log");
        create_source_tree(&base);
        let held = HeldCommand::in_dir(dir.path());
        write_designer_script_with(
            &platform,
            &calls_log,
            &held.script_branch("/LoadConfigFromFiles", 0),
        );
        let config = build_config(
            &base,
            &work,
            &platform,
            SourceFormat::Designer,
            Default::default(),
        );

        let failure = push_interrupted_while_held(&config, &held, &forced_build_args())
            .expect_err("the push stops before update_db_cfg");

        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(CancelledAt::Boundary)
        );
        let message = failure.error.message();
        assert!(
            message.contains(
                "load completed successfully after cancellation request during critical phase"
            ),
            "{message}"
        );
        assert!(
            message.contains("before entering update_db_cfg for source-set 'main' safe point"),
            "{message}"
        );
        let calls = fs::read_to_string(&calls_log).expect("calls");
        assert!(!calls.contains("/UpdateDBCfg"), "{calls}");
    }

    /// Инструментальное расширение — тоже шаг push: его загрузка, отложившая отмену и потом
    /// не удавшаяся, остаётся отказом, но отложенную отмену ответ называет.
    #[cfg(unix)]
    #[test]
    fn a_tool_extension_load_that_fails_after_a_deferred_cancellation_names_it() {
        let dir = tempdir().expect("tempdir");
        let (config, held) = config_with_held_tool_extension_load(dir.path(), 5);

        let failure = push_interrupted_while_held(&config, &held, &build_args(true))
            .expect_err("the tool load failed");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let message = failure.error.message();
        assert!(
            message.starts_with("load_cfg ended after cancellation request during critical phase"),
            "{message}"
        );
        assert_eq!(
            failed_step_message(failure.payload.expect("payload")),
            failure.error.to_string()
        );
    }

    /// Загрузка инструментального расширения, отложившая отмену, догружается, а push
    /// останавливается перед обновлением базы и называет отмену, которую загрузка отложила.
    #[cfg(unix)]
    #[test]
    fn a_tool_extension_stopped_before_its_update_names_the_deferred_load() {
        let dir = tempdir().expect("tempdir");
        let (config, held) = config_with_held_tool_extension_load(dir.path(), 0);

        let failure = push_interrupted_while_held(&config, &held, &build_args(true))
            .expect_err("the push stops before the tool update");

        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(CancelledAt::Boundary)
        );
        let message = failure.error.message();
        assert!(
            message.contains(
                "load_cfg completed successfully after cancellation request during critical phase"
            ),
            "{message}"
        );
        assert!(
            message.contains(
                "before entering update_db_cfg for tool extension 'client_mcp' safe point"
            ),
            "{message}"
        );
    }

    /// Push набора `main` и инструментального расширения из `.cfe`; Конфигуратор держит
    /// загрузку расширения.
    #[cfg(unix)]
    fn config_with_held_tool_extension_load(
        root: &Path,
        exit_code: i32,
    ) -> (AppConfig, HeldCommand) {
        let base = root.join("base");
        let platform = root.join("platform").join("bin").join("1cv8");
        let artifact = root.join("client_mcp.cfe");
        create_source_tree(&base);
        fs::write(&artifact, "cfe").expect("artifact");
        let held = HeldCommand::in_dir(root);
        write_designer_script_with(
            &platform,
            &root.join("designer.calls.log"),
            &held.script_branch("/LoadCfg", exit_code),
        );
        let mut config = build_config(
            &base,
            &root.join("work"),
            &root.join("platform"),
            SourceFormat::Designer,
            Default::default(),
        );
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig { path: artifact }),
        });
        (config, held)
    }

    /// Частичная загрузка, отложившая отмену и потом не удавшаяся, называет отсрочку и
    /// сохраняет свой список: по нему видно, что грузилось.
    #[cfg(unix)]
    #[test]
    fn a_partial_load_that_fails_after_a_deferred_cancellation_names_it() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        let held = HeldCommand::in_dir(dir.path());
        write_designer_script_with(
            &script,
            &calls,
            &held.script_branch("/LoadConfigFromFiles", 5),
        );
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        prime_snapshots(&config);
        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed\nendprocedure",
        )
        .expect("modify main");

        let failure = push_interrupted_while_held(&config, &held, &build_args(false))
            .expect_err("the partial load failed");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let message = failure.error.message();
        assert!(
            message.starts_with("load ended after cancellation request during critical phase"),
            "{message}"
        );
        assert!(message.contains("partial load list path: "), "{message}");
        let payload = failure.payload.expect("payload");
        assert!(matches!(payload.steps[0].mode, BuildMode::Partial { .. }));
        let calls = fs::read_to_string(&calls).expect("calls");
        assert!(calls.contains("-listFile"), "{calls}");
        assert!(!calls.contains("/UpdateDBCfg"), "{calls}");
    }

    /// Инструментальное расширение через `ibcmd`: импорт, отложивший отмену и потом не
    /// удавшийся, остаётся отказом, но отложенную отмену ответ называет.
    #[cfg(unix)]
    #[test]
    fn an_ibcmd_tool_extension_import_that_fails_after_a_deferred_cancellation_names_it() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let ibcmd = dir.path().join("ibcmd");
        let calls = dir.path().join("ibcmd.calls.log");
        let tool_source = dir.path().join("tool-client-mcp");
        create_source_tree(&base);
        fs::create_dir_all(&tool_source).expect("tool source");
        fs::write(tool_source.join("Configuration.xml"), "<Configuration />")
            .expect("tool configuration");
        let held = HeldCommand::in_dir(dir.path());
        write_ibcmd_script_with(
            &ibcmd,
            &calls,
            &held.script_branch("config import --extension client_mcp", 5),
        );
        let mut config = build_config(
            &base,
            &work,
            &ibcmd,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source,
                format: Some(SourceFormat::Designer),
            }),
        });

        let failure = push_interrupted_while_held(&config, &held, &build_args(true))
            .expect_err("the tool import failed");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        let message = failure.error.message();
        assert!(
            message
                .starts_with("ibcmd_import ended after cancellation request during critical phase"),
            "{message}"
        );
        assert_eq!(
            failed_step_message(failure.payload.expect("payload")),
            failure.error.to_string()
        );
        let calls = fs::read_to_string(&calls).expect("calls");
        assert!(
            !calls.contains("config apply --extension client_mcp"),
            "{calls}"
        );
    }

    /// Push, который оператор отменяет, пока подставная программа держит команду.
    #[cfg(unix)]
    #[track_caller]
    fn push_interrupted_while_held(
        config: &AppConfig,
        held: &HeldCommand,
        args: &BuildArgs,
    ) -> crate::use_cases::result::UseCaseResult<crate::domain::build::BuildResult> {
        let cancellation = CancellationToken::new();
        crate::use_cases::exchange_guard::remember_unknown_sets(config);
        held.interrupt_during(cancellation.clone(), || {
            super::execute(
                &ExecutionContext::cli(CommandName::Build).with_cancellation(cancellation),
                config,
                args,
            )
        })
    }

    #[cfg(unix)]
    fn failed_step_message(result: crate::domain::build::BuildResult) -> String {
        result
            .steps
            .into_iter()
            .find(|step| !step.ok)
            .and_then(|step| step.message)
            .expect("the failed step names its failure")
    }

    fn create_source_tree(base_path: &Path) {
        fs::create_dir_all(base_path.join("main").join("DT-INF")).expect("main dt-inf");
        fs::create_dir_all(base_path.join("main").join("src").join("Configuration"))
            .expect("main edt marker dir");
        fs::create_dir_all(base_path.join("main").join("Catalogs.Items")).expect("main dir");
        fs::write(
            base_path.join("main").join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>main</name>\n  <natures>\n    <nature>com._1c.g5.v8.dt.core.V8ConfigurationNature</nature>\n  </natures>\n</projectDescription>\n",
        )
        .expect("main project");
        fs::write(
            base_path.join("main").join("DT-INF").join("PROJECT.PMF"),
            "Manifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("main manifest");
        fs::write(
            base_path
                .join("main")
                .join("src")
                .join("Configuration")
                .join("Configuration.mdo"),
            "<Configuration />\n",
        )
        .expect("main edt marker");

        fs::create_dir_all(base_path.join("ext").join("DT-INF")).expect("ext dt-inf");
        fs::create_dir_all(base_path.join("ext").join("src").join("Configuration"))
            .expect("ext edt marker dir");
        fs::create_dir_all(base_path.join("ext").join("CommonModules")).expect("ext dir");
        fs::write(base_path.join("ext/Configuration.xml"), "<Configuration><Properties><Name>ext</Name><ConfigurationExtensionPurpose>AddOn</ConfigurationExtensionPurpose></Properties></Configuration>").expect("extension descriptor");
        fs::write(
            base_path.join("ext").join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>ext</name>\n  <natures>\n    <nature>com._1c.g5.v8.dt.core.V8ExtensionNature</nature>\n  </natures>\n</projectDescription>\n",
        )
        .expect("ext project");
        fs::write(
            base_path.join("ext").join("DT-INF").join("PROJECT.PMF"),
            "Base-Project: main\nManifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("ext manifest");
        fs::write(
            base_path
                .join("ext")
                .join("src")
                .join("Configuration")
                .join("Configuration.mdo"),
            "<Configuration><name>ext</name></Configuration>\n",
        )
        .expect("ext edt marker");
        fs::write(
            base_path
                .join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test() endprocedure",
        )
        .expect("main bsl");
        fs::write(
            base_path
                .join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.xml"),
            "<MetaDataObject />",
        )
        .expect("main xml");
        fs::write(
            base_path
                .join("ext")
                .join("CommonModules")
                .join("Module.bsl"),
            "procedure Test() endprocedure",
        )
        .expect("ext bsl");
    }

    fn create_edt_tool_extension_source(path: &Path) {
        fs::create_dir_all(path.join("DT-INF")).expect("tool dt-inf");
        fs::create_dir_all(path.join("src").join("Configuration")).expect("tool src");
        fs::write(
            path.join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>client-mcp-project</name>\n  <natures>\n    <nature>com._1c.g5.v8.dt.core.V8ExtensionNature</nature>\n  </natures>\n</projectDescription>\n",
        )
        .expect("tool project");
        fs::write(
            path.join("DT-INF").join("PROJECT.PMF"),
            "Base-Project: main\nManifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("tool manifest");
        fs::write(
            path.join("src")
                .join("Configuration")
                .join("Configuration.mdo"),
            "<Configuration />\n",
        )
        .expect("tool mdo");
        fs::write(
            path.join("src").join("Configuration").join("Module.bsl"),
            "Procedure Test()\nEndProcedure\n",
        )
        .expect("tool module");
    }

    fn remove_file_if_exists(path: &Path) {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => panic!("failed to remove '{}': {error}", path.display()),
        }
    }

    #[test]
    fn edt_export_configuration_xml_check_applies_only_to_configuration_and_extension() {
        let source_set = |purpose| SourceSetConfig {
            depends_on: Vec::new(),
            name: "set".to_owned(),
            purpose,
            path: PathBuf::from("set"),
        };

        assert!(super::edt_export_requires_configuration_xml(&source_set(
            SourceSetPurpose::Configuration
        )));
        assert!(super::edt_export_requires_configuration_xml(&source_set(
            SourceSetPurpose::Extension
        )));
        assert!(!super::edt_export_requires_configuration_xml(&source_set(
            SourceSetPurpose::ExternalDataProcessors
        )));
        assert!(!super::edt_export_requires_configuration_xml(&source_set(
            SourceSetPurpose::ExternalReports
        )));
    }

    #[cfg(unix)]
    #[test]
    fn edt_external_export_uses_external_descriptor_without_configuration_xml() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let edt_calls = dir.path().join("edt-calls.log");
        let source = base.join("processors").join("ProcessorOne");
        fs::create_dir_all(source.join("DT-INF")).expect("dt-inf");
        fs::create_dir_all(source.join("src")).expect("src");
        fs::write(
            source.join(".project"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>Processor One</name>\n  <natures>\n    <nature>{}</nature>\n  </natures>\n</projectDescription>\n",
                crate::support::edt_project::V8_EXTERNAL_OBJECTS_NATURE
            ),
        )
        .expect("project");
        fs::write(
            source.join("DT-INF").join("PROJECT.PMF"),
            "Base-Project: main\nManifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("manifest");
        fs::write(
            source.join("src").join("root.xml"),
            "<ExternalDataProcessor><Properties><Name>Processor One</Name></Properties></ExternalDataProcessor>\n",
        )
        .expect("root xml");
        fs::create_dir_all(&work).expect("work");
        let designer_calls = dir.path().join("designer-calls.log");
        write_designer_script(&platform_script, &designer_calls, None);
        write_edt_external_processor_script(&edt_script, &edt_calls);

        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "processors".to_owned(),
            purpose: SourceSetPurpose::ExternalDataProcessors,
            path: PathBuf::from("processors"),
        }];

        let result = run_build(&config, &build_args(true)).expect("build");
        let mut export_roots = fs::read_dir(work.join("designer").join("processors"))
            .expect("external export dir")
            .map(|entry| entry.expect("entry").path())
            .collect::<Vec<_>>();
        export_roots.sort();
        assert_eq!(export_roots.len(), 1);
        let export_root = &export_roots[0];

        assert!(result.ok);
        assert!(result.steps.iter().any(|step| {
            step.source_set == "processors" && matches!(step.mode, BuildMode::EdtExport) && step.ok
        }));
        assert!(export_root.join("Processor One.xml").is_file());
        assert!(!export_root.join("Configuration.xml").exists());
    }

    #[cfg(unix)]
    fn record_ibcmd_generation(config: &AppConfig, name: &str) {
        use crate::domain::capability::Provider;
        use crate::domain::status::GenerationAfter;
        use crate::use_cases::agent_session::GenerationLedger;

        let set = SourceSetsService::new(config)
            .designer_contexts()
            .into_iter()
            .find(|set| set.name() == name)
            .expect("source set");
        GenerationLedger::of(&set)
            .expect("ledger")
            .record(Provider::Ibcmd, ZERO_GENERATION, GenerationAfter::Build)
            .expect("record ibcmd generation");
    }

    fn prime_snapshots(config: &AppConfig) {
        let service = SourceSetsService::new(config);
        for context in service.designer_contexts() {
            crate::change_detection::analyzer::rescan_and_commit_full(&context, &config.work_path)
                .expect("prime snapshot");
        }
    }

    fn prime_edt_snapshots(config: &AppConfig) {
        let service = SourceSetsService::new(config);
        for context in service.edt_contexts() {
            crate::change_detection::analyzer::rescan_and_commit_full(&context, &config.work_path)
                .expect("prime edt snapshot");
        }
    }

    /// Commits of the memory since it was created (its generation starts at a random epoch).
    fn storage_generation(config: &AppConfig, source_set_name: &str) -> u64 {
        let service = SourceSetsService::new(config);
        let context = service
            .designer_contexts()
            .into_iter()
            .find(|context| context.name() == source_set_name)
            .expect("context");
        commits_of(
            HashStorage::new(
                context
                    .storage_path(&config.work_path)
                    .expect("memory path"),
            )
            .load_snapshot()
            .expect("snapshot")
            .generation,
        )
    }

    fn tool_extension_storage_generation(
        config: &AppConfig,
        source_path: &Path,
        extension_name: &str,
    ) -> u64 {
        let storage_path = tool_extension_storage_path(config, source_path, extension_name);
        commits_of(
            HashStorage::new(storage_path)
                .load_snapshot()
                .expect("tool extension snapshot")
                .generation,
        )
    }

    fn tool_extension_storage_path(
        config: &AppConfig,
        source_path: &Path,
        extension_name: &str,
    ) -> PathBuf {
        SourceSetsService::new(config)
            .tool_extension_context(extension_name, source_path.to_path_buf())
            .storage_path(&config.work_path)
            .expect("memory path")
    }

    /// Снимок Конфигуратора набора EDT: под памятью выбранной базы.
    fn designer_snapshot(config: &AppConfig, name: &str) -> PathBuf {
        SourceSetsService::new(config)
            .designer_contexts()
            .into_iter()
            .find(|context| context.name() == name)
            .expect("designer context")
            .path()
            .to_path_buf()
    }

    fn write_recoverable_tool_extension_storage(path: &Path) {
        remove_file_if_exists(path);
        let db = redb::Database::create(path).expect("create recoverable storage");
        let tx = db.begin_write().expect("begin recoverable storage write");
        {
            let mut table = tx.open_table(FILES_MTIME).expect("open mtime table");
            table.insert("orphan.bsl", 1).expect("insert orphan mtime");
        }
        tx.commit().expect("commit recoverable storage");
    }

    fn edt_storage_generation(config: &AppConfig, source_set_name: &str) -> u64 {
        let service = SourceSetsService::new(config);
        let context = service
            .edt_contexts()
            .into_iter()
            .find(|context| context.name() == source_set_name)
            .expect("edt context");
        commits_of(
            HashStorage::new(
                context
                    .storage_path(&config.work_path)
                    .expect("memory path"),
            )
            .load_snapshot()
            .expect("snapshot")
            .generation,
        )
    }

    #[cfg(unix)]
    #[test]
    fn ibcmd_build_dispatch_uses_ibcmd_utility() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("ibcmd");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_ibcmd_script(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );
        let result = run_build(&config, &forced_build_args()).expect("build");

        assert!(result.ok);
        let calls_text = fs::read_to_string(&calls).expect("calls");
        assert!(calls_text.contains("config import"));
        assert!(calls_text.contains("config apply"));
    }

    /// Наборы внешних обработок и отчётов рядом с основной конфигурацией и расширением; корень
    /// набора отчётов назван `report_root` — чужой корень делает его исходники ошибочными.
    fn add_external_sets(base: &Path, config: &mut AppConfig, report_root: &str) {
        for (name, purpose, root) in [
            (
                "processors",
                SourceSetPurpose::ExternalDataProcessors,
                "ExternalDataProcessor",
            ),
            ("reports", SourceSetPurpose::ExternalReports, report_root),
        ] {
            let dir = base.join(name);
            fs::create_dir_all(&dir).expect("external dir");
            fs::write(
                dir.join("One.xml"),
                format!("<{root}><Properties><Name>One</Name></Properties></{root}>"),
            )
            .expect("external descriptor");
            config.source_sets.push(SourceSetConfig {
                depends_on: Vec::new(),
                name: name.to_owned(),
                purpose,
                path: PathBuf::from(name),
            });
        }
    }

    /// Без 1cv8 агент недоступен, и полную отправку в файловую базу получает ibcmd.
    /// Проверяем этот выбор наряду с явным назначением ibcmd.
    fn ibcmd_by_key_and_by_default() -> [(
        &'static str,
        std::collections::BTreeMap<
            crate::domain::capability::Operation,
            crate::domain::capability::Provider,
        >,
    ); 2] {
        [
            ("key", crate::domain::capability::ibcmd_for_every_choice()),
            ("default", Default::default()),
        ]
    }

    /// Шаги внешних наборов — успешный пропуск с подготовкой к упаковке, а исполнитель —
    /// `selected`.
    fn assert_external_sets_skipped(
        result: &crate::domain::build::BuildResult,
        selected: crate::domain::capability::Provider,
        case: &str,
    ) {
        let receipt = result.provider.as_ref().expect("receipt");
        assert_eq!(receipt.selected, Some(selected), "{case}: {receipt:?}");
        assert!(result.ok, "{case}: {result:?}");
        for name in ["processors", "reports"] {
            let step = result
                .steps
                .iter()
                .find(|step| step.source_set == name)
                .unwrap_or_else(|| panic!("{case}: no step of '{name}': {result:?}"));
            assert_eq!(step.mode, BuildMode::Skipped, "{case}: {step:?}");
            assert!(step.ok && !step.applied, "{case}: {step:?}");
            assert_eq!(
                step.message.as_deref(),
                Some("prepared 1 external artifact(s) for packaging"),
                "{case}: {step:?}"
            );
        }
    }

    /// `push --full` через `ibcmd` не передаёт внешние наборы в `ibcmd config import`:
    /// конфигурация и расширение загружаются, внешние наборы получают успешный пропуск — и
    /// при ключе `providers.push: ibcmd`, и при недоступном агенте (#658,
    /// `INV.USE-CASES.A-PUSH-NEVER-LOADS-AN-EXTERNAL-SET`).
    #[cfg(unix)]
    #[test]
    fn a_whole_ibcmd_push_never_imports_an_external_set() {
        for (case, providers) in ibcmd_by_key_and_by_default() {
            let dir = tempdir().expect("tempdir");
            let base = dir.path().join("base");
            let script = dir.path().join("ibcmd");
            let calls = dir.path().join("calls.log");
            create_source_tree(&base);
            write_ibcmd_script_answering(&script, &calls, None);
            let mut config = build_config(
                &base,
                &dir.path().join("work"),
                &script,
                SourceFormat::Designer,
                providers.clone(),
            );
            // Пустая карта у `build_config` — Конфигуратор; без ключей — цепочка умолчаний.
            if providers.is_empty() {
                config.providers.clear();
            }
            add_external_sets(&base, &mut config, "ExternalReport");

            record_ibcmd_generation(&config, "ext");
            let result = run_build(&config, &build_args(true)).expect("build");

            assert_external_sets_skipped(&result, crate::domain::capability::Provider::Ibcmd, case);
            let imports: Vec<String> = fs::read_to_string(&calls)
                .expect("calls")
                .lines()
                .filter(|line| line.contains("config import"))
                .map(str::to_owned)
                .collect();
            assert!(!imports.is_empty(), "{case}: no import");
            for import in &imports {
                let from = base.join("processors").display().to_string();
                assert!(!import.contains(&from), "{case}: {import}");
                let from = base.join("reports").display().to_string();
                assert!(!import.contains(&from), "{case}: {import}");
            }
        }
    }

    /// Конфигуратор при `push --full` тоже не грузит внешние наборы: их шаг — тот же
    /// успешный пропуск, а `/LoadConfigFromFiles` получают только конфигурация и расширение
    /// (`INV.USE-CASES.A-PUSH-NEVER-LOADS-AN-EXTERNAL-SET`).
    #[cfg(unix)]
    #[test]
    fn a_whole_designer_push_never_loads_an_external_set() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let calls = dir.path().join("designer.calls.log");
        create_source_tree(&base);
        write_designer_script(&platform, &calls, None);
        let mut config = build_config(
            &base,
            &dir.path().join("work"),
            &dir.path().join("platform"),
            SourceFormat::Designer,
            Default::default(),
        );
        add_external_sets(&base, &mut config, "ExternalReport");

        let result = run_build(&config, &forced_build_args()).expect("build");

        assert_external_sets_skipped(
            &result,
            crate::domain::capability::Provider::Designer,
            "designer",
        );
        let calls_text = fs::read_to_string(&calls).expect("calls");
        assert!(calls_text.contains("/LoadConfigFromFiles"), "{calls_text}");
        for name in ["processors", "reports"] {
            let from = base.join(name).display().to_string();
            assert!(!calls_text.contains(&from), "{calls_text}");
        }
    }

    /// Превью той же отправки — `--full` и `--force` — планирует внешним наборам пропуск, а
    /// не загрузку; ошибка в их исходниках — отказ проверки, как у Конфигуратора, а не план
    /// импорта (#658).
    #[test]
    fn a_whole_ibcmd_push_preview_plans_no_load_of_an_external_set() {
        let utility = if cfg!(windows) { "ibcmd.exe" } else { "ibcmd" };
        for (by, providers) in ibcmd_by_key_and_by_default() {
            for load in [PushMode::Full, PushMode::Force] {
                for report_root in ["ExternalReport", "ExternalDataProcessor"] {
                    let case = &format!("{by}, {load:?}, {report_root}");
                    let dir = tempdir().expect("tempdir");
                    let base = dir.path().join("base");
                    let script = dir.path().join(utility);
                    create_source_tree(&base);
                    fs::write(&script, "").expect("utility");
                    // Превью утилиту не запускает, но поиск на unix берёт только исполняемый файл.
                    #[cfg(unix)]
                    make_executable(&script);
                    let mut config = build_config(
                        &base,
                        &dir.path().join("work"),
                        &script,
                        SourceFormat::Designer,
                        providers.clone(),
                    );
                    // Пустая карта у `build_config` — Конфигуратор; без ключей — умолчание.
                    if providers.is_empty() {
                        config.providers.clear();
                    }
                    add_external_sets(&base, &mut config, report_root);
                    let args = BuildArgs {
                        dry_run: true,
                        load,
                        ..build_args(true)
                    };

                    let outcome = run_build(&config, &args);

                    if report_root == "ExternalReport" {
                        assert_external_sets_skipped(
                            &outcome.expect("preview"),
                            crate::domain::capability::Provider::Ibcmd,
                            case,
                        );
                        continue;
                    }
                    let failure = outcome.expect_err("a report set holding a processor");
                    assert_eq!(
                        failure.error.kind(),
                        UseCaseErrorKind::Validation,
                        "{case}: {:?}",
                        failure.error
                    );
                    let result = failure.payload.expect("payload");
                    let step = result
                        .steps
                        .iter()
                        .find(|step| step.source_set == "reports")
                        .expect("step of the report set");
                    assert!(!step.ok, "{case}: {step:?}");
                    assert_eq!(step.mode, BuildMode::Skipped, "{case}: {step:?}");
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn build_prepares_client_mcp_cfe_tool_extension_after_project_sources() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let calls = dir.path().join("designer.calls.log");
        let artifact = dir.path().join("client_mcp.cfe");
        create_source_tree(&base);
        fs::write(&artifact, "cfe").expect("artifact");
        write_designer_script(&platform, &calls, None);
        let mut config = build_config(
            &base,
            &work,
            &dir.path().join("platform"),
            SourceFormat::Designer,
            Default::default(),
        );
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig {
                path: artifact.clone(),
            }),
        });

        let result = run_build(&config, &build_args(true)).expect("build");

        assert!(result.ok);
        assert!(result.steps.iter().any(|step| {
            step.source_set == "tool:client_mcp" && matches!(step.mode, BuildMode::Full) && step.ok
        }));
        let calls_text = fs::read_to_string(&calls).expect("calls");
        let project_load = calls_text
            .find("/LoadConfigFromFiles")
            .expect("project source load");
        let tool_load = calls_text.find("/LoadCfg").expect("tool artifact load");
        assert!(project_load < tool_load);
        assert!(calls_text.contains(&artifact.display().to_string()));
        assert!(calls_text.contains("-Extension client_mcp"));
    }

    #[cfg(unix)]
    #[test]
    fn build_exports_edt_client_mcp_source_before_loading_tool_extension() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        fs::create_dir_all(tool_source.join("DT-INF")).expect("tool dt-inf");
        fs::create_dir_all(tool_source.join("src").join("Configuration")).expect("tool src");
        fs::write(
            tool_source.join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>client-mcp-project</name>\n  <natures>\n    <nature>com._1c.g5.v8.dt.core.V8ExtensionNature</nature>\n  </natures>\n</projectDescription>\n",
        )
        .expect("tool project");
        fs::write(
            tool_source.join("DT-INF").join("PROJECT.PMF"),
            "Base-Project: main\nManifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("tool manifest");
        fs::write(
            tool_source
                .join("src")
                .join("Configuration")
                .join("Configuration.mdo"),
            "<Configuration />\n",
        )
        .expect("tool mdo");
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source,
                format: Some(SourceFormat::Edt),
            }),
        });

        let result = run_build(&config, &build_args(true)).expect("build");

        assert!(result.ok);
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");
        assert!(edt_calls_text.contains("--project-name client-mcp-project"));
        assert!(edt_calls_text.contains("tool-extensions/client_mcp"));
        assert!(designer_calls_text.contains("tool-extensions/client_mcp"));
        assert!(designer_calls_text.contains("-Extension client_mcp"));
    }

    #[cfg(unix)]
    #[test]
    fn edt_source_set_named_tool_extensions_and_tool_extension_export_apart() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        fs::create_dir_all(tool_source.join("DT-INF")).expect("tool dt-inf");
        fs::create_dir_all(tool_source.join("src").join("Configuration")).expect("tool src");
        fs::write(
            tool_source.join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>client-mcp-project</name>\n  <natures>\n    <nature>com._1c.g5.v8.dt.core.V8ExtensionNature</nature>\n  </natures>\n</projectDescription>\n",
        )
        .expect("tool project");
        fs::write(
            tool_source.join("DT-INF").join("PROJECT.PMF"),
            "Base-Project: main\nManifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("tool manifest");
        fs::write(
            tool_source
                .join("src")
                .join("Configuration")
                .join("Configuration.mdo"),
            "<Configuration />\n",
        )
        .expect("tool mdo");
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "tool-extensions".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source,
                format: Some(SourceFormat::Edt),
            }),
        });

        let result = run_build(&config, &build_args(true)).expect("build");

        assert!(result.ok);
        let source_set_export = designer_snapshot(&config, "tool-extensions");
        let tool_export = work.join("tool-extensions").join("client_mcp");
        assert_eq!(
            fs::read_to_string(source_set_export.join("exported.txt")).expect("set export"),
            "exported from main\n"
        );
        assert_eq!(
            fs::read_to_string(tool_export.join("exported.txt")).expect("tool export"),
            "exported from client-mcp-project\n"
        );
        assert!(
            !source_set_export.join("client_mcp").exists(),
            "tool extension must not be exported into the source-set tree"
        );
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        assert!(edt_calls_text.contains(&tool_export.display().to_string()));
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");
        assert!(designer_calls_text.contains(&tool_export.display().to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn build_skips_unchanged_edt_client_mcp_source_tool_extension() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        create_edt_tool_extension_source(&tool_source);
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: Some(SourceFormat::Edt),
            }),
        });

        let first = run_build(&config, &build_args(false)).expect("first build");
        assert!(first.ok);
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            1
        );
        remove_file_if_exists(&designer_calls);
        remove_file_if_exists(&edt_calls);

        let second = run_build(&config, &build_args(false)).expect("second build");

        assert!(second.ok);
        assert!(second.steps.iter().any(|step| {
            step.source_set == "tool:client_mcp"
                && matches!(step.mode, BuildMode::Skipped)
                && step.ok
                && step.message.as_deref() == Some("no changes")
        }));
        assert!(
            !edt_calls.exists(),
            "unchanged source must not invoke EDT export"
        );
        assert!(
            !designer_calls.exists(),
            "unchanged tool extension must not invoke load/apply"
        );
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn build_refreshes_changed_edt_client_mcp_source_tool_extension_and_commits_state() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        create_edt_tool_extension_source(&tool_source);
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: Some(SourceFormat::Edt),
            }),
        });
        run_build(&config, &build_args(false)).expect("first build");
        remove_file_if_exists(&designer_calls);
        remove_file_if_exists(&edt_calls);

        fs::write(
            tool_source
                .join("src")
                .join("Configuration")
                .join("Module.bsl"),
            "Procedure Test()\n    // changed\nEndProcedure\n",
        )
        .expect("change tool module");

        let second = run_build(&config, &build_args(false)).expect("second build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");

        assert!(second.ok);
        assert!(second.steps.iter().any(|step| {
            step.source_set == "tool:client_mcp" && matches!(step.mode, BuildMode::Full) && step.ok
        }));
        assert!(edt_calls_text.contains("--project-name client-mcp-project"));
        assert!(edt_calls_text.contains("tool-extensions/client_mcp"));
        assert!(designer_calls_text.contains("tool-extensions/client_mcp"));
        assert!(designer_calls_text.contains("-Extension client_mcp"));
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            2
        );
    }

    #[cfg(unix)]
    #[test]
    fn full_rebuild_refreshes_edt_client_mcp_source_tool_extension() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        create_edt_tool_extension_source(&tool_source);
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: Some(SourceFormat::Edt),
            }),
        });
        run_build(&config, &build_args(false)).expect("first build");
        remove_file_if_exists(&designer_calls);
        remove_file_if_exists(&edt_calls);

        let rebuild = run_build(&config, &build_args(true)).expect("full rebuild");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");

        assert!(rebuild.ok);
        assert!(edt_calls_text.contains("--project-name client-mcp-project"));
        assert!(edt_calls_text.contains("tool-extensions/client_mcp"));
        assert!(designer_calls_text.contains("tool-extensions/client_mcp"));
        assert!(designer_calls_text.contains("-Extension client_mcp"));
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            2
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_edt_client_mcp_source_export_does_not_commit_tool_extension_state() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        create_edt_tool_extension_source(&tool_source);
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: Some(SourceFormat::Edt),
            }),
        });
        run_build(&config, &build_args(false)).expect("first build");
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            1
        );
        write_edt_script(
            &edt,
            &edt_calls,
            Some("export --project-name client-mcp-project"),
        );

        fs::write(
            tool_source
                .join("src")
                .join("Configuration")
                .join("Module.bsl"),
            "Procedure Test()\n    // changed\nEndProcedure\n",
        )
        .expect("change tool module");

        let failure = run_build(&config, &build_args(false)).expect_err("failed export");

        assert!(failure.error.message().contains("tool extension"));
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn recoverable_tool_extension_storage_fallback_refreshes_and_commits_after_success() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        create_edt_tool_extension_source(&tool_source);
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: Some(SourceFormat::Edt),
            }),
        });
        run_build(&config, &build_args(false)).expect("first build");
        let storage_path = tool_extension_storage_path(&config, &tool_source, "client_mcp");
        write_recoverable_tool_extension_storage(&storage_path);
        remove_file_if_exists(&designer_calls);
        remove_file_if_exists(&edt_calls);

        let fallback = run_build(&config, &build_args(false)).expect("fallback build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");

        assert!(fallback.ok);
        assert!(fallback.steps.iter().any(|step| {
            step.source_set == "tool:client_mcp" && matches!(step.mode, BuildMode::Full) && step.ok
        }));
        assert!(edt_calls_text.contains("--project-name client-mcp-project"));
        assert!(designer_calls_text.contains("-Extension client_mcp"));
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_edt_client_mcp_source_load_does_not_commit_tool_extension_state() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        create_edt_tool_extension_source(&tool_source);
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: Some(SourceFormat::Edt),
            }),
        });
        run_build(&config, &build_args(false)).expect("first build");
        write_designer_script(&platform, &designer_calls, Some("/LoadConfigFromFiles"));
        fs::write(
            tool_source
                .join("src")
                .join("Configuration")
                .join("Module.bsl"),
            "Procedure Test()\n    // changed\nEndProcedure\n",
        )
        .expect("change tool module");

        let failure = run_build(&config, &build_args(false)).expect_err("failed load");

        assert!(failure.error.message().contains("tool extension"));
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn failed_edt_client_mcp_source_update_does_not_commit_tool_extension_state() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let edt = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer.calls.log");
        let edt_calls = dir.path().join("edt.calls.log");
        let tool_source = base.join("tool-client-mcp");
        create_source_tree(&base);
        create_edt_tool_extension_source(&tool_source);
        write_designer_script(&platform, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "main".to_owned(),
            purpose: SourceSetPurpose::Configuration,
            path: PathBuf::from("main"),
        }];
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: Some(SourceFormat::Edt),
            }),
        });
        run_build(&config, &build_args(false)).expect("first build");
        write_designer_script(&platform, &designer_calls, Some("/UpdateDBCfg"));
        fs::write(
            tool_source
                .join("src")
                .join("Configuration")
                .join("Module.bsl"),
            "Procedure Test()\n    // changed\nEndProcedure\n",
        )
        .expect("change tool module");

        let failure = run_build(&config, &build_args(false)).expect_err("failed update");

        assert!(failure.error.message().contains("tool extension"));
        assert_eq!(
            tool_extension_storage_generation(&config, &tool_source, "client_mcp"),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn ibcmd_build_with_server_infobase_passes_dbms_and_infobase_credentials() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("ibcmd");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_ibcmd_script(&script, &calls, None);
        let mut config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );
        config.infobase = crate::config::model::InfobaseConfig::server(
            "Srvr=cluster:1541;Ref=demo",
            crate::config::model::InfobaseDbmsConfig::new("PostgreSQL", "localhost", "demo")
                .with_credentials(Some("postgres".to_owned()), Some("pg-secret".to_owned())),
        )
        .with_credentials(Some("Admin".to_owned()), Some("secret".to_owned()));

        let result = run_build(&config, &forced_build_args()).expect("build");

        assert!(result.ok);
        let calls_text = fs::read_to_string(&calls).expect("calls");
        assert!(calls_text.contains("--dbms PostgreSQL"));
        assert!(calls_text.contains("--database-server localhost"));
        assert!(calls_text.contains("--database-name demo"));
        assert!(calls_text.contains("--database-user postgres"));
        assert!(calls_text.contains("--database-password pg-secret"));
        assert!(calls_text.contains("--user Admin"));
        assert!(calls_text.contains("--password secret"));
    }

    #[cfg(unix)]
    #[test]
    fn an_ibcmd_push_whose_apply_failed_keeps_the_load() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("ibcmd");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_ibcmd_script_answering(&script, &calls, Some("config apply"));
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );
        prime_snapshots(&config);
        let generation_before = storage_generation(&config, "main");

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed\nendprocedure",
        )
        .expect("modify main");

        let failure = run_build(&config, &build_args(false)).expect_err("expected failure");
        assert_eq!(
            failure.error.next().map(|next| next.command.as_str()),
            Some("apply"),
            "{}",
            failure.error
        );
        let result = failure
            .payload
            .expect("build failures should preserve a structured payload");

        // Загрузка удалась — память исходников зафиксирована, как у `push --no-apply`
        // (`INV.USE-CASES.A-PUSH-WHOSE-APPLY-FAILED-KEEPS-THE-LOAD`); шаг отказал и не
        // применён.
        assert!(!result.ok);
        assert!(!result.steps[0].ok && !result.steps[0].applied);
        assert_eq!(generation_before + 1, storage_generation(&config, "main"));
    }

    #[cfg(unix)]
    const CHECK_EXPORTED_INPUT: &str = r#"
prev=''
for arg in "$@"; do
  case "$prev" in
    /LoadConfigFromFiles|import)
      test "$(cat "$arg/exported.txt")" = "exported from main" || exit 17 ;;
  esac
  prev="$arg"
done"#;

    #[cfg(unix)]
    #[test]
    fn edt_build_exports_then_loads_from_work_path_and_commits_edt_snapshot() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        write_designer_script_with(&platform_script, &designer_calls, CHECK_EXPORTED_INPUT);
        write_edt_script(&edt_script, &edt_calls, None);
        let config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        prime_edt_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed in edt\nendprocedure",
        )
        .expect("modify edt main");

        let result = run_build(&config, &build_args(false)).expect("build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");

        assert!(result.ok);
        assert!(result
            .steps
            .iter()
            .any(|step| matches!(step.mode, BuildMode::EdtExport) && step.ok));
        assert!(result.steps.iter().any(|step| {
            step.source_set == "main" && matches!(step.mode, BuildMode::Full) && step.ok
        }));
        assert!(edt_calls_text.contains("export --project-name main"));
        assert!(designer_calls_text.contains("/LoadConfigFromFiles"));
        assert!(!designer_calls_text.contains("-partial"));
        assert!(designer_calls_text.contains(&work.join("stage/load-").display().to_string()));
        assert_eq!(
            fs::read_to_string(designer_snapshot(&config, "main").join("exported.txt")).unwrap(),
            "exported from main\n"
        );
        assert_eq!(edt_storage_generation(&config, "main"), 2);
        assert_eq!(storage_generation(&config, "main"), 1);

        let rerun = run_build(&config, &build_args(false)).expect("rerun");
        let rerun_edt_calls = fs::read_to_string(&edt_calls).expect("edt calls after rerun");

        assert!(rerun
            .steps
            .iter()
            .filter(|step| step.source_set == "main")
            .all(|step| matches!(step.mode, BuildMode::Skipped) && step.ok));
        assert_eq!(
            rerun_edt_calls
                .matches("export --project-name main")
                .count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn edt_build_with_ibcmd_exports_then_imports_via_ibcmd() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let ibcmd_script = dir.path().join("ibcmd");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let ibcmd_calls = dir.path().join("ibcmd-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        write_ibcmd_script_with(&ibcmd_script, &ibcmd_calls, CHECK_EXPORTED_INPUT);
        write_edt_script(&edt_script, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &ibcmd_script, &edt_script);
        config.providers = crate::domain::capability::ibcmd_for_every_choice();
        prime_edt_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed in edt\nendprocedure",
        )
        .expect("modify edt main");

        let result = run_build(&config, &build_args(false)).expect("build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let ibcmd_calls_text = fs::read_to_string(&ibcmd_calls).expect("ibcmd calls");

        assert!(result.ok);
        assert!(result
            .steps
            .iter()
            .any(|step| matches!(step.mode, BuildMode::EdtExport) && step.ok));
        assert!(result.steps.iter().any(|step| {
            step.source_set == "main" && matches!(step.mode, BuildMode::Full) && step.ok
        }));
        assert!(edt_calls_text.contains("export --project-name main"));
        assert!(ibcmd_calls_text.contains(&format!(
            "infobase --data {} --db-path /tmp/ib config import",
            config.work_path.join("ibcmd-data").display()
        )));
        assert!(!ibcmd_calls_text.contains("config import files"));
        assert!(!ibcmd_calls_text.contains("--partial"));
        assert!(ibcmd_calls_text.contains(&format!(
            "infobase --data {} --db-path /tmp/ib config apply",
            config.work_path.join("ibcmd-data").display()
        )));
        assert!(ibcmd_calls_text.contains(&work.join("stage/load-").display().to_string()));
        assert_eq!(
            fs::read_to_string(designer_snapshot(&config, "main").join("exported.txt")).unwrap(),
            "exported from main\n"
        );
        assert_eq!(edt_storage_generation(&config, "main"), 2);
        assert_eq!(storage_generation(&config, "main"), 1);
    }

    #[cfg(unix)]
    #[test]
    fn edt_build_prefers_project_name_from_dot_project_file() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        create_edt_extension(&base);
        fs::write(
            base.join("exts").join("client-mcp").join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>client_mcp</name>\n</projectDescription>\n",
        )
        .expect("write .project");
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed ext\nendprocedure",
        )
        .expect("write ext");
        write_designer_script(&platform_script, &designer_calls, None);
        write_edt_script(&edt_script, &edt_calls, None);

        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "client_mcp".to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: PathBuf::from("exts/client-mcp"),
        }];
        prime_edt_snapshots(&config);
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed after snapshot\nendprocedure",
        )
        .expect("modify ext");

        let result = run_build(&config, &forced_build_args()).expect("build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");

        assert!(result.ok);
        assert!(edt_calls_text.contains("export --project-name client_mcp"));
        assert!(!edt_calls_text.contains("export --project-name client-mcp"));
    }

    #[cfg(unix)]
    #[test]
    fn edt_push_rejects_a_registration_for_a_different_source_directory() {
        assert_registration_refused(
            r#"printf 'Name main\nLocation %s\n' "$(dirname "$0")/stale""#,
            "registered at a different directory",
        );
    }

    #[cfg(unix)]
    #[test]
    fn edt_push_requires_positive_project_info() {
        for response in [
            "exit 19",
            "echo 'Name main'",
            r#"printf 'Name other\nLocation %s\n' "$(dirname "$0")/base/main""#,
            r#"printf 'Name main\nLocation /a\nLocation /b\n'"#,
        ] {
            assert_registration_refused(response, "could not confirm the directory");
        }
    }

    #[cfg(unix)]
    fn assert_registration_refused(response: &str, expected: &str) {
        let dir = tempdir().unwrap();
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform");
        let edt = dir.path().join("1cedtcli");
        let designer_calls = dir.path().join("designer.log");
        create_source_tree(&base);
        fs::create_dir(dir.path().join("stale")).unwrap();
        write_designer_script(&platform.join("bin/1cv8"), &designer_calls, None);
        fs::write(
            &edt,
            format!(
                r#"#!/bin/sh
if [ "$4" = project-info ]; then
    {response}
    exit 0
fi
touch "$0.unexpected"
exit 22
"#
            ),
        )
        .unwrap();
        make_executable(&edt);
        let config = build_edt_config(&base, &work, &platform, &edt);
        prime_edt_snapshots(&config);
        let outcome = run_build(&config, &forced_build_args());
        assert!(format!("{outcome:?}").contains(expected), "{outcome:?}");
        assert!(!dir.path().join("1cedtcli.unexpected").exists());
        let calls = fs::read_to_string(designer_calls).unwrap_or_default();
        assert!(
            calls.lines().all(|line| line.contains("/DumpDBCfgList")),
            "{calls}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn edt_build_requires_valid_dot_project_for_project_name() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_edt_extension(&base);
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed ext\nendprocedure",
        )
        .expect("write ext");
        write_designer_script(&platform_script, &designer_calls, None);
        write_edt_script(&edt_script, &edt_calls, None);

        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "client_mcp".to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: PathBuf::from("exts/client-mcp"),
        }];
        prime_edt_snapshots(&config);
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed after snapshot\nendprocedure",
        )
        .expect("modify ext");

        let error = run_build(&config, &forced_build_args())
            .expect_err("build should fail without valid .project");

        assert_eq!(error.error.kind(), UseCaseErrorKind::Validation);
        assert!(error
            .error
            .message()
            .contains("must contain a valid '.project'"));
    }

    #[cfg(unix)]
    #[test]
    fn forced_edt_extension_build_loads_whole_then_skips_unchanged_sources() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_edt_extension(&base);
        fs::write(
            base.join("exts").join("client-mcp").join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>client_mcp</name>\n</projectDescription>\n",
        )
        .expect("write .project");
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed ext\nendprocedure",
        )
        .expect("write ext");
        write_designer_script(&platform_script, &designer_calls, None);
        write_edt_script(&edt_script, &edt_calls, None);

        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "client_mcp".to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: PathBuf::from("exts/client-mcp"),
        }];
        prime_edt_snapshots(&config);
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed after snapshot\nendprocedure",
        )
        .expect("modify ext");

        let result = run_build(&config, &forced_build_args()).expect("build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");

        assert!(result.ok);
        assert!(result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::EdtExport) && step.ok
        }));
        assert!(result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::Full) && step.ok
        }));
        assert!(!result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::Partial { .. })
        }));
        assert!(edt_calls_text.contains("export --project-name client_mcp"));
        assert!(designer_calls_text.contains("/LoadConfigFromFiles"));
        assert!(designer_calls_text.contains("-Extension client_mcp"));
        assert!(!designer_calls_text.contains("-partial"));
        assert_eq!(edt_storage_generation(&config, "client_mcp"), 2);
        assert_eq!(storage_generation(&config, "client_mcp"), 1);

        let rerun = run_build(&config, &build_args(false)).expect("rerun");
        let rerun_designer_calls =
            fs::read_to_string(&designer_calls).expect("designer calls after rerun");

        assert!(rerun
            .steps
            .iter()
            .filter(|step| step.source_set == "client_mcp")
            .all(|step| matches!(step.mode, BuildMode::Skipped) && step.ok));
        assert_eq!(
            rerun_designer_calls.matches("/LoadConfigFromFiles").count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn edt_extension_build_with_ibcmd_forces_full_import_after_incremental_export() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let ibcmd_script = dir.path().join("ibcmd");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let ibcmd_calls = dir.path().join("ibcmd-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_edt_extension(&base);
        fs::write(
            base.join("exts").join("client-mcp").join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>client_mcp</name>\n</projectDescription>\n",
        )
        .expect("write .project");
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed ext\nendprocedure",
        )
        .expect("write ext");
        write_ibcmd_script_answering(&ibcmd_script, &ibcmd_calls, None);
        write_edt_script(&edt_script, &edt_calls, None);

        let mut config = build_edt_config(&base, &work, &ibcmd_script, &edt_script);
        config.providers = crate::domain::capability::ibcmd_for_every_choice();
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "client_mcp".to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: PathBuf::from("exts/client-mcp"),
        }];
        prime_edt_snapshots(&config);
        record_ibcmd_generation(&config, "client_mcp");
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed after snapshot\nendprocedure",
        )
        .expect("modify ext");

        let result = run_build(&config, &build_args(false)).expect("build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");
        let ibcmd_calls_text = fs::read_to_string(&ibcmd_calls).expect("ibcmd calls");

        assert!(result.ok);
        assert!(result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::EdtExport) && step.ok
        }));
        assert!(result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::Full) && step.ok
        }));
        assert!(!result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::Partial { .. })
        }));
        assert!(edt_calls_text.contains("export --project-name client_mcp"));
        assert!(ibcmd_calls_text.contains("config import"));
        assert!(ibcmd_calls_text.contains("--extension client_mcp"));
        assert!(!ibcmd_calls_text.contains("config import files"));
        assert!(!ibcmd_calls_text.contains("--partial"));
        assert_eq!(edt_storage_generation(&config, "client_mcp"), 2);
        assert_eq!(storage_generation(&config, "client_mcp"), 1);
    }

    #[cfg(unix)]
    #[test]
    fn an_edt_extension_whose_apply_failed_keeps_the_generated_designer_snapshot() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_edt_extension(&base);
        fs::write(
            base.join("exts").join("client-mcp").join(".project"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>client_mcp</name>\n</projectDescription>\n",
        )
        .expect("write .project");
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed ext\nendprocedure",
        )
        .expect("write ext");
        write_designer_script_answering(
            &platform_script,
            &designer_calls,
            Some("/UpdateDBCfg -Extension client_mcp"),
        );
        write_edt_script(&edt_script, &edt_calls, None);

        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        config.source_sets = vec![SourceSetConfig {
            depends_on: Vec::new(),
            name: "client_mcp".to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: PathBuf::from("exts/client-mcp"),
        }];
        prime_edt_snapshots(&config);
        fs::write(
            base.join("exts").join("client-mcp").join("Module.bsl"),
            "procedure Test()\n  // changed after snapshot\nendprocedure",
        )
        .expect("modify ext");

        let failure = run_build(&config, &forced_build_args()).expect_err("expected failure");
        let result = failure
            .payload
            .expect("build failures should preserve a structured payload");
        let designer_storage_path = SourceSetsService::new(&config)
            .designer_contexts()
            .into_iter()
            .find(|context| context.name() == "client_mcp")
            .expect("designer context")
            .storage_path(&config.work_path)
            .expect("memory path");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");

        assert!(!result.ok);
        assert!(matches!(result.steps[0].mode, BuildMode::EdtExport));
        assert!(result.steps[0].ok);
        assert!(result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::Full) && !step.ok
        }));
        assert!(!result.steps.iter().any(|step| {
            step.source_set == "client_mcp" && matches!(step.mode, BuildMode::Partial { .. })
        }));
        assert!(designer_calls_text.contains("/UpdateDBCfg -Extension client_mcp"));
        assert_eq!(edt_storage_generation(&config, "client_mcp"), 2);
        assert!(designer_storage_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn edt_build_reuses_single_interactive_session_for_multiple_source_sets() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        write_designer_script(&platform_script, &designer_calls, None);
        write_interactive_edt_script(&edt_script, &edt_calls);
        let mut config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        config.tools.edt_cli.interactive_mode = true;
        prime_edt_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed main\nendprocedure",
        )
        .expect("modify edt main");
        fs::write(
            base.join("ext").join("CommonModules").join("Module.bsl"),
            "procedure Test()\n  // changed ext\nendprocedure",
        )
        .expect("modify edt ext");

        let result = run_build(&config, &forced_build_args()).expect("build");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");

        assert!(result.ok);
        assert_eq!(edt_calls_text.matches("START").count(), 1);
        assert_eq!(edt_calls_text.matches("EXIT").count(), 1);
        assert_eq!(edt_calls_text.matches("export --project-name").count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn edt_build_loads_generated_designer_diff_even_when_edt_sources_are_unchanged() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        write_designer_script(&platform_script, &designer_calls, None);
        write_edt_script(&edt_script, &edt_calls, None);
        let config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        prime_edt_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed in edt\nendprocedure",
        )
        .expect("modify edt main");

        run_build(&config, &build_args(false)).expect("initial build");

        fs::write(
            designer_snapshot(&config, "main").join("exported.txt"),
            "generated designer drift\n",
        )
        .expect("modify generated designer source");

        let edt_generation_before = edt_storage_generation(&config, "main");
        let designer_generation_before = storage_generation(&config, "main");

        let result = run_build(&config, &build_args(false)).expect("second build");
        let designer_calls_text = fs::read_to_string(&designer_calls).expect("designer calls");
        let edt_calls_text = fs::read_to_string(&edt_calls).expect("edt calls");

        assert!(result.steps.iter().any(|step| {
            step.source_set == "main" && matches!(step.mode, BuildMode::Skipped) && step.ok
        }));
        assert!(result.steps.iter().any(|step| {
            step.source_set == "main" && matches!(step.mode, BuildMode::Partial { .. }) && step.ok
        }));
        assert_eq!(
            edt_calls_text.matches("export --project-name main").count(),
            1
        );
        assert_eq!(
            designer_calls_text.matches("/LoadConfigFromFiles").count(),
            2
        );
        assert_eq!(
            edt_storage_generation(&config, "main"),
            edt_generation_before
        );
        assert_eq!(
            storage_generation(&config, "main"),
            designer_generation_before + 1
        );
    }

    #[cfg(unix)]
    #[test]
    fn edt_export_failure_stops_pipeline_before_designer_load() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        write_designer_script(&platform_script, &designer_calls, None);
        write_edt_script(&edt_script, &edt_calls, Some("export --project-name"));
        let config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        prime_edt_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed in edt\nendprocedure",
        )
        .expect("modify edt main");

        let failure = run_build(&config, &build_args(false)).expect_err("expected failure");
        let result = failure
            .payload
            .expect("build failures should preserve a structured payload");

        assert!(!result.ok);
        assert!(matches!(result.steps[0].mode, BuildMode::EdtExport));
        assert!(!result.steps[0].ok);
        assert!(!designer_calls.exists());
    }

    #[cfg(unix)]
    #[test]
    fn edt_export_success_without_configuration_xml_reports_export_diagnostics() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        write_designer_script(&platform_script, &designer_calls, None);
        write_edt_script_without_configuration(&edt_script, &edt_calls);
        let config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        prime_edt_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed in edt\nendprocedure",
        )
        .expect("modify edt main");

        let failure = run_build(&config, &build_args(false)).expect_err("expected failure");
        let result = failure
            .payload
            .expect("build failures should preserve a structured payload");
        let log_path = work
            .join("logs")
            .join("platform")
            .join("build-00-main-edt-export.log");
        let log_contents = fs::read_to_string(&log_path).expect("edt export log");

        assert!(!result.ok);
        assert!(matches!(result.steps[0].mode, BuildMode::EdtExport));
        assert!(!result.steps[0].ok);
        assert!(!designer_calls.exists());
        assert_eq!(edt_storage_generation(&config, "main"), 1);
        assert!(failure
            .error
            .message()
            .contains("did not produce required Designer file"));
        assert!(failure.error.message().contains("Configuration.xml"));
        assert!(failure.error.message().contains("edt export log path"));
        assert!(failure.error.message().contains("edt stdout detail"));
        assert!(failure.error.message().contains("edt stderr detail"));
        assert!(log_contents.contains("action: edt_export"));
        assert!(log_contents.contains("project-name: main"));
        assert!(log_contents.contains("edt stdout detail"));
        assert!(log_contents.contains("edt stderr detail"));
    }

    #[cfg(unix)]
    #[test]
    fn an_edt_push_whose_apply_failed_keeps_the_generated_designer_snapshot() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_script = dir.path().join("platform").join("bin").join("1cv8");
        let edt_script = dir.path().join("edt").join("1cedtcli");
        let designer_calls = dir.path().join("designer-calls.log");
        let edt_calls = dir.path().join("edt-calls.log");
        create_source_tree(&base);
        write_designer_script_answering(&platform_script, &designer_calls, Some("/UpdateDBCfg"));
        write_edt_script(&edt_script, &edt_calls, None);
        let config = build_edt_config(&base, &work, &dir.path().join("platform"), &edt_script);
        prime_edt_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed in edt\nendprocedure",
        )
        .expect("modify edt main");

        let failure = run_build(&config, &build_args(false)).expect_err("expected failure");
        let result = failure
            .payload
            .expect("build failures should preserve a structured payload");
        let designer_storage_path = SourceSetsService::new(&config)
            .designer_contexts()
            .into_iter()
            .find(|context| context.name() == "main")
            .expect("designer context")
            .storage_path(&config.work_path)
            .expect("memory path");

        assert!(!result.ok);
        assert!(matches!(result.steps[0].mode, BuildMode::EdtExport));
        assert!(result.steps[0].ok);
        assert!(result.steps.iter().any(|step| {
            step.source_set == "main" && matches!(step.mode, BuildMode::Full) && !step.ok
        }));
        assert_eq!(edt_storage_generation(&config, "main"), 2);
        // Загрузка удалась, отказало применение: снимок Конфигуратора запомнен
        // (`INV.USE-CASES.A-PUSH-WHOSE-APPLY-FAILED-KEEPS-THE-LOAD`).
        assert!(designer_storage_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn no_changes_skips_platform_invocation() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_designer_script(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        prime_snapshots(&config);

        let result = run_build(&config, &build_args(false)).expect("build");

        assert!(result.ok);
        assert_eq!(result.steps.len(), 2);
        assert!(result
            .steps
            .iter()
            .all(|step| matches!(step.mode, BuildMode::Skipped) && step.ok));
        assert!(!calls.exists());
    }

    #[cfg(unix)]
    #[test]
    fn changed_configuration_runs_partial_load_and_commits_state() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_designer_script(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        prime_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed\nendprocedure",
        )
        .expect("modify main");

        let result = run_build(&config, &build_args(false)).expect("build");
        let calls_text = fs::read_to_string(&calls).expect("calls");

        assert!(matches!(result.steps[0].mode, BuildMode::Partial { .. }));
        assert!(result.steps[0].ok);
        assert!(calls_text.contains("/LoadConfigFromFiles"));
        assert!(calls_text.contains("-partial"));
        assert!(calls_text.contains("/UpdateDBCfg"));
        assert!(calls_text.contains("-listFile"));
        assert_eq!(storage_generation(&config, "main"), 2);
        assert_eq!(
            fs::read_dir(work.join("temp").join("partial-lists"))
                .expect("partial lists directory")
                .count(),
            0,
            "a successful partial load must remove its temporary list"
        );

        let rerun = run_build(&config, &build_args(false)).expect("rerun");
        assert!(matches!(rerun.steps[0].mode, BuildMode::Skipped));
    }

    #[cfg(unix)]
    #[test]
    fn failing_partial_load_preserves_list_file_and_reports_path() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_designer_script(&script, &calls, Some("/LoadConfigFromFiles"));
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        prime_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed\nendprocedure",
        )
        .expect("modify main");

        let failure = run_build(&config, &build_args(false)).expect_err("partial load fails");
        let message = failure.error.message();
        let marker = "partial load list path: ";
        let list_path = message
            .split(marker)
            .nth(1)
            .map(str::trim)
            .map(PathBuf::from)
            .expect("partial list path in error");
        let list_contents = fs::read_to_string(&list_path).expect("preserved partial list");
        let payload = failure
            .payload
            .as_ref()
            .expect("build failures should preserve a structured payload");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Platform);
        assert!(matches!(payload.steps[0].mode, BuildMode::Partial { .. }));
        assert!(!payload.steps[0].ok);
        assert!(list_path.starts_with(work.join("temp").join("partial-lists")));
        assert!(list_contents.contains("Catalogs.Items/ObjectModule.bsl"));
        assert!(list_contents.contains("Catalogs.Items/ObjectModule.xml"));
        assert!(!list_contents.lines().any(|line| line == "Catalogs.Items"));
        assert_eq!(storage_generation(&config, "main"), 1);
    }

    #[cfg(unix)]
    #[test]
    fn failing_partial_load_dsl_setup_preserves_list_file_and_reports_path() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_designer_script(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        prime_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed\nendprocedure",
        )
        .expect("modify main");
        // Память о базе лежит под `localPath`: `workPath` после первой отправки может ещё не быть.
        fs::create_dir_all(&work).expect("work");
        fs::write(work.join("logs"), "not a directory").expect("block platform logs dir");

        let failure = run_build(&config, &build_args(false)).expect_err("partial load setup fails");
        let message = failure.error.message();
        let marker = "partial load list path: ";
        let list_path = message
            .split(marker)
            .nth(1)
            .and_then(|tail| tail.split(';').next())
            .map(str::trim)
            .map(PathBuf::from)
            .expect("partial list path in error");
        let list_contents = fs::read_to_string(&list_path).expect("preserved partial list");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Runtime);
        assert!(message.contains("failed to create platform logs dir"));
        assert!(list_path.starts_with(work.join("temp").join("partial-lists")));
        assert!(list_contents.contains("Catalogs.Items/ObjectModule.bsl"));
        assert!(!list_contents.lines().any(|line| line == "Catalogs.Items"));
        assert!(!calls.exists());
        assert_eq!(storage_generation(&config, "main"), 1);
    }

    #[test]
    fn partial_load_list_releases_writer_before_reader_and_cleans_up_after_use() {
        let temp = tempdir().expect("tempdir");
        let root = temp.path().join("src");
        fs::create_dir_all(&root).expect("source root");
        let source = root.join("Модуль.bsl");
        fs::write(&source, "module").expect("source file");
        let list_file = tempfile::NamedTempFile::new_in(temp.path()).expect("list file");
        let list_path = list_file.path().to_path_buf();

        #[cfg(unix)]
        let (creator_fd, creator_metadata) = {
            use std::os::fd::AsRawFd;
            (
                list_file.as_raw_fd(),
                list_file.as_file().metadata().expect("creator metadata"),
            )
        };

        let list = super::write_partial_load_list_or_preserve(&[source], &root, list_file)
            .expect("write partial load list");
        let path: &Path = list.as_ref();
        assert_eq!(path, list_path);

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;

            let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: fstat only writes to this valid output buffer. A descriptor closed
            // by the helper is allowed; another test may already have reused its number.
            let status = unsafe { libc::fstat(creator_fd, metadata.as_mut_ptr()) };
            if status == 0 {
                // SAFETY: a successful fstat initialized the complete stat structure.
                let metadata = unsafe { metadata.assume_init() };
                assert!(
                    i128::from(metadata.st_dev) != i128::from(creator_metadata.dev())
                        || i128::from(metadata.st_ino) != i128::from(creator_metadata.ino()),
                    "the partial-list creator still holds its file open while the reader runs"
                );
            } else {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::EBADF)
                );
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

            // Designer permits other readers, but no writer may remain open.
            let reader = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(path)
                .expect("Designer-style reader must open the list while its owner is alive");
            drop(reader);
        }

        assert_eq!(
            fs::read(path).expect("read list"),
            "\u{feff}Модуль.bsl".as_bytes()
        );
        drop(list);
        assert!(!list_path.exists(), "the list must be removed after use");
    }

    #[test]
    fn partial_load_list_write_error_preserves_list_file_path() {
        let temp = tempdir().expect("tempdir");
        let root = temp.path().join("src");
        let outside = temp.path().join("outside.bsl");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(&outside, "module").expect("outside file");
        let list_file = tempfile::NamedTempFile::new_in(temp.path()).expect("list file");
        let list_path = list_file.path().to_path_buf();

        let error = super::write_partial_load_list_or_preserve(&[outside], &root, list_file)
            .expect_err("write must fail for path outside root");

        let crate::support::error::AppError::Runtime(message) = error else {
            panic!("expected runtime error");
        };
        assert!(message.contains("failed to write partial load list"));
        assert!(message.contains("partial load list path:"));
        assert!(message.contains(&list_path.display().to_string()));
        assert!(list_path.exists());
    }

    #[test]
    fn a_partial_main_does_not_hide_the_extension_that_needs_loading() {
        use crate::domain::capability::OperationSize::ByChanges;

        let dir = tempdir().unwrap();
        let root = dir.path();
        create_source_tree(root);
        let mut config = build_config(
            root,
            &root.join("work"),
            &root.join("platform"),
            SourceFormat::Designer,
            Default::default(),
        );
        config.providers.clear();
        config.source_sets[1].depends_on = vec!["main".into()];
        prime_snapshots(&config);
        let scope = || {
            let context = ExecutionContext::cli(CommandName::Build);
            let mut args = build_args(false);
            args.source_set = Some("ext".into());
            args.dry_run = true;
            let analysis = super::analysis_before_selection(&context, &config, &args).unwrap();
            super::push_scope(&config, &args, analysis.as_ref())
        };
        assert_eq!(scope(), (ByChanges, false));
        fs::write(root.join("main/Catalogs.Items/ObjectModule.bsl"), "// main").unwrap();
        assert_eq!(scope(), (ByChanges, false));
        fs::write(root.join("ext/CommonModules/Module.bsl"), "// ext").unwrap();
        assert_eq!(scope(), (ByChanges, true));
    }

    #[cfg(unix)]
    #[test]
    fn changed_extension_only_loads_extension_and_preserves_other_storage() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("ibcmd");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_ibcmd_script_answering(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );
        prime_snapshots(&config);
        record_ibcmd_generation(&config, "ext");

        fs::write(
            base.join("ext").join("CommonModules").join("Module.bsl"),
            "procedure Test()\n  // ext changed\nendprocedure",
        )
        .expect("modify ext");

        let result = run_build(&config, &build_args(false)).expect("build");
        let calls_text = fs::read_to_string(&calls).expect("calls");

        assert!(matches!(result.steps[0].mode, BuildMode::Skipped));
        assert!(matches!(result.steps[1].mode, BuildMode::Partial { .. }));
        assert!(calls_text.contains("--extension ext"));
        assert_eq!(storage_generation(&config, "main"), 1);
        assert_eq!(storage_generation(&config, "ext"), 2);
    }

    #[cfg(unix)]
    #[test]
    fn source_set_build_analyzes_and_loads_only_requested_source_set() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("ibcmd");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_ibcmd_script_answering(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );
        prime_snapshots(&config);
        record_ibcmd_generation(&config, "ext");

        let service = SourceSetsService::new(&config);
        let main_context = service
            .designer_contexts()
            .into_iter()
            .find(|context| context.name() == "main")
            .expect("main context");
        fs::write(
            main_context
                .storage_path(&config.work_path)
                .expect("memory path"),
            "corrupt",
        )
        .expect("corrupt main");
        fs::write(
            base.join("ext").join("CommonModules").join("Module.bsl"),
            "procedure Test()\n  // ext changed\nendprocedure",
        )
        .expect("modify ext");

        let result = run_build(
            &config,
            &BuildArgs {
                dry_run: false,
                load: PushMode::Changes,
                source_set: Some("ext".to_owned()),
                apply: crate::use_cases::request::ApplyPolicy::Apply,
            },
        )
        .expect("build");
        let calls_text = fs::read_to_string(&calls).expect("calls");

        assert_eq!(result.steps.len(), 1);
        assert_eq!(result.steps[0].source_set, "ext");
        assert!(matches!(result.steps[0].mode, BuildMode::Partial { .. }));
        assert!(calls_text.contains("--extension ext"));
        assert_eq!(storage_generation(&config, "ext"), 2);
    }

    #[cfg(unix)]
    #[test]
    fn source_set_build_still_runs_configured_tool_extension_post_build_step() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        let artifact = dir.path().join("client_mcp.cfe");
        create_source_tree(&base);
        fs::write(&artifact, "cfe").expect("artifact");
        write_designer_script(&script, &calls, None);
        let mut config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig {
                path: artifact.clone(),
            }),
        });
        prime_snapshots(&config);

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // main changed\nendprocedure",
        )
        .expect("modify main");

        let result = run_build(
            &config,
            &BuildArgs {
                dry_run: false,
                load: PushMode::Changes,
                source_set: Some("main".to_owned()),
                apply: crate::use_cases::request::ApplyPolicy::Apply,
            },
        )
        .expect("build");
        let calls_text = fs::read_to_string(&calls).expect("calls");

        assert_eq!(result.steps.len(), 2);
        assert_eq!(result.steps[0].source_set, "main");
        assert_eq!(result.steps[1].source_set, "tool:client_mcp");
        assert!(matches!(result.steps[0].mode, BuildMode::Partial { .. }));
        assert!(matches!(result.steps[1].mode, BuildMode::Full));
        assert!(calls_text.contains("/LoadConfigFromFiles"));
        assert!(calls_text.contains("-partial"));
        assert!(calls_text.contains(&artifact.display().to_string()));
        assert!(calls_text.contains("-Extension client_mcp"));
    }

    #[cfg(unix)]
    #[test]
    fn source_set_build_rejects_unknown_source_set() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        create_source_tree(&base);
        write_designer_script(&script, &dir.path().join("calls.log"), None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );

        let failure = run_build(
            &config,
            &BuildArgs {
                dry_run: false,
                load: PushMode::Changes,
                source_set: Some("missing".to_owned()),
                apply: crate::use_cases::request::ApplyPolicy::Apply,
            },
        )
        .expect_err("unknown source-set must fail");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Validation);
        assert_eq!(failure.error.message(), "unknown source-set 'missing'");
        assert!(failure.payload.expect("payload").steps.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn full_rebuild_bypasses_analysis_and_recovers_from_corrupt_storage() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_designer_script(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        prime_snapshots(&config);

        let service = SourceSetsService::new(&config);
        for context in service.designer_contexts() {
            let storage_path = context
                .storage_path(&config.work_path)
                .expect("memory path");
            fs::write(storage_path, "corrupt").expect("corrupt storage");
        }

        let result = run_build(&config, &forced_build_args()).expect("build");
        let calls_text = fs::read_to_string(&calls).expect("calls");

        assert!(result
            .steps
            .iter()
            .all(|step| matches!(step.mode, BuildMode::Full)));
        assert!(!calls_text.contains("-partial"));
        assert_eq!(storage_generation(&config, "main"), 1);
        assert_eq!(storage_generation(&config, "ext"), 1);
    }

    #[cfg(unix)]
    #[test]
    fn full_rebuild_does_not_delete_storage_for_non_corruption_errors() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        create_source_tree(&base);
        write_designer_script(&script, &dir.path().join("calls.log"), None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        prime_snapshots(&config);

        let service = SourceSetsService::new(&config);
        let main_context = service
            .designer_contexts()
            .into_iter()
            .find(|context| context.name() == "main")
            .expect("main context");
        let storage_path = main_context
            .storage_path(&config.work_path)
            .expect("memory path");
        std::fs::remove_file(&storage_path).expect("remove storage file");
        std::fs::create_dir_all(&storage_path).expect("replace with directory");
        // Нечитаемая память — отсутствие памяти: `--full` отказал бы `untracked_base`, не тронув её,
        // а до записи состояния доходит только перезапись `--force`.
        let refused = run_build(&config, &build_args(true)).expect_err("no memory");
        assert_eq!(refused.error.kind(), UseCaseErrorKind::UntrackedBase);
        assert!(storage_path.is_dir());

        let failure = run_build(
            &config,
            &BuildArgs {
                load: PushMode::Force,
                ..build_args(true)
            },
        )
        .expect_err("failure");

        assert_eq!(failure.error.kind(), UseCaseErrorKind::Runtime);
        assert!(storage_path.exists());
        assert!(storage_path.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn failure_stops_pipeline_and_commits_only_successful_steps() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("ibcmd");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        // Отказывает только частичный импорт расширения.
        let ext_load = "--extension ext --partial";
        write_ibcmd_script_answering(&script, &calls, Some(ext_load));
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );
        prime_snapshots(&config);
        record_ibcmd_generation(&config, "ext");

        fs::write(
            base.join("main")
                .join("Catalogs.Items")
                .join("ObjectModule.bsl"),
            "procedure Test()\n  // changed\nendprocedure",
        )
        .expect("modify main");
        fs::write(
            base.join("ext").join("CommonModules").join("Module.bsl"),
            "procedure Test()\n  // changed ext\nendprocedure",
        )
        .expect("modify ext");

        let failure = run_build(&config, &build_args(false)).expect_err("failure");
        let result = failure
            .payload
            .expect("build failures should preserve a structured payload");
        let calls_text = fs::read_to_string(&calls).expect("calls");

        assert!(result.steps[0].ok);
        assert!(!result.steps[1].ok);
        assert!(result.steps[1]
            .message
            .as_deref()
            .expect("message")
            .contains("load failed for source-set 'ext' with exit code 17"));
        assert!(!calls_text.contains("config apply --extension ext"));
        assert_eq!(storage_generation(&config, "main"), 2);
        assert_eq!(storage_generation(&config, "ext"), 1);
    }

    fn without_apply(mut args: BuildArgs) -> BuildArgs {
        args.apply = crate::use_cases::request::ApplyPolicy::Defer;
        args
    }

    /// `push --no-apply` у Конфигуратора: загрузка и запись памяти исходников, без
    /// `/UpdateDBCfg`; шаг удачен и не применён (`INV.CLI.APPLY-IS-A-SEPARATE-STEP`).
    #[cfg(unix)]
    #[test]
    fn a_push_without_apply_loads_and_never_calls_update_db_cfg() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_designer_script_answering(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );

        let result = run_build(&config, &without_apply(forced_build_args())).expect("build");

        let calls_text = fs::read_to_string(&calls).expect("calls");
        assert!(calls_text.contains("/LoadConfigFromFiles"), "{calls_text}");
        assert!(!calls_text.contains("/UpdateDBCfg"), "{calls_text}");
        assert!(result.ok);
        assert!(result.steps.iter().all(|step| step.ok && !step.applied));
        assert!(result.steps[0]
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("loaded without apply"));
        assert_eq!(storage_generation(&config, "main"), 1);
    }

    /// `push --no-apply` у `ibcmd`: импорт без `config apply`.
    #[cfg(unix)]
    #[test]
    fn an_ibcmd_push_without_apply_imports_and_never_calls_config_apply() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("ibcmd");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        write_ibcmd_script(&script, &calls, None);
        let config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
        );

        let result = run_build(&config, &without_apply(forced_build_args())).expect("build");

        let calls_text = fs::read_to_string(&calls).expect("calls");
        assert!(calls_text.contains("config import"), "{calls_text}");
        assert!(!calls_text.contains("config apply"), "{calls_text}");
        assert!(result.ok);
        assert!(result.steps.iter().all(|step| !step.applied));
    }

    /// `--no-apply` откладывает и расширение-инструмент: оно загружается, но не применяется.
    #[cfg(unix)]
    #[test]
    fn a_push_without_apply_leaves_the_tool_extension_unapplied() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform = dir.path().join("platform").join("bin").join("1cv8");
        let calls = dir.path().join("designer.calls.log");
        let artifact = dir.path().join("client_mcp.cfe");
        create_source_tree(&base);
        fs::write(&artifact, "cfe").expect("artifact");
        write_designer_script(&platform, &calls, None);
        let mut config = build_config(
            &base,
            &work,
            &dir.path().join("platform"),
            SourceFormat::Designer,
            Default::default(),
        );
        config.source_sets.truncate(1);
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig { path: artifact }),
        });

        let result = run_build(&config, &without_apply(build_args(true))).expect("build");

        let calls_text = fs::read_to_string(&calls).expect("calls");
        assert!(calls_text.contains("/LoadCfg"), "{calls_text}");
        assert!(!calls_text.contains("/UpdateDBCfg"), "{calls_text}");
        let tool = result
            .steps
            .iter()
            .find(|step| step.source_set == "tool:client_mcp")
            .expect("tool step");
        assert!(tool.ok && !tool.applied, "{tool:?}");
    }

    /// Отправка без изменений, применившая своё непринятое, называет отмену, которую отложило
    /// применение, один раз — и рядом со стёртой записью поколения.
    #[cfg(unix)]
    #[test]
    fn a_cancellation_deferred_by_applying_the_unapplied_is_named_once() {
        use crate::domain::capability::Provider;
        use crate::domain::status::GenerationAfter;
        use crate::use_cases::agent_session::{ApplyMark, GenerationLedger};
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        let held = HeldCommand::in_dir(dir.path());
        write_designer_script_with(
            &script,
            &calls,
            &format!(
                "{}case \"$args\" in *GetConfigGenerationID*) printf '{ZERO_GENERATION}' > \"$out\" ;; esac",
                held.script_branch("/UpdateDBCfg", 0)
            ),
        );
        let mut config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        config.source_sets.truncate(1);
        prime_snapshots(&config);
        let set = SourceSetsService::new(&config)
            .designer_contexts()
            .into_iter()
            .find(|set| set.name() == "main")
            .expect("main");
        GenerationLedger::of(&set)
            .expect("ledger")
            .record_as(
                Provider::Designer,
                ZERO_GENERATION,
                GenerationAfter::Build,
                ApplyMark::Unapplied,
            )
            .expect("record");

        let result = push_interrupted_while_held(&config, &held, &build_args(false))
            .expect("the push ran to its end");

        let step = &result.steps[0];
        assert!(step.applied, "{step:?}");
        let message = step.message.as_deref().unwrap_or_default();
        assert_eq!(
            message
                .matches("unsafe interruption was not performed")
                .count(),
            1,
            "{message}"
        );
    }

    /// A successfully completed apply that deferred cancellation still records all source bytes.
    #[cfg(unix)]
    #[test]
    fn a_completed_full_step_records_hashes_after_deferred_cancellation() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let script = dir.path().join("1cv8");
        let calls = dir.path().join("calls.log");
        create_source_tree(&base);
        let held = HeldCommand::in_dir(dir.path());
        write_designer_script_with(&script, &calls, &held.script_branch("/UpdateDBCfg", 0));
        let mut config = build_config(
            &base,
            &work,
            &script,
            SourceFormat::Designer,
            Default::default(),
        );
        config.source_sets.truncate(1);
        let result =
            push_interrupted_while_held(&config, &held, &build_args(true)).expect("completed step");
        assert!(result.steps[0].applied);
        assert!(result.steps[0]
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("unsafe interruption was not performed"));
        let source = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        let storage = crate::change_detection::hash_storage::HashStorage::new(
            source.storage_path(&work).expect("memory path"),
        );
        let snapshot = storage.load_snapshot().expect("completed memory");
        assert!(snapshot.generation > 0);
        assert!(!snapshot.entries.is_empty());
        assert!(matches!(
            crate::change_detection::analyzer::analyze_context(&source, &work, &mut || false)
                .outcome,
            Ok(crate::change_detection::analyzer::AnalysisOutcome::NoChanges)
        ));
    }

    /// The existing synchronous completion event makes cancellation deterministic:
    /// EDT already exported and recorded its bytes, but no Designer load has started.
    #[cfg(unix)]
    #[test]
    fn cancellation_after_edt_export_keeps_completed_work_in_the_response() {
        use tracing_subscriber::{layer::SubscriberExt, Layer};
        struct CancelCompleted(CancellationToken);
        impl<S: tracing::Subscriber> Layer<S> for CancelCompleted {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                #[derive(Default)]
                struct Completed {
                    set: bool,
                    succeeded: bool,
                    completed: bool,
                }
                impl tracing::field::Visit for Completed {
                    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {
                    }
                    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                        match field.name() {
                            "timeline_label" => self.set = value == "main:",
                            "timeline_status" => self.succeeded = value == "succeeded",
                            "timeline_detail" => self.completed = value == "✓ completed",
                            _ => (),
                        }
                    }
                }
                let mut completed = Completed::default();
                event.record(&mut completed);
                if completed.set && completed.succeeded && completed.completed {
                    self.0.cancel();
                }
            }
        }
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let platform_home = dir.path().join("platform");
        let designer = platform_home.join("bin/1cv8");
        let edt = dir.path().join("edt/1cedtcli");
        let designer_calls = dir.path().join("designer.calls");
        let edt_calls = dir.path().join("edt.calls");
        create_source_tree(&base);
        write_designer_script_answering(&designer, &designer_calls, None);
        write_edt_script(&edt, &edt_calls, None);
        let mut config = build_edt_config(&base, &work, &platform_home, &edt);
        config.source_sets.truncate(1);
        config.providers.insert(
            crate::domain::capability::Operation::Build,
            crate::domain::capability::Provider::Designer,
        );
        prime_edt_snapshots(&config);
        crate::use_cases::exchange_guard::remember_unknown_sets(&config);
        std::fs::write(
            base.join("main/Catalogs.Items/ObjectModule.bsl"),
            "modified EDT source",
        )
        .expect("edit");
        let token = CancellationToken::new();
        let context = ExecutionContext::cli(CommandName::Build).with_cancellation(token.clone());
        // tracing-core's single-dispatch optimization asks the registering
        // thread's default dispatcher. Keep a second registry alive so an
        // unrelated thread cannot cache this shared event as disabled.
        let sibling_dispatch = tracing::Dispatch::new(tracing_subscriber::registry());
        let subscriber = tracing_subscriber::registry().with(CancelCompleted(token.clone()));
        let result = tracing::subscriber::with_default(subscriber, || {
            // Another build may first register the shared event on a thread
            // without this test's scoped subscriber.
            std::thread::spawn(|| {
                super::log_build_step_timeline(&crate::domain::build::BuildStep {
                    source_set: "other".to_owned(),
                    mode: BuildMode::EdtExport,
                    ok: true,
                    applied: false,
                    message: Some("EDT export completed".to_owned()),
                    duration_ms: 0,
                });
            })
            .join()
            .expect("sibling build completion");
            assert!(
                !token.is_cancelled(),
                "sibling event is not this build's completion"
            );
            super::execute(&context, &config, &build_args(false))
        });
        drop(sibling_dispatch);
        let failure = result.expect_err("cancel after export");
        assert!(
            token.is_cancelled(),
            "completion event triggered cancellation"
        );
        assert_eq!(
            failure.error.kind(),
            UseCaseErrorKind::Cancelled(CancelledAt::Boundary)
        );
        let payload = failure
            .payload
            .expect("completed work remains in command data");
        assert!(payload.provider_dispatched, "EDT received work");
        assert!(payload
            .steps
            .iter()
            .any(|step| step.mode == BuildMode::EdtExport && step.ok));
        assert!(fs::read_to_string(edt_calls)
            .expect("EDT calls")
            .contains("--configuration-files"));
        let calls = fs::read_to_string(designer_calls).unwrap_or_default();
        assert!(
            !calls.contains("/LoadConfigFromFiles"),
            "cancel before Designer load: {calls}"
        );
        let edt_context = SourceSetsService::new(&config).edt_contexts().remove(0);
        assert!(matches!(
            crate::change_detection::analyzer::analyze_context(&edt_context, &work, &mut || false)
                .outcome,
            Ok(crate::change_detection::analyzer::AnalysisOutcome::NoChanges)
        ));
    }

    #[test]
    fn build_result_stays_json_serializable() {
        let result = crate::domain::build::BuildResult {
            detection: Default::default(),
            provider: None,
            provider_dispatched: true,
            ok: true,
            steps: vec![
                crate::domain::build::BuildStep {
                    source_set: "main".to_owned(),
                    mode: BuildMode::Full,
                    ok: true,
                    message: Some("forced full rebuild".to_owned()),
                    duration_ms: 1,
                    applied: false,
                },
                crate::domain::build::BuildStep {
                    source_set: "ext".to_owned(),
                    mode: BuildMode::Skipped,
                    ok: false,
                    message: Some("aborted after previous failure".to_owned()),
                    duration_ms: 0,
                    applied: false,
                },
            ],
            duration_ms: 42,
            sessions: None,
        };

        let json = serde_json::to_value(result).expect("json");
        assert_eq!(BUILD_COMMAND, "push");
        assert_eq!(json["steps"][0]["mode"], "full");
    }

    /// Read the actual import argument while an editor has a different module on disk.
    struct ImportReader<'a> {
        original: &'a Path,
        partial: bool,
        called: std::cell::Cell<bool>,
    }

    impl crate::platform::process::ProcessRunner for ImportReader<'_> {
        fn run_with_policy(
            &self,
            request: &crate::platform::process::ProcessRequest,
            _: &crate::platform::process::ProcessExecutionPolicy,
        ) -> Result<crate::platform::process::ProcessResult, crate::platform::process::ProcessError>
        {
            use crate::platform::process::ProcessResult;
            assert!(!self.called.replace(true));
            let arg = |name: &str| {
                request
                    .args
                    .windows(2)
                    .find(|pair| pair[0] == name)
                    .map(|pair| Path::new(&pair[1]))
            };
            let root = arg("/LoadConfigFromFiles")
                .or_else(|| arg("--base-dir"))
                .unwrap_or_else(|| Path::new(request.args.last().unwrap()));
            let module = "CommonModules/Tools/Ext/Module.bsl";
            fs::write(self.original, "A2").unwrap();
            assert_eq!(fs::read(root.join(module)).unwrap(), b"A1");
            assert!(root.join("Configuration.xml").is_file());
            assert_eq!(root.join("CommonModules/Tools.xml").exists(), !self.partial);
            if self.partial {
                if let Some(list) = arg("-listFile") {
                    let text = fs::read_to_string(list).unwrap();
                    assert_eq!(
                        Path::new(text.trim_start_matches('\u{feff}')),
                        Path::new(module)
                    );
                } else {
                    assert_eq!(Path::new(request.args.last().unwrap()), Path::new(module));
                }
            }
            fs::write(self.original, "A1").unwrap();
            Ok(ProcessResult {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
                interruption: None,
            })
        }

        fn spawn(
            &self,
            _: &crate::platform::process::ProcessRequest,
            _: &crate::platform::process::WorkGiven,
        ) -> Result<crate::platform::process::SpawnResult, crate::platform::process::ProcessError>
        {
            unreachable!()
        }
    }

    #[test]
    fn selected_full_and_partial_imports_survive_a_late_edit_and_remember_only_the_import() {
        use super::{inputs::LoadInputs, StepCommit};
        use crate::change_detection::{analyzer::AnalysisOutcome, partial_load::CONFIGURATION_XML};
        use crate::use_cases::source_changes;
        for full in [false, true] {
            let tmp = tempdir().unwrap();
            let base = tmp.path();
            let config = build_config(
                base,
                &base.join("work"),
                base,
                SourceFormat::Designer,
                Default::default(),
            );
            let source = SourceSetsService::new(&config)
                .designer_contexts()
                .into_iter()
                .find(|s| s.name() == "main")
                .unwrap();
            let root = source.path();
            let module = root.join("CommonModules/Tools/Ext/Module.bsl");
            fs::create_dir_all(module.parent().unwrap()).unwrap();
            fs::write(root.join(CONFIGURATION_XML), "<MetaDataObject><Configuration><ChildObjects><CommonModule>Tools</CommonModule></ChildObjects></Configuration></MetaDataObject>").unwrap();
            fs::write(root.join("CommonModules/Tools.xml"), "owner").unwrap();
            fs::write(&module, "A0").unwrap();
            crate::change_detection::analyzer::rescan_and_commit_full(&source, &config.work_path)
                .unwrap();
            fs::write(&module, "A1").unwrap();
            let execution = ExecutionContext::cli(CommandName::Build);
            let analysis = source_changes::analyze(
                &execution,
                std::slice::from_ref(&source),
                &config.work_path,
                None,
                true,
            )
            .unwrap()
            .pop()
            .unwrap();
            let Ok(AnalysisOutcome::Changes { prepared, .. }) = analysis.outcome else {
                panic!("expected an edit")
            };
            let commit = if full {
                StepCommit::Selected
            } else {
                StepCommit::Prepared(prepared)
            };
            let paths = (!full).then_some(std::slice::from_ref(&module));
            let set = &config.source_sets[0];
            let reader = ImportReader {
                original: &module,
                partial: !full,
                called: Default::default(),
            };
            let mut attempted = false;
            super::execute_source_set_step(
                &execution,
                &config,
                &base.join("1cv8"),
                &reader,
                set,
                &source,
                &source,
                0,
                paths,
                &commit,
                super::ApplyPolicy::Defer,
                &mut attempted,
            )
            .unwrap();
            assert!(attempted);
            assert!(reader.called.replace(false));
            let mut attempted = false;
            super::execute_source_set_step_ibcmd(
                &execution,
                &config,
                &base.join("ibcmd"),
                &reader,
                set,
                &source,
                &source,
                paths,
                &commit,
                super::ApplyPolicy::Defer,
                &mut attempted,
            )
            .unwrap();
            assert!(attempted);
            assert!(reader.called.get());
            let inputs = LoadInputs::selected(&execution, &config, &source, paths).unwrap();
            let agent = base.join("agent");
            let name = crate::use_cases::agent_session::expose_dir(
                &agent,
                "load",
                inputs.root(),
                crate::change_detection::runner_dirs::RunnerDirs::of(&config),
            )
            .unwrap();
            fs::write(&module, "A2").unwrap();
            assert_eq!(
                fs::read(agent.join(&name).join("CommonModules/Tools/Ext/Module.bsl")).unwrap(),
                b"A1"
            );
            crate::use_cases::agent_session::withdraw_dir(&agent, &name);
            assert_eq!(inputs.root().join("CommonModules/Tools.xml").exists(), full);
            assert!(inputs.root().join(CONFIGURATION_XML).exists());
            fs::write(&module, "A1").unwrap();
            fs::write(&module, "A3").unwrap();
            super::commit_step_state(&execution, &source, &config.work_path, &commit).unwrap();
            let current = crate::change_detection::analyzer::analyze_context(
                &source,
                &config.work_path,
                &mut || false,
            );
            assert!(
                matches!(current.outcome,Ok(AnalysisOutcome::Changes{changes,..}) if changes.len()==1 && changes[0].path==module)
            );
            fs::write(&module, "A1").unwrap();
            let current = crate::change_detection::analyzer::analyze_context(
                &source,
                &config.work_path,
                &mut || false,
            );
            assert!(matches!(current.outcome, Ok(AnalysisOutcome::NoChanges)));
        }
    }

    #[test]
    fn root_dependencies_and_sftp_descriptors_are_taken_from_the_selected_version() {
        use super::inputs::{send_selected, LoadInputs};
        use crate::use_cases::source_changes;
        let tmp = tempdir().unwrap();
        let base = tmp.path();
        let config = build_config(
            base,
            &base.join("work"),
            base,
            SourceFormat::Designer,
            Default::default(),
        );
        let source = SourceSetsService::new(&config)
            .designer_contexts()
            .into_iter()
            .find(|s| s.name() == "main")
            .unwrap();
        let root = source.path();
        let module = root.join("CommonModules/Tools/Ext/Module.bsl");
        let owner = root.join("CommonModules/Tools.XML");
        let xml = root.join("configuration.XML");
        fs::create_dir_all(module.parent().unwrap()).unwrap();
        fs::write(&xml, "<MetaDataObject><Configuration><ChildObjects><CommonModule>Tools</CommonModule></ChildObjects></Configuration></MetaDataObject>").unwrap();
        fs::write(&owner, "owner").unwrap();
        fs::write(&module, "A1").unwrap();
        let execution = ExecutionContext::cli(CommandName::Build);
        source_changes::analyze(
            &execution,
            std::slice::from_ref(&source),
            &config.work_path,
            None,
            true,
        )
        .unwrap();
        fs::write(root.join("CommonModules/Tools/Ext/Late.bsl"), "late").unwrap();
        let inputs = LoadInputs::selected(
            &execution,
            &config,
            &source,
            Some(std::slice::from_ref(&xml)),
        )
        .unwrap();
        assert!(inputs.root().join("CommonModules/Tools.XML").is_file());
        assert_eq!(
            fs::read(inputs.root().join("CommonModules/Tools/Ext/Module.bsl")).unwrap(),
            b"A1"
        );
        assert!(!inputs
            .root()
            .join("CommonModules/Tools/Ext/Late.bsl")
            .exists());
        let mut sent = std::collections::BTreeMap::new();
        let paths = send_selected(
            &execution,
            &source,
            Some(std::slice::from_ref(&module)),
            |name, bytes| {
                assert!(sent.insert(name.to_owned(), bytes.to_vec()).is_none());
                Ok(())
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent["CommonModules/Tools.XML"], b"owner");
        assert_eq!(sent["CommonModules/Tools/Ext/Module.bsl"], b"A1");
        assert!(sent.contains_key("configuration.XML"));
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&owner));
        fs::write(&owner, "changed").unwrap();
        assert!(send_selected(
            &execution,
            &source,
            Some(std::slice::from_ref(&module)),
            |name, _| {
                assert_ne!(name, "CommonModules/Tools.XML");
                Ok(())
            }
        )
        .is_err());
        assert!(source_changes::selected_files(&execution, &source)
            .unwrap()
            .is_none());
        let execution = ExecutionContext::cli(CommandName::Build);
        source_changes::analyze(
            &execution,
            std::slice::from_ref(&source),
            &config.work_path,
            None,
            true,
        )
        .unwrap();
        let mut writes = 0;
        assert!(send_selected(&execution, &source, None, |_, _| {
            writes += 1;
            if writes == 2 {
                Err(crate::support::error::AppError::SourceLoadNotStarted(
                    "transfer interrupted".to_owned(),
                ))
            } else {
                Ok(())
            }
        })
        .is_err());
        assert_eq!(writes, 2);
        assert!(source_changes::selected_files(&execution, &source)
            .unwrap()
            .is_none());
        source_changes::analyze(
            &execution,
            std::slice::from_ref(&source),
            &config.work_path,
            None,
            true,
        )
        .unwrap();
        fs::remove_file(&module).unwrap();
        assert!(LoadInputs::selected(&execution, &config, &source, Some(&[xml])).is_err());
        assert!(source_changes::selected_files(&execution, &source)
            .unwrap()
            .is_none());
    }
}
