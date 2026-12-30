//! One composition per binding and command. The comparison and acknowledgement
//! belong to each infobase separately.
use crate::change_detection::analyzer::{
    self, AnalysisOutcome, ChangeDetectionError, ContextAnalysis, PreparedStateUpdate,
};
use crate::change_detection::hash_storage::{HashKind, HashStorage, StorageDelta};
use crate::change_detection::project_index::{Binding, ProjectIndex};
use crate::domain::change_detection::{ChangeDetection, DetectionPath, ScanReason};
use crate::domain::source_history::{Analysis, HistoryReply, Mode, Position};
use crate::domain::source_set::SourceSetContext;
use crate::support::error::AppError;
use crate::use_cases::context::{CommandName, ExecutionContext};
use crate::use_cases::interruption::pending_interruption_error;
use crate::use_cases::request::{BuildRequest, PushMode};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const PLACE: &str = "during source analysis";

#[derive(Clone, Default)]
pub(super) struct Selections(Arc<Mutex<HashMap<SelectionKey, Selection>>>);

type SelectionKey = (String, PathBuf, Option<String>);

impl std::fmt::Debug for Selections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Selections").finish_non_exhaustive()
    }
}

struct Selection {
    index: ProjectIndex,
    observed: Option<ObservedChanges>,
    module_keys: Option<std::collections::BTreeSet<String>>,
    detection: ChangeDetection,
}

fn key(set: &SourceSetContext) -> SelectionKey {
    (set.name().to_owned(), set.path().to_owned(), None)
}

fn observed_key(set: &SourceSetContext) -> SelectionKey {
    (
        set.name().to_owned(),
        set.path().to_owned(),
        set.storage_identity().map(str::to_owned),
    )
}

fn selected_key(
    selections: &HashMap<SelectionKey, Selection>,
    set: &SourceSetContext,
) -> SelectionKey {
    let id = observed_key(set);
    if selections.contains_key(&id) {
        id
    } else {
        key(set)
    }
}

struct ObservedChanges {
    receipt: Observation,
    outcome: AnalysisOutcome,
    partial: Option<Arc<BTreeMap<String, String>>>,
    work: Option<PathBuf>,
}

pub(super) struct Observation {
    root: String,
    generation: u64,
    report: Analysis,
}

impl Observation {
    pub(super) fn commit(
        &mut self,
        execution: &ExecutionContext,
        set: &SourceSetContext,
        work: &Path,
    ) -> Result<(), ChangeDetectionError> {
        let path = set
            .storage_path(work)
            .ok_or_else(|| ChangeDetectionError::StorageHard {
                source_set: set.name().into(),
                storage_path: work.to_owned(),
                reason: "missing observation storage".into(),
            })?;
        let storage = HashStorage::new(path);
        let position = self.report.checked.as_ref().expect("confirmed observation");
        storage
            .commit_observation(
                &self.root,
                position,
                self.generation,
                set.storage_identity(),
            )
            .map_err(|e| analyzer::map_commit_error(set, storage.path(), e))?;
        self.report.stored = Some(position.clone());
        if let Some(channel) = execution.source_history() {
            channel.record(self.report.clone());
        }
        Ok(())
    }
}

fn lost() -> AppError {
    AppError::Runtime("source observation unavailable or interrupted; preserve local edits and repeat a full pull before pushing".into())
}

/// Confirm a cut of the private directory before it becomes visible. A cursor
/// cannot be reconstructed from a version of the working tree after rename.
fn watch(
    execution: &ExecutionContext,
    index: &mut ProjectIndex,
    path: &Path,
    base: Option<Position>,
) -> Result<Vec<String>, AppError> {
    let channel = execution.source_history().ok_or_else(lost)?;
    index.query.position.clone_from(&base);
    index.report.stored.clone_from(&base);
    let mut request = || {
        if index.query.root.is_empty() || !index.same_root(path) {
            return Err(lost());
        }
        let Some(HistoryReply::Watch {
            base: echoed,
            position,
            paths,
        }) = channel.request(&index.query, &mut || {
            pending_interruption_error(execution, PLACE)
        })?
        else {
            return Err(lost());
        };
        if !index.same_root(path)
            || base != echoed
            || !position.epoch.starts_with("watch-")
            || match &base {
                None => position.number != 0 || !paths.is_empty(),
                Some(old) => {
                    old.epoch != position.epoch
                        || old.number > position.number
                        || (old.number == position.number && !paths.is_empty())
                }
            }
        {
            return Err(lost());
        }
        index.report.mode = Mode::Project;
        index.report.checked = Some(position);
        Ok(paths)
    };
    let result = request();
    channel.record(index.report.clone());
    result.map_err(|error| pending_interruption_error(execution, PLACE).unwrap_or(error))
}

pub(super) fn staged_observation(
    execution: &ExecutionContext,
    set: &SourceSetContext,
    work: &Path,
    stage: &Path,
) -> Result<Observation, AppError> {
    let (binding, root) =
        Binding::staged(set, work, execution.command_line.config.as_deref(), stage)?
            .observed(set)?;
    let storage = HashStorage::new(set.storage_path(work).ok_or_else(lost)?);
    let generation = match storage.current_generation() {
        Ok(current) => current,
        Err(error) if error.is_recoverable() => 0,
        Err(error) => return Err(AppError::Runtime(error.to_string())),
    };
    let mut index = ProjectIndex::open(binding, set, false);
    watch(execution, &mut index, stage, None)?;
    Ok(Observation {
        root,
        generation,
        report: index.report,
    })
}

fn observed_selection(
    execution: &ExecutionContext,
    set: &SourceSetContext,
    work: &Path,
    binding: Binding,
    position: Position,
    expected_root: String,
    generation: u64,
) -> Result<Selection, AppError> {
    use analyzer::{ChangeKind, FileChange};
    let (binding, root) = binding.observed(set)?;
    if root != expected_root {
        return Err(lost());
    }
    let mut index = ProjectIndex::open(binding, set, false);
    let paths = watch(execution, &mut index, set.path(), Some(position))?;
    let mut changes = Vec::with_capacity(paths.len());
    let mut regular = true;
    for name in paths {
        if let Some(error) = pending_interruption_error(execution, PLACE) {
            return Err(error);
        }
        let kind = match index.observed_path(&name)? {
            Some(meta) if meta.is_file() => ChangeKind::Modified,
            Some(meta) if meta.is_dir() => {
                regular = false;
                ChangeKind::Modified
            }
            Some(_) => return Err(lost()),
            None => ChangeKind::Deleted,
        };
        changes.push(FileChange {
            path: set.path().join(name),
            kind,
        });
    }
    let mut partial = None;
    if regular && execution.command() != CommandName::Status {
        if let Some(keys) =
            crate::change_detection::partial_load::observed_input_keys(&changes, set)
        {
            let mut files = BTreeMap::new();
            for name in keys {
                if index
                    .observed_path(&name)?
                    .is_some_and(|meta| meta.is_file())
                {
                    let hash = crate::change_detection::scanner::hash_file(
                        &set.path().join(&name),
                        &mut || crate::use_cases::interruption::interruption_pending(execution),
                    )
                    .map_err(|e| {
                        pending_interruption_error(execution, PLACE)
                            .unwrap_or_else(|| AppError::Runtime(e.to_string()))
                    })?;
                    files.insert(name, hash);
                }
            }
            index.report.hashed = files.len() as u64;
            partial = Some(Arc::new(files));
        }
    }
    let outcome = if changes.is_empty() {
        AnalysisOutcome::NoChanges
    } else {
        AnalysisOutcome::Changes {
            changes,
            prepared: PreparedStateUpdate {
                delta: StorageDelta {
                    hash_kind: HashKind::Observed,
                    ..Default::default()
                },
                scanned_files: 0,
                scan_started_at: 0,
                observed_generation: generation,
            },
        }
    };
    let receipt = Observation {
        root,
        generation,
        report: index.report.clone(),
    };
    Ok(Selection {
        index,
        module_keys: None,
        observed: Some(ObservedChanges {
            receipt,
            outcome,
            partial,
            work: Some(work.to_owned()),
        }),
        detection: ChangeDetection {
            path: DetectionPath::Project,
            reason: None,
        },
    })
}

pub(crate) fn analyze(
    execution: &ExecutionContext,
    contexts: &[SourceSetContext],
    work: &Path,
    push: Option<&BuildRequest>,
    designer: bool,
) -> Result<Vec<ContextAnalysis>, AppError> {
    let _timing = crate::support::timing::detail("sources.analyze");
    let preview = push.is_some_and(|args| args.dry_run);
    let overwrite = designer && push.is_some_and(|args| args.load == PushMode::Force);
    let channel = execution.source_history().filter(|_| designer);
    let write =
        designer && !preview && (execution.command() != CommandName::Status || channel.is_some());
    let mut stop = || crate::use_cases::interruption::interruption_pending(execution);
    let mut selections = execution.selections.0.lock().expect("command selections");
    let mut analyses = Vec::new();
    for set in contexts {
        if let Some(error) = pending_interruption_error(execution, PLACE) {
            return Err(error);
        }
        let binding = || {
            Binding::new(
                set,
                work,
                execution.command_line.config.as_deref(),
                designer,
            )
        };
        let current = binding();
        if let Some(path) = set.storage_path(work).filter(|_| designer && !overwrite) {
            let observed = match HashStorage::new(path).observation() {
                Ok(value) => value,
                Err(e) if e.is_recoverable() && channel.is_none() => None,
                Err(e) => return Err(AppError::Runtime(e.to_string())),
            };
            if let Some((root, position, generation, identity)) = observed {
                if identity.as_deref() != set.storage_identity() {
                    return Err(lost());
                }
                let id = observed_key(set);
                let selection = match selections.entry(id) {
                    std::collections::hash_map::Entry::Vacant(slot) => {
                        slot.insert(observed_selection(
                            execution, set, work, current, position, root, generation,
                        )?)
                    }
                    std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
                };
                let observed = selection.observed.as_ref().ok_or_else(lost)?;
                if observed.receipt.generation != generation
                    || !selection.index.same_root(set.path())
                {
                    return Err(lost());
                }
                channel
                    .ok_or_else(lost)?
                    .record(selection.index.report.clone());
                execution.note_detection(set.name(), selection.detection);
                analyses.push(ContextAnalysis {
                    context: set.clone(),
                    outcome: Ok(observed.outcome.clone()),
                    detection: Some(selection.detection),
                });
                continue;
            }
        }
        let id = key(set);
        if selections
            .get(&id)
            .is_some_and(|s| s.index.query.binding != current.key)
        {
            return Err(AppError::Validation(
                "source binding changed during command".into(),
            ));
        }
        if let std::collections::hash_map::Entry::Vacant(slot) = selections.entry(id.clone()) {
            let mut index = ProjectIndex::open(current, set, write);
            let mut detection = ChangeDetection {
                path: DetectionPath::Scan,
                reason: (!designer).then_some(ScanReason::EdtFormat),
            };
            if let Some(channel) = channel {
                if index.query.root.is_empty() || !set.path().is_dir() {
                    return Err(AppError::Validation(
                        "source root must be an existing UTF-8 directory".into(),
                    ));
                }
                let answer = channel
                    .request(&index.query, &mut || {
                        pending_interruption_error(execution, PLACE)
                    })
                    .and_then(|answer| {
                        if binding().key != index.query.binding {
                            index.report.stored = None;
                            return Err(AppError::Validation(
                                "source binding changed during request".into(),
                            ));
                        }
                        if let Some(reply) = answer {
                            let HistoryReply::Project(project) = reply else {
                                return Err(lost());
                            };
                            index.accept(project, &mut stop)?;
                            detection = ChangeDetection {
                                path: DetectionPath::Project,
                                reason: None,
                            };
                        } else {
                            detection.reason = Some(ScanReason::ProjectUnavailable);
                        }
                        Ok(())
                    });
                if let Err(error) = answer {
                    channel.record(index.report);
                    return Err(pending_interruption_error(execution, PLACE).unwrap_or(error));
                }
            }
            if detection.path == DetectionPath::Scan {
                if let Err(error) = index.disk(set, work, &mut stop) {
                    if let Some(channel) = channel {
                        channel.record(index.report);
                    }
                    return Err(pending_interruption_error(execution, PLACE)
                        .unwrap_or_else(|| AppError::Runtime(error.to_string())));
                }
            }
            slot.insert(Selection {
                index,
                detection,
                observed: None,
                module_keys: None,
            });
        }
        let selection = selections.get_mut(&id).expect("selected composition");
        let index = &mut selection.index;
        // A forced replacement needs the selected files for the post-import
        // snapshot, but never a comparison with the previous infobase.
        let outcome = (!overwrite).then(|| index.compare(set, work, &mut stop));
        if !stop() {
            index.publish();
        }
        if let Some(channel) = channel {
            channel.record(index.report.clone());
        }
        let detection = selection.detection;
        execution.note_detection(set.name(), detection);
        let Some(outcome) = outcome else {
            continue;
        };
        selection.module_keys = match &outcome {
            Ok(AnalysisOutcome::Changes { changes, .. }) => {
                crate::change_detection::partial_load::module_input_keys(changes, set)
            }
            _ => None,
        };
        analyses.push(ContextAnalysis {
            context: set.clone(),
            outcome,
            detection: Some(detection),
        });
    }
    Ok(analyses)
}

pub(super) fn check_selected_root(
    execution: &ExecutionContext,
    set: &SourceSetContext,
) -> Result<(), AppError> {
    let selections = execution.selections.0.lock().expect("command selections");
    let matches = selections
        .get(&selected_key(&selections, set))
        .is_some_and(|selection| selection.index.same_root(set.path()));
    drop(selections);
    if matches {
        return Ok(());
    }
    invalidate_selection(execution, set);
    Err(AppError::Validation(
        "source root changed before import".into(),
    ))
}

pub(crate) fn partial_files(
    execution: &ExecutionContext,
    set: &SourceSetContext,
) -> Option<Arc<BTreeMap<String, String>>> {
    let selections = execution.selections.0.lock().ok()?;
    let selection = selections.get(&selected_key(&selections, set))?;
    if let Some(observed) = &selection.observed {
        return observed.partial.clone();
    }
    match &selection.module_keys {
        Some(keys) => selection.index.select(keys),
        None => selection.index.files(),
    }
}

pub(crate) fn selected_files(
    execution: &ExecutionContext,
    set: &SourceSetContext,
) -> Result<Option<Arc<BTreeMap<String, String>>>, AppError> {
    let mut selections = execution.selections.0.lock().expect("command selections");
    let id = selected_key(&selections, set);
    let Some(selection) = selections.get_mut(&id) else {
        return Ok(None);
    };
    if let Some(observed) = &mut selection.observed {
        // Only an actual full import needs every input. Never enumerate to
        // answer status, a dry run or a clean push.
        if let Some(work) = observed.work.as_deref() {
            selection
                .index
                .disk(set, work, &mut || {
                    crate::use_cases::interruption::interruption_pending(execution)
                })
                .map_err(|error| {
                    pending_interruption_error(execution, PLACE)
                        .unwrap_or_else(|| AppError::SourceLoadNotStarted(error.to_string()))
                })?;
            observed.work = None;
            observed.receipt.report.hashed = selection.index.report.hashed;
            if let Some(channel) = execution.source_history() {
                channel.record(observed.receipt.report.clone());
            }
        }
    }
    Ok(selection.index.files())
}

pub(crate) fn invalidate_selection(execution: &ExecutionContext, set: &SourceSetContext) {
    let mut selections = execution.selections.0.lock().expect("command selections");
    let id = selected_key(&selections, set);
    if let Some(mut selection) = selections.remove(&id) {
        if selection.observed.is_some() {
            // Only the selected inputs were lost. Keep the checked receipt
            // and its unadvanced base even after a full transfer failed.
            return;
        }
        selection.index.invalidate();
        if let Some(channel) = execution.source_history() {
            if selection.index.report.checked.is_some() {
                channel.record(selection.index.report);
            }
        }
    }
}

/// The EDT converter produced the actual directory, not the provider.
pub(crate) fn observe_generated(
    execution: &ExecutionContext,
    set: &SourceSetContext,
    work: &Path,
) -> Result<AnalysisOutcome, ChangeDetectionError> {
    let mut stop = || crate::use_cases::interruption::interruption_pending(execution);
    let binding = Binding::new(set, work, execution.command_line.config.as_deref(), false);
    let mut index = ProjectIndex::open(binding, set, false);
    index.disk(set, work, &mut stop)?;
    let result = index.compare(set, work, &mut stop)?;
    let detection = ChangeDetection {
        path: DetectionPath::Scan,
        reason: Some(ScanReason::EdtFormat),
    };
    execution
        .selections
        .0
        .lock()
        .expect("command selections")
        .insert(
            key(set),
            Selection {
                index,
                detection,
                observed: None,
                module_keys: None,
            },
        );
    Ok(result)
}

pub(crate) fn commit_selected(
    execution: &ExecutionContext,
    set: &SourceSetContext,
    work: &Path,
) -> Result<(), ChangeDetectionError> {
    let mut selections = execution.selections.0.lock().expect("command selections");
    let id = selected_key(&selections, set);
    let mut selection = selections.get_mut(&id);
    if let Some(observed) = selection.as_mut().and_then(|s| s.observed.as_mut()) {
        return observed.receipt.commit(execution, set, work);
    }
    let snapshot = selection
        .as_ref()
        .and_then(|s| s.index.snapshot())
        .ok_or_else(|| ChangeDetectionError::StorageHard {
            source_set: set.name().to_owned(),
            storage_path: work.to_owned(),
            reason: "no verified composition for this load".into(),
        })?;
    analyzer::commit_full_snapshot(set, work, &snapshot)?;
    Ok(())
}

pub(crate) fn commit_prepared(
    execution: &ExecutionContext,
    set: &SourceSetContext,
    work: &Path,
    prepared: &PreparedStateUpdate,
) -> Result<(), ChangeDetectionError> {
    let mut selections = execution.selections.0.lock().expect("command selections");
    let id = selected_key(&selections, set);
    if let Some(observed) = selections.get_mut(&id).and_then(|s| s.observed.as_mut()) {
        return observed.receipt.commit(execution, set, work);
    }
    analyzer::commit_success(set, work, prepared)?;
    if let Some(selection) = selections.get_mut(&id) {
        selection
            .index
            .committed(set, work, prepared.observed_generation);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{analyze, BuildRequest, PushMode};
    use crate::change_detection::analyzer::{
        commit_full_snapshot, AnalysisOutcome, ChangeKind, ContextAnalysis,
    };
    use crate::change_detection::analyzer::{prepare_full_snapshot, rescan_and_commit_full};
    use crate::domain::change_detection::{ChangeDetection, DetectionPath};
    use crate::domain::source_set::SourceSetContext;
    use crate::platform::test_git::{init_git_repo, run_git};
    use crate::support::error::AppError;
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    /// Проект с набором в `src/cf` и `workPath` в `.work`.
    struct Project {
        dir: TempDir,
    }

    impl Project {
        fn new(files: &[(&str, &str)]) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let project = Self { dir };
            for (path, text) in files {
                project.write(path, text);
            }
            project
        }

        fn track_sources(&self) {
            init_git_repo(self.dir.path());
            run_git(self.dir.path(), &["add", "src/cf"]);
        }

        fn root(&self) -> PathBuf {
            self.dir.path().join("src").join("cf")
        }

        fn local(&self) -> PathBuf {
            self.dir.path().join(".local")
        }

        fn work(&self) -> PathBuf {
            let work = self.dir.path().join(".work");
            fs::create_dir_all(&work).expect("work");
            work
        }

        fn set(&self) -> SourceSetContext {
            SourceSetContext::new("main", self.root(), "designer-main")
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.root().join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            fs::write(path, text).expect("write");
        }

        fn remember(&self) {
            rescan_and_commit_full(&self.set(), &self.work()).expect("memory");
        }

        fn analyze(&self) -> ContextAnalysis {
            self.analyze_with(None).expect("analysis")
        }

        fn analyze_with(&self, push: Option<&BuildRequest>) -> Result<ContextAnalysis, AppError> {
            let command = if push.is_some() {
                CommandName::Build
            } else {
                CommandName::Status
            };
            let execution = ExecutionContext::cli(command);
            let mut analyses = analyze(&execution, &[self.set()], &self.work(), push, true)?;
            Ok(analyses.remove(0))
        }
    }

    fn changes(analysis: &ContextAnalysis) -> BTreeMap<String, ChangeKind> {
        match &analysis.outcome {
            Ok(AnalysisOutcome::NoChanges) => BTreeMap::new(),
            Ok(AnalysisOutcome::Changes { changes, .. }) => changes
                .iter()
                .map(|change| {
                    let name = change.path.file_name().expect("name").to_string_lossy();
                    (name.into_owned(), change.kind)
                })
                .collect(),
            other => panic!("expected an answer, got {other:?}"),
        }
    }
    #[test]
    fn disk_names_an_edit_an_addition_a_removal_and_a_rename() {
        let project = Project::new(&[
            ("Configuration.xml", "<c/>"),
            ("Kept.bsl", "kept"),
            ("Edited.bsl", "before"),
            ("Removed.bsl", "gone"),
            ("Old.bsl", "moved"),
        ]);
        project.remember();
        assert_eq!(changes(&project.analyze()), BTreeMap::new());

        project.write("Edited.bsl", "after!");
        project.write("Added.bsl", "new");
        fs::remove_file(project.root().join("Removed.bsl")).expect("remove");
        fs::rename(
            project.root().join("Old.bsl"),
            project.root().join("New.bsl"),
        )
        .expect("rename");

        let analysis = project.analyze();
        assert_eq!(
            analysis.detection,
            Some(ChangeDetection {
                path: DetectionPath::Scan,
                reason: None
            })
        );
        assert_eq!(
            changes(&analysis),
            BTreeMap::from([
                ("Added.bsl".to_owned(), ChangeKind::Added),
                ("Edited.bsl".to_owned(), ChangeKind::Modified),
                ("New.bsl".to_owned(), ChangeKind::Added),
                ("Old.bsl".to_owned(), ChangeKind::Deleted),
                ("Removed.bsl".to_owned(), ChangeKind::Deleted),
            ])
        );
    }
    #[test]
    fn an_edit_of_the_same_size_and_time_is_detected() {
        let project = Project::new(&[("Module.bsl", "aaaa")]);
        project.remember();
        let module = project.root().join("Module.bsl");
        let original_time = fs::metadata(&module)
            .and_then(|meta| meta.modified())
            .expect("file time");
        fs::write(&module, "bbbb").expect("same size");
        fs::File::options()
            .write(true)
            .open(&module)
            .and_then(|file| file.set_modified(original_time))
            .expect("original time");

        assert_eq!(
            changes(&project.analyze()),
            BTreeMap::from([("Module.bsl".to_owned(), ChangeKind::Modified)])
        );
    }
    #[test]
    fn a_line_ending_only_edit_is_a_change() {
        let project = Project::new(&[("Module.bsl", "one\ntwo\n")]);
        project.remember();
        project.write("Module.bsl", "one\r\ntwo\r\n");

        let analysis = project.analyze();
        assert_eq!(
            analysis.detection,
            Some(ChangeDetection {
                path: DetectionPath::Scan,
                reason: None
            })
        );
        assert_eq!(
            changes(&analysis).get("Module.bsl"),
            Some(&ChangeKind::Modified)
        );
    }

    #[test]
    fn assume_unchanged_and_skip_worktree_files_are_read_directly() {
        let project = Project::new(&[("Assumed.bsl", "one"), ("Skipped.bsl", "two")]);
        project.track_sources();
        project.remember();
        run_git(
            project.dir.path(),
            &["update-index", "--assume-unchanged", "src/cf/Assumed.bsl"],
        );
        run_git(
            project.dir.path(),
            &["update-index", "--skip-worktree", "src/cf/Skipped.bsl"],
        );
        project.write("Assumed.bsl", "one, edited");
        project.write("Skipped.bsl", "two, edited");

        assert_eq!(
            changes(&project.analyze()),
            BTreeMap::from([
                ("Assumed.bsl".to_owned(), ChangeKind::Modified),
                ("Skipped.bsl".to_owned(), ChangeKind::Modified),
            ])
        );
    }
    #[test]
    fn a_preview_leaves_the_git_index_untouched() {
        let project = Project::new(&[("Module.bsl", "one")]);
        project.track_sources();
        project.remember();
        let index = project.dir.path().join(".git").join("index");
        // То же содержимое и новое время: git перечитает файл и захочет записать индекс.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        project.write("Module.bsl", "one");
        let before = fs::read(&index).expect("index");

        let preview = BuildRequest {
            install: false,
            load: PushMode::Changes,
            source_set: None,
            dry_run: true,
            apply: Default::default(),
        };
        project.analyze_with(Some(&preview)).expect("preview");
        assert_eq!(
            fs::read(&index).expect("index"),
            before,
            "a preview writes no index"
        );

        project.analyze();
        assert_eq!(
            fs::read(&index).expect("index"),
            before,
            "independent analysis also leaves the index alone"
        );
    }

    #[test]
    fn an_edit_after_a_full_pull_was_published_stays_a_change() {
        let project = Project::new(&[("Module.bsl", "a\r\nb\r\n")]);
        let staging = project.work().join("stage");
        fs::create_dir_all(&staging).expect("stage");
        fs::write(staging.join("Module.bsl"), "a\r\nb\r\n").expect("dumped");
        let prepared = prepare_full_snapshot(&project.set(), &staging).expect("staged");
        fs::remove_file(project.root().join("Module.bsl")).expect("old");
        fs::rename(
            staging.join("Module.bsl"),
            project.root().join("Module.bsl"),
        )
        .expect("publish");
        std::thread::sleep(std::time::Duration::from_millis(50));
        project.write("Module.bsl", "a\r\nb\r\nedited\r\n");
        let memory = prepared;
        commit_full_snapshot(&project.set(), &project.work(), &memory).expect("commit");

        assert_eq!(
            changes(&project.analyze()),
            BTreeMap::from([("Module.bsl".to_owned(), ChangeKind::Modified)])
        );
    }
    #[test]
    fn reverting_a_transferred_file_to_the_previous_bytes_stays_a_change() {
        use crate::change_detection::analyzer::{mark_dump_start, DumpTransfers};
        let project = Project::new(&[("Module.bsl", "previous")]);
        let set = project.set().with_infobase_memory(
            &project.local(),
            "ib",
            "file:/ib; source=src/cf".to_owned(),
        );
        let work = project.work();
        rescan_and_commit_full(&set, &work).unwrap();
        let start = mark_dump_start(&project.root()).unwrap();
        project.write("Module.bsl", "platform");
        let mut transfer = DumpTransfers::default();
        transfer
            .record(
                Path::new("Module.bsl"),
                Some(&project.root().join("Module.bsl")),
                &|| false,
            )
            .unwrap();
        project.write("Added.bsl", "added");
        let added = project.root().join("Added.bsl");
        transfer
            .record(Path::new("Added.bsl"), Some(&added), &|| false)
            .unwrap();
        transfer
            .seal(&project.root(), Default::default(), &|| false)
            .unwrap();
        project.write("Module.bsl", "previous");
        fs::remove_file(added).unwrap();
        transfer
            .observe(&set, &work, Some(start))
            .unwrap()
            .commit(&set, &work)
            .unwrap();
        let execution = ExecutionContext::cli(CommandName::Status);
        let analysis = analyze(&execution, &[set], &work, None, true)
            .unwrap()
            .remove(0);
        let changes = changes(&analysis);
        assert!(changes.contains_key("Module.bsl"));
        assert!(changes.contains_key("Added.bsl"));
    }
}
