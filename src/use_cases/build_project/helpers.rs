use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::change_detection::analyzer::{self, AnalysisOutcome, PreparedStateUpdate};
use crate::change_detection::partial_load::{self, LoadDecision};
use crate::config::model::{AppConfig, SourceSetConfig, SourceSetPurpose};
use crate::domain::build::{BuildMode, BuildResult, BuildStep};
use crate::domain::progress::ProgressPhase;
use crate::domain::source_set::SourceSetContext;
use crate::platform::designer::DesignerDsl;
use crate::platform::ibcmd::IbcmdError;
use crate::platform::process::ProcessRunner;
use crate::platform::result::PlatformCommandResult;
use crate::support::error::AppError;
use crate::use_cases::build_progress::log_build_step_timeline;
use crate::use_cases::build_progress::{log_timeline_stage, TimelineStageStatus};
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::extension_identity::build_extension_name as extension_name;
use crate::use_cases::interruption;
use tracing::debug;

pub(super) type AnalysisByName =
    HashMap<String, Result<AnalysisOutcome, analyzer::ChangeDetectionError>>;

pub(super) enum StepCommit {
    Prepared(PreparedStateUpdate),
    Selected,
}

/// Чем кончилось применение после удачной загрузки набора.
pub(super) enum AfterLoad {
    Applied,
    /// `push --no-apply`: загружено, применение отложено до `apply`.
    Deferred,
    /// Загрузка удалась, применение нет: загруженное запоминается как непринятое
    /// (`INV.USE-CASES.A-PUSH-WHOSE-APPLY-FAILED-KEEPS-THE-LOAD`).
    Failed(AppError),
    /// Сверка перед применением остановила шаг. Повторное чтение приписало бы нам чужую запись.
    Stopped {
        loaded: Option<String>,
        error: AppError,
    },
}

impl AfterLoad {
    pub(super) const fn applied(&self) -> bool {
        matches!(self, Self::Applied)
    }

    /// Признак записи поколения после этой загрузки.
    pub(super) const fn mark(&self) -> crate::use_cases::agent_session::ApplyMark {
        if self.applied() {
            crate::use_cases::agent_session::ApplyMark::Applied
        } else {
            crate::use_cases::agent_session::ApplyMark::Unapplied
        }
    }
}

/// Удачная загрузка набора: предупреждения шага и исход применения после неё.
pub(super) struct Loaded {
    pub(super) warnings: Vec<String>,
    pub(super) apply: AfterLoad,
}

pub(super) enum StepPlan {
    Skip {
        message: String,
        ok: bool,
    },
    Execute {
        mode: BuildMode,
        message: String,
        partial_paths: Option<Vec<PathBuf>>,
        commit: StepCommit,
    },
}

/// Text of a change-detection failure for the response, with the ways out it has.
///
/// Foreign memory is left by a full pull or a full push of the same source set against the
/// same base; the commands carry the global keys of this run, so the advice run as written
/// does not dump or load another base or another project.
pub(super) fn change_detection_failure(
    error: &analyzer::ChangeDetectionError,
    context: &ExecutionContext,
) -> Result<String, AppError> {
    Ok(match error {
        analyzer::ChangeDetectionError::Interrupted => {
            return Err(interruption::pending_interruption_error(
                context,
                "during source analysis",
            )
            .unwrap_or_else(|| {
                AppError::Runtime(
                    "source analysis interrupted without a command cancellation".to_owned(),
                )
            }));
        }
        analyzer::ChangeDetectionError::ForeignMemory { source_set, .. } => {
            format!(
                "{error}. If the infobase holds the right state, save local changes before running a full pull {}, which replaces the directory of source-set '{source_set}' and discards its uncommitted changes, to record it; if the source directory does, run {}, which loads it whole and replaces the configuration in the infobase",
                context.advised_pull_force(source_set),
                context.advised_push_force(Some(source_set)),
            )
        }
        analyzer::ChangeDetectionError::StorageHard { .. }
        | analyzer::ChangeDetectionError::ConcurrentStateModified { .. } => error.to_string(),
    })
}

pub(super) fn plan_configurator_load_step(
    execution: &ExecutionContext,
    source_set: &SourceSetConfig,
    source_context: &SourceSetContext,
    full_rebuild: bool,
    analysis_by_name: Option<&AnalysisByName>,
) -> Result<StepPlan, analyzer::ChangeDetectionError> {
    if full_rebuild {
        return Ok(StepPlan::Execute {
            mode: BuildMode::Full,
            message: "forced full rebuild".to_owned(),
            partial_paths: None,
            commit: StepCommit::Selected,
        });
    }

    let outcome = analysis_by_name
        .and_then(|analysis| analysis.get(&source_set.name))
        .cloned()
        .expect("every source-set must have an analysis result")?;
    Ok(plan_load_from_analysis(
        execution,
        LoadPlanSource::Configurator,
        source_set,
        source_context,
        outcome,
    ))
}

pub(super) fn plan_edt_export_step(
    source_set: &SourceSetConfig,
    full_rebuild: bool,
    analysis_by_name: Option<&AnalysisByName>,
) -> Result<StepPlan, analyzer::ChangeDetectionError> {
    if full_rebuild {
        return Ok(StepPlan::Execute {
            mode: BuildMode::EdtExport,
            message: "forced EDT export (--full)".to_owned(),
            partial_paths: None,
            commit: StepCommit::Selected,
        });
    }

    match analysis_by_name
        .and_then(|analysis| analysis.get(&source_set.name))
        .cloned()
        .expect("every source-set must have an EDT analysis result")?
    {
        AnalysisOutcome::NoChanges => {
            debug!(
                source_set = source_set.name.as_str(),
                found_changes = 0,
                "edt change analysis result: found 0 change(s)"
            );
            Ok(StepPlan::Skip {
                message: "no changes".to_owned(),
                ok: true,
            })
        }
        AnalysisOutcome::Fallback => {
            debug!(
                source_set = source_set.name.as_str(),
                "edt change analysis result: fallback to full export/load after recoverable issue"
            );
            log_timeline_stage(
                &source_set.name,
                ProgressPhase::Inspect,
                "fallback to full export/load after recoverable issue",
                TimelineStageStatus::Succeeded,
            );
            Ok(StepPlan::Execute {
                mode: BuildMode::EdtExport,
                message: "fallback to EDT export after recoverable change-detection issue"
                    .to_owned(),
                partial_paths: None,
                commit: StepCommit::Selected,
            })
        }
        AnalysisOutcome::Changes { changes, prepared } => {
            log_change_analysis(source_set.name.as_str(), &changes);
            Ok(StepPlan::Execute {
                mode: BuildMode::EdtExport,
                message: "EDT export after change detection".to_owned(),
                partial_paths: None,
                commit: StepCommit::Prepared(prepared),
            })
        }
    }
}

pub(super) fn plan_generated_designer_load_step(
    execution: &ExecutionContext,
    source_set: &SourceSetConfig,
    designer_context: &SourceSetContext,
    full_rebuild: bool,
    edt_stage_skipped: bool,
    work_path: &Path,
    checked: Option<Result<AnalysisOutcome, analyzer::ChangeDetectionError>>,
) -> Result<StepPlan, analyzer::ChangeDetectionError> {
    if edt_stage_skipped && !designer_context.path().exists() {
        return Ok(StepPlan::Skip {
            message: "no changes".to_owned(),
            ok: true,
        });
    }

    let outcome = checked.unwrap_or_else(|| {
        crate::use_cases::source_changes::observe_generated(execution, designer_context, work_path)
    })?;
    if full_rebuild {
        return Ok(StepPlan::Execute {
            mode: BuildMode::Full,
            message: "full load from EDT export (--full)".to_owned(),
            partial_paths: None,
            commit: StepCommit::Selected,
        });
    }

    Ok(plan_load_from_analysis(
        execution,
        LoadPlanSource::GeneratedDesigner,
        source_set,
        designer_context,
        outcome,
    ))
}

fn plan_load_from_analysis(
    execution: &ExecutionContext,
    source: LoadPlanSource,
    source_set: &SourceSetConfig,
    source_context: &SourceSetContext,
    outcome: AnalysisOutcome,
) -> StepPlan {
    match outcome {
        AnalysisOutcome::NoChanges => {
            debug!(
                source_set = source_set.name.as_str(),
                found_changes = 0,
                "change analysis result: found 0 change(s)"
            );
            StepPlan::Skip {
                message: "no changes".to_owned(),
                ok: true,
            }
        }
        AnalysisOutcome::Fallback => {
            debug!(
                source_set = source_set.name.as_str(),
                "change analysis result: fallback to full load after recoverable issue"
            );
            log_timeline_stage(
                &source_set.name,
                ProgressPhase::Inspect,
                "fallback to full load after recoverable issue",
                TimelineStageStatus::Succeeded,
            );
            StepPlan::Execute {
                mode: BuildMode::Full,
                message: "fallback to full load after recoverable change-detection issue"
                    .to_owned(),
                partial_paths: None,
                commit: StepCommit::Selected,
            }
        }
        AnalysisOutcome::Changes { changes, prepared } => {
            log_change_analysis(source_set.name.as_str(), &changes);
            plan_partial_or_full_load(
                source_set,
                source_context,
                changes,
                prepared,
                source,
                execution,
            )
        }
    }
}

#[derive(Clone, Copy)]
enum LoadPlanSource {
    Configurator,
    GeneratedDesigner,
}

impl LoadPlanSource {
    const fn forces_full_for_extension(self) -> bool {
        matches!(self, Self::GeneratedDesigner)
    }

    const fn partial_log_message(self) -> &'static str {
        match self {
            Self::Configurator => "change analysis decision: partial load",
            Self::GeneratedDesigner => "generated designer change analysis decision: partial load",
        }
    }

    const fn full_log_message(self) -> &'static str {
        match self {
            Self::Configurator => "change analysis decision: full load",
            Self::GeneratedDesigner => "generated designer change analysis decision: full load",
        }
    }
}

fn plan_partial_or_full_load(
    source_set: &SourceSetConfig,
    source_context: &SourceSetContext,
    changes: Vec<analyzer::FileChange>,
    prepared: PreparedStateUpdate,
    source: LoadPlanSource,
    execution: &ExecutionContext,
) -> StepPlan {
    let edt_extension =
        source.forces_full_for_extension() && source_set.purpose == SourceSetPurpose::Extension;
    let decision = if edt_extension || nothing_to_compare(&changes, &prepared) {
        LoadDecision::Full
    } else {
        crate::use_cases::source_changes::partial_files(execution, source_context).map_or(
            LoadDecision::Full,
            |files| {
                let decision = partial_load::decide_selected(&changes, source_context, &files);
                // Touched paths do not distinguish an edit from the first
                // creation of a module inside an unchanged object.
                match decision {
                    LoadDecision::Partial(paths)
                        if prepared.delta.hash_kind
                            == crate::change_detection::hash_storage::HashKind::Observed =>
                    {
                        partial_load::with_module_descriptors(&paths, source_context, &files)
                            .map_or(LoadDecision::Full, LoadDecision::Partial)
                    }
                    other => other,
                }
            },
        )
    };

    match decision {
        LoadDecision::Partial(paths) => {
            debug!(
                source_set = source_set.name.as_str(),
                partial_file_count = paths.len(),
                "{}",
                source.partial_log_message()
            );
            StepPlan::Execute {
                mode: BuildMode::Partial {
                    file_count: paths.len(),
                },
                message: format!("partial load of {} files", paths.len()),
                partial_paths: Some(paths),
                commit: StepCommit::Prepared(prepared),
            }
        }
        LoadDecision::Full => {
            debug!(
                source_set = source_set.name.as_str(),
                "{}",
                source.full_log_message()
            );
            StepPlan::Execute {
                mode: BuildMode::Full,
                message: if edt_extension {
                    "full load required for EDT extension source-set"
                } else {
                    "full load selected by partial-load rules"
                }
                .to_owned(),
                partial_paths: None,
                commit: StepCommit::Prepared(prepared),
            }
        }
    }
}

/// When the prior snapshot has no entries, every current file is new.
/// A warm snapshot with one added file can still be loaded partially.
fn nothing_to_compare(changes: &[analyzer::FileChange], prepared: &PreparedStateUpdate) -> bool {
    changes.len() == prepared.scanned_files
        && changes
            .iter()
            .all(|change| change.kind == analyzer::ChangeKind::Added)
}

/// Загрузит ли набор целиком по разбору его изменений, ещё до правил частичной загрузки:
/// разбор без памяти о каталоге (`Fallback`), пустой снимок или изменение поддержки. По этому
/// признаку отправка выбирает исполнителя (#559); план шага строит
/// [`plan_configurator_load_step`] по тому же разбору.
pub(super) fn loads_whole(outcome: &AnalysisOutcome, context: Option<&SourceSetContext>) -> bool {
    match outcome {
        AnalysisOutcome::Fallback => true,
        AnalysisOutcome::Changes { changes, prepared } => {
            nothing_to_compare(changes, prepared)
                || context.is_some_and(|ctx| {
                    partial_load::configuration_support_changed(changes, ctx.path())
                })
        }
        AnalysisOutcome::NoChanges => false,
    }
}

pub(super) fn log_change_analysis(source_set_name: &str, changes: &[analyzer::FileChange]) {
    let mut added = 0usize;
    let mut modified = 0usize;
    let mut deleted = 0usize;

    for change in changes {
        match change.kind {
            analyzer::ChangeKind::Added => added += 1,
            analyzer::ChangeKind::Modified => modified += 1,
            analyzer::ChangeKind::Deleted => deleted += 1,
        }
    }

    log_timeline_stage(
        source_set_name,
        ProgressPhase::Inspect,
        &format!(
            "Изменения: найдено {} (новых {added}, изменено {modified}, удалено {deleted})",
            changes.len()
        ),
        TimelineStageStatus::Succeeded,
    );
}

pub(super) fn push_build_step(
    steps: &mut Vec<BuildStep>,
    source_set_name: &str,
    mode: BuildMode,
    ok: bool,
    message: String,
    duration_ms: u64,
) {
    let step = BuildStep {
        source_set: source_set_name.to_owned(),
        mode,
        ok,
        applied: false,
        message: Some(message),
        duration_ms,
    };
    log_build_step_timeline(&step);
    steps.push(step);
}

/// Удачный шаг, который загрузил набор или применил его непринятое: `applied` — дошло ли
/// до конфигурации базы данных.
pub(super) fn push_loaded_step(
    steps: &mut Vec<BuildStep>,
    source_set_name: &str,
    mode: BuildMode,
    applied: bool,
    message: String,
    duration_ms: u64,
) {
    let step = BuildStep {
        source_set: source_set_name.to_owned(),
        mode,
        ok: true,
        applied,
        message: Some(message),
        duration_ms,
    };
    log_build_step_timeline(&step);
    steps.push(step);
}

pub(super) fn commit_step_state(
    execution: &ExecutionContext,
    context: &SourceSetContext,
    work_path: &Path,
    commit: &StepCommit,
) -> Result<(), AppError> {
    use crate::use_cases::source_changes::{commit_prepared, commit_selected};
    match commit {
        StepCommit::Prepared(prepared) => commit_prepared(execution, context, work_path, prepared),
        StepCommit::Selected => commit_selected(execution, context, work_path),
    }
    .map_err(|error| AppError::Runtime(error.to_string()))
}

pub(super) fn remove_storage_path(path: &Path) -> std::io::Result<()> {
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

pub(super) fn build_designer_dsl<'a>(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    runner: &'a dyn ProcessRunner,
    source_set_name: &str,
    step_index: usize,
    action: &str,
    safety: InterruptionSafetyClass,
) -> Result<DesignerDsl<'a>, AppError> {
    let log_file = designer_log_file(config, source_set_name, step_index, action)?;

    Ok(DesignerDsl::new(
        binary.to_path_buf(),
        config.v8_connection(),
        runner,
        Some(log_file),
        context.process_policy(safety, None),
    ))
}

/// Журнал Конфигуратора у шага набора: `build-<номер>-<набор>-<действие>.log`.
pub(super) fn designer_log_file(
    config: &AppConfig,
    source_set_name: &str,
    step_index: usize,
    action: &str,
) -> Result<PathBuf, AppError> {
    crate::use_cases::generation_reader::designer_log_file(
        config,
        &format!("build-{step_index:02}-{source_set_name}-{action}"),
    )
}

pub(super) fn map_ibcmd_error(error: IbcmdError) -> AppError {
    AppError::from(error)
}

pub(super) fn interruption_before_safe_point(
    context: &ExecutionContext,
    safe_point: String,
) -> Option<AppError> {
    interruption::interruption_before_safe_point(context, safe_point)
}

/// Предмет применения для набора.
pub(super) fn apply_subject<'a>(
    source_set: &'a SourceSetConfig,
    extension: Option<&'a str>,
) -> crate::use_cases::apply::act::Subject<'a> {
    crate::use_cases::apply::act::Subject {
        kind: crate::use_cases::apply::act::SubjectKind::SourceSet,
        name: &source_set.name,
        extension,
        timeline: &source_set.name,
    }
}

pub(crate) fn ensure_platform_success(
    action: &str,
    source_set: &SourceSetConfig,
    result: &PlatformCommandResult,
) -> Result<(), AppError> {
    crate::use_cases::ibcmd_diagnostics::ensure_succeeded(
        action,
        "source-set",
        &source_set.name,
        result,
    )
}

pub(super) fn fail_with_remaining_steps(
    started: Instant,
    mut completed_steps: Vec<BuildStep>,
    remaining: Vec<&SourceSetConfig>,
    failed_source_set: &SourceSetConfig,
    failed_mode: BuildMode,
    message: String,
) -> BuildResult {
    push_build_step(
        &mut completed_steps,
        &failed_source_set.name,
        failed_mode,
        false,
        message,
        0,
    );

    for source_set in remaining.into_iter().skip(1) {
        push_build_step(
            &mut completed_steps,
            &source_set.name,
            BuildMode::Skipped,
            false,
            "aborted after previous failure".to_owned(),
            0,
        );
    }

    BuildResult {
        detection: Default::default(),
        provider: None,
        provider_dispatched: false,
        ok: false,
        steps: completed_steps,
        duration_ms: started.elapsed().as_millis() as u64,
        sessions: None,
    }
}

pub(super) fn fail_from_source_set_index(
    started: Instant,
    completed_steps: Vec<BuildStep>,
    ordered_source_sets: &[&SourceSetConfig],
    current_index: usize,
    failed_source_set: &SourceSetConfig,
    failed_mode: BuildMode,
    message: String,
) -> BuildResult {
    fail_with_remaining_steps(
        started,
        completed_steps,
        ordered_source_sets
            .iter()
            .skip(current_index)
            .copied()
            .collect(),
        failed_source_set,
        failed_mode,
        message,
    )
}

/// Поколение базы для набора, прочитанное Конфигуратором (`/GetConfigGenerationID`).
/// После отмены новый процесс не запускается: ответа нет.
pub(super) fn read_designer_generation(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    runner: &dyn ProcessRunner,
    source_set: &SourceSetConfig,
    step_index: usize,
) -> Result<Option<String>, AppError> {
    use crate::use_cases::generation_reader::{
        designer_log_file, read_generation, GenerationProcess,
    };
    read_generation(
        context,
        config,
        || {
            Ok(GenerationProcess::Designer {
                binary,
                runner,
                log_file: designer_log_file(
                    config,
                    &format!("build-{step_index:02}-{}-generation", source_set.name),
                )?,
            })
        },
        extension_name(context, config, source_set)?.as_deref(),
    )
}

/// Поколение базы для набора, прочитанное `ibcmd config generation-id`.
pub(super) fn read_ibcmd_generation(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    runner: &dyn ProcessRunner,
    source_set: &SourceSetConfig,
) -> Result<Option<String>, AppError> {
    use crate::use_cases::generation_reader::{read_generation, GenerationProcess};
    read_generation(
        context,
        config,
        || Ok(GenerationProcess::Ibcmd { binary, runner }),
        extension_name(context, config, source_set)?.as_deref(),
    )
}
