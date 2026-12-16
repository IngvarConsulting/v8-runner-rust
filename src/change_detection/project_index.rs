//! A disposable view of files on disk. Only the analyzer compares this view
//! with the independently committed memory of the infobase.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::scanner::{self, HashInput, HashedFile, ScanError, ScanScope, ScanSnapshot};
use crate::domain::{
    source_history::{Analysis, Interval, Mode, Position, Query},
    source_set::SourceSetContext,
};
use crate::support::{
    path::{filesystem_object_identity, is_safe_path_segment, snapshot_path_identity, FileStamp},
    timing,
};
use redb::{
    backends::{FileBackend, InMemoryBackend},
    Database, ReadableTable, StorageBackend, TableDefinition,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const FILES: TableDefinition<&str, &[u8]> = TableDefinition::new("project_v1");
type Rows = BTreeMap<String, Row>;
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Row {
    hash: String,
    mtime: u64,
    attributes: Option<(FileStamp, u64, u64)>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    binding: String,
    position: Option<Position>,
    count: usize,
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

fn continuous(reply: &Interval) -> bool {
    reply.complete
        && !reply.epoch.trim().is_empty()
        && reply.epoch.len() <= 256
        && reply.to.checked_sub(reply.from) == Some(reply.events.len() as u64)
        && reply
            .events
            .iter()
            .enumerate()
            .all(|(i, e)| e.number == reply.from + i as u64 + 1)
}

fn under(paths: &BTreeSet<String>, key: &str) -> bool {
    paths.contains(key)
        || key
            .match_indices('/')
            .any(|(i, _)| paths.contains(&key[..i]))
}

fn touched(interval: Interval) -> BTreeSet<String> {
    let all: BTreeSet<_> = interval.events.into_iter().map(|e| e.path).collect();
    let mut paths = BTreeSet::new();
    for path in all {
        if !under(&paths, &path) {
            paths.insert(path);
        }
    }
    paths
}

/// Read-only commands must not even set the redb dirty flag. Copy under
/// redb's non-blocking file lock, then let redb open the private image.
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
    let len = backend.len().ok()?;
    if len > 256 * 1024 * 1024 {
        return None;
    }
    let image = InMemoryBackend::new();
    image.set_len(len).ok()?;
    let bytes = backend.read(0, len as usize).ok()?;
    image.write(0, &bytes).ok()?;
    builder.create_with_backend(image).ok()
}

fn load(db: &Database, binding: &str) -> Option<(Rows, Option<Position>)> {
    let read = db.begin_read().ok()?;
    let table = read.open_table(FILES).ok()?;
    let header: Header = serde_json::from_slice(table.get("").ok()??.value()).ok()?;
    if header.binding != binding {
        return None;
    }
    let mut rows = Rows::new();
    for item in table.iter().ok()? {
        let (key, value) = item.ok()?;
        let rel = key.value();
        if rel.is_empty() {
            continue;
        }
        if !safe(rel) {
            return None;
        }
        let row: Row = serde_json::from_slice(value.value()).ok()?;
        if row.hash.len() != 40 || !row.hash.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        rows.insert(rel.to_owned(), row);
    }
    (rows.len() == header.count).then_some((rows, header.position))
}

pub(crate) struct ProjectIndex {
    project: bool,
    pub query: Query,
    pub report: Analysis,
    path: Option<PathBuf>,
    write: bool,
    db: Option<Database>,
    rows: Rows,
    changes: Option<BTreeSet<String>>,
    checkpoint: Option<Position>,
}

impl ProjectIndex {
    pub fn open(context: &SourceSetContext, work: &Path, eligible: bool, write: bool) -> Self {
        Self::open_scoped(context, work, eligible, write, false)
    }

    pub fn open_scoped(
        context: &SourceSetContext,
        work: &Path,
        eligible: bool,
        write: bool,
        project: bool,
    ) -> Self {
        let _time = timing::detail("index.read");
        let (binding, reliable) = Self::binding(context, work, project);
        let path = (eligible && reliable).then(|| work.join(format!("source-{binding}.redb")));
        Self::load_index(context, binding, path, write, project)
    }

    fn binding(context: &SourceSetContext, work: &Path, project: bool) -> (String, bool) {
        let root = context.path();
        let id = filesystem_object_identity(root)
            .ok()
            .filter(|i| i.reliable());
        let canonical = root.canonicalize().ok();
        let binding = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    if project { "project-v1" } else { "v1" },
                    context.name(),
                    if project {
                        None
                    } else {
                        context.storage_identity()
                    },
                    if project {
                        Some(snapshot_path_identity(work))
                    } else {
                        context
                            .storage_path(work)
                            .map(|p| snapshot_path_identity(&p))
                    },
                    snapshot_path_identity(root),
                    canonical.as_deref().map(snapshot_path_identity),
                    &id,
                    context.is_project_root_designer(),
                    super::analyzer::runner_dirs_below(context, work),
                ))
                .expect("source binding contains only strings and identifiers")
            )
        );
        (binding, canonical.is_some() && id.is_some())
    }

    fn load_index(
        context: &SourceSetContext,
        binding: String,
        path: Option<PathBuf>,
        write: bool,
        project: bool,
    ) -> Self {
        let db = path.as_ref().and_then(|p| database(p, write));
        let loaded = db.as_ref().and_then(|d| load(d, &binding));
        let db = db.filter(|_| loaded.is_some());
        let (rows, position) = loaded.unwrap_or_default();
        let source_set = context.name().to_owned();
        Self {
            project,
            query: Query {
                binding: binding.clone(),
                source_set: source_set.clone(),
                position: position.clone(),
            },
            report: Analysis {
                binding,
                source_set,
                mode: Mode::Unavailable,
                stored: position,
                checked: None,
                hashed: 0,
                reused: 0,
            },
            path,
            write,
            db,
            rows,
            changes: None,
            checkpoint: None,
        }
    }

    pub fn available(&self) -> bool {
        self.write || self.db.is_some()
    }

    pub fn accept(&mut self, reply: Interval) -> Result<(), &'static str> {
        if reply.events.iter().any(|e| !safe(&e.path)) {
            return Err("Unsafe source history path");
        }
        if !continuous(&reply) {
            return Ok(());
        }
        let next = Position {
            epoch: reply.epoch.clone(),
            number: reply.to,
        };
        // A project cursor is shared by several bases. It may record an
        // observation, but does not prove the observer saw every write.
        if !self.project
            && self
                .query
                .position
                .as_ref()
                .is_some_and(|p| p.epoch == reply.epoch && p.number == reply.from)
        {
            self.changes = Some(touched(reply));
        }
        // Even on restart a successful independent walk can seed the new
        // epoch at the endpoint captured BEFORE the walk.
        self.checkpoint = Some(next);
        Ok(())
    }

    fn save(&self, rows: &Rows, retained: usize) -> Option<()> {
        let _time = timing::detail("index.write");
        let new_db;
        let db = if let Some(db) = &self.db {
            if rows == &self.rows && self.checkpoint == self.query.position {
                return Some(());
            }
            db
        } else {
            let path = self.path.as_ref()?;
            fs::create_dir_all(path.parent()?).ok()?;
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
                .ok()?;
            new_db = Database::builder().create_file(file).ok()?;
            &new_db
        };
        let tx = db.begin_write().ok()?;
        {
            let mut table = tx.open_table(FILES).ok()?;
            for path in self.rows.keys().filter(|p| !rows.contains_key(*p)) {
                table.remove(path.as_str()).ok()?;
            }
            for (path, row) in rows {
                if self.rows.get(path) != Some(row) {
                    table
                        .insert(path.as_str(), serde_json::to_vec(row).ok()?.as_slice())
                        .ok()?;
                }
            }
            let header = Header {
                binding: self.query.binding.clone(),
                position: self.checkpoint.clone(),
                count: rows.len() + retained,
            };
            table
                .insert("", serde_json::to_vec(&header).ok()?.as_slice())
                .ok()?;
        }
        tx.commit().ok()
    }

    pub(super) fn scan(
        &mut self,
        context: &SourceSetContext,
        excluded: &[PathBuf],
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<ScanSnapshot, ScanError> {
        let root = context.path();
        let scope = ScanScope::for_context(context);
        // The client may have been waiting for several seconds. A directory
        // replaced since the request must not inherit the previous cursor.
        if let Some(work) = self.path.as_deref().and_then(Path::parent) {
            if Self::binding(context, work, self.project).0 != self.query.binding {
                let scan = scanner::scan_in_scope(root, excluded, stop, scope)?;
                self.report.mode = Mode::Scan;
                self.report.hashed = scan.files.len();
                self.report.stored = None;
                return Ok(scan);
            }
        }
        let selective = match &self.changes {
            Some(paths) => scanner::list_changes(root, excluded, stop, scope, paths)?,
            None => None,
        };
        let delta = selective.is_some();
        let list = match selective {
            Some(list) => list,
            None => scanner::list_in_scope(root, excluded, stop, scope)?,
        };
        if list
            .files
            .iter()
            .any(|file| file.path != root.join(&file.rel_path) || !safe(&file.rel_path))
            || list
                .files
                .windows(2)
                .any(|pair| pair[0].rel_path == pair[1].rel_path)
        {
            self.report.mode = Mode::Scan;
            let scan = scanner::scan_in_scope(root, excluded, stop, scope)?;
            self.report.hashed = scan.files.len();
            return Ok(scan);
        }
        // Keep untouched rows in place. The transaction only compares
        // the old and new rows of the affected subtrees.
        let mut retained = Rows::new();
        if let Some(changes) = self.changes.as_ref().filter(|_| delta) {
            retained = std::mem::take(&mut self.rows);
            for path in changes {
                if let Some((key, row)) = retained.remove_entry(path) {
                    self.rows.insert(key, row);
                }
                let prefix = format!("{path}/");
                let keys = retained
                    .range(prefix.clone()..)
                    .take_while(|(key, _)| key.starts_with(&prefix))
                    .map(|(key, _)| key.clone())
                    .collect::<Vec<_>>();
                for key in keys {
                    if let Some(row) = retained.remove(&key) {
                        self.rows.insert(key, row);
                    }
                }
            }
        }
        let mut rows = Rows::new();
        let old = &self.rows;
        let started = list.scan_started_at;
        let hashed =
            scanner::hash_candidates(&list.files, scanner::hash_workers(), stop, &|path, stop| {
                let input = HashInput::open(path)?;
                let before = input.attributes();
                if !delta {
                    if let Some(((_, time), _, _)) = &before {
                        if time.precedes_scan(started) {
                            if let Some(row) = old
                                .get(&scanner::rel_path(root, path)?)
                                .filter(|r| r.attributes == before)
                            {
                                return Ok((row.hash.clone(), before, false));
                            }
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
            })?;
        for (candidate, (hash, attributes, read)) in list.files.into_iter().zip(hashed) {
            self.report.hashed += usize::from(read);
            rows.insert(
                candidate.rel_path,
                Row {
                    hash,
                    mtime: candidate.mtime_ns,
                    attributes,
                },
            );
        }
        if stop() {
            return Err(ScanError::Interrupted);
        }
        self.report.reused = retained.len() + rows.len() - self.report.hashed;
        self.report.mode = if delta {
            Mode::History
        } else if self.report.reused > 0 {
            Mode::Metadata
        } else {
            Mode::Scan
        };
        self.report.checked = self.checkpoint.clone();
        if self.write && !list.has_untracked_links && self.save(&rows, retained.len()).is_some() {
            self.report.stored = self.checkpoint.clone();
        }
        if retained.is_empty() {
            retained = rows;
        } else {
            retained.extend(rows);
        }
        let files = retained
            .into_iter()
            .map(|(rel_path, row)| HashedFile {
                path: root.join(&rel_path),
                rel_path,
                mtime_ns: row.mtime,
                hash: row.hash,
            })
            .collect();
        Ok(ScanSnapshot {
            scan_started_at: started,
            files,
            has_untracked_links: list.has_untracked_links,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::source_history::Event;
    use tempfile::tempdir;

    fn history(from: u64, paths: &[&str]) -> Interval {
        Interval {
            epoch: "one".into(),
            from,
            to: from + paths.len() as u64,
            complete: true,
            events: paths
                .iter()
                .enumerate()
                .map(|(index, path)| Event {
                    number: from + index as u64 + 1,
                    path: path.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn validates_every_event_before_collapsing_subtrees() {
        for path in [
            "../a",
            "C:/a",
            "a/b.",
            "a//b",
            "b/./e",
            "a\\b",
            "/a",
            "AUX",
            "NUL.txt",
            "a/COM1.bsl",
            "a:stream",
            "a\n",
        ] {
            assert!(!safe(path), "{path:?}");
        }
        let mut reply = history(42, &["dir/b", "dir2", "dir", "dir"]);
        assert!(continuous(&reply));
        reply.events[2].number = 44;
        assert!(!continuous(&reply));
        reply.events[2].number = 45;
        reply.complete = false;
        assert!(!continuous(&reply));
        assert_eq!(
            touched(reply),
            BTreeSet::from(["dir".to_owned(), "dir2".to_owned()])
        );
        assert!(continuous(&history(u64::MAX, &[])));
    }

    #[test]
    fn cancel_or_busy_index_never_advances_a_checkpoint() {
        let temp = tempdir().unwrap();
        let src = temp.path().join("src");
        let work = temp.path().join("work");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("Module.bsl"), "v1").unwrap();
        let context = SourceSetContext::new("main", src.clone(), "main");
        let mut initial = ProjectIndex::open(&context, &work, true, true);
        initial.accept(history(0, &[])).unwrap();
        initial.scan(&context, &[], &mut || false).unwrap();
        drop(initial);
        let mut writing = ProjectIndex::open(&context, &work, true, true);
        assert_eq!(writing.query.position.as_ref().unwrap().number, 0);
        fs::write(src.join("Module.bsl"), "v2").unwrap();
        writing.accept(history(0, &["Module.bsl"])).unwrap();
        let mut busy = ProjectIndex::open(&context, &work, true, false);
        assert!(busy.query.position.is_none());
        busy.scan(&context, &[], &mut || false).unwrap();
        assert_eq!(busy.report.hashed, 1);
        assert!(matches!(
            writing.scan(&context, &[], &mut || true),
            Err(ScanError::Interrupted)
        ));
        drop(writing);
        let read = ProjectIndex::open(&context, &work, true, false);
        assert_eq!(read.query.position.unwrap().number, 0);
    }

    #[cfg(unix)]
    #[test]
    fn non_roundtripping_paths_use_the_original_scan() {
        let temp = tempdir().unwrap();
        let src = temp.path().join("src");
        let work = temp.path().join("work");
        fs::create_dir_all(src.join("a")).unwrap();
        fs::write(src.join("a/b"), "one").unwrap();
        fs::write(src.join(r"a\b"), "two").unwrap();
        let context = SourceSetContext::new("main", src.clone(), "main");
        let mut index = ProjectIndex::open(&context, &work, true, true);
        index.accept(history(0, &[])).unwrap();
        let scan = index.scan(&context, &[], &mut || false).unwrap();
        assert_eq!(scan.files.len(), 2);
        assert!(scan.files.iter().any(|f| f.path == src.join(r"a\b")));
        assert!(!work.exists());
    }

    #[test]
    fn new_epoch_and_missing_numbers_force_a_walk() {
        let temp = tempdir().unwrap();
        let src = temp.path().join("src");
        let work = temp.path().join("work");
        fs::create_dir(&src).unwrap();
        let context = SourceSetContext::new("main", src.clone(), "main");
        let mut initial = ProjectIndex::open(&context, &work, true, true);
        initial.accept(history(0, &[])).unwrap();
        initial.scan(&context, &[], &mut || false).unwrap();
        drop(initial);
        fs::write(src.join("late.bsl"), "late").unwrap();
        let mut restart = history(0, &[]);
        restart.epoch = "another".into();
        for response in [restart, history(1, &[])] {
            let mut index = ProjectIndex::open(&context, &work, true, false);
            index.accept(response).unwrap();
            let view = index.scan(&context, &[], &mut || false).unwrap();
            assert_eq!(view.files.len(), 1);
            assert!(matches!(index.report.mode, Mode::Scan));
        }
    }
}
