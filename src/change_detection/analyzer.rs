use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::change_detection::file_state::mtime_nanos;
use crate::change_detection::hash_storage::{
    HashKind, HashStorage, StorageDelta, StorageError, StorageSnapshot, StorageSummary,
    StoredFileState,
};
use crate::change_detection::runner_dirs::{runner_dirs_inside, RunnerDirs};
use crate::change_detection::scanner::{self, ScanError, ScanScope};
use crate::domain::change_detection::ChangeDetection;
use crate::domain::source_set::SourceSetContext;

/// A single detected file change.
#[derive(Debug, Clone)]
pub struct FileChange {
    pub path: PathBuf,
    pub kind: ChangeKind,
}

/// How a file changed relative to the stored state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// Storage update produced by one analysis pass: the rows that differ from the memory of
/// `observed_generation`, so a commit after a change of one file writes one file (#576).
#[derive(Debug, Clone)]
pub struct PreparedStateUpdate {
    pub delta: StorageDelta,
    /// Files the scan found.
    pub scanned_files: usize,
    pub scan_started_at: u64,
    pub observed_generation: u64,
}

/// Result of analyzing one source-set against its persisted snapshot.
#[derive(Debug, Clone)]
pub enum AnalysisOutcome {
    NoChanges,
    Changes {
        changes: Vec<FileChange>,
        prepared: PreparedStateUpdate,
    },
    Fallback,
}

/// Analysis result paired with the source-set context it belongs to.
#[derive(Debug, Clone)]
pub struct ContextAnalysis {
    pub context: SourceSetContext,
    pub outcome: Result<AnalysisOutcome, ChangeDetectionError>,
    /// How the changes were found; `None` when the analysis stopped before it looked.
    pub detection: Option<ChangeDetection>,
}

/// Hard failures that prevent normal change-detection flow.
#[derive(Debug, Clone, Error)]
pub enum ChangeDetectionError {
    /// A pre-load scan stopped cooperatively. This must never become full-load fallback.
    #[error("source analysis interrupted")]
    Interrupted,

    #[error("hard storage error for source-set '{source_set}' at '{storage_path}': {reason}")]
    StorageHard {
        source_set: String,
        storage_path: PathBuf,
        reason: String,
    },

    /// The stored snapshot describes another base or source directory. Its hashes say
    /// nothing about the selected pair, so they are neither used nor silently replaced.
    ///
    /// The text names no way out: a command that replaces the memory must carry the global
    /// keys of the run, and only the use case knows them. The use case appends the ways out
    /// for `source_set` (`build_project::helpers::change_detection_failure`).
    #[error("hash memory for source-set '{source_set}' at '{storage_path}' belongs to {recorded}; the selected target is {selected}")]
    ForeignMemory {
        source_set: String,
        storage_path: PathBuf,
        recorded: String,
        selected: String,
    },

    #[error("concurrent state modification for source-set '{source_set}' at '{storage_path}': expected generation {expected}, found {actual}")]
    ConcurrentStateModified {
        source_set: String,
        storage_path: PathBuf,
        expected: u64,
        actual: u64,
    },
}

/// Compare a disk version with the selected base. Callers that also transmit the
/// inputs keep the version and invoke compare_snapshot on it instead.
pub fn analyze_context(
    context: &SourceSetContext,
    work_path: &Path,
    interrupted: &mut dyn FnMut() -> bool,
) -> ContextAnalysis {
    let outcome = scan_disk(context, work_path, interrupted)
        .and_then(|current| compare_snapshot(context, work_path, &current, interrupted));
    ContextAnalysis {
        context: context.clone(),
        outcome,
        detection: None,
    }
}

/// A project version is independent of the base. Its rows never authorize
/// creating or replacing the memory of another base.
pub(crate) fn compare_snapshot(
    context: &SourceSetContext,
    work_path: &Path,
    current: &FullSnapshot,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<AnalysisOutcome, ChangeDetectionError> {
    if interrupted() {
        return Err(ChangeDetectionError::Interrupted);
    }
    let memory = match context.storage_path(work_path) {
        Some(path) => load_bound_snapshot(context, &HashStorage::new(path)),
        None => Ok(Some(StorageSnapshot::default())),
    };
    let outcome = memory.map(|memory| match memory {
        Some(stored) => compare_rows(context, current, &stored),
        None => AnalysisOutcome::Fallback,
    });
    if interrupted() {
        Err(ChangeDetectionError::Interrupted)
    } else {
        outcome
    }
}

/// Both maps must cover the same keys, including additions and removals.
/// A caller comparing a slice must account separately for untouched files.
pub(crate) fn compare_rows(
    context: &SourceSetContext,
    current: &FullSnapshot,
    stored: &StorageSnapshot,
) -> AnalysisOutcome {
    if current.has_untracked_links
        || current.hash_kind != HashKind::RawBlob
        || (stored.hash_kind != HashKind::RawBlob && !stored.entries.is_empty())
    {
        return AnalysisOutcome::Fallback;
    }
    let mut changes = Vec::new();
    let mut delta = StorageDelta::default();
    for (relative, file) in &current.snapshot {
        let kind = match stored.entries.get(relative) {
            Some(previous) if previous.hash == file.hash => continue,
            Some(_) => ChangeKind::Modified,
            None => ChangeKind::Added,
        };
        changes.push(FileChange {
            path: context.path().join(relative),
            kind,
        });
        delta.upserts.insert(relative.clone(), file.clone());
    }
    let scope = ScanScope::for_context(context);
    let aliases = scanner::RootServiceAliases::for_scope(context.path(), scope);
    for relative in stored.entries.keys() {
        // Older memories may include Git control files or project files alongside
        // Configuration.xml. Narrowing selection must not delete them from the base.
        if !current.snapshot.contains_key(relative)
            && scanner::is_push_source_rel_path(relative, scope, aliases)
        {
            changes.push(FileChange {
                path: context.path().join(relative),
                kind: ChangeKind::Deleted,
            });
            delta.removals.push(relative.clone());
        }
    }
    if changes.is_empty() {
        return AnalysisOutcome::NoChanges;
    }
    changes.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    AnalysisOutcome::Changes {
        changes,
        prepared: PreparedStateUpdate {
            delta,
            scanned_files: current.snapshot.len(),
            scan_started_at: current.scan_started_at,
            observed_generation: stored.generation,
        },
    }
}

/// Load the snapshot and check that it describes this context's base and sources.
/// `Ok(None)` is a recoverable storage problem: the caller falls back to a full load.
fn load_bound_snapshot(
    context: &SourceSetContext,
    storage: &HashStorage,
) -> Result<Option<StorageSnapshot>, ChangeDetectionError> {
    let Some(snapshot) = readable(context, storage, storage.load_snapshot())? else {
        return Ok(None);
    };
    check_bound(
        context,
        storage,
        snapshot.is_blank(),
        snapshot.identity.as_deref(),
    )?;
    // Memory written before #575 compares with nothing (`INV.USE-CASES.WHAT-COUNTS-AS-MEMORY-OF-THE-BASE`).
    if snapshot.is_legacy() {
        return Ok(None);
    }
    Ok(Some(snapshot))
}

/// [`load_bound_snapshot`] without the file rows, for a commit that names only the rows it
/// changes (#576).
fn load_bound_summary(
    context: &SourceSetContext,
    storage: &HashStorage,
) -> Result<Option<StorageSummary>, ChangeDetectionError> {
    let Some(summary) = readable(context, storage, storage.load_summary())? else {
        return Ok(None);
    };
    check_bound(
        context,
        storage,
        summary.is_blank(),
        summary.identity.as_deref(),
    )?;
    // An incremental dump cannot establish the state of untouched files.
    // Preserve incompatible memory intact until a complete exchange replaces it.
    Ok(Some(summary).filter(|s| !s.is_legacy() && s.hash_kind == HashKind::RawBlob))
}

/// `Ok(None)` for a recoverable storage problem, a refusal for a hard one.
fn readable<T>(
    context: &SourceSetContext,
    storage: &HashStorage,
    read: Result<T, StorageError>,
) -> Result<Option<T>, ChangeDetectionError> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(e) if e.is_recoverable() => {
            tracing::warn!(
                source_set = %context.name(),
                error = %e,
                "recoverable storage problem, switching to fallback mode"
            );
            Ok(None)
        }
        Err(e) => Err(map_storage_hard(context, storage.path(), e)),
    }
}

/// Memory of another base or source directory is refused, blank memory is nobody's.
fn check_bound(
    context: &SourceSetContext,
    storage: &HashStorage,
    blank: bool,
    recorded: Option<&str>,
) -> Result<(), ChangeDetectionError> {
    match context.storage_identity() {
        Some(selected) if !blank && recorded != Some(selected) => {
            Err(ChangeDetectionError::ForeignMemory {
                source_set: context.name().to_owned(),
                storage_path: storage.path().to_path_buf(),
                recorded: recorded.unwrap_or("an unidentified infobase").to_owned(),
                selected: selected.to_owned(),
            })
        }
        _ => Ok(()),
    }
}

/// Что хеш-память набора помнит о выбранной базе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotMemory {
    /// Памяти нет: ничего не записано, она пуста или повреждена так, что не читается.
    Nothing,
    /// Непустая память этой пары «база ↔ каталог».
    Own,
    /// Память записана для другой базы или другого каталога.
    Foreign,
    /// Хранилище не открывается — ответ даст анализ изменений своим отказом, — или память
    /// записана раннером до #575, и её хеши ни с чем не сравнить.
    Unreadable,
}

/// Помнит ли хеш-память набора выбранную базу. Ничего не пишет.
pub fn snapshot_memory(context: &SourceSetContext, work_path: &Path) -> SnapshotMemory {
    let Some(path) = context.storage_path(work_path) else {
        return SnapshotMemory::Nothing;
    };
    if context.storage_identity().is_none() {
        return SnapshotMemory::Nothing;
    }
    // The rows are not needed for this answer; the analysis that uses them reads them itself.
    match HashStorage::new(path).load_summary() {
        Ok(summary) if summary.is_blank() => SnapshotMemory::Nothing,
        // Written before #575: its hashes compare with nothing, and it is no memory of the base.
        Ok(summary) if summary.is_legacy() => SnapshotMemory::Unreadable,
        Ok(summary) if summary.identity.as_deref() == context.storage_identity() => {
            SnapshotMemory::Own
        }
        Ok(_) => SnapshotMemory::Foreign,
        Err(error) if error.is_recoverable() => SnapshotMemory::Nothing,
        Err(_) => SnapshotMemory::Unreadable,
    }
}

/// Записывает пустую память набора о базе: база есть, и в ней нет ничего из каталога.
/// Первая отправка после этого грузит весь набор.
pub fn commit_empty_snapshot(
    context: &SourceSetContext,
    work_path: &Path,
) -> Result<(), ChangeDetectionError> {
    commit_full_snapshot(
        context,
        work_path,
        &FullSnapshot {
            snapshot: HashMap::new(),
            has_untracked_links: false,
            complete_dump: false,
            hash_kind: HashKind::RawBlob,
            scan_started_at: 0,
        },
    )
}

/// Persist a prepared snapshot after the corresponding build/load step succeeded.
pub fn commit_success(
    context: &SourceSetContext,
    work_path: &Path,
    prepared: &PreparedStateUpdate,
) -> Result<(), ChangeDetectionError> {
    let Some(path) = context.storage_path(work_path) else {
        return Ok(());
    };
    let storage = HashStorage::new(path);
    commit_delta(
        context,
        &storage,
        &prepared.delta,
        prepared.scan_started_at,
        prepared.observed_generation,
    )
}

/// Commit only against the generation observed during analysis.
fn commit_delta(
    context: &SourceSetContext,
    storage: &HashStorage,
    delta: &StorageDelta,
    watermark: u64,
    generation: u64,
) -> Result<(), ChangeDetectionError> {
    storage
        .commit_delta_with_identity(delta, watermark, generation, context.storage_identity())
        .map_err(|e| map_commit_error(context, storage.path(), e))
}

/// Re-scan the source-set from scratch and replace the stored snapshot.
pub fn rescan_and_commit_full(
    context: &SourceSetContext,
    work_path: &Path,
) -> Result<(), ChangeDetectionError> {
    if !context.persists_snapshot() {
        return Ok(());
    }
    let prepared = prepare_source_snapshot(context, work_path)?;
    commit_full_snapshot(context, work_path, &prepared)
}

/// Capture a cancellable version for planning and subsequent transfer.
pub(crate) fn scan_disk(
    context: &SourceSetContext,
    work_path: &Path,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<FullSnapshot, ChangeDetectionError> {
    let excluded = runner_dirs(context, work_path);
    prepare_snapshot(context, context.path(), &excluded, interrupted)
}

/// Hash the source-set directory itself, which can hold `workPath`.
pub fn prepare_source_snapshot(
    context: &SourceSetContext,
    work_path: &Path,
) -> Result<FullSnapshot, ChangeDetectionError> {
    scan_disk(context, work_path, &mut || false)
}

/// Hash an exported tree before publishing it; does not open or mutate storage.
pub fn prepare_full_snapshot(
    context: &SourceSetContext,
    source_path: &Path,
) -> Result<FullSnapshot, ChangeDetectionError> {
    prepare_snapshot(context, source_path, &[], &mut || false)
}

fn prepare_snapshot(
    context: &SourceSetContext,
    source_path: &Path,
    excluded: &[std::path::PathBuf],
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<FullSnapshot, ChangeDetectionError> {
    let scan = scan_sources(context, source_path, excluded, interrupted)
        .map_err(|error| map_scan_error(context, error))?;
    Ok(FullSnapshot {
        snapshot: scan
            .files
            .into_iter()
            .map(|candidate| {
                (
                    candidate.rel_path,
                    StoredFileState {
                        mtime_ns: candidate.mtime_ns,
                        hash: candidate.hash,
                    },
                )
            })
            .collect(),
        has_untracked_links: scan.has_untracked_links,
        complete_dump: scan.complete_dump,
        hash_kind: HashKind::RawBlob,
        scan_started_at: scan.scan_started_at,
    })
}

/// Freeze the bytes that will be loaded and record their baseline for the original source set.
#[cfg(windows)]
pub(crate) fn freeze_source_snapshot(
    context: &SourceSetContext,
    work_path: &Path,
    destination: &Path,
) -> Result<FullSnapshot, crate::support::error::AppError> {
    use crate::support::error::AppError;

    let snapshot = prepare_source_snapshot(context, work_path)
        .map_err(|error| AppError::Runtime(error.to_string()))?;
    let io_error = |error| {
        AppError::Runtime(format!(
            "cannot stage source-set '{}': {error}",
            context.name()
        ))
    };
    for relative in snapshot.snapshot.keys() {
        let target = destination.join(relative);
        let parent = target.parent().expect("staged source path has a parent");
        std::fs::create_dir_all(parent).map_err(io_error)?;
        std::fs::copy(context.path().join(relative), &target).map_err(io_error)?;
    }
    let frozen = prepare_full_snapshot(context, destination)
        .map_err(|error| AppError::Runtime(error.to_string()))?;
    let same_files = frozen.snapshot.len() == snapshot.snapshot.len()
        && snapshot.snapshot.iter().all(|(path, original)| {
            frozen
                .snapshot
                .get(path)
                .is_some_and(|copy| copy.hash == original.hash)
        });
    if !same_files {
        return Err(AppError::Validation(format!(
            "source-set '{}' changed while its load inputs were staged",
            context.name()
        )));
    }
    Ok(snapshot)
}

/// Commit after successful publication or full loading, replacing a foreign identity.
pub fn commit_full_snapshot(
    context: &SourceSetContext,
    work_path: &Path,
    prepared: &FullSnapshot,
) -> Result<(), ChangeDetectionError> {
    let Some(path) = context.storage_path(work_path) else {
        return Ok(());
    };
    let storage = HashStorage::new(path);
    let generation = match storage.current_generation() {
        Ok(generation) => generation,
        Err(error) if error.is_recoverable() => {
            return storage
                .recover_and_commit_snapshot_with_identity(
                    &prepared.snapshot,
                    prepared.hash_kind,
                    prepared.scan_started_at,
                    context.storage_identity(),
                )
                .map_err(|error| map_commit_error(context, storage.path(), error))
        }
        Err(error) => return Err(map_storage_hard(context, storage.path(), error)),
    };
    storage
        .commit_snapshot_with_identity(
            &prepared.snapshot,
            prepared.hash_kind,
            prepared.scan_started_at,
            generation,
            context.storage_identity(),
        )
        .map_err(|error| map_commit_error(context, storage.path(), error))
}

/// Каталоги раннера под корнем набора: `workPath` запуска и `localPath` проекта набора.
pub(super) fn runner_dirs(context: &SourceSetContext, work_path: &Path) -> Vec<PathBuf> {
    runner_dirs_inside(
        context.path(),
        RunnerDirs::new(work_path, context.local_path()),
    )
}

/// Exclusions relative to the root of the source set, separated by forward slashes.
pub(crate) fn runner_dirs_below(context: &SourceSetContext, work_path: &Path) -> Vec<String> {
    runner_dirs(context, work_path)
        .iter()
        .filter_map(|dir| dir.strip_prefix(context.path()).ok())
        .map(|below| {
            below
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect()
}

fn scan_sources(
    context: &SourceSetContext,
    path: &Path,
    excluded: &[std::path::PathBuf],
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<scanner::ScanSnapshot, ScanError> {
    scanner::scan_in_scope(path, excluded, interrupted, ScanScope::for_context(context))
}

fn dump_listing_scope(context: &SourceSetContext) -> ScanScope {
    // DumpFact reports what was rewritten in the physical tree, even when a
    // file alongside the source payload is irrelevant to exchange memory.
    match ScanScope::for_context(context) {
        ScanScope::ProjectRootPush => ScanScope::Push,
        scope => scope,
    }
}

/// When a dump into a directory began, read by the clock of that directory's file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DumpStart {
    started_ns: u64,
}

/// Marks the start of a dump into `dir`: the one owner of the clock probe (#557, #571).
///
/// The dump's files are stamped by the clock of the directory's file system, which can be
/// coarser than this process's clock or, on a share, apart from it: the start is read from a
/// file written there, and the file is gone before this returns, so the dump never sees it.
pub fn mark_dump_start(dir: &Path) -> std::io::Result<DumpStart> {
    let probe = tempfile::Builder::new()
        .prefix(scanner::DUMP_START_PROBE)
        .tempfile_in(dir)?;
    let modified = probe.as_file().metadata()?.modified()?;
    let started_ns = mtime_nanos(modified, dir).map_err(std::io::Error::other)?;
    probe.close()?;
    Ok(DumpStart { started_ns })
}

/// The source tree as an incremental dump found it: which files it held and when the dump
/// began. Taken before the platform starts writing into the tree.
pub struct DumpWatch {
    started_ns: u64,
    /// Every listed file with its modification time.
    before: HashMap<String, u64>,
}

/// Lists the tree before an incremental dump that began at `start`, without reading files.
/// `None` when the set keeps no memory of this base or the tree cannot be listed: the dump then
/// records nothing and the next push loads what the dump wrote, as before (#557).
pub fn watch_before_dump(
    context: &SourceSetContext,
    work_path: &Path,
    start: DumpStart,
) -> Option<DumpWatch> {
    list_before_dump(context, work_path, &|| false).map(|tree| tree.watch(start))
}

/// The tree as it was just before an incremental dump, not yet tied to the dump's start.
pub struct TreeBeforeDump {
    before: HashMap<String, u64>,
}

impl TreeBeforeDump {
    /// The listing becomes the watch of the dump that begins at `start`. The listing is taken
    /// before the start is marked, so a file a person edits between the two is stamped before
    /// the start and stays a change.
    pub fn watch(self, start: DumpStart) -> DumpWatch {
        DumpWatch {
            started_ns: start.started_ns,
            before: self.before,
        }
    }
}

/// The listing half of [`watch_before_dump`]: it can run while the platform answers its first
/// question, before the start is marked (#574). `None` as there, and also when `interrupted`
/// stops the listing.
pub fn list_before_dump(
    context: &SourceSetContext,
    work_path: &Path,
    interrupted: &(dyn Fn() -> bool + Sync),
) -> Option<TreeBeforeDump> {
    if !context.persists_snapshot() || snapshot_memory(context, work_path) != SnapshotMemory::Own {
        return None;
    }
    let excluded = runner_dirs(context, work_path);
    let listed = scanner::list_in_scope(
        context.path(),
        &excluded,
        &mut || interrupted(),
        dump_listing_scope(context),
    );
    if let Err(error) = &listed {
        tracing::debug!(
            source_set = %context.name(),
            %error,
            "the tree was not listed before the dump; what the dump writes is not remembered"
        );
    }
    Some(TreeBeforeDump {
        before: listed
            .ok()?
            .files
            .into_iter()
            .map(|file| (file.rel_path, file.mtime_ns))
            .collect(),
    })
}

/// The tree after a dump, listed in the set's walk scope without reading a file.
///
/// One listing answers both what the dump wrote ([`observe_dump_writes`]) and what it did to
/// the tree ([`Self::fact`]).
pub struct DumpListing {
    files: Vec<scanner::Candidate>,
}

/// What a dump by the version file did to the set's tree
/// (`INV.USE-CASES.THE-DUMP-MODE-IS-FORECAST-IN-THE-SAME-COMMAND`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpFact {
    /// The tree holds files, and none is older than the dump's start: the dump was full.
    RewroteAll,
    /// A file older than the start stayed, or the tree is empty: the dump took the changes.
    Partly,
    /// The start was not marked or the tree was not listed: the mode is not known.
    Unlisted,
}

/// Decide the mode alone. A partial walk cannot be used to update a set's memory.
pub(crate) fn dump_fact_without_memory(
    context: &SourceSetContext,
    work_path: &Path,
    start: DumpStart,
    transfer: Option<&DumpTransfers>,
    interrupted: &(dyn Fn() -> bool + Sync),
) -> Result<DumpFact, ChangeDetectionError> {
    let full = scanner::all_files_since(
        context.path(),
        &runner_dirs(context, work_path),
        &mut || interrupted(),
        dump_listing_scope(context),
        start.started_ns,
        |path| transfer.and_then(|files| files.staged_times.get(path).copied()),
    )
    .map_err(|error| map_scan_error(context, error))?;
    Ok(if full {
        DumpFact::RewroteAll
    } else {
        DumpFact::Partly
    })
}

/// Lists the set's tree after a dump: the set's walk scope, `workPath` and service directories
/// excluded, links never followed. `ConfigDumpInfo.xml` is out of the scope.
pub fn list_after_dump(
    context: &SourceSetContext,
    work_path: &Path,
    interrupted: &(dyn Fn() -> bool + Sync),
) -> Result<DumpListing, ChangeDetectionError> {
    let excluded = runner_dirs(context, work_path);
    scanner::list_in_scope(
        context.path(),
        &excluded,
        &mut || interrupted(),
        dump_listing_scope(context),
    )
    .map(|listed| DumpListing {
        files: listed.files,
    })
    .map_err(|error| map_scan_error(context, error))
}

impl DumpListing {
    /// A dump that began at `start` rewrote everything when the tree is not empty and every
    /// file in it is stamped no earlier than the start.
    pub fn fact(&self, start: DumpStart) -> DumpFact {
        if !self.files.is_empty()
            && self
                .files
                .iter()
                .all(|file| file.mtime_ns >= start.started_ns)
        {
            DumpFact::RewroteAll
        } else {
            DumpFact::Partly
        }
    }
}

/// The files of a Designer dump whose element the dump dropped: the deepest element that owns a
/// file by its path, or the part of it under its `Ext` directory
/// ([`partial_load::dump_element_and_part`]: a module, help, predefined data,
/// rights), was in the description `before` the dump and no name of the description `after` it
/// matches, letter case aside. A file the dump
/// wrote (stamped no earlier than `start`, when the dump wrote into the tree itself) is never
/// named: on a case-insensitive file system an element renamed only in letter case keeps its
/// files under the old spelling. A dump through a stage is listed before its files arrive
/// (`start` is `None`). Files without a
/// recognized owner and files of elements that stayed are not named either. Listed in the set's
/// walk scope, links never followed; this listing precedes the one the dump's mode comes from,
/// because what it names is gone before that one.
pub fn files_of_dropped_elements(
    context: &SourceSetContext,
    work_path: &Path,
    start: Option<DumpStart>,
    before: &HashSet<String>,
    after: &HashSet<String>,
    interrupted: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<PathBuf>, ChangeDetectionError> {
    let caseless = |names: &HashSet<String>| -> HashSet<String> {
        names.iter().map(|name| name.to_lowercase()).collect()
    };
    let (before, after) = (caseless(before), caseless(after));
    let listing = list_after_dump(context, work_path, interrupted)?;
    Ok(listing
        .files
        .into_iter()
        .filter(|file| start.is_none_or(|start| file.mtime_ns < start.started_ns))
        .filter(|file| {
            let path = Path::new(&file.rel_path);
            let dropped = |name: &str| before.contains(name) && !after.contains(name);
            crate::change_detection::partial_load::dump_element_and_part(path).is_some_and(
                |(owner, part)| {
                    dropped(&owner.to_lowercase())
                        || part.is_some_and(|part| dropped(&part.to_lowercase()))
                },
            )
        })
        .map(|file| file.path)
        .collect())
}

/// Содержимое стадии до публикации. Время файла не служит доказательством,
/// что именно его записала платформа. Удаление и запись одного пути дают запись.
#[derive(Debug, Default)]
pub(crate) struct DumpTransfers {
    written: HashMap<String, StoredFileState>,
    // Только для оставленных на месте файлов. Память хранит фактическое
    // время оригинала, а режим отвечает о том, что выгрузила платформа.
    staged_times: HashMap<PathBuf, u64>,
    removed: Vec<String>,
}

impl DumpTransfers {
    pub(crate) fn record(
        &mut self,
        relative: &Path,
        staged: Option<&Path>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<(), ScanError> {
        let key = relative.to_string_lossy().replace('\\', "/");
        if let Some(path) = staged {
            let input = scanner::HashInput::open(path);
            let time = match &input {
                Ok(file) => file.modified(),
                // Как и прежде, отличаем недоступность метаданных от отказа чтения.
                Err(_) => std::fs::metadata(path).and_then(|m| m.modified()),
            }
            .map_err(|source| ScanError::Meta {
                path: path.to_owned(),
                source,
            })?;
            let mtime_ns = mtime_nanos(time, path).map_err(|source| ScanError::Mtime {
                path: path.to_owned(),
                source,
            })?;
            if interrupted() {
                return Err(ScanError::Interrupted);
            }
            let hash = input?.hash(&mut || interrupted())?;
            self.written.insert(key, StoredFileState { mtime_ns, hash });
        } else {
            self.removed.push(key);
        }
        Ok(())
    }

    /// Используем хеши исходных байтов, без фильтров Git. Вызывающий
    /// сверяет идентичность и время изменения файла до и после проверки.
    pub(crate) fn keep_if_matching(&mut self, relative: &Path, hash: &str) -> bool {
        let key = relative.to_string_lossy().replace('\\', "/");
        let Some(file) = self.written.get(&key).filter(|f| f.hash == hash) else {
            return false;
        };
        self.staged_times.insert(relative.to_owned(), file.mtime_ns);
        true
    }

    /// Сверяем результат до подтверждения описи, пока ещё есть резерв. После
    /// этого ни удаление, ни возврат старых байтов не меняют снимка выгрузки.
    /// Для оставленных оригиналов первая сверка после перемещений уже открыла
    /// файл. Сохраняем прежний штамп до конца проверки всех назначений.
    pub(crate) fn seal(
        &mut self,
        directory: &Path,
        checked: HashMap<&Path, crate::support::path::FileStamp>,
        interrupted: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let stamp = |key: &Path| {
            let path = directory.join(key);
            crate::support::path::file_stamp(&path)
                .map_err(|error| format!("'{}': {error}", path.display()))
        };
        let mut checked: HashMap<_, _> = checked
            .into_iter()
            .map(|(path, stamp)| (path.to_owned(), stamp))
            .collect();
        for key in self.written.keys() {
            let relative = Path::new(key);
            if let std::collections::hash_map::Entry::Vacant(slot) =
                checked.entry(relative.to_owned())
            {
                slot.insert(stamp(relative)?);
            }
        }
        for (key, staged) in &mut self.written {
            let path = directory.join(key);
            let actual =
                scanner::hash_file(&path, &mut || interrupted()).map_err(|e| e.to_string())?;
            if actual != staged.hash {
                return Err(format!("'{}' changed during publication", path.display()));
            }
            if self.staged_times.contains_key(Path::new(key)) {
                let modified = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .map_err(|e| format!("'{}': {e}", path.display()))?;
                staged.mtime_ns = mtime_nanos(modified, &path).map_err(|e| e.to_string())?;
            }
        }
        for (key, original) in checked {
            if stamp(&key)? != original {
                return Err(format!(
                    "'{}' changed during publication",
                    directory.join(key).display()
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn observe(
        mut self,
        context: &SourceSetContext,
        work_path: &Path,
        start: Option<DumpStart>,
    ) -> Result<DumpWrites, ChangeDetectionError> {
        let writes = |rows| DumpWrites {
            rows,
            // Выборка подтверждает только перенесённые строки. Общую отметку
            // последнего обхода набора при её записи не продвигаем.
            started_ns: start.map_or(0, |mark| mark.started_ns),
        };
        let Some(path) = context.storage_path(work_path) else {
            return Ok(writes(None));
        };
        let Some(summary) = load_bound_summary(context, &HashStorage::new(path))? else {
            return Ok(writes(None));
        };
        let scope = ScanScope::for_context(context);
        let aliases = scanner::RootServiceAliases::for_scope(context.path(), scope);
        let excluded = runner_dirs_below(context, work_path);
        let selected = |key: &str| {
            scanner::is_push_source_rel_path(key, scope, aliases)
                && !scanner::in_runner_dir(key, &excluded)
        };
        self.written.retain(|key, _| selected(key));
        self.removed.retain(|key| selected(key));
        if self.written.is_empty() && self.removed.is_empty() {
            return Ok(writes(None));
        }
        let upserts = self.written;
        Ok(writes(Some((
            summary,
            StorageDelta {
                upserts,
                removals: self.removed,
                hash_kind: HashKind::RawBlob,
            },
        ))))
    }
}

/// What an incremental dump wrote into the tree, found and hashed but not yet remembered.
///
/// Finding it reads only files and the memory, so it can run while the platform answers
/// whether the base changed during the dump; [`Self::commit`] is the step that waits for
/// that answer (#571). Dropping it forgets what the dump wrote.
#[must_use = "what the dump wrote is remembered only by `DumpWrites::commit`"]
pub struct DumpWrites {
    /// The memory as it was read, without its rows, and the rows the dump changed. `None`:
    /// nothing to remember — no memory for this set, memory unreadable (not repaired here),
    /// or the dump wrote and removed nothing.
    rows: Option<(StorageSummary, StorageDelta)>,
    started_ns: u64,
}

/// After a successful incremental dump, finds what it wrote: a file is written by the dump
/// when its modification time is not before the dump began and it is new or its time moved
/// since the listing — so an edit saved in the very clock tick the dump began stays a change.
/// Written files are hashed by content and replace their entries, files that were there before
/// the dump and are gone are forgotten. Every other entry stays, so a user edit made before
/// the dump remains a change. `ended` marks the end of the dump by the same clock: a file
/// stamped after it was edited after the platform finished and stays a change, and a file
/// whose time moved while it was hashed stays a change too. An edit made while the dump ran
/// cannot be told from the platform's writes and is remembered (#170). `listed` is the tree
/// after the dump ([`list_after_dump`]).
pub fn observe_dump_writes(
    context: &SourceSetContext,
    work_path: &Path,
    watch: &DumpWatch,
    ended: Option<DumpStart>,
    listed: DumpListing,
    interrupted: &(dyn Fn() -> bool + Sync),
) -> Result<DumpWrites, ChangeDetectionError> {
    let writes = |rows| DumpWrites {
        rows,
        started_ns: watch.started_ns,
    };
    let Some(path) = context.storage_path(work_path) else {
        return Ok(writes(None));
    };
    let storage = HashStorage::new(path);
    // Only the rows the dump changed are written, so the other rows are not read (#576).
    // The summary sees tables of different length: such memory is not repaired here, and the
    // next push falls back to a full load. Damage that keeps the lengths equal — an orphan row
    // next to a missing row of another key in the other table — passes the summary, and the
    // delta commit keeps it; the next analysis reads every row, reports it as recoverable and
    // falls back to a full load, whose commit repairs both tables (#571).
    let Some(summary) = load_bound_summary(context, &storage)? else {
        return Ok(writes(None));
    };
    let scope = ScanScope::for_context(context);
    let after: HashSet<&str> = listed
        .files
        .iter()
        .map(|file| file.rel_path.as_str())
        .collect();
    let removed: Vec<String> = watch
        .before
        .keys()
        .filter(|rel_path| {
            scope.admits_relative_file(Path::new(rel_path)) && !after.contains(rel_path.as_str())
        })
        .cloned()
        .collect();
    let written: Vec<scanner::Candidate> = listed
        .files
        .into_iter()
        .filter(|file| {
            scope.admits_relative_file(Path::new(&file.rel_path))
                && file.mtime_ns >= watch.started_ns
                // Не позже отметки конца: на Windows время файла идёт тиками системных часов
                // (~15 мс), и последняя запись платформы ложится в тот же тик, что и отметка.
                // Правка в этот же тик запоминается как запись — это окно и остаётся за #170.
                && ended.is_none_or(|end| file.mtime_ns <= end.started_ns)
                && watch.before.get(&file.rel_path) != Some(&file.mtime_ns)
        })
        .collect();
    if written.is_empty() && removed.is_empty() {
        return Ok(writes(None));
    }
    // Файл, время которого сдвинулось, пока его читали, в ответ не попадает и остаётся изменением.
    let upserts = scanner::hash_listed_unmoved(written, &mut || interrupted())
        .map_err(|error| map_scan_error(context, error))?
        .into_iter()
        .map(|file| {
            (
                file.rel_path,
                StoredFileState {
                    mtime_ns: file.mtime_ns,
                    hash: file.hash,
                },
            )
        })
        .collect();
    Ok(writes(Some((
        summary,
        StorageDelta {
            upserts,
            removals: removed,
            hash_kind: HashKind::RawBlob,
        },
    ))))
}

impl DumpWrites {
    /// Remembers what the dump wrote. The commit fails if the memory moved since it was read.
    pub fn commit(
        self,
        context: &SourceSetContext,
        work_path: &Path,
    ) -> Result<(), ChangeDetectionError> {
        let (Some((summary, delta)), Some(path)) = (self.rows, context.storage_path(work_path))
        else {
            return Ok(());
        };
        let storage = HashStorage::new(path);
        commit_delta(
            context,
            &storage,
            &delta,
            summary.watermark.unwrap_or(0).max(self.started_ns),
            summary.generation,
        )
    }
}

/// [`observe_dump_writes`] and [`DumpWrites::commit`] in one step.
#[cfg(test)]
pub fn record_dump_changes(
    context: &SourceSetContext,
    work_path: &Path,
    watch: &DumpWatch,
) -> Result<(), ChangeDetectionError> {
    let listed = list_after_dump(context, work_path, &|| false)?;
    observe_dump_writes(context, work_path, watch, None, listed, &|| false)?
        .commit(context, work_path)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FullSnapshot {
    pub(crate) snapshot: HashMap<String, StoredFileState>,
    /// Build inputs may be read by EDT through links absent from the regular-file map.
    #[serde(skip)]
    pub(crate) has_untracked_links: bool,
    #[serde(skip)]
    pub(super) complete_dump: bool,
    pub(crate) hash_kind: HashKind,
    pub(crate) scan_started_at: u64,
}

impl FullSnapshot {
    /// The stage owns the bytes. Only adopt timestamps from a target whose
    /// entire payload matches it. A failed comparison leaves the stage intact.
    pub(crate) fn retain_matching_dump(
        &mut self,
        root: &Path,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<bool, ScanError> {
        if !self.complete_dump || self.hash_kind != HashKind::RawBlob || self.snapshot.is_empty() {
            return Ok(false);
        }
        let listed = scanner::list_in_scope(root, &[], interrupted, ScanScope::Push)?;
        if !listed.complete_dump
            || listed.files.len() != self.snapshot.len()
            || listed
                .files
                .iter()
                .any(|f| !self.snapshot.contains_key(&f.rel_path))
        {
            return Ok(false);
        }
        let hashes = scanner::hash_candidates(
            &listed.files,
            scanner::hash_workers(),
            interrupted,
            &scanner::HashInput::hash_for_retention,
        )?;
        if !listed.files.iter().zip(hashes).all(|(file, observed)| {
            observed.is_some_and(|(hash, mtime_ns)| {
                mtime_ns == file.mtime_ns
                    && self
                        .snapshot
                        .get(&file.rel_path)
                        .is_some_and(|state| state.hash == hash)
            })
        }) {
            return Ok(false);
        }
        for file in listed.files {
            if let Some(state) = self.snapshot.get_mut(&file.rel_path) {
                state.mtime_ns = file.mtime_ns;
            }
        }
        self.scan_started_at = listed.scan_started_at;
        Ok(true)
    }

    pub(crate) fn hashes(&self) -> std::collections::BTreeMap<String, String> {
        self.snapshot
            .iter()
            .map(|(path, state)| (path.clone(), state.hash.clone()))
            .collect()
    }
}

fn map_storage_hard(
    context: &SourceSetContext,
    storage_path: &Path,
    err: StorageError,
) -> ChangeDetectionError {
    ChangeDetectionError::StorageHard {
        source_set: context.name().to_owned(),
        storage_path: storage_path.to_path_buf(),
        reason: err.to_string(),
    }
}

fn map_commit_error(
    context: &SourceSetContext,
    storage_path: &Path,
    err: StorageError,
) -> ChangeDetectionError {
    match err {
        StorageError::ConcurrentStateModified {
            expected, actual, ..
        } => ChangeDetectionError::ConcurrentStateModified {
            source_set: context.name().to_owned(),
            storage_path: storage_path.to_path_buf(),
            expected,
            actual,
        },
        other => map_storage_hard(context, storage_path, other),
    }
}

pub(super) fn map_scan_error(context: &SourceSetContext, err: ScanError) -> ChangeDetectionError {
    if matches!(err, ScanError::Interrupted) {
        return ChangeDetectionError::Interrupted;
    }
    ChangeDetectionError::StorageHard {
        source_set: context.name().to_owned(),
        storage_path: context.path().to_path_buf(),
        reason: format!("scan failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        analyze_context, files_of_dropped_elements, mark_dump_start, record_dump_changes,
        rescan_and_commit_full, watch_before_dump, AnalysisOutcome, ChangeDetectionError,
        ChangeKind, FileChange,
    };
    use crate::change_detection::partial_load::decide_for_source_set;
    use crate::domain::source_set::SourceSetContext;
    use std::collections::HashSet;
    use std::fs::File;
    use std::time::SystemTime;
    use tempfile::tempdir;

    #[test]
    fn disk_changes_are_independent_of_git_tracking_and_exclusions() {
        use crate::platform::test_git::{init_git_repo, run_git};
        use std::fs;
        let dir = tempdir().unwrap();
        let project = dir.path();
        let root = project.join("src");
        let work = project.join("work");
        fs::create_dir_all(root.join("Modules")).unwrap();
        let set = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(&project.join(".local"), "origin", "base".to_owned());
        for name in ["Modules/A.bsl", "icon.png"] {
            fs::write(root.join(name), b"before\r\n").unwrap();
        }
        let outcome = || analyze_context(&set, &work, &mut || false).outcome.unwrap();
        rescan_and_commit_full(&set, &work).unwrap();
        assert!(matches!(outcome(), AnalysisOutcome::NoChanges));
        init_git_repo(project);
        for paths in [
            &["add", "src/Modules/A.bsl"][..],
            &["add", "src"],
            &["rm", "-qr", "--cached", "src"],
        ] {
            run_git(project, paths);
            assert!(matches!(outcome(), AnalysisOutcome::NoChanges));
        }
        fs::write(project.join(".gitignore"), "/src/\n").unwrap();
        fs::write(project.join(".git/info/exclude"), "Modules/\n").unwrap();
        let excludes = project.join("excludes");
        fs::write(&excludes, "*.png\n").unwrap();
        run_git(
            project,
            &["config", "core.excludesFile", excludes.to_str().unwrap()],
        );
        fs::write(project.join(".gitattributes"), "*.bsl text eol=lf\n").unwrap();
        fs::write(project.join("unrelated.bsl"), b"outside").unwrap();
        assert!(matches!(outcome(), AnalysisOutcome::NoChanges));
        let check = |expected: &[(&str, ChangeKind)]| {
            let AnalysisOutcome::Changes { changes, prepared } = outcome() else {
                panic!("changes expected")
            };
            assert_eq!(changes.len(), expected.len());
            for &(name, kind) in expected {
                assert!(
                    changes
                        .iter()
                        .any(|item| item.path == root.join(name) && item.kind == kind),
                    "{name}"
                );
            }
            super::commit_success(&set, &work, &prepared).unwrap();
            assert!(matches!(outcome(), AnalysisOutcome::NoChanges));
        };
        use ChangeKind::{Added, Deleted, Modified};
        fs::write(root.join("Modules/A.bsl"), b"before\n").unwrap();
        fs::write(root.join("icon.png"), [0, 255]).unwrap();
        check(&[("Modules/A.bsl", Modified), ("icon.png", Modified)]);
        fs::write(project.join(".gitignore"), "").unwrap();
        for (from, to) in [
            ("Modules/A.bsl", "Modules/New.bsl"),
            ("icon.png", "new.png"),
        ] {
            fs::rename(root.join(from), root.join(to)).unwrap();
            check(&[(from, Deleted), (to, Added)]);
            fs::remove_file(root.join(to)).unwrap();
            check(&[(to, Deleted)]);
            fs::write(root.join(from), b"new").unwrap();
            check(&[(from, Added)]);
        }
    }

    #[test]
    fn partial_pull_preserves_incompatible_memory_and_local_edits() {
        use super::{DumpTransfers, HashKind, HashStorage, SnapshotMemory};
        use std::fs;
        let dir = tempdir().unwrap();
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        fs::create_dir(&root).unwrap();
        let set = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(&dir.path().join(".local"), "origin", "base".to_owned());
        let storage = HashStorage::new(set.storage_path(&work).unwrap());
        for name in ["A.bsl", "B.bsl"] {
            fs::write(root.join(name), "before").unwrap();
        }
        let baseline = super::prepare_source_snapshot(&set, &work).unwrap();
        storage
            .commit_snapshot_with_identity(
                &baseline.snapshot,
                HashKind::GitBlob,
                1,
                0,
                set.storage_identity(),
            )
            .unwrap();
        let old = storage.load_snapshot().unwrap();
        fs::write(root.join("B.bsl"), "local edit").unwrap();
        let start = mark_dump_start(&root).unwrap();
        fs::write(root.join("A.bsl"), "platform\r\n").unwrap();
        let partial = || {
            let mut transfers = DumpTransfers::default();
            transfers
                .record("A.bsl".as_ref(), Some(&root.join("A.bsl")), &|| false)
                .unwrap();
            transfers.observe(&set, &work, Some(start)).unwrap()
        };
        partial().commit(&set, &work).unwrap();
        let unchanged = storage.load_snapshot().unwrap();
        assert_eq!(unchanged.generation, old.generation);
        assert_eq!(unchanged.hash_kind, HashKind::GitBlob);
        for name in ["A.bsl", "B.bsl"] {
            assert_eq!(unchanged.entries[name].hash, old.entries[name].hash);
        }
        assert_eq!(super::snapshot_memory(&set, &work), SnapshotMemory::Own);
        let outcome = || analyze_context(&set, &work, &mut || false).outcome.unwrap();
        assert!(matches!(outcome(), AnalysisOutcome::Fallback));

        // A compatible baseline permits a delta. Remember A only, preserving the edit of B.
        super::commit_full_snapshot(&set, &work, &baseline).unwrap();
        let stale = partial();
        partial().commit(&set, &work).unwrap();
        assert!(stale.commit(&set, &work).is_err());
        assert!(matches!(outcome(), AnalysisOutcome::Changes { changes, .. }
            if changes.len() == 1 && changes[0].path == root.join("B.bsl")));
        rescan_and_commit_full(&set, &work).unwrap();
        assert_eq!(
            storage.load_snapshot().unwrap().hash_kind,
            HashKind::RawBlob
        );
        assert!(matches!(outcome(), AnalysisOutcome::NoChanges));
        fs::write(root.join("A.bsl"), "platform\n").unwrap();
        assert!(matches!(outcome(), AnalysisOutcome::Changes { changes, .. }
            if changes.len() == 1 && changes[0].path == root.join("A.bsl")));
    }

    /// Память, которую записал раннер до #575 (хеши SHA-256, вида хеша в ней нет), — не память
    /// о базе: `push` откажет `untracked_base`, анализ грузит набор целиком, а запись новой
    /// памяти поверх неё содержит хеши фактических байтов.
    #[test]
    fn memory_written_before_git_ids_is_no_memory_of_the_base() {
        use super::{snapshot_memory, SnapshotMemory};
        use crate::change_detection::hash_storage::{HashStorage, META, META_KEY_HASH_KIND};

        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("Module.bsl"), "module").expect("module");
        let context = SourceSetContext::new("main", root, "designer-main").with_infobase_memory(
            &dir.path().join(".local"),
            "ib",
            "file:/ib; source=src".to_owned(),
        );
        rescan_and_commit_full(&context, &work).expect("memory");
        assert_eq!(snapshot_memory(&context, &work), SnapshotMemory::Own);

        let path = context.storage_path(&work).expect("storage");
        {
            let db = redb::Database::open(&path).expect("open");
            let tx = db.begin_write().expect("write");
            tx.open_table(META)
                .expect("meta")
                .remove(META_KEY_HASH_KIND)
                .expect("forget the kind");
            tx.commit().expect("old memory");
        }
        assert!(HashStorage::new(path.clone())
            .load_summary()
            .expect("summary")
            .is_legacy());
        assert_eq!(snapshot_memory(&context, &work), SnapshotMemory::Unreadable);
        assert!(matches!(
            analyze_context(&context, &work, &mut || false).outcome,
            Ok(AnalysisOutcome::Fallback)
        ));

        rescan_and_commit_full(&context, &work).expect("new memory");
        assert_eq!(snapshot_memory(&context, &work), SnapshotMemory::Own);
        assert!(matches!(
            analyze_context(&context, &work, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
    }

    #[test]
    fn partial_load_contract_stays_compatible_with_file_change() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let object_dir = root.join("Catalogs.Items");
        let module = object_dir.join("ObjectModule.bsl");
        std::fs::create_dir_all(&object_dir).expect("object dir");
        std::fs::write(&module, "module").expect("module");

        let changes = vec![FileChange {
            path: module,
            kind: ChangeKind::Modified,
        }];
        let context = SourceSetContext::new("main", root, "designer-main");
        let decision = decide_for_source_set(&changes, &context);
        assert!(matches!(
            decision,
            crate::change_detection::partial_load::LoadDecision::Partial(_)
        ));
    }

    /// Файлы `workPath` внутри набора не попадают в память и не становятся правкой.
    #[test]
    fn a_service_file_in_a_work_path_inside_the_set_is_not_a_change() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("root");
        let work_path = root.join("service-area");
        std::fs::create_dir_all(&work_path).expect("work");
        std::fs::write(root.join("Configuration.xml"), "<xml />").expect("config");
        std::fs::write(work_path.join("state.txt"), "before").expect("state");
        let context = SourceSetContext::new("main", root, "designer-main");
        rescan_and_commit_full(&context, &work_path).expect("snapshot");

        std::fs::write(work_path.join("state.txt"), "after").expect("state");

        assert!(matches!(
            analyze_context(&context, &work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
    }

    /// Файлы `localPath` внутри набора — стенды и база — тоже не исходники, как бы каталог ни
    /// назывался.
    #[test]
    fn a_personal_file_in_a_local_path_inside_the_set_is_not_a_change() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("root");
        let work_path = dir.path().join("work");
        let local_path = root.join("personal");
        std::fs::create_dir_all(local_path.join("db")).expect("local");
        std::fs::write(root.join("Configuration.xml"), "<xml />").expect("config");
        std::fs::write(local_path.join("db").join("1Cv8.1CD"), "before").expect("base");
        let context =
            SourceSetContext::new("main", root, "designer-main").with_local_path(&local_path);
        rescan_and_commit_full(&context, &work_path).expect("snapshot");

        std::fs::write(local_path.join("db").join("1Cv8.1CD"), "after").expect("base");
        std::fs::write(local_path.join("record.json"), "{}").expect("record");

        assert!(matches!(
            analyze_context(&context, &work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
    }

    #[test]
    fn hard_storage_errors_stay_hard_during_full_rescan() {
        let dir = tempdir().expect("tempdir");
        let source_root = dir.path().join("src");
        let work_path = dir.path().join("work");
        std::fs::create_dir_all(&source_root).expect("source");
        std::fs::write(source_root.join("Configuration.xml"), "<xml />").expect("config");

        let storage_path = work_path.join("hash-storages").join("designer-main.redb");
        std::fs::create_dir_all(&storage_path).expect("storage dir");

        let context = SourceSetContext::new("main", source_root, "designer-main");
        let error = rescan_and_commit_full(&context, &work_path).expect_err("expected hard error");

        assert!(matches!(error, ChangeDetectionError::StorageHard { .. }));
    }

    /// Кандидата подтверждает хеш: файл, переписанный тем же содержимым, изменением не
    /// считается, а изменённый рядом с ним — считается. Время изменения у обоих одно, так
    /// что в кандидаты они попадают вместе, и найденная правка соседа доказывает, что
    /// переписанный файл тоже хешировали.
    #[test]
    fn a_file_rewritten_with_the_same_content_is_not_a_change() {
        let dir = tempdir().expect("tempdir");
        let source_root = dir.path().join("src");
        let work_path = dir.path().join("work");
        std::fs::create_dir_all(&source_root).expect("source");
        let same = source_root.join("Same.bsl");
        let edited = source_root.join("Edited.bsl");
        std::fs::write(&same, "Процедура А() КонецПроцедуры").expect("same");
        std::fs::write(&edited, "Процедура Б() КонецПроцедуры").expect("edited");
        let context = SourceSetContext::new("main", source_root, "designer-main");
        rescan_and_commit_full(&context, &work_path).expect("prime");

        std::fs::write(&same, "Процедура А() КонецПроцедуры").expect("rewrite");
        std::fs::write(&edited, "Процедура Б() Возврат; КонецПроцедуры").expect("edit");
        let touched = SystemTime::now();
        for path in [&same, &edited] {
            File::options()
                .write(true)
                .open(path)
                .expect("open")
                .set_modified(touched)
                .expect("set mtime");
        }

        let analysis = analyze_context(&context, &work_path, &mut || false);

        let Ok(AnalysisOutcome::Changes {
            changes,
            prepared: _,
        }) = analysis.outcome
        else {
            panic!("the edited file must be a change: {:?}", analysis.outcome);
        };
        let changed: Vec<_> = changes
            .into_iter()
            .map(|change| (change.path, change.kind))
            .collect();
        assert_eq!(changed, [(edited, ChangeKind::Modified)]);
    }
    /// Модуль, восстановленный из сохранённой копии со старым временем изменения (так
    /// делают `cp -p`, `Copy-Item`, распаковка архива), — изменение, хотя его время раньше
    /// отметки последнего анализа (#447, найдено в Unica).
    #[test]
    fn a_module_restored_with_an_old_mtime_is_a_change() {
        let dir = tempdir().expect("tempdir");
        let source_root = dir.path().join("src");
        let work_path = dir.path().join("work");
        std::fs::create_dir_all(&source_root).expect("source");
        let module = source_root.join("Tests.bsl");
        let saved_at = SystemTime::now() - std::time::Duration::from_secs(600);
        std::fs::write(&module, "Процедура ВременныйТест() КонецПроцедуры").expect("temporary");
        let context = SourceSetContext::new("main", source_root, "designer-main");
        rescan_and_commit_full(&context, &work_path).expect("prime");

        std::fs::write(&module, "Процедура Тест() КонецПроцедуры").expect("restore");
        File::options()
            .write(true)
            .open(&module)
            .expect("open")
            .set_modified(saved_at)
            .expect("restore mtime");

        let analysis = analyze_context(&context, &work_path, &mut || false);

        let Ok(AnalysisOutcome::Changes { changes, .. }) = analysis.outcome else {
            panic!(
                "the restored module must be a change: {:?}",
                analysis.outcome
            );
        };
        let changed: Vec<_> = changes
            .into_iter()
            .map(|change| (change.path, change.kind))
            .collect();
        assert_eq!(changed, [(module, ChangeKind::Modified)]);
    }

    #[test]
    fn publishing_a_prepared_snapshot_does_not_absorb_a_later_user_edit() {
        let dir = tempdir().expect("tempdir");
        let staging = dir.path().join("staging");
        let target = dir.path().join("target");
        let work = dir.path().join("work");
        std::fs::create_dir(&staging).expect("staging");
        std::fs::write(staging.join("Module.bsl"), "exported").expect("export");
        let context = SourceSetContext::new("main", target.clone(), "designer-main")
            .with_infobase_memory(
                &dir.path().join(".local"),
                "origin",
                "safe-base-identity".to_owned(),
            );
        let prepared = super::prepare_full_snapshot(&context, &staging).expect("prepare");
        assert!(!work.exists(), "preparation never opens memory");
        std::fs::rename(&staging, &target).expect("publish");
        std::fs::write(target.join("Module.bsl"), "user edit after publication")
            .expect("user edit");
        super::commit_full_snapshot(&context, &work, &prepared).expect("commit prepared");
        let outcome = analyze_context(&context, &work, &mut || false)
            .outcome
            .expect("analysis");
        assert!(
            matches!(outcome, AnalysisOutcome::Changes { ref changes, .. } if changes.len() == 1 && changes[0].kind == ChangeKind::Modified)
        );
    }
    /// A same-size edit with exactly the old stored mtime is loaded once and then skipped.
    #[test]
    fn changed_bytes_with_the_exact_remembered_old_mtime_are_a_change() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir(&root).expect("source");
        let module = root.join("Tests.bsl");
        std::fs::write(&module, "Процедура А() КонецПроцедуры").expect("before bytes");
        File::options()
            .write(true)
            .open(&module)
            .expect("open before")
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(600))
            .expect("old mtime");
        let before = std::fs::metadata(&module).expect("before metadata");
        let remembered = before.modified().expect("before mtime");
        let context = SourceSetContext::new("main", root, "designer-main").with_infobase_memory(
            &dir.path().join(".local"),
            "origin",
            "safe-base-identity".to_owned(),
        );
        rescan_and_commit_full(&context, &work).expect("prime A with old mtime");
        let storage = crate::change_detection::hash_storage::HashStorage::new(
            context.storage_path(&work).expect("storage path"),
        );
        let primed = storage.load_snapshot().expect("primed memory");
        let old = primed.entries.get("Tests.bsl").expect("remembered module");
        assert_eq!(
            old.mtime_ns,
            crate::change_detection::file_state::mtime_nanos(remembered, &module)
                .expect("mtime nanos")
        );
        assert!(old.mtime_ns < primed.watermark.expect("watermark") - 2_000_000_000);

        std::fs::write(&module, "Процедура Б() КонецПроцедуры").expect("edited bytes");
        File::options()
            .write(true)
            .open(&module)
            .expect("open edited")
            .set_modified(remembered)
            .expect("restore exact mtime");
        let after = std::fs::metadata(&module).expect("after metadata");
        assert_eq!(before.len(), after.len(), "size is unchanged");
        assert_eq!(remembered, after.modified().expect("after mtime"));

        let outcome = analyze_context(&context, &work, &mut || false)
            .outcome
            .expect("analysis");
        let AnalysisOutcome::Changes { changes, prepared } = outcome else {
            panic!("same-mtime different bytes must be a change: {outcome:?}");
        };
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, module);
        assert_eq!(changes[0].kind, ChangeKind::Modified);
        let pending = storage
            .load_snapshot()
            .expect("memory before successful load");
        assert_eq!(
            pending.generation, primed.generation,
            "analysis does not commit"
        );
        assert_eq!(pending.entries["Tests.bsl"].hash, old.hash);
        assert_eq!(pending.entries["Tests.bsl"].mtime_ns, old.mtime_ns);
        let edited_hash = crate::change_detection::scanner::hash_file(&module, &mut || false)
            .expect("edited hash");
        assert_ne!(edited_hash, old.hash);

        super::commit_success(&context, &work, &prepared).expect("successful load commits B");
        let loaded = storage.load_snapshot().expect("memory after load");
        assert_eq!(loaded.generation, primed.generation + 1);
        assert_eq!(loaded.entries["Tests.bsl"].hash, edited_hash);
        assert_eq!(loaded.entries["Tests.bsl"].mtime_ns, old.mtime_ns);
        assert!(matches!(
            analyze_context(&context, &work, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
    }

    #[test]
    fn a_staged_file_keeps_its_first_time_and_read_errors_leave_no_record() {
        use super::{DumpTransfers, ScanError};
        use std::path::Path;

        let dir = tempdir().unwrap();
        let relative = Path::new("module");
        let path = dir.path().join(relative);
        let mut transfer = DumpTransfers::default();
        assert!(matches!(
            transfer.record(relative, Some(&path), &|| true),
            Err(ScanError::Meta { .. })
        ));
        // Метаданные каталога доступны, но прочитать его как файл нельзя.
        assert!(matches!(
            transfer.record(relative, Some(dir.path()), &|| false),
            Err(ScanError::Read { .. })
        ));
        std::fs::write(&path, "stage").unwrap();
        assert!(matches!(
            transfer.record(relative, Some(&path), &|| true),
            Err(ScanError::Interrupted)
        ));
        assert!(transfer.written.is_empty());

        // После открытия подменяем имя. Время и байты берём с открытого файла.
        let saved = dir.path().join("saved");
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let expected = super::scanner::hash_file(&path, &mut || false).unwrap();
        transfer
            .record(relative, Some(&path), &|| {
                if !saved.exists() {
                    std::fs::rename(&path, &saved).unwrap();
                    std::fs::write(&path, "other").unwrap();
                    File::options()
                        .write(true)
                        .open(&path)
                        .unwrap()
                        .set_modified(modified - std::time::Duration::from_secs(3600))
                        .unwrap();
                }
                false
            })
            .unwrap();
        let row = &transfer.written["module"];
        assert_eq!(row.mtime_ns, super::mtime_nanos(modified, &saved).unwrap());
        assert_eq!(row.hash, expected);
    }

    #[test]
    fn a_kept_file_replaced_before_verification_cannot_reset_the_checked_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let relative = std::path::Path::new("nested/Module.bsl");
        let path = dir.path().join(relative);
        std::fs::create_dir(dir.path().join("nested")).unwrap();
        std::fs::write(&path, "platform").unwrap();
        let mut transfer = super::DumpTransfers::default();
        transfer.record(relative, Some(&path), &|| false).unwrap();
        let checked = crate::support::path::file_stamp(&path).unwrap();
        // Редактор заменил файл после проверки соседа, до сверки байтов.
        std::fs::rename(&path, dir.path().join("old")).unwrap();
        std::fs::write(&path, "platform").unwrap();
        let err = transfer
            .seal(dir.path(), [(relative, checked)].into(), &|| false)
            .unwrap_err();
        assert!(err.contains("Module.bsl"), "{err}");
    }

    #[test]
    fn a_transient_replacement_during_verification_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Module.bsl");
        std::fs::write(&path, "platform").unwrap();
        let mut transfer = super::DumpTransfers::default();
        transfer
            .record(std::path::Path::new("Module.bsl"), Some(&path), &|| false)
            .unwrap();
        let changed = std::cell::Cell::new(false);
        let replace = || {
            if !changed.replace(true) {
                std::fs::rename(&path, dir.path().join("old")).unwrap();
                std::fs::write(&path, "temporary").unwrap();
                std::fs::write(&path, "platform").unwrap();
            }
            false
        };
        let err = transfer
            .seal(dir.path(), Default::default(), &replace)
            .unwrap_err();
        assert!(err.contains("Module.bsl"), "{err}");
        assert_eq!(std::fs::read(path).unwrap(), b"platform");
    }

    #[test]
    fn restoring_the_staged_bytes_during_verification_rejects_the_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Module.bsl");
        let staged = dir.path().join("saved");
        std::fs::write(&staged, "platform").unwrap();
        let mut transfer = super::DumpTransfers::default();
        transfer
            .record(std::path::Path::new("Module.bsl"), Some(&staged), &|| false)
            .unwrap();
        std::fs::write(&path, "edit").unwrap();
        let restored = std::cell::Cell::new(false);
        let restore = || {
            if !restored.replace(true) {
                std::fs::rename(&staged, &path).unwrap();
            }
            false
        };
        let err = transfer
            .seal(dir.path(), Default::default(), &restore)
            .unwrap_err();
        assert!(err.contains("Module.bsl"), "{err}");
        assert_eq!(std::fs::read(path).unwrap(), b"platform");
    }

    /// An edit saved after the dump ended stays a change, not a write of the platform (#170).
    #[test]
    fn an_edit_after_the_dump_ended_stays_a_change() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir(&root).expect("root");
        for name in ["Written.bsl", "Late.bsl"] {
            std::fs::write(root.join(name), "before").expect(name);
        }
        let context = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(
                &dir.path().join(".local"),
                "origin",
                "safe-base-identity".to_owned(),
            );
        rescan_and_commit_full(&context, &work).expect("prime");
        let start = mark_dump_start(&root).expect("dump start");
        let watch = watch_before_dump(&context, &work, start).expect("memory of this base");

        // The platform writes one file, the dump ends, then someone edits another file before
        // the memory is written (#170).
        std::fs::write(root.join("Written.bsl"), "from the base").expect("written");
        let ended = mark_dump_start(&root).expect("dump end");
        std::fs::write(root.join("Late.bsl"), "edited after the dump").expect("late edit");
        File::options()
            .write(true)
            .open(root.join("Late.bsl"))
            .expect("open")
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(60))
            .expect("later mtime");

        let listed = super::list_after_dump(&context, &work, &|| false).expect("listing");
        super::observe_dump_writes(&context, &work, &watch, Some(ended), listed, &|| false)
            .expect("observe")
            .commit(&context, &work)
            .expect("commit");

        let analysis = analyze_context(&context, &work, &mut || false);
        let Ok(AnalysisOutcome::Changes { changes, .. }) = analysis.outcome else {
            panic!("{:?}", analysis.outcome);
        };
        let names: Vec<_> = changes
            .iter()
            .map(|change| change.path.file_name().expect("name").to_owned())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("Late.bsl")]);
    }

    /// What an incremental dump wrote is remembered; a user edit made before it is not (#557).
    #[test]
    fn a_dump_remembers_what_it_wrote_and_keeps_an_earlier_user_edit() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir(&root).expect("root");
        for name in [
            "Written.bsl",
            "Removed.bsl",
            "Mine.bsl",
            "Ahead.bsl",
            "Kept.bsl",
        ] {
            std::fs::write(root.join(name), "before").expect(name);
        }
        let context = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(
                &dir.path().join(".local"),
                "origin",
                "safe-base-identity".to_owned(),
            );
        rescan_and_commit_full(&context, &work).expect("prime");

        // The user's edit lands before the dump starts.
        std::fs::write(root.join("Mine.bsl"), "mine").expect("user edit");
        File::options()
            .write(true)
            .open(root.join("Mine.bsl"))
            .expect("open")
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(60))
            .expect("old mtime");
        // An edit stamped no earlier than the dump's start, as in the tick the dump begins.
        std::fs::write(root.join("Ahead.bsl"), "mine too").expect("user edit");
        File::options()
            .write(true)
            .open(root.join("Ahead.bsl"))
            .expect("open")
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(3600))
            .expect("late mtime");
        let start = mark_dump_start(&root).expect("dump start");
        let watch = watch_before_dump(&context, &work, start).expect("memory of this base");

        // The dump rewrites one file, adds one and removes one.
        std::fs::write(root.join("Written.bsl"), "from the base").expect("written");
        std::fs::write(root.join("Added.bsl"), "new in the base").expect("added");
        std::fs::remove_file(root.join("Removed.bsl")).expect("removed");
        record_dump_changes(&context, &work, &watch).expect("record");

        let analysis = analyze_context(&context, &work, &mut || false);
        let Ok(AnalysisOutcome::Changes { changes, .. }) = analysis.outcome else {
            panic!("{:?}", analysis.outcome);
        };
        let mut names: Vec<_> = changes
            .iter()
            .map(|change| {
                (
                    change.path.file_name().expect("name").to_owned(),
                    change.kind,
                )
            })
            .collect();
        // Порядок изменений идёт от обхода каталога и не обещан: сверяется набор.
        names.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(
            names,
            vec![
                ("Ahead.bsl".into(), ChangeKind::Modified),
                ("Mine.bsl".into(), ChangeKind::Modified)
            ]
        );
    }

    /// Часть оставшегося элемента — модуль, справка, предопределённые, — пропавшая из описи,
    /// уносит свои файлы, а сам элемент и его прочие части остаются: так выгрузка `-update`
    /// поверх дерева убирала модуль удалённой команды (замер #646, 8.3.27). Файл части, которой
    /// не было в прежней описи, не трогается.
    #[test]
    fn a_dropped_part_of_a_staying_element_takes_its_files() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        for file in [
            "CommonCommands/К.xml",
            "CommonCommands/К/Ext/CommandModule.bsl",
            "Catalogs/Items.xml",
            "Catalogs/Items/Ext/ObjectModule.bsl",
            "Catalogs/Items/Ext/Help.xml",
            "Catalogs/Items/Ext/Help/ru.html",
            "Catalogs/Items/Ext/Predefined.xml",
            "Catalogs/Items/Ext/Stray.bsl",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            std::fs::write(&path, file).expect("file");
        }
        let context = SourceSetContext::new("main", root.clone(), "designer-main");
        let names = |names: &[&str]| -> HashSet<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let before = names(&[
            "CommonCommand.К",
            "CommonCommand.К.CommandModule",
            "Catalog.Items",
            "Catalog.Items.ObjectModule",
            "Catalog.Items.Help",
            "Catalog.Items.Predefined",
        ]);
        let after = names(&[
            "CommonCommand.К",
            "Catalog.Items",
            "Catalog.Items.ObjectModule",
            "Catalog.Items.Predefined",
        ]);

        let mut dropped: Vec<String> =
            files_of_dropped_elements(&context, &work, None, &before, &after, &|| false)
                .expect("listing")
                .iter()
                .map(|path| {
                    path.strip_prefix(&root)
                        .expect("inside the set")
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect();
        dropped.sort();

        assert_eq!(
            dropped,
            [
                "Catalogs/Items/Ext/Help.xml",
                "Catalogs/Items/Ext/Help/ru.html",
                "CommonCommands/К/Ext/CommandModule.bsl",
            ]
        );
    }

    /// Удалению по SFTP достаются только файлы элементов, пропавших из описи: удалённый
    /// объект и удалённая форма уходят, посторонний файл в каталоге оставшегося объекта,
    /// неизвестный вид и файлы вне области обхода остаются
    /// (`INV.USE-CASES.THE-DUMP-MODE-IS-FORECAST-IN-THE-SAME-COMMAND`).
    #[test]
    fn only_the_files_of_dropped_elements_are_named() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = root.join("work");
        for file in [
            "Configuration.xml",
            "Catalogs/Items.xml",
            "Catalogs/Items/Stray.txt",
            "Catalogs/Items/Forms/Kept.xml",
            "Catalogs/Items/Forms/Old.xml",
            "Catalogs/Items/Forms/Old/Ext/Form/Module.bsl",
            "Catalogs/Gone.xml",
            "Catalogs/Gone/Ext/ObjectModule.bsl",
            "Catalogs/Gone/.git/keep",
            "Unknowns/Gone.xml",
            "work/Catalogs/Gone.xml",
            "Documents/Заказ.xml",
            "Documents/Заказ/Ext/ObjectModule.bsl",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            std::fs::write(&path, file).expect("file");
            File::options()
                .write(true)
                .open(&path)
                .expect("open")
                .set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
                .expect("old mtime");
        }
        let start = mark_dump_start(&root).expect("dump start");
        // The dump rewrote a file of an element its description no longer names, as a
        // case-only rename does on a case-insensitive file system: written files stay.
        std::fs::write(root.join("Catalogs/Gone/Ext/ObjectModule.bsl"), "written").expect("w");
        let context = SourceSetContext::new("main", root.clone(), "designer-main");
        let names = |names: &[&str]| -> HashSet<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let before = names(&[
            "Catalog.Items",
            "Catalog.Items.Form.Kept",
            "Catalog.Items.Form.Old",
            "Catalog.Gone",
            "Unknown.Gone",
            "Document.Заказ",
        ]);
        // A case-only rename: the new description spells the element otherwise.
        let after = names(&["Catalog.Items", "Catalog.Items.Form.Kept", "Document.ЗАКАЗ"]);

        let mut dropped: Vec<String> =
            files_of_dropped_elements(&context, &work, Some(start), &before, &after, &|| false)
                .expect("listing")
                .iter()
                .map(|path| {
                    path.strip_prefix(&root)
                        .expect("inside the set")
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect();
        dropped.sort();

        assert_eq!(
            dropped,
            [
                "Catalogs/Gone.xml",
                "Catalogs/Items/Forms/Old.xml",
                "Catalogs/Items/Forms/Old/Ext/Form/Module.bsl",
            ]
        );
        assert!(
            files_of_dropped_elements(
                &context,
                &work,
                Some(start),
                &HashSet::new(),
                &after,
                &|| false
            )
            .expect("listing")
            .is_empty(),
            "nothing was in the description before"
        );
    }

    /// After a push and after a pull by changes of one file of a large set, the memory is
    /// written by that file's rows alone: no other row is read or written (#576).
    #[test]
    fn a_commit_after_one_changed_file_touches_only_its_rows() {
        use crate::change_detection::hash_storage::row_audit;

        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir(&root).expect("root");
        for n in 0..100 {
            std::fs::write(root.join(format!("M{n}.bsl")), "before").expect("module");
        }
        let context = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(
                &dir.path().join(".local"),
                "origin",
                "safe-base-identity".to_owned(),
            );
        rescan_and_commit_full(&context, &work).expect("prime");
        let one_file = row_audit::Rows {
            read: 2,
            written: 2,
        };

        std::fs::write(root.join("M7.bsl"), "pushed").expect("edit");
        let Ok(AnalysisOutcome::Changes { prepared, .. }) =
            analyze_context(&context, &work, &mut || false).outcome
        else {
            panic!("the edit is a change");
        };
        row_audit::take();
        super::commit_success(&context, &work, &prepared).expect("push commit");
        assert_eq!(row_audit::take(), one_file, "after push");

        let start = mark_dump_start(&root).expect("dump start");
        let watch = watch_before_dump(&context, &work, start).expect("memory of this base");
        std::fs::write(root.join("M9.bsl"), "from the base").expect("written");
        let listed = super::list_after_dump(&context, &work, &|| false).expect("listing");
        row_audit::take();
        super::observe_dump_writes(&context, &work, &watch, None, listed, &|| false)
            .expect("observe")
            .commit(&context, &work)
            .expect("pull commit");
        assert_eq!(row_audit::take(), one_file, "after pull");

        assert!(matches!(
            analyze_context(&context, &work, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
    }

    /// Damage that keeps both tables of equal length — an orphan row in one table next to a
    /// missing row of another key in it — passes the summary a pull by changes reads, and its
    /// delta commit keeps it. The next analysis reads every row and falls back to a full load,
    /// and the full commit after it leaves both tables with the same keys (#571, #576).
    #[test]
    fn equal_length_damage_after_a_delta_commit_is_repaired_by_a_full_load() {
        use crate::change_detection::hash_storage::{HashStorage, FILES_HASH, FILES_MTIME};
        use redb::{Database, ReadableTable};

        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir(&root).expect("root");
        for name in ["A.bsl", "B.bsl", "C.bsl"] {
            std::fs::write(root.join(name), "before").expect(name);
        }
        let context = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(
                &dir.path().join(".local"),
                "origin",
                "safe-base-identity".to_owned(),
            );
        rescan_and_commit_full(&context, &work).expect("prime");
        let path = context.storage_path(&work).expect("memory path");
        {
            let db = Database::open(&path).expect("open");
            let tx = db.begin_write().expect("write");
            {
                let mut mtime = tx.open_table(FILES_MTIME).expect("mtime");
                mtime.remove("B.bsl").expect("missing row");
                mtime.insert("Orphan.bsl", 1).expect("orphan row");
            }
            tx.commit().expect("damage");
        }
        let storage = HashStorage::new(path.clone());
        assert!(
            storage.load_summary().is_ok(),
            "equal lengths pass the summary"
        );

        let start = mark_dump_start(&root).expect("dump start");
        let watch = watch_before_dump(&context, &work, start).expect("memory of this base");
        std::fs::write(root.join("C.bsl"), "from the base").expect("written");
        record_dump_changes(&context, &work, &watch).expect("delta commit");
        assert!(
            storage
                .load_snapshot()
                .is_err_and(|error| error.is_recoverable()),
            "the delta commit names only its rows and keeps the damage"
        );

        assert!(matches!(
            analyze_context(&context, &work, &mut || false).outcome,
            Ok(AnalysisOutcome::Fallback)
        ));
        rescan_and_commit_full(&context, &work).expect("full load commit");

        let keys = |table: &dyn Fn(&redb::ReadTransaction) -> Vec<String>| {
            let db = Database::open(&path).expect("open");
            let tx = db.begin_read().expect("read");
            let mut keys = table(&tx);
            keys.sort();
            keys
        };
        let mtime_keys = keys(&|tx| {
            tx.open_table(FILES_MTIME)
                .expect("mtime")
                .iter()
                .expect("iter")
                .map(|row| row.expect("row").0.value().to_owned())
                .collect()
        });
        let hash_keys = keys(&|tx| {
            tx.open_table(FILES_HASH)
                .expect("hash")
                .iter()
                .expect("iter")
                .map(|row| row.expect("row").0.value().to_owned())
                .collect()
        });
        assert_eq!(mtime_keys, ["A.bsl", "B.bsl", "C.bsl"]);
        assert_eq!(hash_keys, mtime_keys);
        assert!(matches!(
            analyze_context(&context, &work, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
    }

    #[test]
    fn a_set_without_memory_of_the_base_is_not_watched() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        std::fs::create_dir(&root).expect("root");
        std::fs::write(root.join("A.bsl"), "a").expect("A");
        let start = mark_dump_start(&root).expect("dump start");
        let context = SourceSetContext::new("main", root, "designer-main").with_infobase_memory(
            &dir.path().join(".local"),
            "origin",
            "safe-base-identity".to_owned(),
        );
        assert!(watch_before_dump(&context, &dir.path().join("work"), start).is_none());
    }

    /// Cancellation is distinct from a full-load fallback and leaves committed memory alone.
    #[test]
    fn interrupted_analysis_keeps_memory_and_never_falls_back() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir(&root).expect("root");
        std::fs::write(root.join("A.bsl"), "before").expect("A");
        std::fs::write(root.join("B.bsl"), "before").expect("B");
        let context = SourceSetContext::new("main", root.clone(), "designer-main")
            .with_infobase_memory(
                &dir.path().join(".local"),
                "origin",
                "safe-base-identity".to_owned(),
            );
        rescan_and_commit_full(&context, &work).expect("prime");
        let storage = crate::change_detection::hash_storage::HashStorage::new(
            context.storage_path(&work).expect("path"),
        );
        let before = storage.load_snapshot().expect("before");
        std::fs::write(root.join("A.bsl"), "edited").expect("edit");
        for cancel_at in [1, 10] {
            let mut checkpoints = 0;
            let analysis = analyze_context(&context, &work, &mut || {
                checkpoints += 1;
                checkpoints >= cancel_at
            });
            assert!(
                matches!(analysis.outcome, Err(ChangeDetectionError::Interrupted)),
                "{:?}",
                analysis.outcome
            );
            let after = storage.load_snapshot().expect("after");
            assert_eq!(before.generation, after.generation);
            assert_eq!(before.watermark, after.watermark);
            assert_eq!(before.identity, after.identity);
            for (path, original) in &before.entries {
                assert_eq!(after.entries[path].hash, original.hash);
                assert_eq!(after.entries[path].mtime_ns, original.mtime_ns);
            }
        }
        let analysis = analyze_context(&context, &work, &mut || false);
        assert!(
            matches!(analysis.outcome, Ok(AnalysisOutcome::Changes { ref changes, .. }) if changes.len() == 1)
        );
    }
    #[test]
    fn cancellation_during_recoverable_storage_read_is_not_fallback() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("src");
        let work = dir.path().join("work");
        std::fs::create_dir(&root).expect("root");
        std::fs::write(root.join("Module.bsl"), "source").expect("source");
        let context = SourceSetContext::new("main", root, "designer-main").with_infobase_memory(
            &dir.path().join(".local"),
            "origin",
            "safe-base-identity".to_owned(),
        );
        let path = context.storage_path(&work).expect("storage");
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
        std::fs::write(&path, b"corrupt memory").expect("corrupt fixture");
        assert!(matches!(
            analyze_context(&context, &work, &mut || false).outcome,
            Ok(AnalysisOutcome::Fallback)
        ));
        let before = std::fs::read(&path).expect("before");
        let mut checks = 0;
        let analysis = analyze_context(&context, &work, &mut || {
            checks += 1;
            checks >= 2
        });
        assert!(
            matches!(analysis.outcome, Err(ChangeDetectionError::Interrupted)),
            "{:?}",
            analysis.outcome
        );
        assert_eq!(before, std::fs::read(&path).expect("memory unchanged"));
    }
}
