//! Публикация выгрузки по описи в каталоге пользователя. Проверяем весь состав
//! до первого изменения, а перенесённые в резерв файлы — ещё раз до его удаления.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::change_detection::analyzer::DumpTransfers;
use crate::change_detection::scanner::{hash_file, hash_file_with_stamp};
use crate::support::error::AppError;
use crate::support::local_dir::LocalDir;
use crate::support::path::{
    file_stamp, filesystem_object_identity, volume_of, FileStamp, FilesystemObjectIdentity,
    VolumeId,
};
use crate::use_cases::source_changes::DumpHashing;

struct Destination {
    staged: Option<PathBuf>,
    original: Option<Original>,
}

struct Original {
    hash: String,
    stamp: FileStamp,
    keep: bool,
}

impl Destination {
    fn kept(&self) -> bool {
        self.original.as_ref().is_some_and(|file| file.keep)
    }
}

pub(super) struct Overlay<'a> {
    root: &'a Path,
    canonical: PathBuf,
    identity: FilesystemObjectIdentity,
    stage: &'a Path,
    files: BTreeMap<PathBuf, Destination>,
    transfers: DumpTransfers,
    hashing: Option<DumpHashing>,
}

fn failure(error: impl std::fmt::Display) -> AppError {
    AppError::Runtime(format!("could not publish the staged dump: {error}"))
}

fn conflict(path: &Path) -> AppError {
    AppError::Validation(format!("refusing to overwrite '{}': the destination changed or is unsafe; save local work and retry the pull", path.display()))
}

fn regular(path: &Path) -> Result<bool, AppError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !is_redirect(&meta) => Ok(true),
        Ok(_) => Err(conflict(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failure(e)),
    }
}

/// Нельзя пройти через подменённый каталог ни при записи, ни при восстановлении.
fn destination(root: &Path, relative: &Path) -> Result<PathBuf, AppError> {
    let path = root.join(relative);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(conflict(relative));
    }
    for parent in path.ancestors().skip(1).take_while(|p| p.starts_with(root)) {
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.is_dir() && !is_redirect(&meta) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound && parent != root => (),
            _ => return Err(conflict(parent)),
        }
    }
    Ok(path)
}

fn is_redirect(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn fingerprint(path: &Path, interrupted: &dyn Fn() -> bool) -> Result<String, AppError> {
    hash_file(path, &mut || interrupted()).map_err(failure)
}

/// На NTFS выгрузка может менять только регистр имени. Git и память
/// должны видеть то же написание, что и обход каталога после переноса.
#[cfg(windows)]
fn destination_spelling(root: &Path, canonical: &Path, rel: &Path) -> Result<PathBuf, AppError> {
    let path = destination(root, rel)?;
    let exists = regular(&path)?;
    let resolved = crate::support::path::nearest_existing_canonical_path(&path).map_err(failure)?;
    let actual = resolved
        .strip_prefix(canonical)
        .map_err(|_| conflict(&path))?;
    if actual != rel {
        let target = destination(root, actual)?;
        if actual.to_string_lossy().to_lowercase() != rel.to_string_lossy().to_lowercase()
            || regular(&target)? != exists
            || (exists
                && filesystem_object_identity(&path).map_err(failure)?
                    != filesystem_object_identity(&target).map_err(failure)?)
        {
            return Err(conflict(&path));
        }
    }
    Ok(actual.to_owned())
}

pub(super) enum Scope<'a> {
    ByChanges { dropped: &'a [PathBuf] },
    Selection,
}

impl<'a> Overlay<'a> {
    fn check_work(
        &self,
        context: &super::ExecutionContext,
        consent: &crate::use_cases::destruction_guard::DestructionConsent,
    ) -> Result<(), AppError> {
        let Some(index) = &self.hashing else {
            return Ok(());
        };
        crate::use_cases::destruction_guard::guard_overlay(context, self.root, consent, |path| {
            let Some(rel) = index.relative_to_set(path) else {
                return true;
            };
            self.files.contains_key(rel)
                || self
                    .files
                    .range(rel.to_path_buf()..)
                    .next()
                    .is_some_and(|(file, _)| file.starts_with(rel))
        })
    }

    fn checked_destination(&self, rel: &Path) -> Result<PathBuf, AppError> {
        if fs::canonicalize(self.root).map_err(failure)? != self.canonical
            || filesystem_object_identity(self.root).map_err(failure)? != self.identity
        {
            return Err(conflict(self.root));
        }
        destination(self.root, rel)
    }

    pub(super) fn prepare(
        root: &'a Path,
        stage: &'a Path,
        scope: Scope<'_>,
        context: &super::ExecutionContext,
        consent: &crate::use_cases::destruction_guard::DestructionConsent,
        original: &FilesystemObjectIdentity,
    ) -> Result<Self, AppError> {
        let _timing = crate::support::timing::detail("overlay.prepare");
        let interrupted = &|| crate::use_cases::interruption::interruption_pending(context);
        let canonical = fs::canonicalize(root).map_err(failure)?;
        let identity = filesystem_object_identity(root).map_err(failure)?;
        if *original != identity {
            return Err(conflict(root));
        }
        let mut files = BTreeMap::new();
        let dropped = match scope {
            Scope::ByChanges { dropped } => dropped,
            Scope::Selection => &[],
        };
        for path in dropped {
            let rel = path.strip_prefix(root).map_err(failure)?.to_path_buf();
            files.insert(
                rel,
                Destination {
                    staged: None,
                    original: None,
                },
            );
        }
        if stage.try_exists().map_err(failure)? {
            for item in walkdir::WalkDir::new(stage).follow_root_links(false) {
                let entry = item.map_err(failure)?;
                if interrupted() {
                    return Err(failure("interrupted"));
                }
                if entry.file_type().is_dir() {
                    continue;
                }
                let rel = entry.path().strip_prefix(stage).map_err(failure)?;
                if rel == Path::new(super::VERSION_FILE_NAME) {
                    continue;
                }
                if !entry.file_type().is_file() {
                    return Err(conflict(entry.path()));
                }
                files.insert(
                    rel.to_path_buf(),
                    Destination {
                        staged: Some(entry.into_path()),
                        original: None,
                    },
                );
            }
        }
        let mut names = HashSet::new();
        for rel in files.keys() {
            let name = rel.to_str().ok_or_else(|| conflict(rel))?;
            if (cfg!(unix) && name.contains('\\'))
                || !names.insert(name.to_lowercase())
                || rel.components().any(|c| {
                    c.as_os_str()
                        .to_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(".git"))
                })
            {
                return Err(conflict(rel));
            }
        }
        #[cfg(windows)]
        let mut files = {
            let mut resolved = BTreeMap::new();
            for (rel, file) in files {
                if interrupted() {
                    return Err(failure("interrupted"));
                }
                let actual = destination_spelling(root, &canonical, &rel)?;
                if resolved.insert(actual, file).is_some() {
                    return Err(conflict(&rel));
                }
            }
            resolved
        };
        let has_files = !files.is_empty();
        let mut transfers = DumpTransfers::default();
        for (rel, file) in &mut files {
            transfers
                .record(rel, file.staged.as_deref(), interrupted)
                .map_err(failure)?;
            let path = destination(root, rel)?;
            if regular(&path)? {
                let (hash, stamp) =
                    hash_file_with_stamp(&path, &mut || interrupted()).map_err(failure)?;
                let keep = transfers.keep_if_matching(rel, &hash);
                file.original = Some(Original { hash, stamp, keep });
            } else if file.staged.is_none() {
                return Err(conflict(&path));
            }
        }
        let plan = Self {
            root,
            canonical,
            identity,
            stage,
            files,
            transfers,
            hashing: has_files
                .then(|| DumpHashing::for_directory(root, &mut || interrupted()))
                .transpose()?,
        };
        // Вне Git выборка уже проверила весь каталог перед запуском.
        // verify_indexed откажет для любого существующего назначения.
        if matches!(scope, Scope::ByChanges { .. })
            || plan.hashing.as_ref().is_some_and(DumpHashing::has_index)
        {
            plan.check_work(context, consent)?;
        }
        if let Some(index) = &plan.hashing {
            index.verify_indexed(
                plan.files
                    .iter()
                    .map(|(path, file)| (path.as_path(), file.original.is_some())),
                &mut || interrupted(),
            )?;
        }
        // Git должен был прочитать тот же файл, хеш которого мы сверим в резерве.
        for (rel, file) in &plan.files {
            if let Some(original) = &file.original {
                if interrupted() {
                    return Err(failure("interrupted"));
                }
                let path = root.join(rel);
                if file_stamp(&path).map_err(failure)? != original.stamp {
                    return Err(conflict(&path));
                }
            }
        }
        Ok(plan)
    }

    fn check_kept<'p>(
        &'p self,
        mut before_verification: Option<&mut HashMap<&'p Path, FileStamp>>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<(), AppError> {
        for (rel, file) in &self.files {
            let Some(original) = file.original.as_ref().filter(|o| o.keep) else {
                continue;
            };
            if interrupted() {
                return Err(failure("interrupted"));
            }
            let path = self.checked_destination(rel)?;
            if !regular(&path)? {
                return Err(conflict(&path));
            }
            // Перенос соседней жёсткой ссылки может сменить ctime того же файла.
            // После переноса сверяем идентичность, затем байты и штампы до и после чтения.
            let stamp = file_stamp(&path).map_err(failure)?;
            if stamp.0 != original.stamp.0
                || (before_verification.is_none() && stamp.1 != original.stamp.1)
            {
                return Err(conflict(&path));
            }
            if let Some(stamps) = &mut before_verification {
                stamps.insert(rel.as_path(), stamp);
            }
        }
        Ok(())
    }

    fn recovery_dir(
        &self,
        local: &LocalDir,
        volume: impl Fn(&Path) -> io::Result<VolumeId>,
    ) -> Result<tempfile::TempDir, AppError> {
        let needed = self
            .files
            .values()
            .any(|file| file.original.is_some() && !file.kept());
        // При одних добавлениях нужна только проба жёсткой ссылки на томе стадии.
        let parent = if needed {
            local.prepare().map_err(failure)?;
            local.path()
        } else {
            self.stage.parent().ok_or_else(|| conflict(self.stage))?
        };
        let dir = tempfile::Builder::new()
            .prefix("pull-recovery-")
            .tempdir_in(parent)
            .map_err(failure)?;
        if needed && volume(dir.path()).map_err(failure)? != volume(self.root).map_err(failure)? {
            return Err(AppError::Validation(format!(
                "cannot preserve originals: localPath '{}' and the source directory '{}' must be on the same volume",
                parent.display(), self.root.display()
            )));
        }
        Ok(dir)
    }

    fn seal(
        &self,
        transfers: &mut DumpTransfers,
        before_verification: HashMap<&Path, FileStamp>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<(), AppError> {
        transfers
            .seal(self.root, before_verification, interrupted)
            .map_err(failure)
    }

    fn check_result(&self) -> Result<(), AppError> {
        for (rel, file) in &self.files {
            let path = self.checked_destination(rel)?;
            if regular(&path)? != file.staged.is_some() {
                return Err(conflict(&path));
            }
        }
        Ok(())
    }

    pub(super) fn publish(
        mut self,
        local: &LocalDir,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<(DumpTransfers, Option<String>), AppError> {
        let _timing = crate::support::timing::detail("overlay.publish");
        let mut transfers = std::mem::take(&mut self.transfers);
        self.check_kept(None, interrupted)?;
        if self.files.values().all(Destination::kept) {
            self.seal(&mut transfers, HashMap::new(), interrupted)?;
            self.check_result()?;
            return Ok((transfers, None));
        }
        let backup = self.recovery_dir(local, volume_of)?;
        // Если том не поддерживает публикацию без замены, исходники ещё на месте.
        let probe = backup.path().join("probe");
        let link = backup.path().join("link");
        fs::write(&probe, [])
            .and_then(|_| fs::hard_link(&probe, &link))
            .and_then(|_| fs::remove_file(link))
            .and_then(|_| fs::remove_file(probe))
            .map_err(|e| failure(format!("hard links required on the source volume: {e}")))?;
        let backup = backup.keep();
        let mut moved = Vec::new();
        let mut published = Vec::new();
        // Не допустить записи через старый дескриптор после последней сверки.
        #[cfg(windows)]
        let mut held = Vec::new();
        let result = (|| {
            for (rel, file) in &self.files {
                if interrupted() {
                    return Err(failure("interrupted"));
                }
                if file.kept() {
                    continue;
                }
                let path = self.checked_destination(rel)?;
                if let Some(expected) = &file.original {
                    let saved = backup.join(rel);
                    if let Some(dir) = saved.parent() {
                        fs::create_dir_all(dir).map_err(failure)?;
                    }
                    if !regular(&path)? {
                        return Err(conflict(&path));
                    }
                    fs::rename(&path, &saved).map_err(failure)?;
                    moved.push(rel);
                    if !regular(&saved)? || fingerprint(&saved, interrupted)? != expected.hash {
                        return Err(conflict(&path));
                    }
                } else if regular(&path)? {
                    return Err(conflict(&path));
                }
            }
            for (rel, file) in &self.files {
                if interrupted() {
                    return Err(failure("interrupted"));
                }
                if file.kept() {
                    continue;
                }
                let path = self.checked_destination(rel)?;
                if let Some(source) = &file.staged {
                    if let Some(dir) = path.parent() {
                        fs::create_dir_all(dir).map_err(failure)?;
                    }
                    self.checked_destination(rel)?;
                    // Создание ссылки не заменяет файл, который редактор успел создать.
                    fs::hard_link(source, &path)
                        .map_err(|e| failure(format!("'{}': {e}", path.display())))?;
                    published.push(rel);
                } else if regular(&path)? {
                    return Err(conflict(&path));
                }
            }
            let mut before_verification = HashMap::new();
            self.check_kept(Some(&mut before_verification), interrupted)?;
            self.seal(&mut transfers, before_verification, interrupted)?;
            // Редактор мог писать по уже открытому дескриптору даже после переименования.
            for rel in &moved {
                let saved = backup.join(rel);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    // FILE_SHARE_READ | FILE_SHARE_DELETE. Отказ открыть означает,
                    // что редактор ещё может писать в этот файл.
                    held.push(
                        fs::OpenOptions::new()
                            .read(true)
                            .share_mode(0x5)
                            .open(&saved)
                            .map_err(|_| conflict(&saved))?,
                    );
                }
                if self.files[*rel].original.as_ref().map(|file| &file.hash)
                    != Some(&fingerprint(&saved, interrupted)?)
                {
                    return Err(conflict(&saved));
                }
            }
            self.check_result()
        })();
        if let Err(error) = result {
            #[cfg(windows)]
            drop(held);
            let error = if published.is_empty() {
                error
            } else {
                let paths: Vec<_> = published
                    .iter()
                    .take(20)
                    .map(|p| p.display().to_string())
                    .collect();
                error.with_context(format!(
                    "{} file(s) already published: {}. Save or move the published files, restore any saved originals, then retry the pull",
                    published.len(), paths.join(", ")
                ))
            };
            let mut retained = false;
            for rel in moved {
                let saved = backup.join(rel);
                let restored = self.checked_destination(rel).is_ok_and(|path| {
                    fs::hard_link(&saved, path).is_ok() && fs::remove_file(&saved).is_ok()
                });
                retained |= !restored;
            }
            if retained {
                return Err(error.with_context(format!(
                    "a destination is occupied or could not be restored; recover the saved files from '{}'", backup.display()
                )));
            }
            let _ = fs::remove_dir_all(&backup);
            return Err(error);
        }
        // В Unix открытый ранее дескриптор может писать и после сверки.
        // Сохраняем только непустой резерв вне очищаемой стадии.
        let recovery = if cfg!(unix) && !moved.is_empty() {
            Some(format!("original files kept in '{}'; close editors, compare the files and remove the recovery directory manually", backup.display()))
        } else {
            fs::remove_dir_all(&backup).err().map(|e| {
                format!(
                    "could not remove the recovery directory '{}': {e}",
                    backup.display()
                )
            })
        };
        for (rel, file) in &self.files {
            if file.staged.is_none() {
                // Необязательная уборка уже после подтверждения. При сомнении
                // оставляем каталоги на месте, сохраняя результат и путь резерва.
                let Ok(path) = self.checked_destination(rel) else {
                    continue;
                };
                for dir in path.ancestors().skip(1).take_while(|dir| *dir != self.root) {
                    if fs::remove_dir(dir).is_err() {
                        break;
                    }
                }
            }
        }
        Ok((transfers, recovery))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::test_git::{init_git_repo, run_git};
    use std::io::Write;

    fn prepare<'a>(
        root: &'a Path,
        stage: &'a Path,
        dropped: &[PathBuf],
    ) -> Result<Overlay<'a>, AppError> {
        use crate::use_cases::context::{CommandName, ExecutionContext};
        use crate::use_cases::destruction_guard::{DestructionConsent, WaysOut};
        Overlay::prepare(
            root,
            stage,
            Scope::ByChanges { dropped },
            &ExecutionContext::cli(CommandName::Dump),
            &DestructionConsent::AskFirst(WaysOut::SaveWork),
            &filesystem_object_identity(root).unwrap(),
        )
    }

    fn local(root: &Path) -> LocalDir {
        let project = root.parent().unwrap();
        LocalDir::new(&project.join(".local"), project)
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("set");
        let stage = dir.path().join("stage/out");
        fs::create_dir(&root).expect("root");
        fs::create_dir_all(&stage).expect("stage");
        init_git_repo(&root);
        for name in ["A", "B"] {
            fs::write(root.join(name), "original").expect("source");
        }
        run_git(&root, &["add", "."]);
        run_git(&root, &["commit", "-qm", "initial"]);
        fs::write(stage.join("B"), "platform").expect("new");
        (dir, root, stage)
    }

    #[cfg(unix)]
    #[test]
    fn overlay_refuses_a_replacement_while_git_checks_the_original() {
        let (_dir, root, stage) = fixture();
        fs::write(root.join(".gitattributes"), "B filter=editor\n").unwrap();
        // Имитируем сохранение редактором в момент чтения файла Git.
        run_git(
            &root,
            &[
                "config",
                "filter.editor.clean",
                "cat; printf original > saved && mv saved B && touch edited",
            ],
        );
        let result = prepare(&root, &stage, &[root.join("A")]);
        assert!(root.join("edited").exists());
        assert!(result.is_err());
        assert_eq!(fs::read(root.join("A")).unwrap(), b"original");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"original");
    }

    #[test]
    fn overlay_does_not_restore_an_unstaged_deletion() {
        let (_dir, root, stage) = fixture();
        fs::remove_file(root.join("B")).unwrap();
        assert!(prepare(&root, &stage, &[root.join("A")]).is_err());
        assert!(!root.join("B").exists());
        assert_eq!(fs::read(root.join("A")).unwrap(), b"original");
    }

    #[cfg(unix)]
    #[test]
    fn overlay_does_not_replace_a_locally_deleted_link_or_guess_with_a_broken_index() {
        let (_dir, root, stage) = fixture();
        fs::remove_file(root.join("B")).unwrap();
        std::os::unix::fs::symlink("A", root.join("B")).unwrap();
        run_git(&root, &["add", "B"]);
        fs::remove_file(root.join("B")).unwrap();
        assert!(prepare(&root, &stage, &[]).is_err());
        fs::remove_file(root.join("A")).unwrap();
        fs::write(root.join(".git/index"), "corrupt").unwrap();
        let err = prepare(&root, &stage, &[]).err().expect("broken index");
        assert!(err.to_string().contains("Git index"), "{err}");
        assert!(!root.join("B").exists());
    }

    #[test]
    fn overlay_requires_the_local_volume_only_for_originals() {
        let (_dir, root, stage) = fixture();
        let local = local(&root);
        let volume = |path: &Path| Ok(VolumeId::new(u64::from(path.starts_with(local.path()))));
        let plan = prepare(&root, &stage, &[root.join("A")]).unwrap();
        let err = plan.recovery_dir(&local, volume).unwrap_err();
        assert!(err.to_string().contains("localPath"), "{err}");
        for name in ["A", "B"] {
            assert_eq!(fs::read(root.join(name)).unwrap(), b"original");
        }
        fs::rename(stage.join("B"), stage.join("New")).unwrap();
        let additions = prepare(&root, &stage, &[]).unwrap();
        additions.recovery_dir(&local, volume).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn overlay_preserves_late_writes_after_work_path_cleanup() {
        let (_dir, root, stage) = fixture();
        let local = local(&root);
        let editors = ["A", "B"].map(|name| {
            fs::OpenOptions::new()
                .append(true)
                .open(root.join(name))
                .unwrap()
        });
        let plan = prepare(&root, &stage, &[root.join("A")]).unwrap();
        let (_, note) = plan.publish(&local, &|| false).unwrap();
        fs::remove_dir_all(stage.parent().unwrap()).unwrap();
        let note = note.unwrap();
        let backup = Path::new(
            note.split_once("kept in '")
                .unwrap()
                .1
                .split_once("';")
                .unwrap()
                .0,
        );
        assert!(backup.starts_with(local.path()), "{note}");
        for (mut editor, name) in editors.into_iter().zip(["A", "B"]) {
            editor.write_all(b" late").unwrap();
            assert_eq!(fs::read(backup.join(name)).unwrap(), b"original late");
        }
        assert!(!root.join("A").exists());
        assert_eq!(fs::read(root.join("B")).unwrap(), b"platform");
    }

    #[cfg(unix)]
    #[test]
    fn overlay_rejects_an_ambiguous_path_before_publication() {
        let (_dir, root, stage) = fixture();
        fs::write(stage.join(r"C\D"), "new").unwrap();
        assert!(prepare(&root, &stage, &[root.join("A")]).is_err());
        assert_eq!(fs::read(root.join("A")).unwrap(), b"original");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"original");
    }

    #[test]
    fn overlay_names_a_partial_publication_without_discarding_new_files() {
        let (_dir, root, stage) = fixture();
        fs::remove_file(stage.join("B")).unwrap();
        fs::write(stage.join("C"), "one").unwrap();
        fs::write(stage.join("D"), "two").unwrap();
        let plan = prepare(&root, &stage, &[]).unwrap();
        let err = plan
            .publish(&local(&root), &|| root.join("C").exists())
            .unwrap_err();
        assert!(err.to_string().contains("already published: C"), "{err}");
        assert_eq!(fs::read(root.join("C")).unwrap(), b"one");
        assert!(!root.join("D").exists());
    }

    #[test]
    fn overlay_rejects_a_root_replaced_during_the_platform_call() {
        use crate::use_cases::context::{CommandName, ExecutionContext};
        use crate::use_cases::destruction_guard::{DestructionConsent, WaysOut};
        let (dir, root, stage) = fixture();
        let original = filesystem_object_identity(&root).unwrap();
        fs::rename(&root, dir.path().join("old")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(Overlay::prepare(
            &root,
            &stage,
            Scope::ByChanges { dropped: &[] },
            &ExecutionContext::cli(CommandName::Dump),
            &DestructionConsent::AskFirst(WaysOut::SaveWork),
            &original
        )
        .is_err());
        assert!(!root.join("B").exists());
    }

    #[test]
    fn overlay_refuses_a_replaced_root_and_leaves_both_trees_alone() {
        let (dir, root, stage) = fixture();
        let plan = prepare(&root, &stage, &[]).unwrap();
        let old = dir.path().join("old");
        fs::rename(&root, &old).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("B"), "other").unwrap();
        assert!(plan.publish(&local(&root), &|| false).is_err());
        assert_eq!(fs::read(root.join("B")).unwrap(), b"other");
        assert_eq!(fs::read(old.join("B")).unwrap(), b"original");
    }

    #[test]
    fn overlay_protects_ignored_files_only_at_publication_destinations() {
        let (_dir, root, stage) = fixture();
        fs::write(root.join(".git/info/exclude"), "ignored.bsl\n").unwrap();
        fs::write(root.join("ignored.bsl"), "local").unwrap();
        fs::write(stage.join("ignored.bsl"), "incoming").unwrap();
        assert!(prepare(&root, &stage, &[]).is_err());
        fs::remove_file(stage.join("ignored.bsl")).unwrap();
        assert!(prepare(&root, &stage, &[PathBuf::from("ignored.bsl")]).is_err());
        assert_eq!(fs::read(root.join("B")).unwrap(), b"original");
        prepare(&root, &stage, &[])
            .unwrap()
            .publish(&local(&root), &|| false)
            .unwrap();
        assert_eq!(fs::read(root.join("ignored.bsl")).unwrap(), b"local");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"platform");
    }

    #[test]
    fn overlay_checks_only_destinations_and_uses_the_index() {
        let (_dir, root, stage) = fixture();
        fs::write(root.join("A"), "edited").expect("unrelated");
        fs::write(root.join("B"), "indexed").expect("edit");
        run_git(&root, &["add", "B"]);
        let plan = prepare(&root, &stage, &[]).expect("clean B");
        let (_, recovery) = plan.publish(&local(&root), &|| false).expect("publish");
        #[cfg(unix)]
        {
            let saved = fs::read_dir(local(&root).path())
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("pull-recovery-")
                })
                .unwrap();
            assert!(recovery.unwrap().contains(&saved.display().to_string()));
            assert_eq!(fs::read(saved.join("B")).unwrap(), b"indexed");
        }
        #[cfg(windows)]
        assert!(recovery.is_none());
        assert_eq!(fs::read(root.join("A")).unwrap(), b"edited");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"platform");
    }

    #[test]
    fn matching_files_keep_their_identity_and_update_the_snapshot() {
        use crate::change_detection::analyzer::{
            analyze_context, dump_fact_without_memory, mark_dump_start, rescan_and_commit_full,
            AnalysisOutcome, DumpFact,
        };
        use crate::change_detection::hash_storage::HashStorage;
        use crate::domain::source_set::SourceSetContext;
        let (dir, root, stage) = fixture();
        let set = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(&dir.path().join("memory"), "origin", "base".to_owned());
        let work = dir.path().join("work");
        rescan_and_commit_full(&set, &work).unwrap();
        let storage = HashStorage::new(set.storage_path(&work).unwrap());
        let path = root.join("B");
        fs::write(&path, "platform").unwrap();
        run_git(&root, &["add", "B"]);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let before = filesystem_object_identity(&path).unwrap();
        let start = mark_dump_start(&root).unwrap();
        fs::write(stage.join("A"), "original").unwrap();
        fs::write(stage.join("B"), "platform").unwrap();
        let (transfer, recovery) = prepare(&root, &stage, &[])
            .unwrap()
            .publish(&local(&root), &|| false)
            .unwrap();
        assert!(recovery.is_none());
        assert!(!local(&root).path().exists());
        assert_eq!(filesystem_object_identity(&path).unwrap(), before);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        let fact =
            || dump_fact_without_memory(&set, &work, start, Some(&transfer), &|| false).unwrap();
        assert_eq!(fact(), DumpFact::RewroteAll);
        let stray = root.join("unrelated.bsl");
        fs::write(&stray, "editor").unwrap();
        fs::File::options()
            .write(true)
            .open(&stray)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(fact(), DumpFact::Partly);
        fs::remove_file(stray).unwrap();
        transfer
            .observe(&set, &work, start)
            .unwrap()
            .commit(&set, &work)
            .unwrap();
        let after = storage.load_snapshot().unwrap();
        assert_eq!(
            after.entries["B"].mtime_ns,
            crate::change_detection::file_state::mtime_nanos(modified, &path).unwrap()
        );
        assert!(matches!(
            analyze_context(&set, &work, &mut || false).outcome.unwrap(),
            AnalysisOutcome::NoChanges
        ));
        fs::write(&path, "late edit").unwrap();
        assert!(!matches!(
            analyze_context(&set, &work, &mut || false).outcome.unwrap(),
            AnalysisOutcome::NoChanges
        ));
    }

    #[test]
    fn preparation_opens_each_original_once_before_git_and_rechecks_it_afterwards() {
        use crate::change_detection::scanner::HASH_OPENS;
        use crate::support::path::FILE_STAMP_READS;

        let (_dir, root, stage) = fixture();
        fs::write(stage.join("C"), "new").unwrap();
        HASH_OPENS.set(0);
        FILE_STAMP_READS.set(0);
        let plan = prepare(&root, &stage, &[root.join("A")]).unwrap();
        // Хешируем A и B в исходниках, B и C в стадии. Только после Git
        // заново открываем оба оригинала по имени для проверки штампа.
        assert_eq!(HASH_OPENS.get(), 4);
        assert_eq!(FILE_STAMP_READS.get(), 2);
        assert_eq!(
            plan.files[Path::new("B")].original.as_ref().unwrap().stamp,
            file_stamp(&root.join("B")).unwrap()
        );
    }

    #[test]
    fn moving_another_link_preserves_a_matching_original() {
        let (_dir, root, stage) = fixture();
        fs::remove_file(root.join("B")).unwrap();
        fs::hard_link(root.join("A"), root.join("B")).unwrap();
        let identity = filesystem_object_identity(&root.join("A")).unwrap();
        fs::write(stage.join("A"), "original").unwrap();
        let plan = prepare(&root, &stage, &[]).unwrap();
        crate::support::path::FILE_STAMP_READS.with(|count| count.set(0));
        plan.publish(&local(&root), &|| false).unwrap();
        // До перемещений проверяем A. Сверяем A и B до и после чтения.
        // Проверка A после перемещения B уже дала первый штамп для сверки.
        assert_eq!(
            crate::support::path::FILE_STAMP_READS.with(|count| count.get()),
            5
        );
        assert_eq!(
            filesystem_object_identity(&root.join("A")).unwrap(),
            identity
        );
        assert_eq!(fs::read(root.join("A")).unwrap(), b"original");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"platform");
    }

    #[cfg(unix)]
    #[test]
    fn an_old_unix_name_cannot_borrow_another_files_stage_time() {
        use crate::change_detection::analyzer::{
            dump_fact_without_memory, mark_dump_start, DumpFact,
        };
        use crate::domain::source_set::SourceSetContext;
        let (dir, root, stage) = fixture();
        let set = SourceSetContext::new("main", root.clone(), "designer-main").without_memory();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::create_dir(root.join("nested")).unwrap();
        for name in ["nested/file.bsl", r"nested\file.bsl"] {
            let path = root.join(name);
            fs::write(&path, "original").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        run_git(&root, &["add", "."]);
        let start = mark_dump_start(&root).unwrap();
        fs::create_dir(stage.join("nested")).unwrap();
        for name in ["A", "B", "nested/file.bsl"] {
            fs::write(stage.join(name), "original").unwrap();
        }
        let (transfer, _) = prepare(&root, &stage, &[])
            .unwrap()
            .publish(&local(&root), &|| false)
            .unwrap();
        let fact = dump_fact_without_memory(
            &set,
            &dir.path().join("work"),
            start,
            Some(&transfer),
            &|| false,
        )
        .unwrap();
        assert_eq!(fact, DumpFact::Partly);
    }

    #[test]
    fn a_kept_file_replaced_with_equal_bytes_after_moves_is_a_conflict() {
        for with_git in [true, false] {
            let (dir, root, stage) = fixture();
            fs::write(stage.join("A"), "original").unwrap();
            let mut plan = prepare(&root, &stage, &[]).unwrap();
            if !with_git {
                // Имитируем отсутствие хешера только после защиты через индекс.
                plan.hashing = None;
            }
            let local = local(&root);
            let old = dir.path().join("old");
            let result = plan.publish(&local, &|| {
                if !old.exists() && fs::read(root.join("B")).is_ok_and(|bytes| bytes == b"platform")
                {
                    fs::rename(root.join("A"), &old).unwrap();
                    fs::write(root.join("A"), "original").unwrap();
                }
                false
            });
            let error = result.unwrap_err();
            assert!(matches!(error, AppError::Validation(_)), "{error}");
            assert!(
                error.to_string().contains("already published: B"),
                "{error}"
            );
            assert_eq!(fs::read(root.join("A")).unwrap(), b"original");
            assert_ne!(
                filesystem_object_identity(&old).unwrap(),
                filesystem_object_identity(&root.join("A")).unwrap()
            );
            assert!(fs::read_dir(local.path())
                .unwrap()
                .flatten()
                .any(|entry| fs::read(entry.path().join("B"))
                    .is_ok_and(|bytes| bytes == b"original")));
        }
    }

    #[test]
    fn a_matching_file_is_checked_again_after_its_neighbour_is_published() {
        let (_dir, root, stage) = fixture();
        fs::write(stage.join("A"), "original").unwrap();
        let plan = prepare(&root, &stage, &[]).unwrap();
        let local = local(&root);
        let result = plan.publish(&local, &|| {
            if fs::read(root.join("B")).is_ok_and(|data| data == b"platform") {
                fs::write(root.join("A"), "late edit").unwrap();
            }
            false
        });
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("1 file(s) already published: B"));
        assert_eq!(fs::read(root.join("A")).unwrap(), b"late edit");
        let saved = fs::read_dir(local.path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.join("B").is_file())
            .unwrap();
        assert!(!saved.join("A").exists());
        assert_eq!(fs::read(saved.join("B")).unwrap(), b"original");
    }

    #[test]
    fn identical_git_ids_do_not_hide_different_line_endings() {
        let (_dir, root, stage) = fixture();
        fs::write(root.join(".gitattributes"), "B text\n").unwrap();
        fs::write(root.join("B"), "platform\r\n").unwrap();
        run_git(&root, &["add", "."]);
        fs::write(stage.join("B"), "platform\n").unwrap();
        prepare(&root, &stage, &[])
            .unwrap()
            .publish(&local(&root), &|| false)
            .unwrap();
        assert_eq!(fs::read(root.join("B")).unwrap(), b"platform\n");
    }

    #[test]
    fn matching_files_still_reject_conflicts_before_publish() {
        let (_dir, root, stage) = fixture();
        fs::write(stage.join("A"), "original").unwrap();
        let local = local(&root);
        let plan = prepare(&root, &stage, &[]).unwrap();
        let volume = |path: &Path| Ok(VolumeId::new(u64::from(path.starts_with(local.path()))));
        assert!(plan.recovery_dir(&local, volume).is_err());
        fs::write(root.join("A"), "late edit").unwrap();
        assert!(plan.publish(&local, &|| false).is_err());
        assert_eq!(fs::read(root.join("A")).unwrap(), b"late edit");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"original");
        fs::write(stage.join("A"), "late edit").unwrap();
        assert!(prepare(&root, &stage, &[]).is_err());
    }

    #[test]
    fn overlay_refuses_a_known_conflict_before_removals() {
        let (_dir, root, stage) = fixture();
        fs::write(root.join("B"), "edited").unwrap();
        assert!(prepare(&root, &stage, &[root.join("A")]).is_err());
        assert_eq!(fs::read(root.join("A")).unwrap(), b"original");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"edited");
    }

    #[test]
    fn overlay_restores_a_late_edit_before_replacing_or_deleting() {
        for name in ["A", "B"] {
            let (_dir, root, stage) = fixture();
            let plan = prepare(&root, &stage, &[root.join("A")]).unwrap();
            fs::write(root.join(name), "late edit").unwrap();
            assert!(plan.publish(&local(&root), &|| false).is_err());
            assert_eq!(fs::read(root.join(name)).unwrap(), b"late edit");
            assert!(root.join("A").exists());
            assert_ne!(fs::read(root.join("B")).unwrap(), b"platform");
        }
    }

    #[test]
    fn overlay_preserves_both_versions_when_the_destination_reappears() {
        let (_dir, root, stage) = fixture();
        let plan = prepare(&root, &stage, &[root.join("A")]).unwrap();
        let editor = fs::OpenOptions::new()
            .append(true)
            .open(root.join("B"))
            .unwrap();
        let result = plan.publish(&local(&root), &|| {
            if !root.join("B").exists() {
                fs::write(root.join("B"), "recreated").unwrap();
                (&editor).write_all(b" late").unwrap();
            }
            false
        });
        drop(editor);
        let error = result.expect_err("conflict").to_string();
        let backup = fs::read_dir(local(&root).path())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.join("B").is_file() && p != &root && p != &stage)
            .expect("recoverable backup");
        assert!(error.contains(&backup.display().to_string()), "{error}");
        assert_eq!(fs::read(backup.join("B")).unwrap(), b"original late");
        assert_eq!(fs::read(root.join("B")).unwrap(), b"recreated");
        assert_eq!(fs::read(root.join("A")).unwrap(), b"original");
    }

    #[cfg(windows)]
    #[test]
    fn overlay_keeps_the_tracked_spelling_on_a_case_insensitive_volume() {
        use crate::change_detection::analyzer::{
            analyze_context, mark_dump_start, rescan_and_commit_full, AnalysisOutcome,
        };
        use crate::domain::source_set::SourceSetContext;

        let (dir, root, stage) = fixture();
        let original = root.join("Каталог/Модуль.bsl");
        fs::create_dir(root.join("Каталог")).unwrap();
        fs::write(&original, "original").unwrap();
        run_git(&root, &["add", "."]);
        run_git(&root, &["commit", "-qm", "tracked"]);
        if !root.join("каталог/модуль.bsl").exists() {
            return; // The volume distinguishes these names.
        }
        let work = dir.path().join("work");
        let set = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(&dir.path().join(".local"), "origin", "base".to_owned());
        rescan_and_commit_full(&set, &work).unwrap();
        let start = mark_dump_start(&root).unwrap();
        fs::create_dir(stage.join("каталог")).unwrap();
        fs::write(stage.join("каталог/модуль.bsl"), "platform").unwrap();
        fs::write(stage.join("каталог/Новый.bsl"), "added").unwrap();
        let (transfer, recovery) = prepare(&root, &stage, &[])
            .unwrap()
            .publish(&local(&root), &|| false)
            .unwrap();
        assert!(recovery.is_none());
        assert_eq!(fs::read(&original).unwrap(), b"platform");
        assert!(fs::read_dir(root.join("Каталог"))
            .unwrap()
            .any(|e| e.unwrap().file_name() == "Модуль.bsl"));
        transfer
            .observe(&set, &work, start)
            .unwrap()
            .commit(&set, &work)
            .unwrap();
        assert!(matches!(
            analyze_context(&set, &work, &mut || false).outcome.unwrap(),
            AnalysisOutcome::NoChanges
        ));
    }

    #[cfg(windows)]
    #[test]
    fn overlay_rejects_local_changes_and_collisions_under_another_case() {
        let (_dir, root, stage) = fixture();
        fs::write(stage.join("a"), "platform").unwrap();
        assert!(prepare(&root, &stage, &[root.join("A")]).is_err());
        fs::write(root.join("A"), "local").unwrap();
        assert!(prepare(&root, &stage, &[]).is_err());
        assert_eq!(fs::read(root.join("A")).unwrap(), b"local");
        fs::remove_file(root.join("A")).unwrap();
        assert!(prepare(&root, &stage, &[]).is_err());
        assert!(!root.join("A").exists());
        assert_eq!(fs::read(root.join("B")).unwrap(), b"original");
    }
}
