use std::fs::{File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING};

use crate::support::path::{filesystem_object_identity, open_file_identity};

pub const TOOL_NAME: &str = "v8-runner";

pub fn is_known_tool_name(tool: &str) -> bool {
    tool == TOOL_NAME
}

#[cfg(test)]
thread_local! {
    #[cfg(windows)]
    pub(crate) static FIRST_DIR_RENAME_ERROR: std::cell::RefCell<Option<(PathBuf, Box<dyn FnOnce(Instant)>)>> =
        const { std::cell::RefCell::new(None) };
    /// Runs after moving the old directory and before publishing the stage.
    pub(crate) static AFTER_DIR_BACKUP_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static FAIL_NEXT_DIR_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_LOCK_WRITE_HOOK: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
    /// Runs between opening the system lock file and locking it.
    static TEST_SYSTEM_LOCK_OPENED_HOOK: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn run_system_lock_opened_hook() {
    TEST_SYSTEM_LOCK_OPENED_HOOK.with(|cell| {
        if let Some(hook) = cell.borrow().as_ref() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn run_system_lock_opened_hook() {}

/// Create a directory and all missing parents.
pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        std::fs::create_dir_all(path)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TempDirKind {
    Stage,
    Backup,
    /// Временная база раннера, в которой `make` собирает пакет из исходников.
    ThrowawayInfobase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TempDirMetadata {
    pub tool: String,
    pub kind: TempDirKind,
    pub run_id: String,
    pub target_path: PathBuf,
    pub target_identity: String,
    pub created_at: DateTime<Utc>,
    /// The replacement finished, so this backup holds an older state than the target had.
    /// A backup without the mark may be the only copy of the target.
    #[serde(default)]
    pub superseded: bool,
}

impl TempDirMetadata {
    pub(crate) fn identifies_stage(&self, run_id: &str, target: &Path, identity: &str) -> bool {
        is_known_tool_name(&self.tool)
            && self.kind == TempDirKind::Stage
            && !self.superseded
            && self.target_path == target
            && self.target_identity == identity
            && self.run_id == run_id
    }

    /// The previous tree of a finished replacement: marked once the new tree took its place.
    pub fn is_superseded_backup(&self) -> bool {
        matches!(self.kind, TempDirKind::Backup) && self.superseded
    }

    fn identifies_superseded_backup(&self, path: &Path) -> bool {
        self.is_superseded_backup()
            && is_known_tool_name(&self.tool)
            && parent_dir(path).is_some()
            && parent_dir(path) == parent_dir(&self.target_path)
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(&format!("-{}", self.run_id)))
    }
}

/// The file handle holds the lock until it closes, after removal of its own name.
#[derive(Debug)]
pub struct AdvisoryLockGuard {
    file: File,
    path: PathBuf,
}

impl Drop for AdvisoryLockGuard {
    fn drop(&mut self) {
        if file_still_named_by(&self.file, &self.path).unwrap_or(false) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[derive(Debug)]
pub struct ReplaceDirOutcome {
    pub cleanup_warning: Option<String>,
}

/// A finished directory replacement whose previous tree may still be on disk.
#[derive(Debug)]
#[must_use = "the previous tree stays on disk until it is removed"]
pub struct SwappedDir {
    /// The previous tree, marked superseded and not yet removed; `None` when there was no
    /// previous tree or when it was removed in place because the mark could not be written.
    pub backup: Option<SupersededBackup>,
    pub cleanup_warning: Option<String>,
}

/// The previous tree of a finished directory replacement. Its metadata carries the
/// `superseded` mark, so whatever a removal leaves behind never passes for the only copy and
/// the orphan cleanup of the next command removes it at any age.
#[derive(Debug)]
#[must_use = "the previous tree stays on disk until it is removed"]
pub struct SupersededBackup {
    dir: PathBuf,
}

const BACKUP_IGNORE: &str = ".gitignore";
const BACKUP_IGNORE_HEADER: &[u8] = b"*\n# v8-runner superseded backup: ";

impl SupersededBackup {
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Keep Git's ignore rule and the recovery marker in one file until the old tree is empty.
    pub fn hide_from_git(&self) -> std::io::Result<()> {
        let sidecar = metadata_sidecar_path(&self.dir);
        let raw = std::fs::read(&sidecar)?;
        let metadata = decode_temp_dir_metadata(&raw)?;
        if !metadata.is_superseded_backup() {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "only a completed replacement can hide its backup",
            ));
        }
        Self::write_ignore(&self.dir, &metadata)?;
        std::fs::remove_file(sidecar)
    }

    /// A duplicate stage must never be a recovery candidate, even if the
    /// process stops at the rename. Install the final marker before moving it.
    pub(crate) fn from_duplicate_stage(
        stage: &Path,
        prefix: &str,
        mut marker: TempDirMetadata,
    ) -> std::io::Result<Self> {
        let parent = parent_dir(&marker.target_path)
            .ok_or_else(|| std::io::Error::other("missing target parent"))?;
        let dir = parent.join(format!("{prefix}-{}", marker.run_id));
        for path in [&dir, &metadata_sidecar_path(&dir)] {
            match std::fs::symlink_metadata(path) {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
                Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
            }
        }
        marker.kind = TempDirKind::Backup;
        marker.superseded = true;
        Self::write_ignore(stage, &marker)?;
        publish_new_dir(stage, &dir)?;
        Ok(Self { dir })
    }

    fn write_ignore(dir: &Path, metadata: &TempDirMetadata) -> std::io::Result<()> {
        let mut ignore = tempfile::NamedTempFile::new_in(dir)?;
        ignore.write_all(BACKUP_IGNORE_HEADER)?;
        serde_json::to_writer(&mut ignore, metadata).map_err(std::io::Error::other)?;
        ignore.write_all(b"\n")?;
        ignore.as_file().sync_all()?;
        // Replace the entry itself, which can be a link in the previous tree.
        ignore.persist(dir.join(BACKUP_IGNORE))?;
        best_effort_fsync_dir(dir)
    }

    /// Removes the tree, then its metadata. The text returned is a warning for the answer.
    pub fn remove(self) -> Option<String> {
        remove_backup_tree(&self.dir)
    }
}

#[derive(Debug)]
pub struct ReplaceFileOutcome {
    pub cleanup_warning: Option<String>,
    pub previous_target_present: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceFileFailureState {
    Unchanged,
    Restored,
    Uncertain,
}

#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct ReplaceFileError {
    #[source]
    pub source: std::io::Error,
    pub target_state: ReplaceFileFailureState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplaceFileTestPoint {
    PublishStage,
    RestoreBackup,
}

/// Тестовый шов, вклинивающийся в замену файла в названной точке.
#[cfg(test)]
type ReplaceFileTestHook = Box<dyn Fn(ReplaceFileTestPoint) -> std::io::Result<()>>;

#[cfg(test)]
thread_local! {
    static REPLACE_FILE_TEST_HOOK: std::cell::RefCell<Option<ReplaceFileTestHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_replace_file_test_hook(point: ReplaceFileTestPoint) -> std::io::Result<()> {
    REPLACE_FILE_TEST_HOOK.with(|hook| match hook.borrow().as_ref() {
        Some(hook) => hook(point),
        None => Ok(()),
    })
}

#[cfg(not(test))]
fn run_replace_file_test_hook(_point: ReplaceFileTestPoint) -> std::io::Result<()> {
    Ok(())
}

impl ReplaceFileError {
    fn new(source: std::io::Error, target_state: ReplaceFileFailureState) -> Self {
        Self {
            source,
            target_state,
        }
    }
}

/// How long a blocking acquisition keeps waiting while the system file only stays
/// pending removal. A removal is pending while some process — a former holder, an
/// antivirus or an indexer — still has the removed file open, which passes; an access
/// denial that outlasts this window is taken as a real one and reported.
const PENDING_REMOVAL_WAIT: Duration = Duration::from_secs(30);

/// Takes the lock, waiting while another holder keeps it.
pub fn acquire_advisory_lock(path: &Path) -> std::io::Result<AdvisoryLockGuard> {
    let mut pending_since: Option<Instant> = None;
    loop {
        match try_acquire_advisory_lock(path) {
            Ok(guard) => return Ok(guard),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                if is_system_lock_pending_removal(&error) {
                    let since = *pending_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= PENDING_REMOVAL_WAIT {
                        return Err(pending_removal_access_error(error));
                    }
                } else {
                    pending_since = None;
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Takes the lock or reports `WouldBlock` when another holder keeps it.
///
/// Does not wait for another holder, but may pause briefly: when a former holder has
/// just removed the system file, the name is opened again, and on Windows a removal
/// still pending is waited out for up to about a second before the lock is reported
/// busy.
pub fn try_acquire_advisory_lock(path: &Path) -> std::io::Result<AdvisoryLockGuard> {
    try_acquire_lock_with_metadata(
        path,
        &serde_json::json!({
            "tool": TOOL_NAME,
            "pid": std::process::id(),
            "created_at": Utc::now(),
        }),
    )
}

pub(crate) fn try_acquire_lock_with_metadata(
    path: &Path,
    metadata: &impl Serialize,
) -> std::io::Result<AdvisoryLockGuard> {
    ensure_dir(parent_dir(path).unwrap_or_else(|| Path::new(".")))?;
    let file = lock_named_system_file(path)?;
    // Truncation through a hard link would overwrite another file.
    if !crate::support::path::single_link(&file)? {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "lock file has multiple links",
        ));
    }
    let mut guard = AdvisoryLockGuard {
        file,
        path: path.to_owned(),
    };
    // A previous holder's record must be gone before we can run. An incomplete
    // new record leaves contenders with the generic busy message.
    guard.file.set_len(0)?;
    let mut record = vec![b' '];
    if let Err(error) = serde_json::to_writer(&mut record, metadata)
        .map_err(std::io::Error::from)
        .and_then(|()| write_advisory_lock_metadata(&mut guard.file, &record))
    {
        tracing::warn!(path = %path.display(), %error, "could not write lock diagnostics");
    }
    Ok(guard)
}

#[cfg(not(windows))]
fn try_lock_file(file: &File, path: &Path) -> std::io::Result<()> {
    file.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => lock_already_held(path),
        std::fs::TryLockError::Error(error) => error,
    })
}

#[cfg(windows)]
fn try_lock_file(file: &File, path: &Path) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::ERROR_LOCK_VIOLATION,
        Storage::FileSystem::{LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY},
        System::IO::OVERLAPPED,
    };

    // File::try_lock would also prevent contenders from reading the JSON after byte 0.
    let mut offset = OVERLAPPED::default();
    // SAFETY: the handle is synchronous, and both it and the offset live through the call.
    let locked = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut offset,
        )
    };
    if locked != 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Err(lock_already_held(path))
    } else {
        Err(error)
    }
}

/// How many times acquisition reopens the system file before it reports the error.
/// A reopen is needed when a previous holder removed the file between this process
/// opening it and locking it, or, on Windows, while that removal is still pending.
/// Together with the pause this bounds one attempt at about a second.
const SYSTEM_LOCK_REOPEN_ATTEMPTS: u32 = 200;
const SYSTEM_LOCK_REOPEN_PAUSE: Duration = Duration::from_millis(5);

/// Locks the file currently named `path`. The holder removes that file before
/// releasing it, so a lock taken on a handle opened earlier may belong to a file that
/// no longer has the name; such a lock is dropped and the name is opened again.
fn lock_named_system_file(path: &Path) -> std::io::Result<File> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let retry_allowed = attempt < SYSTEM_LOCK_REOPEN_ATTEMPTS;
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        let file = match open_regular_file_without_following_leaf(&mut options, path) {
            Ok(file) => file,
            Err(error) if is_pending_removal(&error) => {
                // Windows also denies a file open when the name is a directory.
                // Only a confirmed directory rules out a pending file removal.
                #[cfg(windows)]
                if error.raw_os_error() == i32::try_from(ERROR_ACCESS_DENIED).ok()
                    && std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
                {
                    return Err(std::io::Error::new(
                        ErrorKind::IsADirectory,
                        format!("system lock path is a directory: {}", path.display()),
                    ));
                }
                if !retry_allowed {
                    return Err(system_lock_pending_removal(path, error));
                }
                thread::sleep(SYSTEM_LOCK_REOPEN_PAUSE);
                continue;
            }
            Err(error) => return Err(error),
        };
        run_system_lock_opened_hook();
        try_lock_file(&file, path)?;
        if file_still_named_by(&file, path)? {
            return Ok(file);
        }
        if !retry_allowed {
            return Err(lock_already_held(path));
        }
    }
}

pub(crate) fn is_plain_filesystem_entry(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !metadata.file_type().is_symlink()
    }
}

/// Do not open a leaf link or a special file as a regular file. The caller
/// chooses the directory and is responsible for its ownership.
pub(crate) fn open_regular_file_without_following_leaf(
    options: &mut OpenOptions,
    path: &Path,
) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !is_plain_filesystem_entry(&metadata) {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!("not a regular file: {}", path.display()),
        ));
    }
    Ok(file)
}

/// Whether `path` still names the file `file` was opened from. A missing name, or on
/// Windows a name whose removal is still pending, does not.
fn file_still_named_by(file: &File, path: &Path) -> std::io::Result<bool> {
    let held = open_file_identity(file)?;
    match filesystem_object_identity(path) {
        Ok(named) => Ok(named == held),
        Err(error) if error.kind() == ErrorKind::NotFound || is_pending_removal(&error) => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// On Windows a removed file keeps its name until the last handle closes, and opening
/// that name fails with access denied or delete pending. Elsewhere a removed name is
/// simply gone.
///
/// An access denial from missing rights carries the same code and cannot be told
/// apart here; the reopen attempts and [`PENDING_REMOVAL_WAIT`] bound how long it is
/// taken for a pending removal.
#[cfg(windows)]
fn is_pending_removal(error: &std::io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| {
        [ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING]
            .into_iter()
            .any(|pending| i32::try_from(pending) == Ok(code))
    })
}

#[cfg(not(windows))]
fn is_pending_removal(_error: &std::io::Error) -> bool {
    false
}

/// The system file stayed pending removal through every reopen. To a caller this is a
/// busy lock; the original denial is kept as the source.
#[derive(Debug, thiserror::Error)]
#[error("lock is already held: {} (its file is still pending removal: {source})", path.display())]
struct SystemLockPendingRemoval {
    path: PathBuf,
    #[source]
    source: std::io::Error,
}

fn system_lock_pending_removal(path: &Path, source: std::io::Error) -> std::io::Error {
    std::io::Error::new(
        ErrorKind::WouldBlock,
        SystemLockPendingRemoval {
            path: path.to_path_buf(),
            source,
        },
    )
}

pub(crate) fn is_system_lock_pending_removal(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<SystemLockPendingRemoval>())
}

/// Gives back the access denial behind a pending removal that never ended.
fn pending_removal_access_error(error: std::io::Error) -> std::io::Error {
    let kind = error.kind();
    match error.into_inner() {
        Some(inner) => match inner.downcast::<SystemLockPendingRemoval>() {
            Ok(pending) => pending.source,
            Err(inner) => std::io::Error::new(kind, inner),
        },
        None => std::io::Error::from(kind),
    }
}

fn lock_already_held(path: &Path) -> std::io::Error {
    std::io::Error::new(
        ErrorKind::WouldBlock,
        format!("lock is already held: {}", path.display()),
    )
}

/// Читает журнал платформы, сам определяя кодировку.
///
/// 1С пишет `/Out` и `--file` не всегда в UTF-8: на русской Windows это обычно cp1251,
/// а с отметкой порядка байтов — UTF-16. `read_to_string` на таком файле отдаёт
/// `InvalidData`, замечания инструмента пропадают, и проверка выглядит чистой.
///
/// Порядок разбора: отметка порядка байтов важнее содержимого, потому что она
/// однозначна; дальше пробуется UTF-8, потому что он самопроверяемый — случайный
/// cp1251-текст почти никогда не складывается в корректную последовательность; и лишь
/// в остатке текст читается как cp1251, где допустим любой байт и ошибиться уже нельзя.
pub fn read_platform_log(path: &Path) -> std::io::Result<String> {
    decode_platform_log(&std::fs::read(path)?)
}

/// Слова платформы как улика для человека: без BOM, непустые строки через «; ». Улика ничего
/// не решает — её никто не читает обратно (`DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES`).
pub fn evidence_lines(text: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    (!lines.is_empty()).then(|| lines.join("; "))
}

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
const UTF16LE_BOM: &[u8] = &[0xFF, 0xFE];
const UTF16BE_BOM: &[u8] = &[0xFE, 0xFF];

fn decode_platform_log(bytes: &[u8]) -> std::io::Result<String> {
    if let Some(rest) = bytes.strip_prefix(UTF16LE_BOM) {
        return decode_utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(UTF16BE_BOM) {
        return decode_utf16(rest, u16::from_be_bytes);
    }
    let bytes = bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_owned()),
        Err(_) => Ok(decode_cp1251(bytes)),
    }
}

fn decode_utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> std::io::Result<String> {
    if !bytes.len().is_multiple_of(2) {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "utf-16 log has an odd number of bytes",
        ));
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| unit(*pair))
        .collect();
    String::from_utf16(&units)
        .map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error.to_string()))
}

/// Верхняя половина cp1251: младшие 128 позиций совпадают с ASCII.
const CP1251_HIGH: [char; 128] = [
    'Ђ', 'Ѓ', '‚', 'ѓ', '„', '…', '†', '‡', '€', '‰', 'Љ', '‹', 'Њ', 'Ќ', 'Ћ', 'Џ', 'ђ', '‘', '’',
    '“', '”', '•', '–', '—', '\u{98}', '™', 'љ', '›', 'њ', 'ќ', 'ћ', 'џ', '\u{a0}', 'Ў', 'ў', 'Ј',
    '¤', 'Ґ', '¦', '§', 'Ё', '©', 'Є', '«', '¬', '\u{ad}', '®', 'Ї', '°', '±', 'І', 'і', 'ґ', 'µ',
    '¶', '·', 'ё', '№', 'є', '»', 'ј', 'Ѕ', 'ѕ', 'ї', 'А', 'Б', 'В', 'Г', 'Д', 'Е', 'Ж', 'З', 'И',
    'Й', 'К', 'Л', 'М', 'Н', 'О', 'П', 'Р', 'С', 'Т', 'У', 'Ф', 'Х', 'Ц', 'Ч', 'Ш', 'Щ', 'Ъ', 'Ы',
    'Ь', 'Э', 'Ю', 'Я', 'а', 'б', 'в', 'г', 'д', 'е', 'ж', 'з', 'и', 'й', 'к', 'л', 'м', 'н', 'о',
    'п', 'р', 'с', 'т', 'у', 'ф', 'х', 'ц', 'ч', 'ш', 'щ', 'ъ', 'ы', 'ь', 'э', 'ю', 'я',
];

fn decode_cp1251(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| match *byte {
            ascii @ 0x00..=0x7F => ascii as char,
            high => CP1251_HIGH[usize::from(high - 0x80)],
        })
        .collect()
}

pub(crate) fn read_advisory_lock_metadata<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> std::io::Result<T> {
    const MAX_LOCK_METADATA_BYTES: u64 = 64 * 1024;
    let mut file = open_regular_file_without_following_leaf(OpenOptions::new().read(true), path)?;
    file.seek(SeekFrom::Start(1))?;
    let mut raw = Vec::new();
    file.take(MAX_LOCK_METADATA_BYTES + 1)
        .read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_LOCK_METADATA_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "lock metadata exceeds size limit",
        ));
    }
    serde_json::from_slice(&raw).map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error))
}

#[cfg(not(test))]
fn write_advisory_lock_metadata(file: &mut File, encoded: &[u8]) -> std::io::Result<()> {
    file.write_all(encoded)
}

#[cfg(test)]
fn write_advisory_lock_metadata(file: &mut File, encoded: &[u8]) -> std::io::Result<()> {
    let has_hook = TEST_LOCK_WRITE_HOOK.with(|cell| cell.borrow().is_some());
    if has_hook && !encoded.is_empty() {
        file.write_all(&encoded[..1])?;
        TEST_LOCK_WRITE_HOOK.with(|cell| {
            if let Some(hook) = cell.borrow().as_ref() {
                hook();
            }
        });
        file.write_all(&encoded[1..])
    } else {
        file.write_all(encoded)
    }
}

#[cfg(test)]
fn try_acquire_advisory_lock_with_hook<F>(
    path: &Path,
    publish_hook: F,
) -> std::io::Result<AdvisoryLockGuard>
where
    F: Fn() + 'static,
{
    TEST_LOCK_WRITE_HOOK.with(|cell| {
        *cell.borrow_mut() = Some(Box::new(publish_hook));
    });
    let result = try_acquire_advisory_lock(path);
    TEST_LOCK_WRITE_HOOK.with(|cell| {
        *cell.borrow_mut() = None;
    });
    result
}

/// Каталог, в котором лежит `path`. У голого относительного имени (`Deploy`) родитель —
/// пустой путь, то есть текущий каталог (#443): его нельзя открыть, а `"."` можно. `None` —
/// у корня и у пустого пути.
pub fn parent_dir(path: &Path) -> Option<&Path> {
    path.parent().map(|parent| {
        if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        }
    })
}

pub fn best_effort_fsync_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_DIR_SYNC.with(|fail| fail.replace(false)) {
        return Err(std::io::Error::other("injected directory sync failure"));
    }

    #[cfg(unix)]
    {
        // Родитель голого относительного пути (`Deploy`) — пустой путь, то есть текущий
        // каталог (#443).
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        let dir = File::open(path)?;

        // SAFETY: `dir` owns a valid file descriptor for the duration of the call,
        // and `fsync` does not retain it. The return code is checked below.
        unsafe {
            let rc = libc::fsync(std::os::fd::AsRawFd::as_raw_fd(&dir));
            if rc == 0 {
                return Ok(());
            }

            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINVAL) {
                return Ok(());
            }
            Err(error)
        }
    }

    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Suffix of the temporary file [`write_file_atomically`] creates next to its target:
/// `<имя цели>.candidate-<случайное>`. A file left by a killed process keeps this name.
pub const ATOMIC_WRITE_CANDIDATE_SUFFIX: &str = ".candidate-";

/// Contents of a file, or `None` when there is no such file.
pub fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Temporary file next to `path`, named `<имя цели>.candidate-<случайное>`: one left by a
/// killed process keeps the target's name, and whoever owns the target can find and remove
/// it. The only place that creates such files.
fn candidate_next_to(
    path: &Path,
    permissions: Option<std::fs::Permissions>,
) -> std::io::Result<tempfile::NamedTempFile> {
    let invalid = |what: &str| {
        std::io::Error::new(
            ErrorKind::InvalidInput,
            format!("path has no {what}: {}", path.display()),
        )
    };
    let parent = parent_dir(path).ok_or_else(|| invalid("parent"))?;
    let mut prefix = path
        .file_name()
        .ok_or_else(|| invalid("file name"))?
        .to_os_string();
    prefix.push(ATOMIC_WRITE_CANDIDATE_SUFFIX);
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix);
    if let Some(permissions) = permissions {
        builder.permissions(permissions);
    }
    builder.tempfile_in(parent)
}

/// Replace `path` with what `fill` writes, so a reader sees the previous file or the new
/// one whole. The replacement keeps the permissions of the file it replaces; a new file
/// gets the ordinary mode of a created file (`0o666` less the umask).
pub fn write_file_atomically(
    path: &Path,
    fill: impl FnOnce(&mut File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let previous = match std::fs::metadata(path) {
        Ok(previous) => Some(previous.permissions()),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut candidate = candidate_next_to(path, new_file_permissions())?;
    if let Some(previous) = previous {
        candidate.as_file().set_permissions(previous)?;
    }
    fill(candidate.as_file_mut())?;
    candidate.as_file().sync_all()?;
    candidate.persist(path).map_err(|error| error.error)?;
    if let Some(parent) = parent_dir(path) {
        let _ = best_effort_fsync_dir(parent);
    }
    Ok(())
}

/// Create `path` with what `fill` writes unless it already exists: a reader sees no file or
/// the whole one, and of two writers racing for the same path only one publishes. Answers
/// `false` when the path existed and was left as it was. A new file is owner-only (`0o600`)
/// on Unix and takes its directory's inherited access elsewhere. Takes no lock, so a caller
/// may hold any.
pub fn create_file_once(
    path: &Path,
    fill: impl FnOnce(&mut File) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        Some(std::fs::Permissions::from_mode(0o600))
    };
    #[cfg(not(unix))]
    let permissions = None;
    let mut candidate = candidate_next_to(path, permissions)?;
    fill(candidate.as_file_mut())?;
    candidate.as_file().sync_all()?;
    match candidate.persist_noclobber(path) {
        Ok(_) => {
            if let Some(parent) = parent_dir(path) {
                let _ = best_effort_fsync_dir(parent);
            }
            Ok(true)
        }
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error.error),
    }
}

/// The mode `File::create` would give, so the umask applies; other systems keep defaults.
fn new_file_permissions() -> Option<std::fs::Permissions> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(std::fs::Permissions::from_mode(0o666))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn backup_file_cleanup_warning(path: &Path, error: &std::io::Error) -> String {
    format!("failed to remove backup file '{}': {error}", path.display())
}

pub fn publish_file_atomically(
    temp_path: &Path,
    destination_path: &Path,
) -> std::io::Result<Option<String>> {
    publish_file_atomically_impl(
        temp_path,
        destination_path,
        &|from, to| std::fs::rename(from, to),
        &|path| remove_path_if_exists(path),
    )
}

fn publish_file_atomically_impl(
    temp_path: &Path,
    destination_path: &Path,
    rename: &dyn for<'a, 'b> Fn(&'a Path, &'b Path) -> std::io::Result<()>,
    cleanup: &dyn Fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<Option<String>> {
    if !destination_path.exists() {
        return rename(temp_path, destination_path).map(|()| None);
    }

    let parent = parent_dir(destination_path).ok_or_else(|| {
        std::io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "destination path has no parent: {}",
                destination_path.display()
            ),
        )
    })?;
    let backup_path = parent.join(format!(
        ".{}.backup-{}",
        destination_path
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| "artifact".to_owned()),
        Uuid::new_v4()
    ));

    rename(destination_path, &backup_path)?;
    let publish_result = rename(temp_path, destination_path);
    match publish_result {
        Ok(()) => Ok(cleanup(&backup_path)
            .err()
            .map(|error| backup_file_cleanup_warning(&backup_path, &error))),
        Err(error) => {
            let rollback_result = rename(&backup_path, destination_path);
            match rollback_result {
                Ok(()) => Err(error),
                Err(rollback_error) => Err(std::io::Error::new(
                    error.kind(),
                    format!(
                        "failed to publish '{}' atomically: {error}; rollback failed: {rollback_error}",
                        destination_path.display()
                    ),
                )),
            }
        }
    }
}

pub fn metadata_sidecar_path(dir: &Path) -> PathBuf {
    let file_name = dir
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "temp-dir".to_owned());
    parent_dir(dir)
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{file_name}.meta.json"))
}

pub fn write_temp_dir_metadata(
    dir: &Path,
    kind: TempDirKind,
    run_id: &str,
    target_path: &Path,
    target_identity: &str,
) -> std::io::Result<()> {
    std::fs::write(
        metadata_sidecar_path(dir),
        encode_temp_dir_metadata(kind, run_id, target_path, target_identity)?,
    )
}

fn encode_temp_dir_metadata(
    kind: TempDirKind,
    run_id: &str,
    target_path: &Path,
    target_identity: &str,
) -> std::io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(&TempDirMetadata {
        tool: TOOL_NAME.to_owned(),
        kind,
        run_id: run_id.to_owned(),
        target_path: target_path.to_path_buf(),
        target_identity: target_identity.to_owned(),
        created_at: Utc::now(),
        superseded: false,
    })
    .map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error))
}

fn reserve_directory_backup(
    backup: &Path,
    run_id: &str,
    target: &Path,
    target_identity: &str,
) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(backup) {
        Ok(_) => {
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                format!("backup path '{}' already exists", backup.display()),
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(std::io::Error::new(
                error.kind(),
                format!(
                    "failed to inspect backup path '{}': {error}",
                    backup.display()
                ),
            ));
        }
    }
    let bytes = encode_temp_dir_metadata(TempDirKind::Backup, run_id, target, target_identity)?;
    let sidecar = metadata_sidecar_path(backup);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&sidecar)
        .map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!(
                    "failed to create backup marker '{}': {error}",
                    sidecar.display()
                ),
            )
        })?;
    let written = file.write_all(&bytes);
    drop(file);
    if let Err(error) = written {
        let _ = std::fs::remove_file(&sidecar);
        return Err(std::io::Error::new(
            error.kind(),
            format!(
                "failed to write backup marker '{}': {error}",
                sidecar.display()
            ),
        ));
    }
    Ok(sidecar)
}

fn mark_backup_superseded(backup: &Path) -> std::io::Result<()> {
    let mut metadata = read_temp_dir_metadata(backup)?;
    metadata.superseded = true;
    std::fs::write(
        metadata_sidecar_path(backup),
        serde_json::to_vec_pretty(&metadata)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?,
    )
}

pub fn read_temp_dir_metadata(dir: &Path) -> std::io::Result<TempDirMetadata> {
    let missing = match std::fs::read(metadata_sidecar_path(dir)) {
        Ok(raw) => return decode_temp_dir_metadata(&raw),
        Err(error) if error.kind() == ErrorKind::NotFound => error,
        Err(error) => return Err(error),
    };
    let ignore = dir.join(BACKUP_IGNORE);
    if !std::fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir())
        || !std::fs::symlink_metadata(&ignore).is_ok_and(|metadata| metadata.is_file())
    {
        return Err(missing);
    }
    let raw = std::fs::read(ignore)?;
    let Some(marker) = raw.strip_prefix(BACKUP_IGNORE_HEADER) else {
        return Err(missing);
    };
    let metadata = decode_temp_dir_metadata(marker)?;
    if !metadata.identifies_superseded_backup(dir) {
        return Err(missing);
    }
    Ok(metadata)
}

fn decode_temp_dir_metadata(raw: &[u8]) -> std::io::Result<TempDirMetadata> {
    serde_json::from_slice(raw).map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error))
}

/// Copy a directory tree into `destination`, creating it; existing files are overwritten.
pub fn copy_dir_recursively(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(destination)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursively(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Move a file: a rename when the filesystem allows it, a copy and removal otherwise.
pub fn move_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    if std::fs::rename(source, destination).is_ok() {
        return Ok(());
    }
    std::fs::copy(source, destination)?;
    std::fs::remove_file(source)
}

/// Move a directory: a rename when the filesystem allows it, a copy and removal otherwise.
pub fn move_dir(source: &Path, destination: &Path) -> std::io::Result<()> {
    if std::fs::rename(source, destination).is_ok() {
        return Ok(());
    }
    copy_dir_recursively(source, destination)?;
    std::fs::remove_dir_all(source)
}

/// Threads past this many gave no faster removal on the measured disks, as with reading (#556).
const MAX_REMOVAL_WORKERS: usize = 8;

/// Remove a directory tree with several threads, links removed and never followed.
///
/// A dump holds tens of thousands of files, and removing the replaced one in a single thread
/// took most of a full pull's publication (#571). The threads only unlink files and drop what
/// they cannot; the sequential [`remove_path_if_exists`] then removes the emptied directories
/// and whatever is left, so a failure is reported exactly as a sequential removal reports it.
pub fn remove_tree_in_parallel(path: &Path) -> std::io::Result<()> {
    let is_real_dir = std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink());
    if is_real_dir {
        pre_unlink_files(path, None);
    }
    remove_path_if_exists(path)
}

/// Best-effort parallel pass. Each worker takes directories from the same queue.
fn pre_unlink_files(root: &Path, retained_at_root: Option<&str>) {
    let workers = thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(MAX_REMOVAL_WORKERS);
    if workers <= 1 {
        return;
    }
    use std::sync::{Condvar, Mutex, PoisonError};

    struct Queue {
        pending: Vec<PathBuf>,
        busy: usize,
    }

    /// Hands a directory's subdirectories back and releases the worker even when the walk of
    /// that directory panics, so the other workers never wait for it forever.
    struct Taken<'a> {
        queue: &'a Mutex<Queue>,
        changed: &'a Condvar,
        subdirs: Vec<PathBuf>,
    }

    impl Drop for Taken<'_> {
        fn drop(&mut self) {
            let mut state = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            state.pending.append(&mut self.subdirs);
            state.busy -= 1;
            self.changed.notify_all();
        }
    }

    let queue = Mutex::new(Queue {
        pending: vec![root.to_path_buf()],
        busy: 0,
    });
    let changed = Condvar::new();
    let work = || loop {
        let dir = {
            let mut state = queue.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(dir) = state.pending.pop() {
                    state.busy += 1;
                    break dir;
                }
                if state.busy == 0 {
                    return;
                }
                state = changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let mut taken = Taken {
            queue: &queue,
            changed: &changed,
            subdirs: Vec::new(),
        };
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if dir == root && retained_at_root.is_some_and(|name| entry.file_name() == name) {
                    continue;
                }
                match entry.file_type() {
                    // A link, a junction included, is not a directory here: it is unlinked,
                    // or left for the sequential pass, and never entered.
                    Ok(kind) if kind.is_dir() => taken.subdirs.push(entry.path()),
                    Ok(_) => {
                        let _ = std::fs::remove_file(entry.path());
                    }
                    Err(_) => {}
                }
            }
        }
    };
    thread::scope(|scope| {
        for _ in 0..workers {
            // A thread the system refuses is simply not there; the pre-pass is best effort and
            // the sequential removal after it does the rest.
            if thread::Builder::new()
                .name("tree-removal".to_owned())
                .spawn_scoped(scope, work)
                .is_err()
            {
                break;
            }
        }
    });
}

pub fn remove_path_if_exists(path: &Path) -> std::io::Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() {
        remove_link(path)
    } else if metadata.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// A link to a directory is removed as a file or as a directory, depending on how Windows made
/// it. A junction also counts as a link here. The directory it points to stays untouched.
pub fn remove_link(link: &Path) -> std::io::Result<()> {
    std::fs::remove_file(link).or_else(|_| std::fs::remove_dir(link))
}

/// Publishes a prepared directory by a single, same-filesystem rename. An occupied target,
/// including an empty directory, causes the rename to fail without consuming the stage.
pub fn publish_new_dir(staging_dir: &Path, target_dir: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

        let wide_path = |path: &Path| -> std::io::Result<Vec<u16>> {
            let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
            if units.contains(&0) {
                return Err(ErrorKind::InvalidInput.into());
            }
            units.push(0);
            Ok(units)
        };
        let from = wide_path(staging_dir)?;
        let to = wide_path(target_dir)?;
        // SAFETY: both buffers remain NUL-terminated and live through the call.
        // Zero flags request a rename without replacing or copying across volumes.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let from = CString::new(staging_dir.as_os_str().as_bytes())?;
        let to = CString::new(target_dir.as_os_str().as_bytes())?;
        #[cfg(target_os = "linux")]
        // SAFETY: the kernel receives two live C strings and valid directory sentinels.
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(target_os = "macos")]
        // SAFETY: both C strings remain live through the exclusive rename.
        let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        if result == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (staging_dir, target_dir);
        Err(ErrorKind::Unsupported.into())
    }
}

pub fn replace_dir_atomically(
    staging_dir: &Path,
    target_dir: &Path,
    run_id: &str,
    target_identity: &str,
    backup_prefix: &str,
) -> std::io::Result<ReplaceDirOutcome> {
    let swapped = swap_dir_atomically(
        staging_dir,
        target_dir,
        run_id,
        target_identity,
        backup_prefix,
    )?;
    let removal_warning = swapped.backup.and_then(SupersededBackup::remove);
    let warnings: Vec<String> = swapped
        .cleanup_warning
        .into_iter()
        .chain(removal_warning)
        .collect();
    Ok(ReplaceDirOutcome {
        cleanup_warning: (!warnings.is_empty()).then(|| warnings.join("; ")),
    })
}

/// Puts `staging_dir` in place of `target_dir` and leaves the previous tree, marked
/// superseded, for the caller to remove: now or in the background. Until the swap is done the
/// backup is the only copy of the target, and a failure puts it back.
pub fn swap_dir_atomically(
    staging_dir: &Path,
    target_dir: &Path,
    run_id: &str,
    target_identity: &str,
    backup_prefix: &str,
) -> std::io::Result<SwappedDir> {
    swap_dir_with_recheck(
        staging_dir,
        target_dir,
        run_id,
        target_identity,
        backup_prefix,
        DIRECTORY_RENAME_WAIT,
        None,
    )
    .map_err(|error| error.into_error(|io| io))
}

pub const DIRECTORY_RENAME_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug)]
pub enum DirectorySwapError<E> {
    Filesystem(std::io::Error),
    Recheck(E),
}

impl<E> From<std::io::Error> for DirectorySwapError<E> {
    fn from(error: std::io::Error) -> Self {
        Self::Filesystem(error)
    }
}

impl<E> DirectorySwapError<E> {
    pub fn into_error(self, filesystem: impl FnOnce(std::io::Error) -> E) -> E {
        match self {
            Self::Filesystem(error) => filesystem(error),
            Self::Recheck(error) => error,
        }
    }
}

pub fn swap_dir_with_recheck<E>(
    staging_dir: &Path,
    target_dir: &Path,
    run_id: &str,
    target_identity: &str,
    backup_prefix: &str,
    wait: Duration,
    before_backup_retry: Option<&mut dyn FnMut(Instant) -> Result<bool, E>>,
) -> Result<SwappedDir, DirectorySwapError<E>> {
    let parent = parent_dir(target_dir).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("target path has no parent: {}", target_dir.display()),
        )
    })?;
    let backup_dir = parent.join(format!("{backup_prefix}-{run_id}"));
    // Some callers (tools download) do not create a stage marker. A matching
    // filename alone never authorizes deleting a neighbouring file or tree.
    let marker = metadata_sidecar_path(staging_dir);
    let cleanup_marker = || {
        let keep = || format!("leaving unverified stage metadata '{}'", marker.display());
        match std::fs::symlink_metadata(&marker) {
            Err(error) if error.kind() == ErrorKind::NotFound => return None,
            Ok(meta) if meta.is_file() && is_plain_filesystem_entry(&meta) => {}
            _ => return Some(keep()),
        }
        if !read_temp_dir_metadata(staging_dir)
            .is_ok_and(|data| data.identifies_stage(run_id, target_dir, target_identity))
        {
            return Some(keep());
        }
        std::fs::remove_file(&marker).err().map(|error| {
            format!(
                "failed to remove stage metadata '{}': {error}",
                marker.display()
            )
        })
    };
    // Both forward moves share their time limit. A rollback gets its own, even if the stage
    // could not be installed before that limit expired.
    let forward_deadline = Instant::now() + wait;

    if !target_dir.exists() {
        rename_directory_checked(staging_dir, target_dir, forward_deadline, None)?;
        if let Err(error) = best_effort_fsync_dir(parent) {
            let rollback_deadline = Instant::now() + wait;
            let rollback_result = rename_directory(target_dir, staging_dir, rollback_deadline)
                .and_then(|()| best_effort_fsync_dir(parent));
            return Err(with_rollback_context(
                error,
                rollback_result.err(),
                "failed to fsync parent after creating target directory",
            )
            .into());
        }
        return Ok(SwappedDir {
            backup: None,
            cleanup_warning: cleanup_marker(),
        });
    }

    // Leave a recoverable backup even if the process stops at the first rename.
    let backup_marker = reserve_directory_backup(&backup_dir, run_id, target_dir, target_identity)?;
    if let Err(error) = rename_directory_checked(
        target_dir,
        &backup_dir,
        forward_deadline,
        before_backup_retry,
    ) {
        let _ = std::fs::remove_file(&backup_marker);
        return Err(error);
    }
    #[cfg(test)]
    AFTER_DIR_BACKUP_TEST_HOOK.with(|cell| {
        if let Some(hook) = cell.borrow_mut().take() {
            hook();
        }
    });

    let restore_previous_tree = |deadline| {
        rename_directory(&backup_dir, target_dir, deadline)?;
        best_effort_fsync_dir(parent)?;
        let _ = std::fs::remove_file(&backup_marker);
        Ok(())
    };
    if let Err(error) = best_effort_fsync_dir(parent) {
        return Err(with_rollback_context(
            error,
            restore_previous_tree(Instant::now() + wait).err(),
            "failed to fsync parent after moving target to backup",
        )
        .into());
    }

    if let Err(error) = rename_directory(staging_dir, target_dir, forward_deadline) {
        return Err(with_rollback_context(
            error,
            restore_previous_tree(Instant::now() + wait).err(),
            "failed to install staged directory",
        )
        .into());
    }

    if let Err(error) = best_effort_fsync_dir(parent) {
        let rollback_deadline = Instant::now() + wait;
        let rollback_result = rename_directory(target_dir, staging_dir, rollback_deadline)
            .and_then(|()| restore_previous_tree(rollback_deadline));
        return Err(with_rollback_context(
            error,
            rollback_result.err(),
            "failed to fsync parent after publishing staged dump",
        )
        .into());
    }

    // Removing a large tree can stop halfway. What it leaves must not pass for the only copy.
    if let Err(error) = mark_backup_superseded(&backup_dir) {
        // Unmarked, the backup would be taken for the only copy by a later command: it goes now.
        let mut warnings = vec![format!(
            "failed to mark backup dir '{}' as superseded: {error}",
            backup_dir.display()
        )];
        warnings.extend(cleanup_marker());
        warnings.extend(remove_backup_tree(&backup_dir));
        return Ok(SwappedDir {
            backup: None,
            cleanup_warning: Some(warnings.join("; ")),
        });
    }

    Ok(SwappedDir {
        backup: Some(SupersededBackup { dir: backup_dir }),
        cleanup_warning: cleanup_marker(),
    })
}

fn rename_directory(from: &Path, to: &Path, deadline: Instant) -> std::io::Result<()> {
    rename_directory_checked(from, to, deadline, Some(&mut |_| Ok(true)))
        .map_err(|error| error.into_error(|io| io))
}

fn rename_directory_checked<E>(
    from: &Path,
    to: &Path,
    deadline: Instant,
    mut before_retry: Option<&mut dyn FnMut(Instant) -> Result<bool, E>>,
) -> Result<(), DirectorySwapError<E>> {
    let describe = |error: std::io::Error, context: &str| {
        std::io::Error::new(
            error.kind(),
            format!(
                "failed to rename '{}' to '{}': {error}{context}",
                from.display(),
                to.display()
            ),
        )
    };
    let mut delay = Duration::from_millis(10);
    while let Err(error) = std::fs::rename(from, to) {
        let Some(recheck) = before_retry
            .as_mut()
            .filter(|_| retryable_directory_rename(&error))
        else {
            return Err(describe(error, "").into());
        };
        #[cfg(all(test, windows))]
        FIRST_DIR_RENAME_ERROR.with(|slot| {
            if slot.borrow().as_ref().is_some_and(|(path, _)| path == from) {
                let (_, release) = slot.take().expect("matched rename");
                release(deadline);
            }
        });
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            thread::sleep(delay.min(remaining));
        }
        let expired = || describe(error, " (rename retry limit reached)");
        // Let the caller report a pending cancellation even when the retry time just ran out.
        if !recheck(deadline).map_err(DirectorySwapError::Recheck)? || Instant::now() >= deadline {
            return Err(expired().into());
        }
        delay = (delay * 2).min(Duration::from_millis(250));
    }
    Ok(())
}

#[cfg(not(windows))]
fn retryable_directory_rename(_error: &std::io::Error) -> bool {
    false
}

#[cfg(windows)]
fn retryable_directory_rename(error: &std::io::Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
    )
}

/// Removes `backup` when its metadata names it a runner backup of a finished replacement: the
/// background removal (#616) takes nothing else, whatever path it is given.
pub fn remove_superseded_backup(backup: &Path) -> std::io::Result<()> {
    let metadata = read_temp_dir_metadata(backup)?;
    if !metadata.identifies_superseded_backup(backup) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "'{}' is not a superseded backup of the runner",
                backup.display()
            ),
        ));
    }
    match remove_backup_tree(backup) {
        None => Ok(()),
        Some(warning) => Err(std::io::Error::other(warning)),
    }
}

/// Removes a backup tree and then its metadata: the metadata goes last, so a removal that
/// stops halfway leaves a tree the orphan cleanup still recognises.
fn remove_backup_tree(backup_dir: &Path) -> Option<String> {
    if let Err(error) = remove_backup_contents(backup_dir) {
        return Some(format!(
            "failed to remove backup dir '{}': {error}",
            backup_dir.display()
        ));
    }
    let sidecar = metadata_sidecar_path(backup_dir);
    remove_path_if_exists(&sidecar).err().map(|error| {
        format!(
            "failed to remove backup metadata '{}': {error}",
            sidecar.display()
        )
    })
}

/// Leave the ignore rule (and metadata it may carry) in place until all payload is gone.
fn remove_backup_contents(path: &Path) -> std::io::Result<()> {
    if !std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return remove_path_if_exists(path);
    }
    pre_unlink_files(path, Some(BACKUP_IGNORE));
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name() != BACKUP_IGNORE {
            remove_path_if_exists(&entry.path())?;
        }
    }
    remove_path_if_exists(&path.join(BACKUP_IGNORE))?;
    match std::fs::remove_dir(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub fn replace_file_atomically(
    staging_file: &Path,
    target_file: &Path,
    run_id: &str,
    target_identity: &str,
) -> Result<ReplaceFileOutcome, ReplaceFileError> {
    let parent = parent_dir(target_file).ok_or_else(|| {
        ReplaceFileError::new(
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("target path has no parent: {}", target_file.display()),
            ),
            ReplaceFileFailureState::Unchanged,
        )
    })?;
    let backup_name = target_file
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_owned());
    let backup_file = parent.join(format!(".{backup_name}.backup-{run_id}"));
    let stage_metadata_path = metadata_sidecar_path(staging_file);
    let backup_metadata_path = metadata_sidecar_path(&backup_file);

    if !target_file.exists() {
        publish_file_atomically(staging_file, target_file)
            .map_err(|error| ReplaceFileError::new(error, ReplaceFileFailureState::Unchanged))?;
        if let Err(error) = best_effort_fsync_dir(parent) {
            let rollback_result = std::fs::rename(target_file, staging_file)
                .and_then(|()| best_effort_fsync_dir(parent));
            return Err(replace_file_rollback_error(
                error,
                rollback_result,
                "failed to fsync parent after creating target file",
                ReplaceFileFailureState::Unchanged,
            ));
        }
        let _ = remove_path_if_exists(&stage_metadata_path);
        return Ok(ReplaceFileOutcome {
            cleanup_warning: None,
            previous_target_present: false,
        });
    }

    std::fs::rename(target_file, &backup_file)
        .map_err(|error| ReplaceFileError::new(error, ReplaceFileFailureState::Unchanged))?;
    if let Err(error) = best_effort_fsync_dir(parent) {
        let rollback_result =
            std::fs::rename(&backup_file, target_file).and_then(|()| best_effort_fsync_dir(parent));
        return Err(replace_file_rollback_error(
            error,
            rollback_result,
            "failed to fsync parent after moving target file to backup",
            ReplaceFileFailureState::Restored,
        ));
    }

    if let Err(error) = write_temp_dir_metadata(
        &backup_file,
        TempDirKind::Backup,
        run_id,
        target_file,
        target_identity,
    ) {
        let rollback_result =
            std::fs::rename(&backup_file, target_file).and_then(|()| best_effort_fsync_dir(parent));
        return Err(replace_file_rollback_error(
            error,
            rollback_result,
            "failed to write backup file metadata",
            ReplaceFileFailureState::Restored,
        ));
    }

    if let Err(error) = run_replace_file_test_hook(ReplaceFileTestPoint::PublishStage)
        .and_then(|()| publish_file_atomically(staging_file, target_file))
    {
        let rollback_result = run_replace_file_test_hook(ReplaceFileTestPoint::RestoreBackup)
            .and_then(|()| publish_file_atomically(&backup_file, target_file))
            .and_then(|_| best_effort_fsync_dir(parent));
        return Err(replace_file_rollback_error(
            error,
            rollback_result,
            "failed to publish staged artifact file",
            ReplaceFileFailureState::Restored,
        ));
    }

    if let Err(error) = best_effort_fsync_dir(parent) {
        let rollback_result = std::fs::rename(target_file, staging_file)
            .and_then(|()| publish_file_atomically(&backup_file, target_file))
            .and_then(|_| best_effort_fsync_dir(parent));
        return Err(replace_file_rollback_error(
            error,
            rollback_result,
            "failed to fsync parent after publishing staged artifact file",
            ReplaceFileFailureState::Restored,
        ));
    }

    let _ = remove_path_if_exists(&stage_metadata_path);

    let mut warnings = Vec::new();
    if let Err(error) = remove_path_if_exists(&backup_file) {
        warnings.push(backup_file_cleanup_warning(&backup_file, &error));
    } else if let Err(error) = remove_path_if_exists(&backup_metadata_path) {
        warnings.push(format!(
            "failed to remove backup metadata '{}': {error}",
            backup_metadata_path.display()
        ));
    }

    Ok(ReplaceFileOutcome {
        cleanup_warning: if warnings.is_empty() {
            None
        } else {
            Some(warnings.join("; "))
        },
        previous_target_present: true,
    })
}

fn replace_file_rollback_error(
    error: std::io::Error,
    rollback_result: std::io::Result<()>,
    context: &str,
    restored_state: ReplaceFileFailureState,
) -> ReplaceFileError {
    match rollback_result {
        Ok(()) => ReplaceFileError::new(
            std::io::Error::new(error.kind(), format!("{context}: {error}")),
            restored_state,
        ),
        Err(rollback_error) => ReplaceFileError::new(
            std::io::Error::new(
                error.kind(),
                format!("{context}: {error}; rollback failed: {rollback_error}"),
            ),
            ReplaceFileFailureState::Uncertain,
        ),
    }
}

fn with_rollback_context(
    error: std::io::Error,
    rollback_error: Option<std::io::Error>,
    context: &str,
) -> std::io::Error {
    match rollback_error {
        Some(rollback_error) => std::io::Error::new(
            error.kind(),
            format!("{context}: {error}; rollback failed: {rollback_error}"),
        ),
        None => std::io::Error::new(error.kind(), format!("{context}: {error}")),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::replace_dir_atomically;
    use super::{
        acquire_advisory_lock, decode_platform_log, is_system_lock_pending_removal,
        pending_removal_access_error, publish_file_atomically, publish_file_atomically_impl,
        read_advisory_lock_metadata, remove_path_if_exists, remove_tree_in_parallel,
        replace_file_atomically, replace_file_rollback_error, system_lock_pending_removal,
        try_acquire_advisory_lock, try_acquire_advisory_lock_with_hook, ReplaceFileFailureState,
        ReplaceFileTestPoint, CP1251_HIGH, REPLACE_FILE_TEST_HOOK, TEST_SYSTEM_LOCK_OPENED_HOOK,
        TOOL_NAME,
    };
    use std::fs;
    use std::io::ErrorKind;
    use std::path::Path;
    use std::sync::mpsc;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    #[test]
    fn new_directory_publication_moves_the_complete_tree_to_the_free_name() {
        let dir = tempdir().unwrap();
        let stage = dir.path().join("stage");
        let target = dir.path().join("published");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("receipt.xml"), b"verified").unwrap();

        super::publish_new_dir(&stage, &target).unwrap();
        assert!(!stage.try_exists().unwrap());
        assert_eq!(fs::read(target.join("receipt.xml")).unwrap(), b"verified");
    }

    #[test]
    fn new_directory_publication_preserves_a_late_empty_target() {
        let dir = tempdir().unwrap();
        let stage = dir.path().join("stage");
        let target = dir.path().join("published");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("receipt.xml"), b"verified").unwrap();
        assert!(!target.try_exists().unwrap());

        // A competing publisher claims the name after validation, before the final rename.
        fs::create_dir(&target).unwrap();
        let failure = super::publish_new_dir(&stage, &target).unwrap_err();
        assert_eq!(failure.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert_eq!(fs::read(stage.join("receipt.xml")).unwrap(), b"verified");
    }

    #[test]
    fn parallel_removal_removes_a_deep_tree_and_tolerates_what_is_not_there() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("dump");
        for top in 0..6 {
            for nested in 0..4 {
                let leaf = root
                    .join(format!("t{top}"))
                    .join(format!("n{nested}"))
                    .join("Ext");
                fs::create_dir_all(&leaf).expect("tree");
                for file in 0..12 {
                    fs::write(leaf.join(format!("f{file}.xml")), b"x").expect("file");
                }
            }
            fs::create_dir_all(root.join(format!("t{top}")).join("empty")).expect("empty dir");
        }
        fs::write(root.join("ConfigDumpInfo.xml"), b"x").expect("top file");

        remove_tree_in_parallel(&root).expect("removed");
        assert!(!root.exists());
        remove_tree_in_parallel(&root).expect("a missing path is not an error");

        let single = dir.path().join("single.txt");
        fs::write(&single, b"x").expect("file");
        remove_tree_in_parallel(&single).expect("a file is removed too");
        assert!(!single.exists());
    }

    #[cfg(unix)]
    #[test]
    fn parallel_removal_never_enters_a_link() {
        let dir = tempdir().expect("tempdir");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("keep.txt"), b"x").expect("kept file");
        let root = dir.path().join("dump");
        fs::create_dir_all(root.join("sub")).expect("tree");
        std::os::unix::fs::symlink(&outside, root.join("sub").join("link")).expect("link");

        remove_tree_in_parallel(&root).expect("removed");
        assert!(!root.exists());
        assert!(
            outside.join("keep.txt").exists(),
            "the link target is not touched"
        );
    }

    /// On Windows a junction is what a dump tree may hold instead of a symlink; the removal
    /// unlinks it and never empties the directory it points to.
    #[cfg(windows)]
    #[test]
    fn parallel_removal_never_enters_a_junction() {
        let dir = tempdir().expect("tempdir");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("keep.txt"), b"x").expect("kept file");
        let root = dir.path().join("dump");
        fs::create_dir_all(root.join("sub")).expect("tree");
        junction::create(&outside, root.join("sub").join("link")).expect("junction");

        remove_tree_in_parallel(&root).expect("removed");
        assert!(!root.exists());
        assert!(
            outside.join("keep.txt").exists(),
            "the junction target is not touched"
        );
    }

    #[test]
    fn try_acquire_advisory_lock_reports_busy() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("busy.lock");
        let _guard = acquire_advisory_lock(&lock_path).expect("lock");

        let error = try_acquire_advisory_lock(&lock_path).expect_err("busy");

        assert_eq!(error.kind(), ErrorKind::WouldBlock);
    }

    #[test]
    fn advisory_lock_writes_owner_metadata() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("owner.lock");
        let _guard = acquire_advisory_lock(&lock_path).expect("lock");
        let metadata: serde_json::Value = read_advisory_lock_metadata(&lock_path).unwrap();
        assert_eq!(metadata["pid"], std::process::id());
        assert_eq!(metadata["tool"], TOOL_NAME);
    }

    fn directory_entries(dir: &Path) -> Vec<String> {
        let mut entries: Vec<String> = fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn released_advisory_lock_leaves_no_files_and_can_be_reacquired() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("released.lock");
        let first = acquire_advisory_lock(&lock_path).expect("first lock");
        assert_eq!(directory_entries(dir.path()), ["released.lock"]);
        drop(first);

        assert!(directory_entries(dir.path()).is_empty());
        let second = try_acquire_advisory_lock(&lock_path).expect("second lock");
        drop(second);
        assert!(directory_entries(dir.path()).is_empty());
    }

    #[test]
    fn files_left_by_a_killed_owner_do_not_block_and_are_removed() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("killed.lock");
        fs::write(&lock_path, b" {\"pid\":0,\"command\":\"old\"}").unwrap();
        let guard = try_acquire_advisory_lock(&lock_path).expect("lock after a killed owner");
        let record: serde_json::Value = read_advisory_lock_metadata(&lock_path).unwrap();
        assert_eq!(record["pid"], std::process::id());
        assert!(record.get("command").is_none());
        drop(guard);

        assert!(directory_entries(dir.path()).is_empty());
    }

    #[test]
    fn a_failed_acquisition_leaves_no_system_file() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("unwritable.lock");
        fs::create_dir(&path).unwrap();

        let error = try_acquire_advisory_lock(&path).unwrap_err();
        assert_ne!(error.kind(), ErrorKind::WouldBlock);
        assert_eq!(directory_entries(dir.path()), ["unwritable.lock"]);
        assert!(path.is_dir());
    }

    /// Holders remove the system file while still holding it, so a contender may open the
    /// file, lose the name to a newer one and only then lock it. That lock guards
    /// nothing: the contender must see the name moved on and find the newer file held.
    #[test]
    fn a_lock_taken_on_a_removed_system_file_does_not_admit_a_second_holder() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("contended.lock");
        let first = acquire_advisory_lock(&lock_path).expect("first holder");
        let (opened_tx, opened_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel::<()>();
        let contender_path = lock_path.clone();

        let contender = thread::spawn(move || {
            let paused = std::cell::Cell::new(false);
            TEST_SYSTEM_LOCK_OPENED_HOOK.with(|cell| {
                *cell.borrow_mut() = Some(Box::new(move || {
                    if !paused.replace(true) {
                        opened_tx.send(()).expect("signal opened");
                        resume_rx.recv().expect("resume");
                    }
                }));
            });
            let result = try_acquire_advisory_lock(&contender_path).map(drop);
            TEST_SYSTEM_LOCK_OPENED_HOOK.with(|cell| *cell.borrow_mut() = None);
            result
        });

        opened_rx.recv().expect("contender opened the first file");
        drop(first);
        let second = try_acquire_advisory_lock(&lock_path).expect("second holder");
        resume_tx.send(()).expect("resume contender");

        let error = contender
            .join()
            .expect("join contender")
            .expect_err("the second holder still holds the lock");
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        drop(second);
        assert!(directory_entries(dir.path()).is_empty());
    }

    #[test]
    fn stale_records_never_decide_lock_admission() {
        let dir = tempdir().unwrap();
        let lock = dir.path().join("stale.lock");
        let mut record = serde_json::json!({
            "tool": "v8-runner", "owner_id": "old", "pid": std::process::id(),
            "created_at": "2026-09-02T00:00:00Z"
        });
        let legacy = record.to_string();
        record["system_lock"] = true.into();
        let no_host = record.to_string();
        record["host"] = serde_json::json!(crate::support::machine::host_name());
        let reused_pid = record.to_string();
        record["host"] = "other-host".into();
        for stale in [
            legacy,
            no_host,
            reused_pid,
            record.to_string(),
            "broken".into(),
        ] {
            for acquire in [try_acquire_advisory_lock, acquire_advisory_lock] {
                fs::write(&lock, &stale).unwrap();
                let held = acquire(&lock).unwrap();
                let current: serde_json::Value = read_advisory_lock_metadata(&lock).unwrap();
                assert_eq!(current["pid"], std::process::id());
                assert!(current.get("owner_id").is_none());
                drop(held);
                assert!(directory_entries(dir.path()).is_empty());
            }
        }
    }

    #[test]
    fn a_lock_cannot_truncate_a_hard_link_target() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("data");
        let path = dir.path().join("busy.lock");
        fs::write(&target, "original").unwrap();
        fs::hard_link(&target, &path).unwrap();
        assert!(try_acquire_advisory_lock(&path).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "original");
    }

    #[cfg(windows)]
    #[test]
    fn a_delete_pending_system_file_is_busy_until_the_last_handle_closes() {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
        };

        let dir = tempdir().expect("tempdir");
        let lock = dir.path().join("pending.lock");
        // Keep a shared handle open while marking the name for legacy deletion.
        let file = fs::File::create(&lock).expect("open system lock file");
        let deletion = fs::OpenOptions::new()
            .access_mode(DELETE)
            .open(&lock)
            .expect("open with delete access");
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the handle and the correctly sized disposition buffer live through the call.
        let marked = unsafe {
            SetFileInformationByHandle(
                deletion.as_raw_handle(),
                FileDispositionInfo,
                (&raw const disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        assert_ne!(marked, 0, "{}", std::io::Error::last_os_error());
        drop(deletion);

        let error = try_acquire_advisory_lock(&lock).expect_err("deletion is pending");
        assert_eq!(error.kind(), ErrorKind::WouldBlock, "{error}");
        assert!(is_system_lock_pending_removal(&error), "{error}");
        drop(file);

        drop(try_acquire_advisory_lock(&lock).expect("the name can be reopened"));
        assert!(directory_entries(dir.path()).is_empty());
    }

    #[test]
    fn a_pending_removal_reads_as_busy_and_gives_back_its_denial() {
        let denial = std::io::Error::new(ErrorKind::PermissionDenied, "access denied");
        let error = system_lock_pending_removal(Path::new("pending.lock"), denial);

        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert!(is_system_lock_pending_removal(&error));
        assert!(!is_system_lock_pending_removal(&std::io::Error::from(
            ErrorKind::WouldBlock
        )));
        let denial = pending_removal_access_error(error);
        assert_eq!(denial.kind(), ErrorKind::PermissionDenied);
        assert_eq!(denial.to_string(), "access denied");
    }

    #[test]
    fn advisory_lock_serializes_blocking_waiters() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("serialized.lock");
        let guard = acquire_advisory_lock(&lock_path).expect("lock");
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let lock_path_clone = lock_path.clone();

        let handle = thread::spawn(move || {
            started_tx.send(()).expect("send started");
            let _guard = acquire_advisory_lock(&lock_path_clone).expect("second lock");
            done_tx.send(()).expect("send done");
        });

        started_rx.recv().expect("started");
        assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(guard);
        done_rx.recv_timeout(Duration::from_secs(1)).expect("done");
        handle.join().expect("join");
    }

    #[test]
    fn publish_file_atomically_replaces_existing_destination() {
        let dir = tempdir().expect("tempdir");
        let temp = dir.path().join("temp.json");
        let destination = dir.path().join("dest.json");
        fs::write(&temp, "new").expect("temp");
        fs::write(&destination, "old").expect("dest");

        publish_file_atomically(&temp, &destination).expect("publish");

        assert_eq!(fs::read_to_string(&destination).expect("dest"), "new");
        assert!(!temp.exists());
    }

    #[test]
    fn publish_file_atomically_restores_backup_when_publish_fails() {
        let dir = tempdir().expect("tempdir");
        let temp = dir.path().join("temp.json");
        let destination = dir.path().join("dest.json");
        fs::write(&temp, "new").expect("temp");
        fs::write(&destination, "old").expect("dest");

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = calls.clone();
        let temp_path = temp.clone();
        let destination_path = destination.clone();
        let rename = move |from: &Path, to: &Path| {
            let count = calls_clone.fetch_add(1, Ordering::SeqCst);
            if count == 1 && from == temp_path.as_path() && to == destination_path.as_path() {
                return Err(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    "simulated failure",
                ));
            }
            fs::rename(from, to)
        };

        let error = publish_file_atomically_impl(&temp, &destination, &rename, &|path| {
            remove_path_if_exists(path)
        })
        .expect_err("publish");

        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&destination).expect("dest"), "old");
        assert!(temp.exists());
    }

    #[test]
    fn publish_file_atomically_reports_when_publish_and_rollback_both_fail() {
        let dir = tempdir().expect("tempdir");
        let temp = dir.path().join("temp.json");
        let destination = dir.path().join("dest.json");
        fs::write(&temp, "new").expect("temp");
        fs::write(&destination, "old").expect("dest");

        let calls = AtomicUsize::new(0);
        let rename = |from: &Path, to: &Path| {
            let count = calls.fetch_add(1, Ordering::SeqCst);
            if count > 0 {
                return Err(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    if count == 1 {
                        "simulated publish failure"
                    } else {
                        "simulated rollback failure"
                    },
                ));
            }
            fs::rename(from, to)
        };

        let error = publish_file_atomically_impl(&temp, &destination, &rename, &|path| {
            remove_path_if_exists(path)
        })
        .expect_err("publish and rollback must fail");

        let message = error.to_string();
        assert!(message.contains("simulated publish failure"));
        assert!(message.contains("rollback failed"));
        assert!(message.contains("simulated rollback failure"));
        assert!(!destination.exists(), "target needs manual inspection");
    }

    #[test]
    fn replace_file_rollback_failure_is_typed_as_uncertain() {
        let error = replace_file_rollback_error(
            std::io::Error::new(ErrorKind::PermissionDenied, "publish failed"),
            Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "rollback failed",
            )),
            "failed to publish staged artifact file",
            ReplaceFileFailureState::Restored,
        );

        assert_eq!(error.target_state, ReplaceFileFailureState::Uncertain);
        assert!(error.to_string().contains("rollback failed"));
    }

    #[test]
    fn successful_replace_file_rollback_is_typed_as_restored() {
        let error = replace_file_rollback_error(
            std::io::Error::new(ErrorKind::PermissionDenied, "publish failed"),
            Ok(()),
            "failed to publish staged artifact file",
            ReplaceFileFailureState::Restored,
        );

        assert_eq!(error.target_state, ReplaceFileFailureState::Restored);
        assert!(!error.to_string().contains("rollback failed"));
    }

    #[test]
    fn replace_file_restores_original_bytes_when_stage_disappeared() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("target.cf");
        let missing_stage = dir.path().join("missing-stage.cf");
        fs::write(&target, "original").expect("target");

        let error = replace_file_atomically(&missing_stage, &target, "run-1", "identity")
            .expect_err("publish must fail");

        assert_eq!(error.target_state, ReplaceFileFailureState::Restored);
        assert_eq!(
            fs::read_to_string(&target).expect("restored target"),
            "original"
        );
    }

    #[test]
    fn replace_file_reports_uncertain_and_retains_backup_when_rollback_fails() {
        struct HookReset;
        impl Drop for HookReset {
            fn drop(&mut self) {
                REPLACE_FILE_TEST_HOOK.with(|hook| *hook.borrow_mut() = None);
            }
        }

        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("target.cf");
        let stage = dir.path().join("stage.cf");
        let backup = dir.path().join(".target.cf.backup-run-1");
        fs::write(&target, "original").expect("target");
        fs::write(&stage, "replacement").expect("stage");
        REPLACE_FILE_TEST_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|point| {
                Err(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    match point {
                        ReplaceFileTestPoint::PublishStage => "injected publish failure",
                        ReplaceFileTestPoint::RestoreBackup => "injected rollback failure",
                    },
                ))
            }));
        });
        let _reset = HookReset;

        let error = replace_file_atomically(&stage, &target, "run-1", "identity")
            .expect_err("publish and rollback must fail");

        assert_eq!(error.target_state, ReplaceFileFailureState::Uncertain);
        assert!(!target.exists());
        assert_eq!(
            fs::read_to_string(&backup).expect("retained backup"),
            "original"
        );
        assert_eq!(
            fs::read_to_string(&stage).expect("retained stage"),
            "replacement"
        );
        assert!(error.to_string().contains("rollback failed"));
    }

    #[test]
    fn concurrent_acquisition_cannot_enter_during_metadata_write() {
        let dir = tempdir().expect("tempdir");
        let lock_path = dir.path().join("publish.lock");
        let (hook_ready_tx, hook_ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let lock_path_clone = lock_path.clone();

        let handle = thread::spawn(move || {
            let hook = move || {
                hook_ready_tx.send(()).expect("signal hook");
                release_rx.recv().expect("release hook");
            };
            try_acquire_advisory_lock_with_hook(&lock_path_clone, hook)
        });

        hook_ready_rx.recv().expect("hook reached");
        assert_eq!(directory_entries(dir.path()), ["publish.lock"]);
        assert!(read_advisory_lock_metadata::<serde_json::Value>(&lock_path).is_err());
        let contender = try_acquire_advisory_lock(&lock_path).expect_err("lock remains held");
        assert_eq!(contender.kind(), ErrorKind::WouldBlock);
        release_tx.send(()).expect("release hook");

        let _first_guard = handle.join().expect("join first").expect("first lock");
        let published: serde_json::Value =
            read_advisory_lock_metadata(&lock_path).expect("complete metadata");
        assert_eq!(published["pid"], std::process::id());
    }

    #[test]
    fn publish_file_atomically_reports_backup_cleanup_failure_after_success() {
        let dir = tempdir().expect("tempdir");
        let temp = dir.path().join("temp.json");
        let destination = dir.path().join("dest.json");
        fs::write(&temp, "new").expect("temp");
        fs::write(&destination, "old").expect("dest");
        let backup_path = std::cell::OnceCell::new();

        let cleanup = |path: &Path| {
            backup_path.set(path.to_owned()).expect("one cleanup");
            Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "cleanup failed",
            ))
        };
        let result = publish_file_atomically_impl(
            &temp,
            &destination,
            &|from, to| fs::rename(from, to),
            &cleanup,
        );

        let warning = result
            .expect("successful publication")
            .expect("cleanup warning");
        let backup = backup_path.get().expect("attempted cleanup");
        assert!(warning.contains(&backup.display().to_string()), "{warning}");
        assert!(warning.contains("cleanup failed"), "{warning}");
        assert_eq!(fs::read_to_string(backup).expect("backup"), "old");
        assert_eq!(fs::read_to_string(&destination).expect("dest"), "new");
    }

    #[test]
    fn directory_publication_keeps_foreign_stage_metadata() {
        for existing in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let stage = dir.path().join("stage");
            let target = dir.path().join("target");
            std::fs::create_dir(&stage).unwrap();
            let marker = super::metadata_sidecar_path(&stage);
            if existing {
                std::fs::create_dir(&target).unwrap();
                super::write_temp_dir_metadata(
                    &stage,
                    super::TempDirKind::Stage,
                    "other",
                    &target,
                    "identity",
                )
                .unwrap();
            } else {
                std::fs::create_dir(&marker).unwrap();
                std::fs::write(marker.join("keep"), "original").unwrap();
            }
            let outcome =
                super::replace_dir_atomically(&stage, &target, "run", "identity", ".backup")
                    .unwrap();
            assert!(target.is_dir());
            assert!(outcome.cleanup_warning.unwrap().contains("stage metadata"));
            if existing {
                assert_eq!(
                    super::read_temp_dir_metadata(&stage).unwrap().run_id,
                    "other"
                );
            } else {
                assert_eq!(
                    std::fs::read_to_string(marker.join("keep")).unwrap(),
                    "original"
                );
            }
        }
    }

    #[test]
    fn a_backup_metadata_collision_leaves_the_old_and_staged_trees() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("target");
        let stage = dir.path().join(".stage-run");
        fs::create_dir(&target).expect("target");
        fs::create_dir(&stage).expect("stage");
        fs::write(target.join("old.txt"), "old").expect("old");
        fs::write(stage.join("new.txt"), "new").expect("new");
        let marker = super::metadata_sidecar_path(&dir.path().join(".backup-run"));
        fs::write(&marker, "existing marker").expect("marker");

        let error = super::swap_dir_atomically(&stage, &target, "run", "identity", ".backup")
            .expect_err("existing marker");
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert!(
            error.to_string().contains(&format!(
                "failed to create backup marker '{}'",
                marker.display()
            )),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(&marker).expect("marker"),
            "existing marker"
        );
        assert!(target.join("old.txt").is_file());
        assert!(stage.join("new.txt").is_file());
    }

    #[test]
    fn a_failed_stage_rename_restores_the_whole_previous_directory() {
        let dir = tempdir().expect("tempdir");
        let staging_dir = dir.path().join(".stage-missing");
        let target_dir = dir.path().join("target");
        fs::create_dir_all(target_dir.join("nested")).expect("target");
        fs::write(target_dir.join("Configuration.xml"), "old config").expect("old config");
        fs::write(target_dir.join("nested/Module.bsl"), "old module").expect("old module");

        let error =
            super::swap_dir_atomically(&staging_dir, &target_dir, "run", "identity", ".backup")
                .expect_err("the stage has disappeared");
        let message = error.to_string();
        assert!(
            message.contains("failed to install staged directory"),
            "{message}"
        );
        assert!(
            message.contains(&format!(
                "failed to rename '{}' to '{}'",
                staging_dir.display(),
                target_dir.display()
            )),
            "{message}"
        );
        assert_eq!(
            fs::read_to_string(target_dir.join("Configuration.xml")).expect("restored config"),
            "old config"
        );
        assert_eq!(
            fs::read_to_string(target_dir.join("nested/Module.bsl")).expect("restored module"),
            "old module"
        );
        assert!(!dir.path().join(".backup-run").exists());
    }

    #[test]
    fn a_failed_first_directory_sync_restores_the_stage() {
        let dir = tempdir().expect("tempdir");
        let stage = dir.path().join(".stage-run");
        let target = dir.path().join("target");
        fs::create_dir(&stage).expect("stage");
        fs::write(stage.join("payload.txt"), "new contents").expect("staged payload");
        let marker = super::metadata_sidecar_path(&stage);
        fs::write(&marker, "staging metadata").expect("stage marker");

        super::FAIL_NEXT_DIR_SYNC.with(|fail| fail.set(true));
        let error = super::swap_dir_atomically(&stage, &target, "run", "identity", ".backup")
            .expect_err("injected directory sync failure");

        assert!(error
            .to_string()
            .contains("injected directory sync failure"));
        assert!(!target.exists(), "the first publish was rolled back");
        assert_eq!(
            fs::read_to_string(stage.join("payload.txt")).expect("restored staged payload"),
            "new contents"
        );
        assert_eq!(
            fs::read_to_string(marker).expect("preserved staging metadata"),
            "staging metadata"
        );
    }

    /// Подмена оставляет прежнее дерево помеченным `superseded` рядом с целью, а фоновое
    /// удаление берёт только такое дерево (#616).
    #[test]
    fn a_swap_leaves_a_superseded_backup_that_only_the_marked_removal_takes() {
        let dir = tempdir().expect("tempdir");
        let staging_dir = dir.path().join(".stage-run");
        let target_dir = dir.path().join("target");
        fs::create_dir_all(staging_dir.join("new")).expect("staging");
        fs::write(staging_dir.join("new").join("payload.txt"), "new").expect("payload");
        fs::create_dir_all(&target_dir).expect("target");
        fs::write(target_dir.join("old.txt"), "old").expect("old");

        let swapped =
            super::swap_dir_atomically(&staging_dir, &target_dir, "run", "identity", ".backup")
                .expect("swap");

        assert_eq!(swapped.cleanup_warning, None);
        let backup = swapped.backup.expect("the previous tree is left");
        assert_eq!(backup.path(), dir.path().join(".backup-run"));
        assert!(backup.path().join("old.txt").exists());
        assert!(
            super::read_temp_dir_metadata(backup.path())
                .expect("metadata")
                .superseded
        );
        assert!(target_dir.join("new").join("payload.txt").exists());

        let unmarked = dir.path().join(".backup-other");
        fs::create_dir_all(&unmarked).expect("unmarked");
        super::write_temp_dir_metadata(
            &unmarked,
            super::TempDirKind::Backup,
            "other",
            &target_dir,
            "identity",
        )
        .expect("metadata");
        assert!(super::remove_superseded_backup(&unmarked).is_err());
        assert!(unmarked.exists(), "an unmarked backup may be the only copy");
        assert!(super::remove_superseded_backup(&target_dir).is_err());
        assert!(target_dir.exists());

        let path = backup.path().to_path_buf();
        super::remove_superseded_backup(&path).expect("removed");
        assert!(!path.exists());
        assert!(!super::metadata_sidecar_path(&path).exists());
    }

    #[cfg(windows)]
    fn hold_child(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(path)
            .expect("open child without delete sharing")
    }

    #[cfg(windows)]
    fn after_rename_conflict(from: &Path, hook: impl FnOnce(std::time::Instant) + 'static) {
        super::FIRST_DIR_RENAME_ERROR.with(|slot| {
            assert!(slot
                .replace(Some((from.to_owned(), Box::new(hook))))
                .is_none());
        });
    }

    #[cfg(windows)]
    fn checked_swap(
        stage: &Path,
        target: &Path,
        wait: Duration,
    ) -> std::io::Result<super::SwappedDir> {
        super::swap_dir_with_recheck(
            stage,
            target,
            "run",
            "identity",
            ".backup",
            wait,
            Some(&mut |_| Ok(true)),
        )
        .map_err(|error| error.into_error(|io| io))
    }

    #[cfg(windows)]
    #[test]
    fn directory_rename_retries_only_windows_access_and_sharing_conflicts() {
        for (code, expected) in [(5, true), (32, true), (2, false)] {
            assert_eq!(
                super::retryable_directory_rename(&std::io::Error::from_raw_os_error(code)),
                expected
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn expired_recheck_preserves_the_denied_rename_and_original_target() {
        let dir = tempdir().unwrap();
        let stage = dir.path().join("stage");
        let target = dir.path().join("target");
        let backup = dir.path().join(".backup-run");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(target.join("old"), b"old").unwrap();
        fs::write(stage.join("new"), b"new").unwrap();
        let held = hold_child(&target.join("old"));
        after_rename_conflict(&target, move |_| drop(held));
        let error = super::swap_dir_with_recheck(
            &stage,
            &target,
            "run",
            "identity",
            ".backup",
            super::DIRECTORY_RENAME_WAIT,
            Some(&mut |_| -> std::io::Result<bool> { Ok(false) }),
        )
        .unwrap_err()
        .into_error(|io| io);
        assert!(
            error.to_string().contains("rename retry limit reached")
                && error.to_string().contains("(os error 5)"),
            "{error}"
        );
        assert_eq!(fs::read(target.join("old")).unwrap(), b"old");
        assert_eq!(fs::read(stage.join("new")).unwrap(), b"new");
        assert!(!backup.exists() && !super::metadata_sidecar_path(&backup).exists());
    }

    #[cfg(windows)]
    #[test]
    fn cancellation_wins_over_the_first_rename_retry_deadline() {
        let dir = tempdir().unwrap();
        let stage = dir.path().join("stage");
        let target = dir.path().join("target");
        let backup = dir.path().join(".backup-run");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(target.join("old"), b"old").unwrap();
        fs::write(stage.join("new"), b"new").unwrap();
        let _held = hold_child(&target.join("old"));

        let error = super::swap_dir_with_recheck(
            &stage,
            &target,
            "run",
            "identity",
            ".backup",
            Duration::ZERO,
            Some(&mut |deadline| {
                assert!(std::time::Instant::now() >= deadline);
                Err("cancelled")
            }),
        )
        .unwrap_err();
        assert!(
            matches!(error, super::DirectorySwapError::Recheck("cancelled")),
            "{error:?}"
        );
        assert_eq!(fs::read(target.join("old")).unwrap(), b"old");
        assert_eq!(fs::read(stage.join("new")).unwrap(), b"new");
        assert!(!backup.exists() && !super::metadata_sidecar_path(&backup).exists());
    }

    #[cfg(windows)]
    #[test]
    fn the_first_move_without_a_recheck_and_the_install_to_a_new_target_try_once() {
        let dir = tempdir().unwrap();
        let stage = dir.path().join("stage");
        let target = dir.path().join("target");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("new"), b"new").unwrap();
        let staged = hold_child(&stage.join("new"));
        let error = super::swap_dir_with_recheck(
            &stage,
            &target,
            "run",
            "identity",
            ".backup",
            Duration::ZERO,
            Some(&mut |_| -> std::io::Result<bool> { panic!("absent target") }),
        )
        .unwrap_err()
        .into_error(|io| io);
        assert!(error.to_string().contains("(os error 5)"), "{error}");
        assert!(!error.to_string().contains("retry limit"), "{error}");
        assert!(!target.exists());
        drop(staged);

        fs::create_dir(&target).unwrap();
        fs::write(target.join("old"), b"old").unwrap();
        let _held = hold_child(&target.join("old"));
        let error =
            super::swap_dir_atomically(&stage, &target, "run", "identity", ".backup").unwrap_err();
        assert!(error.to_string().contains("(os error 5)"), "{error}");
        assert!(!error.to_string().contains("retry limit"), "{error}");
        assert_eq!(fs::read(target.join("old")).unwrap(), b"old");
    }

    #[cfg(windows)]
    #[test]
    fn publishing_retries_when_the_old_tree_is_released() {
        publish_after_releasing_a_child(true);
    }

    #[cfg(windows)]
    #[test]
    fn publishing_retries_when_the_stage_is_released() {
        publish_after_releasing_a_child(false);
    }

    #[cfg(windows)]
    fn publish_after_releasing_a_child(hold_old: bool) {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("target");
        let stage = dir.path().join(".stage-run");
        let backup = dir.path().join(".backup-run");
        fs::create_dir(&target).expect("target");
        fs::create_dir(&stage).expect("stage");
        let old = target.join("old.txt");
        let new = stage.join("new.txt");
        fs::write(&old, "old").expect("old file");
        fs::write(&new, "new").expect("staged file");
        let held = hold_child(if hold_old { &old } else { &new });
        let (release, signal) = mpsc::channel();
        let holder = thread::spawn(move || {
            signal
                .recv_timeout(Duration::from_secs(10))
                .expect("release signal");
            drop(held);
        });
        let next_stage = stage.clone();
        after_rename_conflict(if hold_old { &target } else { &stage }, move |deadline| {
            release.send(()).expect("signal holder");
            holder.join().expect("child closed");
            if hold_old {
                let staged_child = hold_child(&new);
                after_rename_conflict(&next_stage, move |install_deadline| {
                    assert_eq!(
                        install_deadline, deadline,
                        "both forward moves share the same deadline"
                    );
                    drop(staged_child);
                });
            }
        });

        let result = checked_swap(&stage, &target, super::DIRECTORY_RENAME_WAIT);
        let unused_signal = super::FIRST_DIR_RENAME_ERROR.with(|slot| slot.take());
        if let Some((_, release)) = unused_signal {
            release(std::time::Instant::now());
            panic!("the filesystem allowed renaming a directory with its child held");
        }
        let swapped = result.expect("published after the child was released");
        assert_eq!(fs::read_to_string(target.join("new.txt")).unwrap(), "new");
        assert!(!target.join("old.txt").exists());
        assert!(!stage.exists());
        assert_eq!(fs::read_to_string(backup.join("old.txt")).unwrap(), "old");
        assert!(swapped
            .backup
            .expect("superseded backup")
            .remove()
            .is_none());
        assert!(!backup.exists());
        assert!(!super::metadata_sidecar_path(&backup).exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_persistently_locked_stage_restores_the_old_tree() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("target");
        let stage = dir.path().join(".stage-run");
        let backup = dir.path().join(".backup-run");
        fs::create_dir(&target).expect("target");
        fs::create_dir(&stage).expect("stage");
        fs::write(target.join("old.txt"), "old").expect("old file");
        fs::write(stage.join("new.txt"), "new").expect("staged file");
        let held = hold_child(&stage.join("new.txt"));
        let backup_to_hold = backup.clone();
        super::AFTER_DIR_BACKUP_TEST_HOOK.with(|hook| {
            hook.replace(Some(Box::new(move || {
                let old = hold_child(&backup_to_hold.join("old.txt"));
                after_rename_conflict(&backup_to_hold, move |_| drop(old));
            })));
        });

        let error = checked_swap(&stage, &target, Duration::from_millis(200))
            .expect_err("cannot publish the locked stage");
        drop(held);
        assert!(
            super::FIRST_DIR_RENAME_ERROR
                .with(|hook| hook.take())
                .is_none(),
            "rollback encountered the open backup child"
        );
        let message = error.to_string();
        assert!(
            message.contains(&format!(
                "failed to install staged directory: failed to rename '{}' to '{}'",
                stage.display(),
                target.display()
            )),
            "{message}"
        );
        assert!(
            message.contains("(os error 5)") && message.contains("rename retry limit reached"),
            "{message}"
        );
        assert_eq!(fs::read_to_string(target.join("old.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(stage.join("new.txt")).unwrap(), "new");
        assert!(!target.join("new.txt").exists());
        assert!(!backup.exists());
        assert!(!super::metadata_sidecar_path(&backup).exists());
    }

    #[cfg(windows)]
    #[test]
    fn failed_rollback_leaves_the_only_old_tree_with_its_recovery_marker() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("target");
        let stage = dir.path().join(".stage-run");
        let backup = dir.path().join(".backup-run");
        fs::create_dir(&target).unwrap();
        fs::create_dir(&stage).unwrap();
        fs::write(target.join("old.txt"), b"old").unwrap();
        fs::write(stage.join("new.txt"), b"new").unwrap();
        let _staged_child = hold_child(&stage.join("new.txt"));
        let (hold, held) = mpsc::channel();
        let old_child = backup.join("old.txt");
        super::AFTER_DIR_BACKUP_TEST_HOOK.with(|slot| {
            slot.replace(Some(Box::new(move || {
                hold.send(hold_child(&old_child)).unwrap()
            })));
        });
        let error = checked_swap(&stage, &target, Duration::from_millis(100)).unwrap_err();
        let _old_child = held.try_recv().unwrap();
        assert!(error.to_string().contains("rollback failed"), "{error}");
        assert!(!target.exists());
        assert_eq!(fs::read(backup.join("old.txt")).unwrap(), b"old");
        assert_eq!(fs::read(stage.join("new.txt")).unwrap(), b"new");
        let marker = super::read_temp_dir_metadata(&backup).unwrap();
        assert!(matches!(marker.kind, super::TempDirKind::Backup));
        assert!(!marker.superseded);
        assert_eq!(marker.run_id, "run");
        assert_eq!(marker.target_path, target);
        assert_eq!(marker.target_identity, "identity");
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_child_reports_the_failed_target_rename_and_leaves_both_trees() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("target");
        let stage = dir.path().join(".stage-run");
        let backup = dir.path().join(".backup-run");
        fs::create_dir(&target).expect("target");
        fs::create_dir(&stage).expect("stage");
        let old_file = target.join("old.txt");
        let new_file = stage.join("new.txt");
        fs::write(&old_file, "old").expect("old file");
        fs::write(&new_file, "new").expect("new file");
        let held = hold_child(&old_file);

        let error = checked_swap(&stage, &target, Duration::from_millis(100))
            .expect_err("the open child blocks the target rename");
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&old_file).expect("old file"), "old");
        assert_eq!(fs::read_to_string(&new_file).expect("staged file"), "new");
        assert!(!backup.exists());
        assert!(!super::metadata_sidecar_path(&backup).exists());
        drop(held);

        let message = error.to_string();
        assert!(
            message.contains(&format!(
                "failed to rename '{}' to '{}'",
                target.display(),
                backup.display()
            )),
            "{message}"
        );
        assert!(message.contains("rename retry limit reached"), "{message}");
        assert!(message.contains("(os error 5)"), "{message}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_publishes_staged_directory_to_new_target() {
        let dir = tempdir().expect("tempdir");
        let staging_dir = dir.path().join(".stage");
        let target_dir = dir.path().join("target");
        fs::create_dir(&staging_dir).expect("staging dir");
        fs::write(staging_dir.join("payload.txt"), "payload").expect("payload");
        assert!(!target_dir.exists());

        let outcome = replace_dir_atomically(
            &staging_dir,
            &target_dir,
            "test-run",
            "test-target",
            ".backup",
        )
        .expect("publish staged directory");

        assert_eq!(outcome.cleanup_warning, None);
        assert!(!staging_dir.exists());
        assert_eq!(
            fs::read_to_string(target_dir.join("payload.txt")).expect("target payload"),
            "payload"
        );
    }

    /// 1С пишет журнал не только в UTF-8: на русской Windows это обычно cp1251, а с
    /// отметкой порядка байтов — UTF-16. Раньше такой журнал не читался вовсе, и
    /// замечания инструмента пропадали.
    #[test]
    fn a_platform_log_is_decoded_by_its_own_encoding() {
        let text = "{CommonModules.Тест(12,3)}: Ошибка компиляции";

        let utf8 = decode_platform_log(text.as_bytes()).expect("utf-8");
        assert_eq!(utf8, text);

        let mut with_bom = vec![0xEF, 0xBB, 0xBF];
        with_bom.extend_from_slice(text.as_bytes());
        assert_eq!(decode_platform_log(&with_bom).expect("utf-8 bom"), text);

        let mut utf16le = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            utf16le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_platform_log(&utf16le).expect("utf-16le"), text);

        let mut utf16be = vec![0xFE, 0xFF];
        for unit in text.encode_utf16() {
            utf16be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode_platform_log(&utf16be).expect("utf-16be"), text);

        // cp1251: кириллица — по одному байту, начиная с 0xC0 для «А».
        let cp1251: Vec<u8> = text
            .chars()
            .map(|ch| match ch {
                ascii if ascii.is_ascii() => ascii as u8,
                cyrillic => {
                    let index = CP1251_HIGH
                        .iter()
                        .position(|candidate| *candidate == cyrillic)
                        .expect("character is representable in cp1251");
                    0x80 + index as u8
                }
            })
            .collect();
        assert!(
            std::str::from_utf8(&cp1251).is_err(),
            "the cp1251 sample must not be valid utf-8, or the test proves nothing"
        );
        assert_eq!(decode_platform_log(&cp1251).expect("cp1251"), text);
    }

    /// The temporary file keeps the target's name and the replaced file keeps its mode.
    #[cfg(unix)]
    #[test]
    fn an_atomic_write_keeps_the_mode_and_leaves_no_candidate() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("ConfigDumpInfo.xml");
        fs::write(&target, "old").expect("old");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o664)).expect("mode");
        let mut seen = None;
        super::write_file_atomically(&target, |file| {
            seen = fs::read_dir(dir.path())
                .expect("list")
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .find(|name| name != "ConfigDumpInfo.xml");
            file.write_all(b"new")
        })
        .expect("write");
        let candidate = seen.expect("a candidate exists while writing");
        assert!(
            candidate.starts_with("ConfigDumpInfo.xml.candidate-"),
            "{candidate}"
        );
        assert_eq!(fs::read(&target).expect("target"), b"new");
        let mode = fs::metadata(&target).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o664);
        assert_eq!(fs::read_dir(dir.path()).expect("list").count(), 1);
    }

    /// A new file gets the mode `File::create` gives under the same umask, not `0o600`.
    #[cfg(unix)]
    #[test]
    fn an_atomic_write_of_a_new_file_follows_the_umask() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("dir");
        let reference = dir.path().join("reference");
        fs::File::create(&reference).expect("reference");
        let target = dir.path().join("identity");
        super::write_file_atomically(&target, |_| Ok(())).expect("write");
        let mode = |path: &Path| fs::metadata(path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&target), mode(&reference));
    }

    #[test]
    fn an_atomic_write_refuses_a_path_without_a_file_name() {
        let error =
            super::write_file_atomically(Path::new("/"), |_| Ok(())).expect_err("no file name");
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }

    /// Пустой путь — родитель голого относительного имени — означает текущий каталог (#443).
    #[test]
    fn an_empty_parent_is_the_current_directory_for_fsync() {
        super::best_effort_fsync_dir(std::path::Path::new("")).expect("fsync of the current dir");
    }
}
