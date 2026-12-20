//! Выгрузка поверх каталога набора через стадию (#646).
//!
//! Файла версий в каталоге набора нет: он лежит в памяти раннера
//! ([`RunnerVersionFile`]). Поэтому выгрузка по изменившемуся, как и полная поверх каталога,
//! идёт в пустой каталог стадии `workPath/stage` (на томе набора), а не в сам каталог: по копии
//! описи платформа пишет туда только изменённое и новую опись. Раннер переносит удаления по
//! двум описям, кладёт написанное поверх каталога — всё, кроме описи, — и делает новую опись
//! своей копией. Копия меняется последней: сбой раньше оставляет прежнюю, и следующая
//! выгрузка по ней выгрузит больше, а не меньше.

use std::{collections::HashSet, time::Instant};

use super::*;
use crate::use_cases::version_file::RunnerVersionFile;

/// Подкаталог стадии, куда пишет платформа: его ещё нет, когда она стартует. Выгрузка по
/// чужой описи (`-configDumpInfoForChanges`, `--config-dump-info-for-changes`, `--base`) замерена
/// в несуществующий каталог.
const OUTPUT_DIR: &str = "out";

/// Что выгрузка поверх каталога отдаёт платформе: каталог, куда писать, и копию описи, по
/// которой считать изменённое (`None` — выгрузка полная).
pub(super) struct DumpInto<'a> {
    pub(super) output: &'a Path,
    pub(super) description: Option<&'a Path>,
}

pub(super) enum Input<'a> {
    Directory(&'a OverDirectory, Option<&'a RunnerVersionFile>),
    Selection,
}

/// Выборка не обновляет опись и не сообщает об удалениях. Платформа получает
/// пустой каталог, даже если для записи ей нужна уже существующая цель.
pub(super) fn dump_selected<T>(
    context: &ExecutionContext,
    config: &AppConfig,
    resolved: &ResolvedDumpTarget,
    dump: impl FnOnce(&Path) -> Result<T, AppError>,
) -> Result<(T, DumpNotes), AppError> {
    ensure_dir(&resolved.platform_target_path)
        .map_err(|error| AppError::Runtime(format!("failed to create target dir: {error}")))?;
    dump_over_directory(context, config, resolved, Input::Selection, |into| {
        ensure_dir(into.output).map_err(|error| {
            AppError::Runtime(format!("failed to create selection stage: {error}"))
        })?;
        dump(into.output)
    })
}

/// Платформа пишет в стадию. До переноса сверяем назначения, при выгрузке по
/// описи также определяем удаления. Копия описи меняется последней.
pub(super) fn dump_over_directory<T>(
    context: &ExecutionContext,
    config: &AppConfig,
    resolved: &ResolvedDumpTarget,
    input: Input<'_>,
    dump: impl FnOnce(DumpInto<'_>) -> Result<T, AppError>,
) -> Result<(T, DumpNotes), AppError> {
    let (description, version, protect) = match input {
        Input::Selection => (None, None, true),
        Input::Directory(how, version) => {
            let description = match how {
                OverDirectory::ByVersionFile => {
                    let file = version.ok_or_else(|| {
                        AppError::Runtime(format!(
                            "the dump by changes of source-set '{}' has no runner copy of {VERSION_FILE_NAME}",
                            resolved.source_set_name
                        ))
                    })?;
                    Some(file.path())
                }
                OverDirectory::Whole(_) => None,
            };
            (
                description,
                version,
                protected_overlay(config, resolved, how),
            )
        }
    };
    let started = Instant::now();
    let stage = StagedPublication::prepare_dir_in(
        &resolved.stage_root,
        &resolved.platform_target_path,
        &resolved.platform_target_identity,
        DUMP_STAGE_PREFIX,
    )?;
    debug!(
        source_set = %resolved.source_set_name,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "the dump overlay stage was prepared"
    );
    let output = stage.staging_path().join(OUTPUT_DIR);
    let original = if protect {
        Some(
            crate::support::path::filesystem_object_identity(&resolved.platform_target_path)
                .map_err(|e| {
                    stage.cleanup_failure(AppError::Runtime(format!(
                        "cannot identify the dump destination: {e}"
                    )))
                })?,
        )
    } else {
        None
    };
    let (dumped, before) = beside(
        "dump-description",
        || description.and_then(|path| description_elements(path, "before")),
        || {
            dump(DumpInto {
                output: &output,
                description,
            })
        },
    );
    let dumped = dumped.map_err(|error| stage.cleanup_failure(error))?;
    let message = land(
        context,
        config,
        resolved,
        &stage,
        &output,
        description,
        before,
        version,
        original,
    )?;
    Ok((dumped, message))
}

/// Узнал ли раннер, какие элементы пропали из базы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Removals {
    /// Удаления перенесены или их не было; у полной выгрузки их не переносят вовсе.
    Known,
    /// Одна из описей не разобрана или новая пуста при непустой прежней.
    Unknown,
}

/// Посадка написанного: удаления по двум описям, перенос поверх каталога, новая копия, уборка
/// стадии. `baseline` — опись, от которой шла выгрузка; `before` — элементы прежней описи,
/// `None` — она не разобрана. Пока удаления не известны, копия не меняется.
#[allow(clippy::too_many_arguments)]
fn land(
    context: &ExecutionContext,
    config: &AppConfig,
    resolved: &ResolvedDumpTarget,
    stage: &StagedPublication,
    output: &Path,
    baseline: Option<&Path>,
    before: Option<HashSet<String>>,
    version: Option<&RunnerVersionFile>,
    original: Option<crate::support::path::FilesystemObjectIdentity>,
) -> Result<DumpNotes, AppError> {
    if let Some(error) = interruption_before_publish(context, "dump landing") {
        return Err(stage.cleanup_failure(error));
    }
    let description = output.join(VERSION_FILE_NAME);
    let started = Instant::now();
    let inventory = SourceSetInventory::new(config);
    let set = inventory.designer_context(&resolved.source_set_name);
    let mut dropped = Vec::new();
    let removals = match (baseline, before, set) {
        (Some(_), None, _) => Removals::Unknown,
        (Some(_), Some(before), Some(set)) => {
            dropped_elements(context, config, set, &description, &before, &mut dropped)
                .map_err(|error| stage.cleanup_failure(error))?
        }
        _ => Removals::Known,
    };
    debug!(
        source_set = %resolved.source_set_name,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "the dump checked and carried over removals"
    );
    let started = Instant::now();
    let mut transfer = None;
    let mut recovery = None;
    if let Some(original) = original {
        if nearest_existing_canonical_path(&resolved.platform_target_path)
            .ok()
            .as_ref()
            != Some(&resolved.canonical_platform_target_path)
        {
            return Err(stage.cleanup_failure(AppError::Validation(
                "refusing to overwrite a redirected dump destination".into(),
            )));
        }
        let interrupted = || crate::use_cases::interruption::interruption_pending(context);
        let (published, saved) = super::overlay::Overlay::prepare(
            &resolved.platform_target_path,
            output,
            match baseline {
                Some(_) => super::overlay::Scope::ByChanges { dropped: &dropped },
                None => super::overlay::Scope::Selection,
            },
            context,
            &resolved.consent,
            &original,
        )
        .and_then(|plan| plan.publish(&config.local_dir(), &interrupted))
        .map_err(|error| {
            let refused =
                crate::use_cases::interruption::pending_interruption_error(context, "dump overlay")
                    .map(|cancel| cancel.with_context(error.to_string()))
                    .unwrap_or(error);
            stage.cleanup_failure(refused)
        })?;
        transfer = Some(published);
        recovery = saved;
    } else {
        if let Some(set) = set {
            remove_files(set, &dropped).map_err(|error| stage.cleanup_failure(error))?;
        }
        stage.lay_over_dir(
            context,
            "failed to lay the staged dump over the directory",
            output,
            VERSION_FILE_NAME,
        )?;
    }
    debug!(
        target = %resolved.platform_target_path.display(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "the staged dump was laid over the directory"
    );
    let started = Instant::now();
    let mut removal_marker_failed = false;
    let copy_warning = match version {
        // Какие элементы пропали, не узнать: новая опись копией не становится, иначе следующая
        // выгрузка уже не увидела бы их удаления. Прежняя копия старше дерева и безопасна.
        // Отметка держит и отправку от свежей описи, пока выгрузка не запишет копию.
        Some(version) if removals == Removals::Unknown => merge_optional_messages(
            Some(format!(
                "the removals of the dump of source-set '{}' are not known: a description was not read; the runner's copy was not updated, so the next pull dumps the same changes again; save local changes before running {} to replace the directory with the base and the copy with its description",
                resolved.source_set_name,
                context.advised_pull_force(&resolved.source_set_name)
            )),
            {
                let warning = version.mark_removals_unknown();
                removal_marker_failed = warning.is_some();
                warning
            },
        ),
        Some(version) if description.is_file() => version.record_from(&description),
        Some(_) => Some(format!(
            "the dump of source-set '{}' left no {VERSION_FILE_NAME}; the runner's copy was not updated, so the next pull may dump more than changed",
            resolved.source_set_name
        )),
        None => None,
    };
    let cleanup_warning = merge_optional_messages(recovery, stage.discard());
    debug!(
        source_set = %resolved.source_set_name,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "the dump description was recorded and the stage removed"
    );
    Ok(DumpNotes {
        removal_marker_failed,
        transfer,
        ..DumpNotes::message(merge_optional_messages(copy_warning, cleanup_warning))
    })
}

/// Элементы описи `path` — прежней (`side` = `before`) или новой; `None`, если её нет или она
/// не разобрана: по такой описи не сказать, что пропало. Удаления по ней не переносятся, а
/// новая опись копией не становится.
fn description_elements(path: &Path, side: &str) -> Option<HashSet<String>> {
    let started = Instant::now();
    let elements = crate::platform::dump_format::read_dump_elements(path);
    debug!(
        side,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "the dump description was parsed"
    );
    elements
        .inspect_err(|error| {
            debug!(
                path = %path.display(),
                side,
                %error,
                "the dump description was not read; no removal is carried over"
            );
        })
        .ok()
}

/// Удаления выгрузки по изменившемуся (`INV.USE-CASES.THE-DUMP-MODE-IS-FORECAST-IN-THE-SAME-COMMAND`):
/// файл, чей владелец был в прежней описи `before` и пропал из новой в `description`, удаляется
/// из каталога набора — в его области обхода, без ссылок, до переноса написанного и до того, как
/// раннер запомнит записанное. Новой описи нет, она не разобрана или пуста при непустой прежней —
/// не удаляется ничего: такая опись не описывает базу. Пропавших элементов нет — каталог не
/// перечисляется. Неудачное удаление — отказ с перечнем оставшегося: каталог тогда не равен
/// базе, и молчать об этом нельзя.
fn dropped_elements(
    context: &ExecutionContext,
    config: &AppConfig,
    set: &SourceSetContext,
    description: &Path,
    before: &HashSet<String>,
    dropped: &mut Vec<PathBuf>,
) -> Result<Removals, AppError> {
    let Some(after) = description_elements(description, "after") else {
        return Ok(Removals::Unknown);
    };
    if after.is_empty() && !before.is_empty() {
        debug!(
            path = %description.display(),
            "the new dump description names no element; no removal is carried over"
        );
        return Ok(Removals::Unknown);
    }
    if before.is_subset(&after) {
        return Ok(Removals::Known);
    }
    let caseless_after: HashSet<String> = after.iter().map(|name| name.to_lowercase()).collect();
    if before
        .iter()
        .all(|name| after.contains(name) || caseless_after.contains(&name.to_lowercase()))
    {
        return Ok(Removals::Known);
    }
    *dropped = crate::change_detection::analyzer::files_of_dropped_elements(
        set,
        &config.work_path,
        None,
        before,
        &after,
        &|| crate::use_cases::interruption::interruption_pending(context),
    )
    .map_err(|error| {
        AppError::Runtime(format!(
            "the dump of source-set '{}' is in the stage, but the files of removed elements were not found: {error}",
            set.name()
        ))
    })?;
    Ok(Removals::Known)
}

/// Удаляет файлы `files` из каталога набора `set` и каталоги, опустевшие от этого; непустой
/// каталог не удаляется. Что удалить не удалось, называет отказ.
fn remove_files(set: &SourceSetContext, files: &[PathBuf]) -> Result<(), AppError> {
    let mut left = Vec::new();
    for file in files {
        if let Err(error) = std::fs::remove_file(file) {
            if error.kind() != std::io::ErrorKind::NotFound {
                left.push(format!("'{}': {error}", file.display()));
            }
            continue;
        }
        let mut dir = file.parent();
        while let Some(current) = dir.filter(|current| *current != set.path()) {
            if std::fs::remove_dir(current).is_err() {
                break;
            }
            dir = current.parent();
        }
    }
    if left.is_empty() {
        return Ok(());
    }
    Err(AppError::Runtime(format!(
        "the dump of source-set '{}' is in the stage, but {} file(s) of removed elements were not deleted: {}",
        set.name(),
        left.len(),
        left.join("; ")
    )))
}

#[cfg(test)]
mod tests {
    use super::remove_files;
    use crate::domain::source_set::SourceSetContext;

    /// Удаление, которое не удалось, — отказ, называющий оставшееся; удалённое не мешает
    /// назвать остальное, а опустевший каталог уходит вслед.
    #[test]
    fn a_failed_removal_names_what_is_left() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let gone = root.join("Catalogs").join("Gone.xml");
        let stuck = root.join("Catalogs").join("Stuck");
        std::fs::create_dir_all(stuck.join("Ext")).expect("a directory where a file was");
        std::fs::write(&gone, "gone").expect("file");
        let empty = root.join("Documents").join("Empty").join("Ext");
        std::fs::create_dir_all(&empty).expect("dirs");
        let lone = empty.join("ObjectModule.bsl");
        std::fs::write(&lone, "lone").expect("file");
        let set = SourceSetContext::new("main", root.clone(), "designer-main");

        let error = remove_files(&set, &[gone.clone(), stuck.clone(), lone])
            .expect_err("a directory is not removed as a file");

        let message = error.to_string();
        assert!(message.contains("1 file(s)"), "{message}");
        assert!(message.contains(&stuck.display().to_string()), "{message}");
        assert!(!gone.exists());
        assert!(
            !root.join("Documents").exists(),
            "emptied directories go too"
        );
        assert!(
            root.join("Catalogs").is_dir(),
            "a directory with files stays"
        );
    }
}
