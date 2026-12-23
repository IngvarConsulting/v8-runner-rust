use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

/// Open without following the final link. On Windows a held directory cannot be renamed.
pub(crate) fn open_direct_entry(
    path: &Path,
    directory: bool,
    subject: &str,
) -> std::io::Result<std::fs::File> {
    let reject_alias = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{subject} uses an indirect filesystem route"),
        )
    };
    if is_indirect_entry(&std::fs::symlink_metadata(path)?) {
        return Err(reject_alias());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            libc::O_NONBLOCK | libc::O_NOFOLLOW | if directory { libc::O_DIRECTORY } else { 0 },
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        if directory {
            options.access_mode(FILE_READ_ATTRIBUTES);
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        } else {
            options.share_mode(FILE_SHARE_READ);
        }
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if is_indirect_entry(&metadata) {
        return Err(reject_alias());
    }
    if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{subject} has an unexpected filesystem object"),
        ));
    }
    Ok(file)
}

pub(crate) fn is_indirect_entry(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FilesystemObjectIdentity {
    #[cfg(unix)]
    Unix { device: u64, inode: u64 },
    #[cfg(windows)]
    Windows { volume_serial: u32, file_index: u64 },
    #[cfg(not(any(unix, windows)))]
    Portable {
        canonical_path: PathBuf,
        created: Option<std::time::SystemTime>,
    },
}

impl FilesystemObjectIdentity {
    pub(crate) fn reliable(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Windows {
                file_index,
                volume_serial,
            } => *file_index != 0 && *volume_serial != 0,
            #[cfg(unix)]
            Self::Unix { inode, .. } => *inode != 0,
            #[cfg(not(any(unix, windows)))]
            Self::Portable { .. } => false,
        }
    }
}

pub fn filesystem_object_identity(path: &Path) -> std::io::Result<FilesystemObjectIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(path)?;
        Ok(FilesystemObjectIdentity::Unix {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };

        // Let std handle long Windows paths for both files and directories.
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        open_file_identity(&file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let metadata = std::fs::metadata(path)?;
        Ok(FilesystemObjectIdentity::Portable {
            canonical_path: std::fs::canonicalize(path)?,
            created: metadata.created().ok(),
        })
    }
}

/// Identity of the object an open handle refers to — the same value
/// `filesystem_object_identity` gives for the path that names it. A file removed or
/// replaced after it was opened no longer matches its former name.
pub fn open_file_identity(file: &std::fs::File) -> std::io::Result<FilesystemObjectIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok(FilesystemObjectIdentity::Unix {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        let information = windows_file_info(file.as_raw_handle())?;
        Ok(FilesystemObjectIdentity::Windows {
            volume_serial: information.dwVolumeSerialNumber,
            file_index: ((information.nFileIndexHigh as u64) << 32)
                | information.nFileIndexLow as u64,
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "open file identity is not available on this platform",
        ))
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static FILE_STAMP_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) type FileStamp = (FilesystemObjectIdentity, FileChangeTime);

/// Compare two reads by name during publication. Read both attributes
/// from the same open file even if an editor replaces the directory entry.
pub(crate) fn file_stamp(path: &Path) -> std::io::Result<FileStamp> {
    #[cfg(test)]
    FILE_STAMP_READS.with(|count| count.set(count.get() + 1));
    open_file_stamp(&std::fs::File::open(path)?)
}

pub(crate) fn open_file_stamp(file: &std::fs::File) -> std::io::Result<FileStamp> {
    Ok((open_file_identity(file)?, open_file_change_time(file)?))
}

/// Native metadata-change time of an open object. Unlike the writable modification
/// time, this also detects a rewrite whose original bytes and mtime were restored.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileChangeTime(i128);

impl FileChangeTime {
    /// Exclude coarse and recent observations where another write can have the same time.
    pub(crate) fn precedes_scan(&self, started: u64) -> bool {
        #[cfg(windows)]
        let ns = (self.0 - 116_444_736_000_000_000) * 100;
        #[cfg(not(windows))]
        let ns = self.0;
        ns > 0 && ns % 1_000_000_000 != 0 && ns < i128::from(started.saturating_sub(2_000_000_000))
    }
}

pub fn open_file_change_time(file: &std::fs::File) -> std::io::Result<FileChangeTime> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok(FileChangeTime(
            i128::from(metadata.ctime()) * 1_000_000_000 + i128::from(metadata.ctime_nsec()),
        ))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
        };
        let mut information = FILE_BASIC_INFO::default();
        // SAFETY: the file retains this valid handle, and the buffer and length
        // describe one FILE_BASIC_INFO that the call only initializes.
        let success = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                std::ptr::from_mut(&mut information).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if success == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(FileChangeTime(i128::from(information.ChangeTime)))
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "native file change time is not available on this platform",
        ))
    }
}

#[cfg(windows)]
fn windows_file_info(
    handle: windows_sys::Win32::Foundation::HANDLE,
) -> std::io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the caller keeps `handle` open for the duration of the call, and
    // `information` is a valid out-pointer the call only writes.
    let success = unsafe { GetFileInformationByHandle(handle, &mut information) };
    if success == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(information)
}

pub(crate) fn single_link(file: &std::fs::File) -> std::io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        Ok(windows_file_info(file.as_raw_handle())?.nNumberOfLinks == 1)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(file.metadata()?.nlink() == 1)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = file;
        Ok(false)
    }
}

/// Том, на котором лежит путь: устройство на Unix, серийный номер тома на Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeId(u64);

impl VolumeId {
    #[cfg(test)]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Том пути или, если его ещё нет, ближайшего существующего предка: каталог, который раннер
/// только создаст, ляжет на том своего родителя.
pub fn volume_of(path: &Path) -> std::io::Result<VolumeId> {
    // Канонический путь несёт и несуществующий остаток: том спрашивается у его
    // ближайшего существующего предка.
    let canonical = nearest_existing_canonical_path(path)?;
    let existing = canonical
        .ancestors()
        .find(|ancestor| std::fs::symlink_metadata(ancestor).is_ok())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("no existing ancestor for path '{}'", path.display()),
            )
        })?;
    match filesystem_object_identity(existing)? {
        #[cfg(unix)]
        FilesystemObjectIdentity::Unix { device, .. } => Ok(VolumeId(device)),
        #[cfg(windows)]
        FilesystemObjectIdentity::Windows { volume_serial, .. } => {
            Ok(VolumeId(u64::from(volume_serial)))
        }
        #[cfg(not(any(unix, windows)))]
        FilesystemObjectIdentity::Portable { .. } => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "the volume of a path is not known on this platform",
        )),
    }
}

/// Returns true when `value` can be safely used as a single file/path segment.
pub fn is_safe_path_segment(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }

    let mut components = Path::new(value).components();
    let is_single_normal_component =
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
    if !is_single_normal_component {
        return false;
    }

    !value.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'
            )
    })
}

/// A publication may create missing parents. Keep the identity of the original
/// existing ancestor, even after a closer parent becomes available.
#[derive(Clone, Debug)]
pub(crate) struct PublicationTarget {
    pub(crate) resolved: PathBuf,
    object: Option<FilesystemObjectIdentity>,
    ancestor: PathBuf,
    ancestor_id: FilesystemObjectIdentity,
}

impl PublicationTarget {
    pub(crate) fn observe(path: &Path) -> std::io::Result<Self> {
        let resolved = nearest_existing_canonical_path(path)?;
        let mut ancestor = std::path::absolute(path)?;
        while ancestor.pop() {
            if let Some(ancestor_id) = Self::identity(&ancestor)? {
                return Ok(Self {
                    resolved,
                    object: Self::identity(path)?,
                    ancestor,
                    ancestor_id,
                });
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "publication target has no existing parent",
        ))
    }

    pub(crate) fn matches(&self, path: &Path) -> std::io::Result<bool> {
        Ok(nearest_existing_canonical_path(path)? == self.resolved
            && Self::identity(&self.ancestor)?.as_ref() == Some(&self.ancestor_id)
            && Self::identity(path)? == self.object)
    }

    fn identity(path: &Path) -> std::io::Result<Option<FilesystemObjectIdentity>> {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        let id = filesystem_object_identity(path)?;
        if !id.reliable() {
            return Err(std::io::Error::other(format!(
                "cannot verify filesystem identity of '{}'",
                path.display()
            )));
        }
        Ok(Some(id))
    }
}

pub fn nearest_existing_canonical_path(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    #[cfg(windows)]
    if let Some(native) = checked_windows_parent_components(&absolute)? {
        return resolve_existing_ancestor(&native);
    }

    resolve_existing_ancestor(&absolute)
}

#[cfg(windows)]
fn checked_windows_parent_components(absolute: &Path) -> std::io::Result<Option<PathBuf>> {
    if matches!(absolute.components().next(), Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim())
    {
        return Ok(None);
    }

    // Win32 folds `..` before opening the path. Check each prefix it would
    // erase, then resolve the native spelling so identity checks name the
    // same target as callers that perform I/O with the original path.
    let mut components = absolute.components();
    let mut has_parent = false;
    while let Some(component) = components.next_back() {
        if component == Component::ParentDir {
            let prefix = std::path::absolute(components.as_path())?;
            let resolved = resolve_existing_ancestor(&prefix)?;
            check_traversable_directory(&resolved)?;
            has_parent = true;
        }
    }
    has_parent
        .then(|| std::path::absolute(absolute))
        .transpose()
}

fn resolve_existing_ancestor(absolute: &Path) -> std::io::Result<PathBuf> {
    let mut existing = absolute;
    loop {
        match std::fs::symlink_metadata(existing) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                existing = existing.parent().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        format!("no existing ancestor for path '{}'", absolute.display()),
                    )
                })?;
            }
            Err(error) => return Err(error),
        }
    }

    let existing_canonical = std::fs::canonicalize(existing)?;
    if existing == absolute {
        return Ok(existing_canonical);
    }

    let suffix = absolute
        .strip_prefix(existing)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
    let mut resolved = existing_canonical;
    for component in suffix.components() {
        check_traversable_directory(&resolved)?;
        match component {
            Component::Normal(part) => {
                resolved.push(part);
                // After `..`, a new component can name an existing symlink. Resolve it
                // before processing the next component; never collapse it lexically.
                match std::fs::symlink_metadata(&resolved) {
                    Ok(_) => resolved = std::fs::canonicalize(&resolved)?,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            Component::ParentDir => {
                resolved.pop(); // At a filesystem root, pop leaves the root unchanged.
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "path '{}' contains unsupported component '{}'",
                        absolute.display(),
                        component.as_os_str().to_string_lossy()
                    ),
                ));
            }
        }
    }

    Ok(resolved)
}

fn check_traversable_directory(path: &Path) -> std::io::Result<()> {
    // A missing directory may be traversed in the planned path, but a file may not.
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_dir() => Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!("cannot traverse file '{}'", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Snapshot bindings compare canonical paths exactly. Unlike lock identities,
/// they must not merge distinct names on case-sensitive volumes or lossy UTF-8 names.
/// The caller resolves filesystem aliases before asking for the binding.
pub fn snapshot_path_identity(path: &Path) -> String {
    let mut hasher = Sha256::new();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hasher.update(path.as_os_str().as_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        for unit in path.as_os_str().encode_wide() {
            hasher.update(unit.to_le_bytes());
        }
    }
    #[cfg(not(any(unix, windows)))]
    hasher.update(path.as_os_str().as_encoded_bytes());
    format!("{:x}", hasher.finalize())
}

/// A comparison key for caseless names with canonically equivalent spellings.
pub(crate) fn canonical_caseless(value: &str) -> String {
    use unicode_casefold::UnicodeCaseFold;
    use unicode_normalization::UnicodeNormalization;
    value.nfd().case_fold().nfd().collect()
}

pub fn stable_path_identity(path: &Path) -> String {
    let mut hasher = Sha256::new();
    let path = path.to_string_lossy();
    #[cfg(any(windows, target_os = "macos"))]
    let path = canonical_caseless(&path);
    hasher.update(path.as_bytes());
    let digest = hasher.finalize();
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn hashed_lock_path(path: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("path has no parent: {}", path.display()),
        )
    })?;
    Ok(parent.join(format!(".{prefix}-{}.lock", stable_path_identity(path))))
}

pub fn is_filesystem_root(path: &Path) -> bool {
    path.parent().is_none()
}

const VERBATIM_PREFIX: &str = r"\\?\";
const VERBATIM_UNC_PREFIX: &str = r"\\?\UNC\";

pub fn strip_windows_verbatim_prefix(value: &str) -> String {
    if let Some(rest) = value.strip_prefix(VERBATIM_UNC_PREFIX) {
        return format!(r"\\{rest}");
    }

    if let Some(rest) = value.strip_prefix(VERBATIM_PREFIX) {
        return rest.to_owned();
    }

    value.to_owned()
}

/// Текст ответа команды без приставки `\\?\` у путей. Единственный проход на выходе: канонический
/// путь хранит приставку, потому что на его тексте стоят замки и хеш-память, а человеку и
/// агенту она не нужна. Вне Windows такая запись — допустимое имя файла, и текст не меняется.
pub fn response_text(text: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        without_verbatim_prefixes(text, r"\")
    } else {
        Cow::Borrowed(text)
    }
}

/// [`response_text`] для уже сериализованного JSON: там каждая обратная косая записана двумя.
/// Текст, а не `Value`: через `Value` у ответа поменялся бы порядок ключей.
pub fn response_json(json: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        without_verbatim_prefixes(json, r"\\")
    } else {
        Cow::Borrowed(json)
    }
}

/// Снимает приставку перед диском и у `UNC`. У `\\?\Volume{…}\` обычного написания нет, и он
/// остаётся как есть. Конца пути в тексте не видно, поэтому имена, которые без приставки
/// значат другое (`con.cf`, `out.`), не различаются: это принятый риск показанного пути.
fn without_verbatim_prefixes<'a>(text: &'a str, backslash: &str) -> Cow<'a, str> {
    let prefix = VERBATIM_PREFIX.replace('\\', backslash);
    if !text.contains(&prefix) {
        return Cow::Borrowed(text);
    }
    let unc = VERBATIM_UNC_PREFIX.replace('\\', backslash);
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&prefix) {
        plain.push_str(&rest[..at]);
        let found = &rest[at..];
        if let Some(tail) = found.strip_prefix(&unc) {
            plain.push_str(backslash);
            plain.push_str(backslash);
            rest = tail;
        } else {
            let tail = &found[prefix.len()..];
            if !names_a_drive(tail, backslash) {
                plain.push_str(&prefix);
            }
            rest = tail;
        }
    }
    plain.push_str(rest);
    Cow::Owned(plain)
}

fn names_a_drive(text: &str, backslash: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && text[2..].starts_with(backslash)
}

/// Путь, который процессу без приставки `\\?\` не передать (`\\?\Volume{…}\`). Называет только
/// сам путь, а не аргумент целиком: в том же аргументе бывает пароль строки соединения.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the path '{path}' cannot be passed to a process without the \\\\?\\ prefix")]
pub struct UnexpressiblePath {
    /// Путь от приставки до `"`, `;` или конца аргумента.
    pub path: String,
}

/// Аргументы и рабочий каталог дочернего процесса в том виде, в каком он их получит.
#[derive(Debug)]
pub struct ChildLine<'a> {
    pub args: Vec<Cow<'a, str>>,
    pub workdir: Option<Cow<'a, Path>>,
}

/// Единственный владелец правила для всех запусков раннера
/// (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`): аргументы и рабочий
/// каталог без приставки `\\?\` у путей в них. Конфигуратор и `ibcmd` путь с приставкой не
/// находят («Файл не обнаружен»), а канонический путь раннера её несёт. Путь ищется по всему
/// тексту аргумента, поэтому `File="\\?\E:\ib"` и `--db-path=\\?\E:\ib` тоже очищаются. Путь,
/// который без приставки не выразить, — отказ: такой процесс не запускают. Вне Windows такая
/// запись — допустимое имя файла, и строка не меняется. Рабочий каталог не в UTF-8 остаётся как
/// есть: приставку в нём текстом не распознать.
pub fn child_line<'a>(
    args: &'a [String],
    workdir: Option<&'a Path>,
) -> Result<ChildLine<'a>, UnexpressiblePath> {
    let args = args
        .iter()
        .map(|arg| child_text(arg))
        .collect::<Result<Vec<_>, _>>()?;
    let workdir = match workdir {
        None => None,
        Some(dir) => Some(match dir.to_str() {
            None => Cow::Borrowed(dir),
            Some(text) => match child_text(text)? {
                Cow::Borrowed(_) => Cow::Borrowed(dir),
                Cow::Owned(plain) => Cow::Owned(PathBuf::from(plain)),
            },
        }),
    };
    Ok(ChildLine { args, workdir })
}

fn child_text(text: &str) -> Result<Cow<'_, str>, UnexpressiblePath> {
    if !cfg!(windows) {
        return Ok(Cow::Borrowed(text));
    }
    let plain = without_verbatim_prefixes(text, r"\");
    match plain.find(VERBATIM_PREFIX) {
        None => Ok(plain),
        Some(at) => {
            let rest = &plain[at..];
            let end = rest.find(['"', ';']).unwrap_or(rest.len());
            Err(UnexpressiblePath {
                path: rest[..end].to_owned(),
            })
        }
    }
}

/// Путь не в UTF-8 возвращается как есть: через `display()` он потерял бы байты, а
/// префикс `\\?\` у такого пути не распознать текстом.
pub fn normalize_windows_verbatim_path(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) => PathBuf::from(strip_windows_verbatim_prefix(text)),
        None => path.to_path_buf(),
    }
}

/// Единственное правило путей из настроек: абсолютный путь остаётся собой, относительный
/// считается от `base` — каталога основного `v8project.yaml`.
///
/// Приставка `\\?\` снимается с `base` и `path` до сборки: внутри такого пути `/` не
/// разделитель, а `.` — обычное имя, и разбор компонентов оставил бы их как есть. Дальше
/// результат собран из компонентов: внутренние `.` и повторные разделители уходят,
/// разделители становятся родными для ОС. Утилиты платформы получают путь в argv как есть,
/// и `E:\proj\./src/cf` `ibcmd` не прочёл (#4). `..` остаётся: свернуть его лексически
/// значит пройти мимо символьной ссылки.
pub fn resolve_from(base: &Path, path: &Path) -> PathBuf {
    let base = normalize_windows_verbatim_path(base);
    let path = normalize_windows_verbatim_path(path);
    base.join(path).components().collect()
}

/// Would removing children of this directory remove an existing input or a link in its path?
pub(crate) fn cleanup_touches_input(directory: &Path, input: &Path) -> std::io::Result<bool> {
    let directory = nearest_existing_canonical_path(directory)?;
    let mut pending = vec![input.to_owned()];
    let mut checked = std::collections::HashSet::new();
    while let Some(path) = pending.pop() {
        if !checked.insert(path.clone()) {
            continue;
        }
        if std::fs::canonicalize(&path)?.starts_with(&directory) {
            return Ok(true);
        }
        if let Some(parent) = path.parent() {
            // canonicalize() returns the endpoint. A cleanup can also unlink an
            // intermediate link, including one reached through a relative link target.
            if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
                pending.push(parent.join(std::fs::read_link(&path)?));
            }
            pending.push(parent.to_owned());
        }
    }
    Ok(false)
}

/// Абсолютный путь от рабочего каталога процесса тем же правилом, что [`resolve_from`]:
/// абсолютный путь тоже собирается из компонентов, рабочий каталог для него не читается.
/// Для мест, где путь ещё может прийти относительным (настройки, собранные в коде, а не
/// загрузчиком); загрузчик отдаёт пути проекта уже абсолютными.
pub fn absolute_from_current_dir(path: &Path) -> std::io::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(resolve_from(Path::new(""), path));
    }
    Ok(resolve_from(&std::env::current_dir()?, path))
}

/// Абсолютный путь без `.` и `..`, свёрнутый лексически: файловая система не читается, и
/// путь может ещё не существовать. `..` у корня остаётся корнем. Так `std::path::absolute`
/// уже отвечает на Windows; на Unix он `..` сохраняет.
pub fn lexically_normal_absolute(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(normal.components().next_back(), Some(Component::Normal(_))) {
                    normal.pop();
                }
            }
            other => normal.push(other),
        }
    }
    normal
}

/// Путь в том виде, в каком его сравнивают проверки каталогов раннера: ссылки и `..` разрешены
/// по ближайшему существующему предку (файловая система только читается), префикс `\\?\` снят,
/// а на Windows регистр не различается — `SRC` и `src` там один каталог.
pub fn compared_path(path: &Path) -> PathBuf {
    let normal = lexically_normal_absolute(path);
    let resolved = normalize_windows_verbatim_path(
        &nearest_existing_canonical_path(&normal).unwrap_or(normal),
    );
    if cfg!(windows) {
        PathBuf::from(resolved.to_string_lossy().to_lowercase())
    } else {
        resolved
    }
}

#[cfg(test)]
mod tests {
    use super::{
        filesystem_object_identity, hashed_lock_path, is_filesystem_root, is_safe_path_segment,
        lexically_normal_absolute, nearest_existing_canonical_path,
        normalize_windows_verbatim_path, resolve_from, response_json, response_text,
        stable_path_identity, strip_windows_verbatim_prefix, without_verbatim_prefixes,
    };
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[cfg(unix)]
    #[test]
    fn lexically_normal_absolute_folds_dots_without_reading_the_file_system() {
        assert_eq!(
            lexically_normal_absolute(std::path::Path::new("/missing/proj/./a/../../main.cf")),
            PathBuf::from("/missing/main.cf")
        );
        assert_eq!(
            lexically_normal_absolute(std::path::Path::new("/../out")),
            PathBuf::from("/out")
        );
    }

    #[test]
    fn safe_path_segment_rejects_control_characters() {
        assert!(!is_safe_path_segment("Sales\nAddon"));
        assert!(!is_safe_path_segment("Sales\tAddon"));
    }

    #[test]
    fn nearest_existing_canonical_path_uses_existing_ancestor() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join("root");
        fs::create_dir_all(&root).expect("root");

        let resolved =
            nearest_existing_canonical_path(&root.join("nested").join("target")).expect("resolved");

        assert_eq!(
            resolved,
            std::fs::canonicalize(&root)
                .expect("canonical root")
                .join("nested")
                .join("target")
        );
    }

    #[test]
    fn planned_path_resolves_missing_parent_components_without_writes() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("missing/../work");

        assert_eq!(
            nearest_existing_canonical_path(&path).expect("planned path"),
            fs::canonicalize(dir.path())
                .expect("canonical root")
                .join("work")
        );
        assert_eq!(fs::read_dir(dir.path()).expect("entries").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn planned_path_resolves_symlinks_reached_after_missing_parent_components() {
        let dir = tempdir().expect("tempdir");
        let real = dir.path().join("real/nested");
        fs::create_dir_all(&real).expect("real directory");
        std::os::unix::fs::symlink(&real, dir.path().join("link")).expect("symlink");
        let canonical_real = fs::canonicalize(&real).expect("canonical real");

        for prefix in ["", "missing/../"] {
            assert_eq!(
                nearest_existing_canonical_path(&dir.path().join(format!("{prefix}link/child")))
                    .expect("symlink child"),
                canonical_real.join("child")
            );
            assert_eq!(
                nearest_existing_canonical_path(&dir.path().join(format!("{prefix}link/../child")))
                    .expect("symlink parent"),
                canonical_real.parent().expect("real parent").join("child")
            );
        }
        assert!(!dir.path().join("missing").exists());
        assert!(!real.join("child").exists());
    }

    #[cfg(unix)]
    #[test]
    fn planned_path_rejects_dangling_symlinks_instead_of_treating_them_as_missing() {
        let dir = tempdir().expect("tempdir");
        std::os::unix::fs::symlink(dir.path().join("absent"), dir.path().join("link"))
            .expect("dangling symlink");

        for suffix in ["link", "link/child", "missing/../link/child"] {
            assert_eq!(
                nearest_existing_canonical_path(&dir.path().join(suffix))
                    .expect_err("dangling link")
                    .kind(),
                std::io::ErrorKind::NotFound
            );
        }
        assert!(!dir.path().join("missing").exists());
    }

    #[test]
    fn planned_path_rejects_regular_file_traversal_even_before_parent_components() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("file"), "content").expect("file");

        for suffix in [
            "file/child",
            "file/../child",
            "file/child/../../sibling",
            "missing/../file/../child",
        ] {
            assert!(
                nearest_existing_canonical_path(&dir.path().join(suffix)).is_err(),
                "must reject file traversal: {suffix}"
            );
        }
        assert!(!dir.path().join("missing").exists());
    }

    #[cfg(windows)]
    #[test]
    fn planned_path_matches_native_windows_target_after_junction_and_parent() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("physical/nested");
        fs::create_dir_all(&target).expect("junction target");
        junction::create(&target, dir.path().join("link")).expect("junction");
        let native = dir.path().join("out.cf");
        let requested = dir.path().join(r"link\..\out.cf");

        assert_eq!(
            nearest_existing_canonical_path(&requested).expect("planned target"),
            fs::canonicalize(dir.path())
                .expect("canonical directory")
                .join("out.cf")
        );
        fs::write(&requested, "artifact").expect("native write");
        let resolved = nearest_existing_canonical_path(&requested).expect("published target");
        assert_eq!(resolved, fs::canonicalize(&native).expect("native target"));
        assert_eq!(
            filesystem_object_identity(&resolved).expect("resolved identity"),
            filesystem_object_identity(&requested).expect("native identity")
        );
        assert!(!dir.path().join("physical/out.cf").exists());
    }

    #[test]
    fn planned_path_parent_components_stop_at_filesystem_root() {
        let dir = tempdir().expect("tempdir");
        let canonical_dir = fs::canonicalize(dir.path()).expect("canonical directory");
        let mut path = dir.path().join("missing");
        for _ in 0..canonical_dir.components().count() + 3 {
            path.push("..");
        }

        assert_eq!(
            nearest_existing_canonical_path(&path).expect("root"),
            canonical_dir.ancestors().last().expect("filesystem root")
        );
        assert_eq!(fs::read_dir(dir.path()).expect("entries").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn stable_path_identity_is_canonical_for_symlinked_paths() {
        let dir = tempdir().expect("tempdir");
        let real = dir.path().join("real");
        let link = dir.path().join("link");
        fs::create_dir_all(&real).expect("real");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        let real = std::fs::canonicalize(&real).expect("canonical real");
        let link = std::fs::canonicalize(&link).expect("canonical link");

        assert_eq!(stable_path_identity(&real), stable_path_identity(&link));
    }

    #[test]
    fn hashed_lock_path_uses_parent_directory() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("main");
        let lock_path = hashed_lock_path(&target, "dump").expect("lock path");

        assert_eq!(lock_path.parent(), Some(dir.path()));
        assert!(lock_path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|name| name.starts_with(".dump-") && name.ends_with(".lock")));
    }

    #[test]
    fn filesystem_object_identity_changes_when_directory_is_replaced() {
        let dir = tempdir().expect("tempdir");
        let observed = dir.path().join("observed");
        fs::create_dir(&observed).expect("observed");
        let before = filesystem_object_identity(&observed).expect("before");

        fs::rename(&observed, dir.path().join("original")).expect("move original");
        fs::create_dir(&observed).expect("replace observed");
        let after = filesystem_object_identity(&observed).expect("after");

        assert_ne!(before, after);
    }

    #[cfg(windows)]
    #[test]
    fn filesystem_object_identity_handles_long_windows_paths() {
        use std::os::windows::ffi::OsStrExt;

        let dir = tempdir().expect("tempdir");
        let mut parent = normalize_windows_verbatim_path(dir.path());
        while parent.as_os_str().encode_wide().count() < 260 {
            parent.push("Конфигурация");
        }
        fs::create_dir_all(&parent).expect("long directory");
        let path = parent.join("Module.bsl");
        let file = fs::File::create_new(&path).expect("original file");
        let original = super::open_file_identity(&file).expect("open file identity");
        assert_eq!(filesystem_object_identity(&path).expect("file"), original);
        assert_ne!(
            filesystem_object_identity(&parent).expect("directory"),
            original
        );

        fs::rename(&path, parent.join("original.bsl")).expect("move original");
        fs::write(&path, b"new").expect("replacement");
        assert_ne!(
            filesystem_object_identity(&path).expect("new file"),
            original
        );
    }

    #[test]
    fn filesystem_root_detection_matches_non_root_paths() {
        let dir = tempdir().expect("tempdir");
        assert!(!is_filesystem_root(dir.path()));
    }

    #[test]
    fn strips_windows_verbatim_drive_prefix() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\E:\Git_reps\MDM\src\cf"),
            r"E:\Git_reps\MDM\src\cf"
        );
    }

    #[test]
    fn strips_windows_verbatim_unc_prefix() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\server\share\ib"),
            r"\\server\share\ib"
        );
    }

    #[test]
    #[cfg(unix)]
    fn resolve_from_drops_current_dir_components_and_keeps_parent_dir() {
        let base = PathBuf::from("/srv/project");

        assert_eq!(
            resolve_from(&base, std::path::Path::new("./src//cf/./")),
            PathBuf::from("/srv/project/src/cf")
        );
        assert_eq!(
            resolve_from(&base.join("."), std::path::Path::new("../shared")),
            PathBuf::from("/srv/project/../shared")
        );
        assert_eq!(
            resolve_from(&base, std::path::Path::new("/opt/./va.epf")),
            PathBuf::from("/opt/va.epf")
        );
        assert_eq!(
            super::absolute_from_current_dir(std::path::Path::new("/opt/./tools//x"))
                .expect("absolute path needs no current directory"),
            PathBuf::from("/opt/tools/x")
        );
    }

    /// Сравнение текстом, а не `PathBuf`: равенство путей на Windows идёт по компонентам и
    /// не отличило бы `E:\proj/src` от `E:\proj\src`.
    #[test]
    #[cfg(windows)]
    fn resolve_from_builds_native_windows_paths() {
        fn resolved(base: &str, path: &str) -> String {
            resolve_from(std::path::Path::new(base), std::path::Path::new(path))
                .into_os_string()
                .into_string()
                .expect("utf-8 path")
        }

        assert_eq!(resolved(r"E:\proj", "./src/cf"), r"E:\proj\src\cf");
        assert_eq!(resolved(r"E:/proj", r"src/cf\x"), r"E:\proj\src\cf\x");
        assert_eq!(resolved(r"\\srv\share\p", r".\x"), r"\\srv\share\p\x");
        assert_eq!(resolved(r"\\?\C:\p", "x"), r"C:\p\x");
        assert_eq!(resolved(r"\\?\C:\proj\./src/cf", ""), r"C:\proj\src\cf");
        assert_eq!(
            resolved(r"E:\proj", r"\\?\C:\proj\./src/cf"),
            r"C:\proj\src\cf"
        );
        assert_eq!(resolved(r"E:\proj", r"..\shared"), r"E:\proj\..\shared");
        assert_eq!(
            resolved(r"E:\proj", r"D:\other\.\va.epf"),
            r"D:\other\va.epf"
        );
    }

    /// Аргумент процесса теряет приставку у пути и там, где путь — часть значения
    /// (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`).
    #[test]
    #[cfg(windows)]
    fn a_process_argument_names_a_path_without_the_verbatim_prefix() {
        let args: Vec<String> = [
            r"\\?\C:\Каталог с пробелами\конфигурация.cf",
            r"\\?\UNC\srv\share\база.dt",
            r#"File="\\?\E:\ib""#,
            r"--db-path=\\?\E:\ib",
            r"/DisableStartupDialogs",
        ]
        .map(str::to_owned)
        .into();
        let line = super::child_line(&args, Some(std::path::Path::new(r"\\?\E:\work")))
            .expect("expressible");
        assert_eq!(
            line.args,
            [
                r"C:\Каталог с пробелами\конфигурация.cf",
                r"\\srv\share\база.dt",
                r#"File="E:\ib""#,
                r"--db-path=E:\ib",
                r"/DisableStartupDialogs",
            ]
        );
        assert_eq!(
            line.workdir.as_deref(),
            Some(std::path::Path::new(r"E:\work"))
        );
    }

    /// Путь тома без буквы без приставки не выразить: процесс такой аргумент не получает, а отказ
    /// называет путь, но не пароль из того же аргумента.
    #[test]
    #[cfg(windows)]
    fn a_volume_path_cannot_reach_a_process() {
        let volume = r"\\?\Volume{0b2c1f4e-1111-2222-3333-444455556666}\ib";
        let args = vec![format!(r#"File="{volume}";Usr="u";Pwd="secret""#)];
        let refused = super::child_line(&args, None).expect_err("a volume path is refused");
        assert_eq!(refused.path, volume);
        assert!(!refused.to_string().contains("secret"), "{refused}");
        assert!(super::child_line(&[], Some(std::path::Path::new(volume))).is_err());
    }

    #[test]
    fn verbatim_prefixes_leave_text_before_a_drive_and_at_a_unc_name() {
        for (text, plain) in [
            (r"\\?\E:\proj\main.cf", r"E:\proj\main.cf"),
            (r"\\?\UNC\srv\share\main.cf", r"\\srv\share\main.cf"),
            (
                r"output '\\?\E:\a b\м.cf' is held by '\\?\UNC\srv\s'",
                r"output 'E:\a b\м.cf' is held by '\\srv\s'",
            ),
            (r"\\?\Volume{1234}\main.cf", r"\\?\Volume{1234}\main.cf"),
            (r"\\?\E:", r"\\?\E:"),
            (r"E:\proj\main.cf", r"E:\proj\main.cf"),
        ] {
            assert_eq!(without_verbatim_prefixes(text, r"\"), plain, "{text}");
            let json = serde_json::to_string(text).expect("json");
            let parsed: String =
                serde_json::from_str(&without_verbatim_prefixes(&json, r"\\")).expect("still JSON");
            assert_eq!(parsed, plain, "{json}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_response_off_windows_keeps_a_file_name_spelled_like_the_prefix() {
        let name = r"/tmp/\\?\E:\file";
        assert_eq!(response_text(name), name);
        let json = serde_json::to_string(name).expect("json");
        assert_eq!(response_json(&json), json);
    }

    #[cfg(windows)]
    #[test]
    fn a_response_on_windows_names_paths_without_the_verbatim_prefix() {
        assert_eq!(response_text(r"at \\?\E:\p"), r"at E:\p");
        assert_eq!(
            response_json(r#"{"output":"\\\\?\\E:\\p"}"#),
            r#"{"output":"E:\\p"}"#
        );
        let nested = serde_json::json!({"output": [r"\\?\E:\p"], "n": 1}).to_string();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&response_json(&nested)).expect("valid JSON"),
            serde_json::json!({"output": [r"E:\p"], "n": 1})
        );
    }

    #[test]
    fn normalize_windows_verbatim_path_leaves_regular_paths_unchanged() {
        let path = PathBuf::from("/tmp/project");

        assert_eq!(normalize_windows_verbatim_path(&path), path);
    }
}
