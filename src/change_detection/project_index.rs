//! A disposable project view. The cursor and rows are one transaction.
//! Each infobase keeps its own set of paths not yet known to match that view.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use super::analyzer::{self, AnalysisOutcome, ChangeDetectionError, FullSnapshot};
use super::hash_storage::{HashKind, HashStorage, StoredFileState};
use super::scanner::{self, HashInput, RootServiceAliases, ScanScope};
use crate::domain::{
    source_history::{Analysis, Mode, Position, Project, Query},
    source_set::SourceSetContext,
};
use crate::support::{
    error::AppError,
    path::{
        canonical_caseless, filesystem_object_identity, is_safe_path_segment,
        snapshot_path_identity, strip_windows_verbatim_prefix, FileStamp,
    },
};
use redb::{
    backends::FileBackend, Database, ReadableTable, ReadableTableMetadata, StorageBackend,
    TableDefinition,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const FILES: TableDefinition<&str, &[u8]> = TableDefinition::new("project_v2");
// One secondary key per file. A prefix lookup detects case and directory
// conflicts without visiting every row when one file is added.
const NAMES: TableDefinition<&str, &str> = TableDefinition::new("project_names_v2");
type Rows = BTreeMap<String, Row>;
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Row {
    hash: String,
    mtime: u64,
    attributes: Option<(FileStamp, u64, u64)>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Default)]
struct Header {
    binding: String,
    position: Option<Position>,
    count: usize,
    bases: BTreeMap<String, Anchor>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone)]
struct Anchor {
    generation: u64,
    count: usize,
    pending: BTreeSet<String>,
}

fn digest(value: impl Serialize) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&value).expect("project identity"))
    )
}

pub(crate) struct Binding {
    pub key: String,
    root: PathBuf,
    root_id: Option<crate::support::path::FilesystemObjectIdentity>,
    scope: ScanScope,
    aliases: RootServiceAliases,
    excluded: Vec<String>,
    path: Option<PathBuf>,
}

impl Binding {
    pub fn new(set: &SourceSetContext, work: &Path, config: Option<&Path>, designer: bool) -> Self {
        Self::for_root(set, work, config, designer, None)
    }

    // A stage is a private, one-use root. Never read or advance the working
    // directory's cursor, even if a previous publication used the same path.
    pub fn staged(
        set: &SourceSetContext,
        work: &Path,
        config: Option<&Path>,
        stage: &Path,
    ) -> Result<Self, AppError> {
        let binding = Self::for_root(set, work, config, true, Some(stage));
        if binding.root_id.is_none() {
            return Err(AppError::Runtime(
                "cannot confirm the staged directory identity".into(),
            ));
        }
        Ok(binding)
    }

    fn for_root(
        set: &SourceSetContext,
        work: &Path,
        config: Option<&Path>,
        designer: bool,
        stage: Option<&Path>,
    ) -> Self {
        let path = stage.unwrap_or_else(|| set.path());
        let root = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let id = filesystem_object_identity(&root)
            .ok()
            .filter(|i| i.reliable());
        let scope = ScanScope::for_context(set);
        let aliases = RootServiceAliases::for_scope(&root, scope);
        let excluded = analyzer::runner_dirs_below(set, work);
        let key = digest((
            "project-v2",
            config.map(snapshot_path_identity),
            snapshot_path_identity(work),
            snapshot_path_identity(set.path()),
            snapshot_path_identity(&root),
            &id,
            set.name(),
            set.purpose,
            designer,
            scope_name(scope),
            aliases,
            &excluded,
        ));
        let path = id
            .as_ref()
            .filter(|_| designer && stage.is_none())
            .map(|_| work.join(format!("source-{key}.redb")));
        Self {
            key,
            root,
            root_id: id,
            scope,
            aliases,
            excluded,
            path,
        }
    }
    // A watch belongs to one base. Never reuse or publish a complete project
    // index under a cursor which only witnesses changes since a dump.
    pub fn observed(mut self, set: &SourceSetContext) -> Result<(Self, String), AppError> {
        let id = self.root_id.as_ref().ok_or_else(|| {
            AppError::Runtime("cannot verify the observed directory identity".into())
        })?;
        let root = digest(id);
        self.key = digest(("watch", self.key, set.storage_identity()));
        self.path = None;
        Ok((self, root))
    }

    fn valid(&self, name: &str) -> bool {
        safe(name)
            && scanner::is_push_source_rel_path(name, self.scope, self.aliases)
            && !scanner::in_runner_dir(name, &self.excluded)
    }
}

fn scope_name(scope: ScanScope) -> &'static str {
    match scope {
        ScanScope::Push => "Push",
        ScanScope::ProjectRootPush => "ProjectRootPush",
        ScanScope::Build => "Build",
    }
}

fn safe(rel: &str) -> bool {
    !rel.is_empty()
        && rel.split('/').all(|name| {
            if !is_safe_path_segment(name) || name.ends_with(['.', ' ']) {
                return false;
            }
            if name.len() > 8 && !name.contains('.') {
                return true;
            }
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            !matches!(
                stem.as_str(),
                "CON" | "AUX" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
            ) && !["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix)
                    .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
            })
        })
}

fn database(path: &Path, write: bool) -> Option<Database> {
    let mut builder = Database::builder();
    builder.set_repair_callback(|session| session.abort());
    let file = crate::support::fs::open_regular_file_without_following_leaf(
        fs::OpenOptions::new().read(true).write(write),
        path,
    )
    .ok()?;
    if file.metadata().ok()?.len() == 0 || !crate::support::path::single_link(&file).ok()? {
        return None;
    }
    let backend = FileBackend::new(file).ok()?;
    if write {
        return builder.create_with_backend(backend).ok();
    }
    builder
        .create_with_backend(Preview {
            file: backend,
            overlay: Default::default(),
        })
        .ok()
}

// redb updates its recovery flag even for a read transaction. Keep those small
// writes private, reading pages lazily through the locked, read-only descriptor.
#[derive(Debug)]
struct Preview {
    file: FileBackend,
    overlay: std::sync::Mutex<Vec<(u64, Vec<u8>)>>,
}

impl StorageBackend for Preview {
    fn len(&self) -> std::io::Result<u64> {
        self.file.len()
    }
    fn sync_data(&self, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    fn set_len(&self, len: u64) -> std::io::Result<()> {
        if self.len()? == len {
            Ok(())
        } else {
            Err(std::io::Error::other(
                "cannot resize an index during preview",
            ))
        }
    }
    fn read(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let mut bytes = self.file.read(offset, len)?;
        for (at, data) in self.overlay.lock().expect("private index writes").iter() {
            let from = offset.max(*at);
            let to = (offset + len as u64).min(*at + data.len() as u64);
            if from < to {
                bytes[(from - offset) as usize..(to - offset) as usize]
                    .copy_from_slice(&data[(from - at) as usize..(to - at) as usize]);
            }
        }
        Ok(bytes)
    }
    fn write(&self, offset: u64, data: &[u8]) -> std::io::Result<()> {
        self.overlay
            .lock()
            .expect("private index writes")
            .push((offset, data.to_vec()));
        Ok(())
    }
}

fn header(db: &Database, key: &str) -> Option<Header> {
    let read = db.begin_read().ok()?;
    let table = read.open_table(FILES).ok()?;
    let h: Header = serde_json::from_slice(table.get("").ok()??.value()).ok()?;
    if h.position.is_some() && read.open_table(NAMES).ok()?.len().ok()? != h.count as u64 {
        return None;
    }
    (h.binding == key && table.len().ok()? == h.count as u64 + 1).then_some(h)
}

fn state(row: &Row) -> StoredFileState {
    StoredFileState {
        hash: row.hash.clone(),
        mtime_ns: row.mtime,
    }
}

pub(crate) struct ProjectIndex {
    binding: Binding,
    pub query: Query,
    pub report: Analysis,
    before: Header,
    next: Header,
    db: Option<Database>,
    write: bool,
    rows: OnceLock<Rows>,
    // Retain only the touched rows when the previous composition is known.
    patch: BTreeMap<String, Option<Row>>,
    started: u64,
    files: OnceLock<Arc<BTreeMap<String, String>>>,
}

impl ProjectIndex {
    pub fn open(binding: Binding, set: &SourceSetContext, write: bool) -> Self {
        let db = binding.path.as_ref().and_then(|p| database(p, write));
        let previous = db.as_ref().and_then(|d| header(d, &binding.key));
        let db = db.filter(|_| previous.is_some());
        let before = previous.unwrap_or_else(|| Header {
            binding: binding.key.clone(),
            ..Default::default()
        });
        let query = Query {
            binding: binding.key.clone(),
            source_set: set.name().to_owned(),
            position: before.position.clone(),
            root: binding
                .root
                .to_str()
                .map(|s| strip_windows_verbatim_prefix(s).replace('\\', "/"))
                .unwrap_or_default(),
            scope: scope_name(binding.scope).to_owned(),
        };
        let report = Analysis {
            binding: binding.key.clone(),
            source_set: query.source_set.clone(),
            mode: Mode::Unavailable,
            stored: before.position.clone(),
            checked: None,
            hashed: 0,
            reused: 0,
        };
        Self {
            binding,
            query,
            report,
            next: before.clone(),
            before,
            db,
            write,
            rows: OnceLock::new(),
            patch: BTreeMap::new(),
            started: 0,
            files: OnceLock::new(),
        }
    }

    fn read_all(&self) -> Option<Rows> {
        let mut rows = Rows::new();
        if let Some(db) = &self.db {
            let read = db.begin_read().ok()?;
            let table = read.open_table(FILES).ok()?;
            for pair in table.iter().ok()? {
                let (name, value) = pair.ok()?;
                if name.value().is_empty() {
                    continue;
                }
                let row: Row = serde_json::from_slice(value.value()).ok()?;
                rows.insert(name.value().to_owned(), row);
            }
        }
        (rows.len() == self.before.count).then_some(rows)
    }

    fn all(&self) -> Option<&Rows> {
        if self.rows.get().is_none() {
            let mut rows = self.read_all()?;
            for (path, row) in &self.patch {
                if let Some(row) = row {
                    rows.insert(
                        path.clone(),
                        Row {
                            hash: row.hash.clone(),
                            attributes: None,
                            mtime: 0,
                        },
                    );
                } else {
                    rows.remove(path);
                }
            }
            if rows.len() != self.next.count {
                return None;
            }
            let _ = self.rows.set(rows);
        }
        self.rows.get()
    }

    pub fn observed_path(&self, name: &str) -> Result<Option<std::fs::Metadata>, AppError> {
        if !self.binding.valid(name) {
            return Err(AppError::Validation("invalid observed source path".into()));
        }
        let mut path = self.binding.root.clone();
        let mut last = None;
        for part in name.split('/') {
            path.push(part);
            match fs::symlink_metadata(&path) {
                Ok(meta) if !crate::support::path::is_indirect_entry(&meta) => last = Some(meta),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                _ => {
                    return Err(AppError::Validation(
                        "cannot confirm observed source path".into(),
                    ))
                }
            }
        }
        Ok(last)
    }

    pub fn same_root(&self, path: &Path) -> bool {
        path.canonicalize().is_ok_and(|root| {
            root == self.binding.root
                && self.binding.root_id.as_ref().is_none_or(|expected| {
                    filesystem_object_identity(&root).as_ref().ok() == Some(expected)
                })
        })
    }

    pub fn files(&self) -> Option<Arc<BTreeMap<String, String>>> {
        let rows = self.all()?;
        Some(
            self.files
                .get_or_init(|| {
                    Arc::new(
                        rows.iter()
                            .map(|(p, v)| (p.clone(), v.hash.clone()))
                            .collect(),
                    )
                })
                .clone(),
        )
    }

    pub fn select(&self, keys: &BTreeSet<String>) -> Option<Arc<BTreeMap<String, String>>> {
        let mut files = BTreeMap::new();
        let folded: BTreeSet<_> = keys.iter().map(|key| canonical_caseless(key)).collect();
        if let Some(rows) = self.rows.get() {
            for (path, row) in rows {
                if folded.contains(&canonical_caseless(path)) {
                    files.insert(path.clone(), row.hash.clone());
                }
            }
        } else {
            let tx = self.db.as_ref()?.begin_read().ok()?;
            let table = tx.open_table(FILES).ok()?;
            let names = tx.open_table(NAMES).ok()?;
            let actual: Header = serde_json::from_slice(table.get("").ok()??.value()).ok()?;
            if actual != self.before {
                return None;
            }
            for key in &folded {
                if let Some(name) = names.get(key.as_str()).ok()? {
                    let path = name.value();
                    if self.patch.contains_key(path) {
                        continue;
                    }
                    let value = table.get(path).ok()??;
                    files.insert(
                        path.to_owned(),
                        serde_json::from_slice::<Row>(value.value()).ok()?.hash,
                    );
                }
            }
            for (path, row) in &self.patch {
                if let Some(row) = row {
                    if folded.contains(&canonical_caseless(path)) {
                        files.insert(path.clone(), row.hash.clone());
                    }
                }
            }
        }
        Some(Arc::new(files))
    }

    pub fn snapshot(&self) -> Option<FullSnapshot> {
        Some(FullSnapshot {
            has_untracked_links: false,
            snapshot: self
                .all()?
                .iter()
                .map(|(p, r)| (p.clone(), state(r)))
                .collect(),
            hash_kind: HashKind::RawBlob,
            scan_started_at: self.started,
        })
    }

    pub fn accept(
        &mut self,
        project: Project,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<(), AppError> {
        let invalid =
            || AppError::Validation("invalid project position, path or composition".into());
        let delta = project.base.is_some();
        if self.query.position.as_ref().is_some_and(|p| {
            p.epoch == project.position.epoch && p.number > project.position.number
        }) || delta
            && (project.base != self.query.position
                || project.base.as_ref().is_none_or(|p| {
                    p.epoch != project.position.epoch
                        || p.number == project.position.number && !project.entries.is_empty()
                }))
        {
            return Err(invalid());
        }
        let mut rows = Rows::new();
        let mut reused = 0;
        if delta {
            reused = self.before.count;
        }
        let read = self.db.as_ref().and_then(|db| db.begin_read().ok());
        let table = read.as_ref().and_then(|tx| tx.open_table(FILES).ok());
        for (name, hash) in project.entries {
            if stop() {
                return Err(AppError::Runtime("source analysis interrupted".into()));
            }
            if !self.binding.valid(&name) {
                return Err(invalid());
            }
            let row = hash.map(|hash| Row {
                hash,
                mtime: 0,
                attributes: None,
            });
            if delta {
                let present = table
                    .as_ref()
                    .ok_or_else(invalid)?
                    .get(name.as_str())
                    .map_err(|_| invalid())?
                    .is_some();
                if present {
                    reused = reused.checked_sub(1).ok_or_else(invalid)?;
                } else if row.is_none() {
                    return Err(invalid());
                }
                for base in self.next.bases.values_mut() {
                    base.pending.insert(name.clone());
                }
                self.patch.insert(name, row);
            } else {
                let row = row.ok_or_else(invalid)?;
                if rows.insert(name, row).is_some() {
                    return Err(invalid());
                }
            }
        }
        self.next.count = if delta {
            reused + self.patch.values().filter(|v| v.is_some()).count()
        } else {
            rows.len()
        };
        if !delta {
            self.next.bases.clear();
            if self.query.position.as_ref() == Some(&project.position)
                && self.read_all().as_ref() != Some(&rows)
            {
                return Err(invalid());
            }
            let _ = self.rows.set(rows);
        }
        if !delta {
            validate_names(self.all().ok_or_else(invalid)?.keys())?;
        } else if !self.patch.is_empty() {
            let names = read
                .as_ref()
                .ok_or_else(invalid)?
                .open_table(NAMES)
                .map_err(|_| invalid())?;
            let additions = || {
                self.patch
                    .iter()
                    .filter_map(|(key, row)| row.as_ref().map(|_| key))
            };
            validate_names(additions())?;
            for path in additions() {
                // An exact replacement cannot introduce a new alias.
                if table
                    .as_ref()
                    .ok_or_else(invalid)?
                    .get(path.as_str())
                    .map_err(|_| invalid())?
                    .is_some()
                {
                    continue;
                }
                for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
                    let name = &path[..end];
                    let folded = canonical_caseless(name);
                    if let Some(entry) = names.get(folded.as_str()).map_err(|_| invalid())? {
                        if !matches!(self.patch.get(entry.value()), Some(None)) {
                            return Err(invalid());
                        }
                    }
                    let prefix = format!("{folded}/");
                    for pair in names.range(prefix.as_str()..).map_err(|_| invalid())? {
                        let (key, entry) = pair.map_err(|_| invalid())?;
                        if !key.value().starts_with(&prefix) {
                            break;
                        }
                        if matches!(self.patch.get(entry.value()), Some(None)) {
                            continue;
                        }
                        if end == path.len() || !entry.value().starts_with(&path[..=end]) {
                            return Err(invalid());
                        }
                        break;
                    }
                }
            }
        }
        self.next.position = Some(project.position);
        self.report.checked = self.next.position.clone();
        self.report.mode = Mode::Project;
        self.report.reused = reused as u64;
        Ok(())
    }

    pub fn disk(
        &mut self,
        set: &SourceSetContext,
        work: &Path,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<(), ChangeDetectionError> {
        let root = set.path();
        let excluded = analyzer::runner_dirs(set, work);
        let list = scanner::list_in_scope(root, &excluded, stop, self.binding.scope)
            .map_err(|e| analyzer::map_scan_error(set, e))?;
        let started = list.scan_started_at;
        let old = self.read_all().unwrap_or_default();
        let hashed =
            scanner::hash_candidates(&list.files, scanner::hash_workers(), stop, &|path, stop| {
                let input = HashInput::open(path)?;
                let before = input.attributes();
                if let Some(((id, time), _, _)) = &before {
                    if id.reliable() && time.precedes_scan(started) {
                        if let Some(row) = old
                            .get(&scanner::rel_path(root, path)?)
                            .filter(|r| r.attributes == before)
                        {
                            return Ok((row.hash.clone(), before, false));
                        }
                    }
                }
                if let Some(hash) = input.hash_once(stop)? {
                    let stable = before.filter(|a| {
                        a.0 .0.reliable()
                            && a.0 .1.precedes_scan(started)
                            && Some(a) == input.attributes().as_ref()
                    });
                    Ok((hash, stable, true))
                } else {
                    Ok((scanner::hash_file(path, stop)?, None, true))
                }
            })
            .map_err(|e| analyzer::map_scan_error(set, e))?;
        if stop() {
            return Err(ChangeDetectionError::Interrupted);
        }
        let mut rows = Rows::new();
        let mut read_now = 0;
        for (candidate, (hash, attributes, read)) in list.files.into_iter().zip(hashed) {
            read_now += u64::from(read);
            if candidate.path != root.join(&candidate.rel_path)
                || rows
                    .insert(
                        candidate.rel_path,
                        Row {
                            hash,
                            attributes,
                            mtime: candidate.mtime_ns,
                        },
                    )
                    .is_some()
            {
                return Err(self.unreadable(set));
            }
        }
        self.started = started;
        self.next.position = None;
        self.next.bases.clear();
        self.next.count = rows.len();
        self.report.hashed += read_now;
        self.report.reused = rows.len() as u64 - read_now;
        self.report.mode = if self.report.reused == 0 {
            Mode::Scan
        } else {
            Mode::Metadata
        };
        let _ = self.rows.set(rows);
        Ok(())
    }

    fn unreadable(&self, set: &SourceSetContext) -> ChangeDetectionError {
        ChangeDetectionError::StorageHard {
            source_set: set.name().to_owned(),
            storage_path: self.binding.path.clone().unwrap_or_default(),
            reason: "project composition cannot be read safely".into(),
        }
    }

    fn compare_keys(
        &self,
        set: &SourceSetContext,
        storage: &HashStorage,
        anchor: &Anchor,
    ) -> Option<AnalysisOutcome> {
        let memory = storage.load_keys(&anchor.pending, anchor.count)?;
        if memory.identity.as_deref() != set.storage_identity()
            || memory.hash_kind != HashKind::RawBlob
            || memory.generation != anchor.generation
        {
            return None;
        }
        let mut current = FullSnapshot {
            has_untracked_links: false,
            snapshot: Default::default(),
            scan_started_at: 0,
            hash_kind: HashKind::RawBlob,
        };
        if !anchor.pending.is_empty() {
            let read = self.db.as_ref()?.begin_read().ok()?;
            let table = read.open_table(FILES).ok()?;
            for path in &anchor.pending {
                if let Some(row) = self.patch.get(path) {
                    if let Some(row) = row {
                        current.snapshot.insert(path.clone(), state(row));
                    }
                } else if let Some(value) = table.get(path.as_str()).ok()? {
                    current.snapshot.insert(
                        path.clone(),
                        state(&serde_json::from_slice(value.value()).ok()?),
                    );
                }
            }
        }
        let mut result = analyzer::compare_rows(set, &current, &memory);
        if let AnalysisOutcome::Changes { prepared, .. } = &mut result {
            prepared.scanned_files = self.next.count;
        }
        Some(result)
    }

    pub fn compare(
        &mut self,
        set: &SourceSetContext,
        work: &Path,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<AnalysisOutcome, ChangeDetectionError> {
        if stop() {
            return Err(ChangeDetectionError::Interrupted);
        }
        let full = || self.snapshot().ok_or_else(|| self.unreadable(set));
        let Some(path) = set
            .storage_path(work)
            .filter(|_| self.next.position.is_some())
        else {
            return analyzer::compare_snapshot(set, work, &full()?, stop);
        };
        let key = digest((snapshot_path_identity(&path), set.storage_identity()));
        let storage = HashStorage::new(path);
        if let Some(result) = self
            .next
            .bases
            .get(&key)
            .and_then(|anchor| self.compare_keys(set, &storage, anchor))
        {
            return Ok(result);
        }
        let summary = storage.load_summary().ok().filter(|s| {
            s.hash_kind == HashKind::RawBlob
                && s.generation != 0
                && s.identity.as_deref() == set.storage_identity()
        });
        let result = analyzer::compare_snapshot(set, work, &full()?, stop)?;
        self.next.bases.remove(&key);
        if let Some(summary) = summary {
            let mut pending = BTreeSet::new();
            match &result {
                AnalysisOutcome::NoChanges => {}
                AnalysisOutcome::Fallback => return Ok(result),
                AnalysisOutcome::Changes { prepared, .. } => {
                    pending.extend(prepared.delta.upserts.keys().cloned());
                    pending.extend(prepared.delta.removals.iter().cloned());
                }
            }
            if storage.current_generation().ok() == Some(summary.generation) {
                self.next.bases.insert(
                    key,
                    Anchor {
                        generation: summary.generation,
                        count: summary.files as usize,
                        pending,
                    },
                );
            }
        }
        Ok(result)
    }

    pub fn committed(&mut self, set: &SourceSetContext, work: &Path, observed: u64) {
        if observed == 0 {
            return;
        }
        let Some(path) = set
            .storage_path(work)
            .filter(|_| self.next.position.is_some())
        else {
            return;
        };
        let key = digest((snapshot_path_identity(&path), set.storage_identity()));
        if let Ok(summary) = HashStorage::new(path).load_summary() {
            if observed.checked_add(1) == Some(summary.generation)
                && summary.files == self.next.count as u64
                && summary.hash_kind == HashKind::RawBlob
                && summary.identity.as_deref() == set.storage_identity()
            {
                self.next.bases.insert(
                    key,
                    Anchor {
                        generation: summary.generation,
                        count: self.next.count,
                        pending: BTreeSet::new(),
                    },
                );
                self.publish();
            }
        }
    }

    pub fn invalidate(&mut self) {
        self.next.position = None;
        self.next.bases.clear();
        self.publish();
    }

    pub fn publish(&mut self) {
        if !self.write {
            return;
        }
        self.report.stored = if self.save().is_some() {
            self.next.position.clone()
        } else {
            None
        };
    }

    fn save(&mut self) -> Option<()> {
        let path = self.binding.path.as_ref()?;
        if self.db.is_some()
            && self.next == self.before
            && self.next.position.is_some()
            && self.patch.is_empty()
        {
            return Some(());
        }
        let replace = self.rows.get().is_some()
            && self.patch.is_empty()
            && (self.before.position != self.next.position || self.next.position.is_none());
        if self.db.is_none() {
            fs::create_dir_all(path.parent()?).ok()?;
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
                .ok()?;
            self.db = Some(Database::builder().create_file(file).ok()?);
        }
        let db = self.db.as_ref()?;
        let tx = db.begin_write().ok()?;
        {
            let mut table = tx.open_table(FILES).ok()?;
            let current = table
                .get("")
                .ok()?
                .map(|item| serde_json::from_slice::<Header>(item.value()))
                .transpose()
                .ok()?;
            if current.as_ref() != Some(&self.before)
                && !(current.is_none() && self.before.position.is_none() && self.before.count == 0)
            {
                return None;
            }
            let mut names = tx.open_table(NAMES).ok()?;
            if replace {
                let rows = self.all()?;
                names.retain(|_, _| false).ok()?;
                if self.next.position.is_some() {
                    for path in rows.keys() {
                        names
                            .insert(canonical_caseless(path).as_str(), path.as_str())
                            .ok()?;
                    }
                }
                table
                    .retain(|k, _| k.is_empty() || rows.contains_key(k))
                    .ok()?;
                for (key, row) in rows {
                    let bytes = serde_json::to_vec(row).ok()?;
                    if !table
                        .get(key.as_str())
                        .ok()?
                        .is_some_and(|old| old.value() == bytes)
                    {
                        table.insert(key.as_str(), bytes.as_slice()).ok()?;
                    }
                }
            } else {
                for (key, row) in &self.patch {
                    if row.is_none() {
                        names.remove(canonical_caseless(key).as_str()).ok()?;
                    }
                }
                for (key, row) in &self.patch {
                    if row.is_some() {
                        names
                            .insert(canonical_caseless(key).as_str(), key.as_str())
                            .ok()?;
                    }
                    if let Some(row) = row {
                        table
                            .insert(key.as_str(), serde_json::to_vec(row).ok()?.as_slice())
                            .ok()?;
                    } else {
                        table.remove(key.as_str()).ok()?;
                    }
                }
            }
            table
                .insert("", serde_json::to_vec(&self.next).ok()?.as_slice())
                .ok()?;
            if self.next.position.is_some() && names.len().ok()? != self.next.count as u64 {
                return None;
            }
            if table.len().ok()? != self.next.count as u64 + 1 {
                return None;
            }
        }
        tx.commit().ok()?;
        self.before = self.next.clone();
        self.patch.clear();
        Some(())
    }
}

fn validate_names<'a>(paths: impl Iterator<Item = &'a String>) -> Result<(), AppError> {
    let mut nodes = BTreeMap::new();
    for path in paths {
        for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
            let prefix = &path[..end];
            let node = (prefix, end == path.len());
            let old = nodes.entry(canonical_caseless(prefix)).or_insert(node);
            if *old != node {
                return Err(AppError::Validation("colliding project paths".into()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::hash_storage::row_audit;
    use super::*;
    use crate::domain::source_history::Project;

    fn pos(number: u64) -> Position {
        Position {
            epoch: "model".into(),
            number,
        }
    }
    fn full(number: u64) -> Project {
        Project {
            position: pos(number),
            base: None,
            entries: vec![
                ("A.xml".into(), Some("1".repeat(40))),
                ("Other.xml".into(), Some("2".repeat(40))),
            ],
        }
    }
    fn open(set: &SourceSetContext, work: &Path) -> ProjectIndex {
        ProjectIndex::open(Binding::new(set, work, None, true), set, true)
    }
    fn context(root: &Path) -> SourceSetContext {
        let path = root.join("src");
        fs::create_dir_all(&path).unwrap();
        SourceSetContext::new("main", path, "designer-main")
    }
    #[test]
    fn project_root_uses_the_same_physical_service_aliases_as_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let set = context(dir.path()).with_project_root_designer();
        let work = dir.path().join("work");
        let before = Binding::new(&set, &work, None, true);
        let names = [".GIT", ".BUILD"];
        for name in names {
            let folder = set.path().join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("Module.bsl"), "source").unwrap();
        }
        let disk =
            scanner::list_in_scope(set.path(), &[], &mut || false, ScanScope::ProjectRootPush)
                .unwrap();
        let binding = Binding::new(&set, &work, None, true);
        for name in names {
            let path = format!("{name}/Module.bsl");
            let separate = !set.path().join(name.to_ascii_lowercase()).is_dir();
            assert_eq!(disk.files.iter().any(|f| f.rel_path == path), separate);
            assert_eq!(binding.valid(&path), separate, "{path}");
            assert!(binding.valid(&format!("Nested/{path}")));
        }
        assert_eq!(before.key == binding.key, disk.files.len() == names.len());
    }

    #[test]
    fn replacing_the_root_before_transfer_invalidates_identical_contents() {
        let dir = tempfile::tempdir().unwrap();
        let set = context(dir.path());
        let index = open(&set, &dir.path().join("work"));
        assert!(index.same_root(set.path()));
        fs::rename(set.path(), dir.path().join("old")).unwrap();
        fs::create_dir(set.path()).unwrap();
        assert!(!index.same_root(set.path()));
    }

    #[test]
    fn late_publication_cannot_overwrite_a_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        let set = context(dir.path());
        let work = dir.path().join("work");
        let mut late = open(&set, &work);
        let mut newer = open(&set, &work);
        newer.accept(full(2), &mut || false).unwrap();
        newer.publish();
        assert_eq!(newer.report.stored, Some(pos(2)));
        drop(newer);
        late.accept(full(1), &mut || false).unwrap();
        late.publish();
        assert_eq!(late.report.stored, None);
        let mut index = open(&set, &work);
        assert_eq!(index.query.position, Some(pos(2)));
        assert_eq!(index.files().unwrap()["A.xml"], "1".repeat(40));
        assert!(index.accept(full(1), &mut || false).is_err());
    }

    #[test]
    fn a_delta_cannot_hide_a_collision_or_enter_the_runner_directory() {
        let dir = tempfile::tempdir().unwrap();
        let set = context(dir.path());
        let work = set.path().join("МояРабота");
        fs::create_dir(&work).unwrap();
        let mut index = open(&set, &work);
        index.accept(full(1), &mut || false).unwrap();
        index.publish();
        drop(index);
        for name in [
            "A.xml/Child",
            "a.XML",
            "МояРабота/x",
            "../file",
            "aux.txt",
            "foo/.gitignore",
        ] {
            let mut index = open(&set, &work);
            let reply = Project {
                position: pos(2),
                base: Some(pos(1)),
                entries: vec![(name.into(), Some("3".repeat(40)))],
            };
            assert!(index.accept(reply, &mut || false).is_err(), "{name}");
            assert_eq!(index.report.stored, Some(pos(1)));
        }
        assert!(validate_names(["Σ/x".to_owned(), "ς/y".to_owned()].iter()).is_err());
        let mut index = open(&set, &work);
        index
            .accept(
                Project {
                    position: pos(2),
                    base: Some(pos(1)),
                    entries: vec![
                        ("A.xml".into(), None),
                        ("a.XML".into(), Some("4".repeat(40))),
                    ],
                },
                &mut || false,
            )
            .unwrap();
        index.publish();
        let keys = BTreeSet::from(["A.xml".to_owned()]);
        assert_eq!(index.select(&keys).unwrap()["a.XML"], "4".repeat(40));
    }

    #[test]
    fn a_later_generation_is_not_acknowledged_as_the_selected_version() {
        let dir = tempfile::tempdir().unwrap();
        let set = context(dir.path());
        let work = dir.path().join("work");
        let mut index = open(&set, &work);
        index.accept(full(1), &mut || false).unwrap();
        let mut snapshot = index.snapshot().unwrap();
        analyzer::commit_full_snapshot(&set, &work, &snapshot).unwrap();
        let storage = HashStorage::new(set.storage_path(&work).unwrap());
        let original = storage.current_generation().unwrap();
        analyzer::commit_full_snapshot(&set, &work, &snapshot).unwrap();
        snapshot.snapshot.get_mut("A.xml").unwrap().hash = "3".repeat(40);
        analyzer::commit_full_snapshot(&set, &work, &snapshot).unwrap();
        index.committed(&set, &work, original);
        assert!(index.next.bases.is_empty());
        assert!(matches!(
            index.compare(&set, &work, &mut || false).unwrap(),
            AnalysisOutcome::Changes { .. }
        ));
    }

    #[test]
    fn unconfirmed_changes_survive_empty_deltas_and_skip_untouched_rows() {
        let dir = tempfile::tempdir().unwrap();
        let set = context(dir.path());
        let work = dir.path().join("work");
        let mut index = open(&set, &work);
        index.accept(full(1), &mut || false).unwrap();
        analyzer::commit_full_snapshot(&set, &work, &index.snapshot().unwrap()).unwrap();
        assert!(matches!(
            index.compare(&set, &work, &mut || false).unwrap(),
            AnalysisOutcome::NoChanges
        ));
        index.publish();
        drop(index);
        for number in 2..=3 {
            let mut index = open(&set, &work);
            let entries = if number == 2 {
                vec![("A.xml".into(), Some("3".repeat(40)))]
            } else {
                vec![]
            };
            index
                .accept(
                    Project {
                        position: pos(number),
                        base: Some(pos(number - 1)),
                        entries,
                    },
                    &mut || false,
                )
                .unwrap();
            row_audit::take();
            let AnalysisOutcome::Changes { changes, prepared } =
                index.compare(&set, &work, &mut || false).unwrap()
            else {
                panic!("lost an unconfirmed change")
            };
            assert_eq!(row_audit::take().read, 2);
            assert_eq!(changes.len(), 1);
            assert_eq!(prepared.scanned_files, 2);
            assert!(index.rows.get().is_none());
            index.publish();
        }
    }
}
