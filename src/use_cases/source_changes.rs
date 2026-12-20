//! One composition per binding and command. The comparison and acknowledgement
//! belong to each infobase separately. Git only protects pull destinations.
use crate::change_detection::analyzer::{
    self, AnalysisOutcome, ChangeDetectionError, ContextAnalysis, PreparedStateUpdate,
};
use crate::change_detection::project_index::{Binding, ProjectIndex};
use crate::domain::git_worktree::{ChangeDetection, DetectionPath, GitIndexEntry, ScanReason};
use crate::domain::source_set::SourceSetContext;
use crate::platform::git::{self, Placement};
use crate::support::error::AppError;
use crate::use_cases::context::{CommandName, ExecutionContext};
use crate::use_cases::interruption::pending_interruption_error;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const PLACE: &str = "during source analysis";

#[derive(Clone, Default)]
pub(super) struct Selections(Arc<Mutex<HashMap<(String, PathBuf), Selection>>>);

impl std::fmt::Debug for Selections {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Selections").finish_non_exhaustive()
    }
}

struct Selection {
    index: ProjectIndex,
    module_keys: Option<std::collections::BTreeSet<String>>,
    detection: ChangeDetection,
}

fn key(set: &SourceSetContext) -> (String, PathBuf) {
    (set.name().to_owned(), set.path().to_owned())
}

pub(crate) fn analyze(
    execution: &ExecutionContext,
    contexts: &[SourceSetContext],
    work: &Path,
    preview: bool,
    designer: bool,
) -> Result<Vec<ContextAnalysis>, AppError> {
    let _timing = crate::support::timing::detail("sources.analyze");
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
        let id = key(set);
        let current = binding();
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
                        if let Some(project) = answer {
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
                module_keys: None,
            });
        }
        let selection = selections.get_mut(&id).expect("selected composition");
        let index = &mut selection.index;
        let outcome = index.compare(set, work, &mut stop);
        selection.module_keys = match &outcome {
            Ok(AnalysisOutcome::Changes { changes, .. }) => {
                crate::change_detection::partial_load::module_input_keys(changes, set)
            }
            _ => None,
        };
        if !stop() {
            index.publish();
        }
        if let Some(channel) = channel {
            channel.record(index.report.clone());
        }
        let detection = selection.detection;
        execution.note_detection(set.name(), detection);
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
    let matches = execution
        .selections
        .0
        .lock()
        .expect("command selections")
        .get(&key(set))
        .is_some_and(|selection| selection.index.same_root(set.path()));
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
    let selection = selections.get(&key(set))?;
    match &selection.module_keys {
        Some(keys) => selection.index.select(keys),
        None => selection.index.files(),
    }
}

pub(crate) fn selected_files(
    execution: &ExecutionContext,
    set: &SourceSetContext,
) -> Option<Arc<BTreeMap<String, String>>> {
    execution
        .selections
        .0
        .lock()
        .ok()?
        .get(&key(set))?
        .index
        .files()
}

pub(crate) fn invalidate_selection(execution: &ExecutionContext, set: &SourceSetContext) {
    if let Some(mut selection) = execution
        .selections
        .0
        .lock()
        .expect("command selections")
        .remove(&key(set))
    {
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
    let selection = selections.get_mut(&key(set));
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
    analyzer::commit_success(set, work, prepared)?;
    if let Some(selection) = execution
        .selections
        .0
        .lock()
        .expect("command selections")
        .get_mut(&key(set))
    {
        selection
            .index
            .committed(set, work, prepared.observed_generation);
    }
    Ok(())
}

/// The Git index is used only to protect destinations from destructive pulls.
#[derive(Debug)]
pub(crate) struct DumpHashing {
    placed: Option<(PathBuf, String, Vec<GitIndexEntry>)>,
}

impl DumpHashing {
    pub(crate) fn has_index(&self) -> bool {
        self.placed.is_some()
    }

    pub(crate) fn relative_to_set<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let (_, root, _) = self.placed.as_ref()?;
        path.strip_prefix(root).ok()
    }

    pub(crate) fn for_directory(
        directory: &Path,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Self, AppError> {
        let failed = |reason: String| {
            AppError::Validation(format!(
                "refusing to overwrite files in '{}': could not verify the Git index: {reason}",
                directory.display()
            ))
        };
        let toplevel =
            match git::placement_of(directory, interrupted).map_err(|e| failed(e.to_string()))? {
                // Для защиты у подмодуля собственный индекс. Анализ push читает файлы.
                Placement::Inside { toplevel, .. } | Placement::Submodule { toplevel } => toplevel,
                Placement::Outside(_) => return Ok(Self { placed: None }),
                Placement::Failed(reason) => return Err(failed(reason)),
            };
        let root = relative_root(directory, &toplevel)
            .ok_or_else(|| failed("source directory is outside the working tree".into()))?;
        let index = git::index_entries_under(&toplevel, std::slice::from_ref(&root), interrupted)
            .map_err(|e| failed(e.to_string()))?;
        tracing::debug!(
            source_set = %directory.display(),
            entries = index.len(),
            "the git index was read for the dump hasher"
        );
        Ok(Self {
            placed: Some((toplevel, root, index)),
        })
    }

    /// Содержимое файлов, которые предстоит убрать, должно восстанавливаться из индекса.
    /// HEAD не подходит: пользователь мог подготовить другую версию к коммиту.
    pub(crate) fn verify_indexed<'a>(
        &self,
        mut relative: impl Iterator<Item = (&'a Path, bool)>,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<(), AppError> {
        let Some((toplevel, root, index)) = &self.placed else {
            return if let Some((path, _)) = relative.find(|(_, present)| *present) {
                Err(AppError::Validation(format!(
                    "refusing to overwrite '{}' without a verified Git index",
                    path.display()
                )))
            } else {
                Ok(())
            };
        };
        let known: HashMap<_, _> = index
            .iter()
            .map(|entry| (entry.path.as_str(), entry))
            .collect();
        let conflict = |name: &str| {
            AppError::Validation(format!(
                "refusing to overwrite '{name}': save the local change and retry the pull"
            ))
        };
        let mut names = Vec::new();
        let mut expected = Vec::new();
        #[cfg(windows)]
        let mut additions = std::collections::HashSet::new();
        for (path, present) in relative {
            let name = join(root, &slashed(path));
            match (known.get(name.as_str()), present) {
                (Some(entry), true)
                    if entry.stage == 0 && matches!(entry.mode, 0o100644 | 0o100755) =>
                {
                    expected.push(*entry);
                    names.push(name);
                }
                (None, false) => {
                    #[cfg(windows)]
                    additions.insert(name.to_lowercase());
                }
                // Не воссоздавать файл, который пользователь удалил поверх индекса.
                _ => return Err(conflict(&name)),
            }
        }
        // Удалённого локально файла уже нет на диске. Смена регистра в
        // стадии не должна превращать такое удаление в безопасное добавление.
        #[cfg(windows)]
        if !additions.is_empty() {
            for entry in index {
                if additions.contains(&entry.path.to_lowercase()) {
                    return Err(conflict(&entry.path));
                }
            }
        }
        let actual =
            git::blob_ids_as_added(toplevel, &names, &expected, interrupted).map_err(|e| {
                AppError::Runtime(format!("could not verify the dump destinations: {e}"))
            })?;
        for (file, oid) in expected.iter().zip(actual) {
            if oid != file.oid {
                return Err(conflict(&file.path));
            }
        }
        Ok(())
    }
}

/// Корень набора от корня рабочей копии через `/`; пустая строка — сам корень.
fn relative_root(root: &Path, toplevel: &Path) -> Option<String> {
    let root = root.canonicalize().ok()?;
    let toplevel = toplevel.canonicalize().ok()?;
    root.strip_prefix(&toplevel).ok().map(slashed)
}

fn slashed(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn join(root: &str, below: &str) -> String {
    if root.is_empty() {
        below.to_owned()
    } else {
        format!("{root}/{below}")
    }
}

#[cfg(test)]
mod tests {
    use super::analyze;
    use crate::change_detection::analyzer::{
        commit_full_snapshot, AnalysisOutcome, ChangeKind, ContextAnalysis,
    };
    use crate::change_detection::analyzer::{prepare_full_snapshot, rescan_and_commit_full};
    use crate::domain::git_worktree::{ChangeDetection, DetectionPath};
    use crate::domain::source_set::SourceSetContext;
    use crate::platform::test_git::{init_git_repo, run_git};
    use crate::support::error::AppError;
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    /// Репозиторий с набором в `src/cf` и `workPath` в `.work`, исключённым из git.
    struct Project {
        dir: TempDir,
    }

    impl Project {
        fn new(files: &[(&str, &str)]) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            init_git_repo(dir.path());
            run_git(dir.path(), &["config", "core.autocrlf", "false"]);
            fs::write(dir.path().join(".gitignore"), "/.work/\n").expect("gitignore");
            let project = Self { dir };
            for (path, text) in files {
                project.write(path, text);
            }
            run_git(project.dir.path(), &["add", "-A"]);
            run_git(project.dir.path(), &["commit", "-qm", "init"]);
            project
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
            self.analyze_with(false).expect("analysis")
        }

        fn analyze_with(&self, preview: bool) -> Result<ContextAnalysis, AppError> {
            let execution = ExecutionContext::cli(CommandName::Status);
            let mut analyses = analyze(&execution, &[self.set()], &self.work(), preview, true)?;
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
    fn an_edit_of_the_same_size_and_time_is_read_again_when_git_cannot_trust_the_time() {
        let project = Project::new(&[("Module.bsl", "aaaa")]);
        project.remember();
        let module = project.root().join("Module.bsl");
        let index_time = fs::metadata(project.dir.path().join(".git").join("index"))
            .and_then(|meta| meta.modified())
            .expect("index time");
        fs::write(&module, "bbbb").expect("same size");
        fs::File::options()
            .write(true)
            .open(&module)
            .and_then(|file| file.set_modified(index_time))
            .expect("racy time");

        assert_eq!(
            changes(&project.analyze()),
            BTreeMap::from([("Module.bsl".to_owned(), ChangeKind::Modified)])
        );
    }
    #[test]
    fn a_line_ending_only_edit_is_a_change() {
        let project = Project::new(&[("Module.bsl", "one\ntwo\n")]);
        run_git(project.dir.path(), &["config", "core.autocrlf", "true"]);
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
    fn a_pull_checks_the_destination_in_the_submodule_index() {
        let inner = Project::new(&[("Module.bsl", "one")]);
        let outer = tempfile::tempdir().expect("outer");
        init_git_repo(outer.path());
        run_git(
            outer.path(),
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                inner.dir.path().to_str().expect("utf-8"),
                "sub",
            ],
        );
        let root = outer.path().join("sub").join("src").join("cf");
        let hashing = super::DumpHashing::for_directory(&root, &mut || false).unwrap();
        let verify =
            || hashing.verify_indexed([(Path::new("Module.bsl"), true)].into_iter(), &mut || false);
        verify().expect("the submodule index protects a clean destination");
        fs::write(root.join("Module.bsl"), "edited").unwrap();
        assert!(verify().is_err());
    }

    #[test]
    fn a_preview_leaves_the_git_index_untouched() {
        let project = Project::new(&[("Module.bsl", "one")]);
        project.remember();
        let index = project.dir.path().join(".git").join("index");
        // То же содержимое и новое время: git перечитает файл и захочет записать индекс.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        project.write("Module.bsl", "one");
        let before = fs::read(&index).expect("index");

        project.analyze_with(true).expect("preview");
        assert_eq!(
            fs::read(&index).expect("index"),
            before,
            "a preview writes no index"
        );

        project.analyze_with(false).expect("analysis");
        assert_eq!(
            fs::read(&index).expect("index"),
            before,
            "independent analysis also leaves the index alone"
        );
    }
    fn crlf_committed_project() -> Project {
        let project = Project::new(&[("Module.bsl", "a\r\nb\r\n")]);
        run_git(project.dir.path(), &["config", "core.autocrlf", "true"]);
        project
    }
    #[test]
    fn an_edit_after_a_full_pull_was_published_stays_a_change() {
        let project = crlf_committed_project();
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
            .observe(&set, &work, start)
            .unwrap()
            .commit(&set, &work)
            .unwrap();
        let execution = ExecutionContext::cli(CommandName::Status);
        let analysis = analyze(&execution, &[set], &work, false, true)
            .unwrap()
            .remove(0);
        let changes = changes(&analysis);
        assert!(changes.contains_key("Module.bsl"));
        assert!(changes.contains_key("Added.bsl"));
    }
}
