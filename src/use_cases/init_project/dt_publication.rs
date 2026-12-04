//! Publish a completed Windows DT restore without replacing another filesystem object.

use std::ffi::{c_void, OsStr, OsString};
#[cfg(test)]
use std::fs;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, ERROR_NO_MORE_FILES, HANDLE, NTSTATUS, STATUS_PENDING, STATUS_SUCCESS,
    UNICODE_STRING, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileDispositionInfo, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, SetFileInformationByHandle,
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    READ_CONTROL, SYNCHRONIZE, WRITE_DAC,
};
use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};

use crate::support::error::AppError;
use crate::support::path::open_file_identity;

mod permissions;
use permissions::DestinationPermissions;

const DATABASE: &str = "1Cv8.1CD";
const STAGE_CLEANUP_ACCESS: u32 =
    DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | FILE_TRAVERSE;

pub(super) struct StageRoot {
    path: PathBuf,
    root: File,
}

pub(super) fn pin_stage(root: &Path) -> Result<StageRoot, AppError> {
    let handle =
        open_directory(root, OpenFor::Cleanup).map_err(|error| access_error(root, error))?;
    Ok(StageRoot {
        path: root.to_path_buf(),
        root: handle,
    })
}

impl StageRoot {
    pub(super) fn verify(&self) -> Result<(), AppError> {
        check_directory_binding(&self.path, &self.root)
    }

    /// This walks and disposes exact handles, including the pinned root. A junction or
    /// symlink is a leaf: opening it never follows the reparse point.
    pub(super) fn cleanup(self) -> io::Result<()> {
        let names = child_names(&self.root)?.into_iter();
        let mut stack = vec![(self.root, names)];
        while let Some((parent, names)) = stack.last_mut() {
            let Some(name) = names.next() else {
                mark_deleted(parent)?;
                stack.pop();
                continue;
            };
            let child = open_child(parent, &name, OpenFor::Cleanup)?;
            let attributes = file_info(&child)?.dwFileAttributes;
            if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                == FILE_ATTRIBUTE_DIRECTORY
            {
                let names = child_names(&child)?.into_iter();
                stack.push((child, names));
            } else {
                mark_deleted(&child)?;
            }
        }
        Ok(())
    }
}

pub(super) struct Target {
    path: PathBuf,
    parent: File,
    // Missing and already-present directories have different publication rules.
    directory: Option<File>,
    exclusive: bool,
}

pub(super) enum Publication {
    Bound(Published),
    // The database was installed. A follow-up observation could not establish that the
    // final marker was still our marker, so metadata must be left alone.
    Unbound(AppError),
    InstalledWithError(AppError),
    // A native forward or rollback rename has no confirmed completion. The caller keeps
    // both locations and must leave their metadata alone.
    Uncertain(AppError),
}

pub(super) struct Published {
    path: PathBuf,
    parent: File,
    directory: File,
    marker: File,
}

impl Published {
    pub(super) fn verify(&self) -> Result<(), AppError> {
        check_directory_binding(parent_of(&self.path)?, &self.parent)?;
        check_directory_binding(&self.path, &self.directory)?;
        let named = open_child(&self.directory, OsStr::new(DATABASE), OpenFor::Inspect)
            .map_err(|error| access_error(&self.path.join(DATABASE), error))?;
        if checked_marker_identity(&named, &self.path)?
            != checked_marker_identity(&self.marker, &self.path)?
        {
            return Err(changed_marker(&self.path));
        }
        Ok(())
    }
}

pub(super) fn pin_parent(target: &Path) -> Result<File, AppError> {
    let parent = parent_of(target)?;
    open_directory(parent, OpenFor::Parent).map_err(|error| access_error(parent, error))
}

pub(super) fn observe(target: &Path) -> Result<Target, AppError> {
    observe_target(target, false)
}

pub(super) fn observe_exclusive(target: &Path) -> Result<Target, AppError> {
    observe_target(target, true)
}

fn observe_target(target: &Path, exclusive: bool) -> Result<Target, AppError> {
    if exclusive {
        require_absent_target(target)?;
    }
    let parent = pin_parent(target)?;
    let directory =
        match open_child(&parent, basename(target)?, OpenFor::Parent).and_then(require_directory) {
            Ok(_) if exclusive => return Err(target_exists(target)),
            Ok(directory) => {
                require_absent(&target.join(DATABASE))?;
                Some(directory)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(access_error(target, error)),
        };
    Ok(Target {
        path: target.to_path_buf(),
        parent,
        directory,
        exclusive,
    })
}

pub(super) fn publish(
    stage_base: &Path,
    target: &Path,
    observed: Target,
) -> Result<Publication, AppError> {
    match publish_phase(stage_base, target, observed) {
        Ok(outcome) => Ok(outcome),
        Err(MoveFailure::Refused(error)) => Err(error),
        Err(MoveFailure::Uncertain(error)) => Ok(Publication::Uncertain(error)),
        Err(MoveFailure::Installed(error)) => Ok(Publication::InstalledWithError(error)),
    }
}

enum MoveFailure {
    Refused(AppError),
    Uncertain(AppError),
    Installed(AppError),
}

impl From<AppError> for MoveFailure {
    fn from(error: AppError) -> Self {
        Self::Refused(error)
    }
}

fn publish_phase(
    stage_base: &Path,
    target: &Path,
    observed: Target,
) -> Result<Publication, MoveFailure> {
    if target != observed.path.as_path() {
        return Err(AppError::Runtime(
            "DT publication target differs from the path observed before restore".into(),
        )
        .into());
    }
    let (directory, marker) = match observed.directory {
        None => {
            let stage = open_directory(stage_base, OpenFor::MoveDirectory)
                .map_err(|error| access_error(stage_base, error))?;
            let permissions = DestinationPermissions::prepare(&observed.parent, [&stage])
                .map_err(|error| access_error(stage_base, error))?;
            // The directory rename can fail if a descendant handle remains open on Windows.
            // Capture the identity first and reopen by the resulting directory after commit.
            let staged_identity = {
                let marker = open_child(&stage, OsStr::new(DATABASE), OpenFor::Move)
                    .map_err(|error| access_error(&stage_base.join(DATABASE), error))?;
                checked_marker_identity(&marker, stage_base)?
            };
            check_directory_binding(stage_base, &stage)?;
            check_directory_binding(parent_of(target)?, &observed.parent)?;
            if observed.exclusive {
                require_absent_target(target)?;
            } else {
                require_absent(target)?;
            }
            permissions
                .check_parent(&observed.parent)
                .map_err(|error| access_error(target, error))?;
            move_entry(
                &stage,
                &observed.parent,
                basename(target)?,
                target,
                observed.exclusive,
            )?;
            // Carry the same marker handle through permission changes and metadata.
            let marker = permissions
                .apply(&observed.parent, [&stage], Some(&staged_identity))
                .map_err(|error| {
                    MoveFailure::Installed(installed_permissions_error(target, error))
                })?
                .ok_or_else(|| MoveFailure::Installed(changed_marker(target)))?;
            (stage, marker)
        }
        Some(directory) => {
            check_directory_binding(target, &directory)?;
            let marker = publish_into_existing(stage_base, target, &directory)?;
            (directory, marker)
        }
    };
    let published = Published {
        path: observed.path,
        parent: observed.parent,
        directory,
        marker,
    };
    Ok(match published.verify() {
        Ok(()) => Publication::Bound(published),
        Err(error) => Publication::Unbound(error),
    })
}

fn publish_into_existing(
    stage_base: &Path,
    target: &Path,
    directory: &File,
) -> Result<File, MoveFailure> {
    let stage = open_directory(stage_base, OpenFor::StageEntries)
        .map_err(|error| access_error(stage_base, error))?;
    let mut entries = child_names(&stage)
        .and_then(|names| {
            names
                .into_iter()
                .map(|name| {
                    let file = open_child(&stage, &name, OpenFor::Move)?;
                    let kind = node_kind(&file)?;
                    Ok(Entry { name, file, kind })
                })
                .collect::<io::Result<Vec<_>>>()
        })
        .map_err(|error| access_error(stage_base, error))?;

    // The inventory must contain a regular marker, held with the same exclusion as its peers.
    let Some(marker_index) = entries
        .iter()
        .position(|entry| entry.name == OsStr::new(DATABASE) && entry.kind == NodeKind::Regular)
    else {
        return Err(missing_database(stage_base).into());
    };
    check_directory_binding(stage_base, &stage)?;
    check_directory_binding(target, directory)?;
    // Refuse known collisions before the first mutation. The rename itself protects against
    // names that appear after this check.
    for entry in &entries {
        require_absent(&target.join(&entry.name))?;
    }
    let marker = entries.swap_remove(marker_index);
    let staged_roots = || {
        entries
            .iter()
            .map(|entry| &entry.file)
            .chain([&marker.file])
    };
    let permissions = DestinationPermissions::prepare(directory, staged_roots())
        .map_err(|error| access_error(stage_base, error))?;
    for (index, entry) in entries.iter().enumerate() {
        let destination = target.join(&entry.name);
        let moved = check_directory_binding(target, directory)
            .map_err(MoveFailure::from)
            .and_then(|()| move_entry(&entry.file, directory, &entry.name, &destination, false));
        if let Err(failure) = moved {
            return Err(rollback_confirmed_failure(
                &entries[..index],
                &stage,
                stage_base,
                target,
                failure,
            ));
        }
    }
    let destination = target.join(DATABASE);
    let committed = check_directory_binding(target, directory)
        .and_then(|()| {
            permissions
                .check_parent(directory)
                .map_err(|error| access_error(target, error))
        })
        .map_err(MoveFailure::from)
        .and_then(|()| {
            move_entry(
                &marker.file,
                directory,
                OsStr::new(DATABASE),
                &destination,
                false,
            )
        });
    if let Err(failure) = committed {
        return Err(rollback_confirmed_failure(
            &entries, &stage, stage_base, target, failure,
        ));
    }
    permissions
        .apply(directory, staged_roots(), None)
        .map_err(|error| installed_permissions_error(target, error))?;
    Ok(marker.file)
}

struct Entry {
    name: OsString,
    file: File,
    kind: NodeKind,
}

fn rollback_confirmed_failure(
    published: &[Entry],
    stage: &File,
    stage_path: &Path,
    target: &Path,
    failure: MoveFailure,
) -> MoveFailure {
    let MoveFailure::Refused(cause) = failure else {
        return failure;
    };
    let mut retained = Vec::new();
    for entry in published.iter().rev() {
        let path = target.join(&entry.name);
        match entry.kind {
            NodeKind::Regular => {
                // Use the original moved handle. A path lookup could resolve to another writer's
                // replacement. The handle excludes additional write/delete access throughout.
                let destination = stage_path.join(&entry.name);
                let reversed = check_directory_binding(stage_path, stage)
                    .map_err(MoveFailure::from)
                    .and_then(|()| {
                        move_entry(&entry.file, stage, &entry.name, &destination, false)
                    });
                match reversed {
                    Ok(()) => {}
                    Err(MoveFailure::Refused(error)) => {
                        retained.push(format!("'{}' ({error})", path.display()));
                    }
                    Err(MoveFailure::Uncertain(error) | MoveFailure::Installed(error)) => {
                        return MoveFailure::Uncertain(error.with_context(format!(
                            "DT publication failed ({cause}); rollback stopped at '{}' after an unconfirmed rename",
                            path.display()
                        )));
                    }
                }
            }
            NodeKind::Directory => {
                // A directory handle excludes deleting or writing the object, but does not
                // exclude inserting new children by name. Do not move an exposed subtree back
                // into scratch, where cleanup would remove those children.
                retained.push(format!("'{}' (contents cannot be secured)", path.display()));
            }
        }
    }
    MoveFailure::Refused(if retained.is_empty() {
        cause
    } else {
        cause.with_context(format!(
            "DT publication did not finish; inspect retained entries before retrying: {}",
            retained.join(", ")
        ))
    })
}

fn move_entry(
    source: &File,
    directory: &File,
    name: &OsStr,
    destination: &Path,
    exclusive: bool,
) -> Result<(), MoveFailure> {
    match rename_no_replace(source, directory, name) {
        Ok(()) => Ok(()),
        Err(NativeRenameFailure::Refused(error))
            if exclusive && error.kind() == io::ErrorKind::AlreadyExists =>
        {
            Err(MoveFailure::Refused(target_exists(destination)))
        }
        Err(NativeRenameFailure::Refused(error)) => {
            Err(MoveFailure::Refused(publication_error(destination, error)))
        }
        Err(NativeRenameFailure::Uncertain(error)) => {
            Err(MoveFailure::Uncertain(AppError::Runtime(format!(
                "cannot confirm the DT rename to '{}': {error}",
                destination.display()
            ))))
        }
    }
}

fn missing_database(stage: &Path) -> AppError {
    AppError::Runtime(format!(
        "DT staging directory '{}' did not contain a regular {DATABASE}",
        stage.display()
    ))
}

fn checked_marker_identity(
    marker: &File,
    base: &Path,
) -> Result<crate::support::path::FilesystemObjectIdentity, AppError> {
    let path = base.join(DATABASE);
    if node_kind(marker).map_err(|error| access_error(&path, error))? != NodeKind::Regular {
        return Err(missing_database(base));
    }
    open_file_identity(marker).map_err(|error| access_error(&path, error))
}

fn changed_marker(base: &Path) -> AppError {
    AppError::Runtime(format!(
        "cannot bind the installed marker '{}' to the restored infobase",
        base.join(DATABASE).display()
    ))
}

fn require_absent_target(path: &Path) -> Result<(), AppError> {
    match path.symlink_metadata() {
        Ok(_) => Err(target_exists(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(access_error(path, error)),
    }
}

fn target_exists(path: &Path) -> AppError {
    use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};
    AppError::Refused(Box::new(UseCaseError::new(
        UseCaseErrorKind::TargetExists,
        format!(
            "the target '{}' already exists and was left untouched",
            path.display()
        ),
    )))
}

fn require_absent(path: &Path) -> Result<(), AppError> {
    match path.symlink_metadata() {
        Ok(_) => Err(collision(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(access_error(path, error)),
    }
}

fn check_directory_binding(path: &Path, observed: &File) -> Result<(), AppError> {
    let matches = (|| {
        let named = open_directory(path, OpenFor::Inspect)?;
        Ok::<_, io::Error>(open_file_identity(observed)? == open_file_identity(&named)?)
    })()
    .map_err(|error| access_error(path, error))?;
    if matches {
        Ok(())
    } else {
        Err(AppError::Validation(format!(
            "DT publication directory '{}' changed since admission",
            path.display()
        )))
    }
}

fn parent_of(path: &Path) -> Result<&Path, AppError> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            AppError::Validation(format!("'{}' has no parent directory", path.display()))
        })
}

fn basename(path: &Path) -> Result<&OsStr, AppError> {
    path.file_name()
        .ok_or_else(|| AppError::Validation(format!("'{}' has no file name", path.display())))
}

fn collision(path: &Path) -> AppError {
    AppError::Validation(format!(
        "DT publication would replace existing '{}'; it was left untouched",
        path.display()
    ))
}

fn publication_error(path: &Path, error: io::Error) -> AppError {
    if error.kind() == io::ErrorKind::AlreadyExists {
        return collision(path);
    }
    AppError::Runtime(format!(
        "cannot publish DT to '{}': {error}",
        path.display()
    ))
}

fn installed_permissions_error(target: &Path, error: io::Error) -> AppError {
    AppError::Runtime(format!(
        "DT was installed at '{}' but its destination permissions could not be applied: {error}; ownership and exchange memory were left unchanged",
        target.display()
    ))
}

fn access_error(path: &Path, error: io::Error) -> AppError {
    if error.kind() == io::ErrorKind::InvalidInput {
        return AppError::Validation(format!(
            "invalid DT publication path '{}': {error}",
            path.display()
        ));
    }
    AppError::Runtime(format!(
        "cannot inspect DT publication path '{}': {error}",
        path.display()
    ))
}

#[derive(Clone, Copy)]
enum OpenFor {
    Inspect,
    Parent,
    StageEntries,
    Move,
    MoveDirectory,
    Cleanup,
}

fn file_access(purpose: OpenFor) -> (u32, u32) {
    match purpose {
        OpenFor::Inspect => (
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        ),
        // Allow writes to the directory but exclude delete sharing so the observed location
        // cannot be renamed or replaced while the handle lives.
        OpenFor::Parent => (
            FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        ),
        OpenFor::StageEntries => (
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | FILE_TRAVERSE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        ),
        OpenFor::Move => (
            DELETE
                | FILE_LIST_DIRECTORY
                | FILE_READ_ATTRIBUTES
                | FILE_TRAVERSE
                | READ_CONTROL
                | WRITE_DAC
                | SYNCHRONIZE,
            FILE_SHARE_READ,
        ),
        OpenFor::MoveDirectory => (
            DELETE
                | FILE_LIST_DIRECTORY
                | FILE_READ_ATTRIBUTES
                | FILE_TRAVERSE
                | READ_CONTROL
                | WRITE_DAC
                | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        ),
        // The directory itself stays pinned while child creation and writes remain available.
        OpenFor::Cleanup => (STAGE_CLEANUP_ACCESS, FILE_SHARE_READ | FILE_SHARE_WRITE),
    }
}

fn open_path(path: &Path, purpose: OpenFor) -> io::Result<File> {
    let (access, share) = file_access(purpose);
    OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn open_directory(path: &Path, purpose: OpenFor) -> io::Result<File> {
    open_path(path, purpose).and_then(require_directory)
}

fn require_directory(file: File) -> io::Result<File> {
    if node_kind(&file)? != NodeKind::Directory {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a directory",
        ));
    }
    Ok(file)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Directory,
    Regular,
}

fn node_kind(file: &File) -> io::Result<NodeKind> {
    let info = file_info(file)?;
    let attributes = info.dwFileAttributes;
    if attributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reparse points and devices cannot be published",
        ));
    }
    if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Ok(NodeKind::Directory);
    }
    if info.nNumberOfLinks != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a file with one filesystem name",
        ));
    }
    Ok(NodeKind::Regular)
}

fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `file` keeps its native handle open and `info` is a valid output buffer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn child_names(directory: &File) -> io::Result<Vec<OsString>> {
    // Windows requires each FILE_ID_BOTH_DIR_INFO record to be aligned to 8 bytes.
    let mut buffer = [0u64; 2048];
    let mut class = FileIdBothDirectoryRestartInfo;
    let mut names = Vec::new();
    loop {
        // SAFETY: the directory remains open and buffer denotes an aligned writable allocation.
        let success = unsafe {
            GetFileInformationByHandleEx(
                directory.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                size_of::<[u64; 2048]>() as u32,
            )
        };
        if success == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(names)
            } else {
                Err(error)
            };
        }
        class = FileIdBothDirectoryInfo;
        // SAFETY: the storage was initialized when allocated and is valid for its byte length.
        let bytes = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size_of::<[u64; 2048]>())
        };
        append_names(bytes, &mut names)?;
    }
}

fn append_names(mut bytes: &[u8], names: &mut Vec<OsString>) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid Windows directory entry",
        )
    };
    let name_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    loop {
        if bytes.len() < name_offset {
            return Err(invalid());
        }
        let field = |offset| bytes[offset..][..4].try_into().map(u32::from_ne_bytes);
        let next = field(offset_of!(FILE_ID_BOTH_DIR_INFO, NextEntryOffset))
            .map_err(|_| invalid())? as usize;
        let length = field(offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength))
            .map_err(|_| invalid())? as usize;
        let end = name_offset.checked_add(length).ok_or_else(invalid)?;
        if length == 0
            || !length.is_multiple_of(2)
            || end > bytes.len()
            || (next != 0 && (next < end || next > bytes.len() || !next.is_multiple_of(8)))
        {
            return Err(invalid());
        }
        let (units, _) = bytes[name_offset..end].as_chunks::<2>();
        let name: Vec<_> = units.iter().copied().map(u16::from_ne_bytes).collect();
        if name != [b'.' as u16] && name != [b'.' as u16; 2] {
            names.push(OsString::from_wide(&name));
        }
        if next == 0 {
            return Ok(());
        }
        bytes = &bytes[next..];
    }
}

// Win32 CreateFile has no directory-relative form. These are the ABI types from the Windows
// SDK for the one transition to NtOpenFile; no other native calls use them.
#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *const UNICODE_STRING,
    attributes: u32,
    security_descriptor: *const c_void,
    security_quality_of_service: *const c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status_or_pointer: usize,
    information: usize,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtOpenFile(
        file_handle: *mut HANDLE,
        desired_access: u32,
        object_attributes: *const ObjectAttributes,
        io_status: *mut IoStatusBlock,
        share_access: u32,
        options: u32,
    ) -> NTSTATUS;
    fn NtSetInformationFile(
        file_handle: HANDLE,
        io_status: *mut IoStatusBlock,
        information: *mut c_void,
        length: u32,
        class: i32,
    ) -> NTSTATUS;
}

fn component_wide(name: &OsStr) -> io::Result<Vec<u16>> {
    let wide: Vec<_> = name.encode_wide().collect();
    if wide.is_empty()
        || wide == [b'.' as u16]
        || wide == [b'.' as u16; 2]
        || wide
            .iter()
            .any(|&unit| matches!(unit, 0 | 0x2f | 0x3a | 0x5c))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one Windows file name",
        ));
    }
    Ok(wide)
}

fn open_child(parent: &File, name: &OsStr, purpose: OpenFor) -> io::Result<File> {
    const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0020;
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid stage child name");
    let mut wide = component_wide(name)?;
    let length = u16::try_from(wide.len() * size_of::<u16>()).map_err(|_| invalid())?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root_directory: parent.as_raw_handle(),
        object_name: &name,
        attributes: 0,
        security_descriptor: null(),
        security_quality_of_service: null(),
    };
    let mut handle = null_mut();
    let mut status = IoStatusBlock {
        status_or_pointer: 0,
        information: 0,
    };
    let (access, share) = file_access(purpose);
    // SAFETY: the initialized ABI structs, counted string, and observed parent handle
    // outlive this synchronous call. The output handle is consumed only on success.
    let result = unsafe {
        NtOpenFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut status,
            share,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )
    };
    native_status(result)?;
    if handle.is_null() {
        return Err(io::Error::other(
            "NtOpenFile succeeded without returning a handle",
        ));
    }
    // SAFETY: a successful NtOpenFile call transfers exactly one handle to the caller.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn native_status(status: NTSTATUS) -> io::Result<()> {
    if status == STATUS_SUCCESS {
        Ok(())
    } else if status < 0 {
        // SAFETY: this maps a returned NTSTATUS without touching a pointer.
        Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ))
    } else {
        Err(io::Error::other(format!(
            "unconfirmed Windows I/O status {status:#010x}"
        )))
    }
}

fn mark_deleted(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: supplied handle and initialized disposition data outlive the call.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Win32's SetFileInformationByHandle does not support a RootDirectory for rename.
/// NtSetInformationFile binds the no-replace operation to the held directory and basename.
fn rename_no_replace(
    source: &File,
    directory: &File,
    name: &OsStr,
) -> Result<(), NativeRenameFailure> {
    const FILE_RENAME_INFORMATION_CLASS: i32 = 10;
    let name = component_wide(name).map_err(NativeRenameFailure::Refused)?;
    let name_bytes = name.len() * size_of::<u16>();
    let size = size_of::<FILE_RENAME_INFO>() + name_bytes + size_of::<u16>();
    let size_arg = u32::try_from(size).map_err(|_| {
        NativeRenameFailure::Refused(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows file name too long",
        ))
    })?;
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    let base = buffer.as_mut_ptr();
    let info = base.cast::<FILE_RENAME_INFO>();
    // SAFETY: the zeroed buffer is aligned for FILE_RENAME_INFO and allocated for the header,
    // UTF-16 name and terminator. Zero sets ReplaceIfExists to FALSE. Both synchronous
    // handles and the initialized I/O status block outlive the call.
    let mut status = Box::new(IoStatusBlock {
        status_or_pointer: STATUS_PENDING as usize,
        information: 0,
    });
    let moved = unsafe {
        (&raw mut (*info).RootDirectory).write(directory.as_raw_handle());
        (&raw mut (*info).FileNameLength).write(name_bytes as u32);
        let name_buffer = base
            .cast::<u8>()
            .add(offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        name.as_ptr()
            .copy_to_nonoverlapping(name_buffer, name.len());
        NtSetInformationFile(
            source.as_raw_handle(),
            status.as_mut(),
            base.cast(),
            size_arg,
            FILE_RENAME_INFORMATION_CLASS,
        )
    };
    if moved != STATUS_PENDING {
        return completed_rename(moved);
    }
    // Move handles are synchronous and carry SYNCHRONIZE. If the driver nevertheless defers
    // completion, do not return success or free either buffer while the operation is pending.
    // SAFETY: the source handle is live and owned by this call's caller for the whole wait.
    let waited = unsafe { WaitForSingleObject(source.as_raw_handle(), INFINITE) };
    if waited == WAIT_OBJECT_0 {
        // SAFETY: the pointed-to word lives in our allocation. Windows signals the source
        // handle after writing the completion status; the volatile read also observes it.
        let completed =
            unsafe { (&raw const status.status_or_pointer).read_volatile() } as NTSTATUS;
        if completed != STATUS_PENDING {
            return completed_rename(completed);
        }
    }
    std::mem::forget(status);
    std::mem::forget(buffer);
    Err(NativeRenameFailure::Uncertain(io::Error::other(
        "the Windows operation is still pending or its final status cannot be read",
    )))
}

#[derive(Debug)]
enum NativeRenameFailure {
    Refused(io::Error),
    Uncertain(io::Error),
}

fn completed_rename(status: NTSTATUS) -> Result<(), NativeRenameFailure> {
    native_status(status).map_err(|error| {
        if status < 0 {
            NativeRenameFailure::Refused(error)
        } else {
            NativeRenameFailure::Uncertain(error)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_guard_pins_both_new_and_existing_target_markers_until_drop() {
        for existing in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let stage = root.path().join("stage");
            let target = root.path().join("target");
            let marker = target.join(DATABASE);
            fs::create_dir(&stage).unwrap();
            fs::write(stage.join(DATABASE), b"restored bytes").unwrap();
            if existing {
                fs::create_dir(&target).unwrap();
            }
            let original =
                crate::support::path::filesystem_object_identity(&stage.join(DATABASE)).unwrap();

            let observed = observe(&target).unwrap();
            let committed = publish(&stage, &target, observed).unwrap();
            let published = match committed {
                Publication::Bound(published) => published,
                Publication::Unbound(error) => panic!("could not bind the committed base: {error}"),
                Publication::Uncertain(error) | Publication::InstalledWithError(error) => {
                    panic!("could not verify publication: {error}")
                }
            };
            published.verify().unwrap();
            assert!(fs::rename(&marker, target.join("other")).is_err());
            assert!(fs::write(&marker, b"another process").is_err());
            assert!(fs::rename(&target, root.path().join("moved")).is_err());
            assert_eq!(fs::read(&marker).unwrap(), b"restored bytes");
            assert_eq!(
                crate::support::path::filesystem_object_identity(&marker).unwrap(),
                original
            );

            drop(published);
            fs::rename(&marker, target.join("other")).unwrap();
            fs::rename(&target, root.path().join("moved")).unwrap();
            assert_eq!(
                fs::read(root.path().join("moved/other")).unwrap(),
                b"restored bytes"
            );
        }
    }

    #[test]
    fn staged_dt_inherits_the_same_dacl_as_fresh_creation_in_both_targets() {
        fn tree(root: &Path) {
            fs::create_dir_all(root.join("log/nested")).unwrap();
            fs::write(root.join(DATABASE), b"restored bytes").unwrap();
            fs::write(root.join("log/nested/item"), b"log bytes").unwrap();
            fs::write(root.join("log/header"), b"log header").unwrap();
        }

        fn dacl(path: &Path) -> String {
            use windows_sys::Win32::Foundation::LocalFree;
            use windows_sys::Win32::Security::Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            };
            use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
            let file = OpenOptions::new()
                .access_mode(windows_sys::Win32::Storage::FileSystem::READ_CONTROL)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .unwrap();
            let mut descriptor = null_mut();
            let mut string = null_mut();
            let mut size = 0u32;
            // SAFETY: the handle is live and all used output pointers refer to writable storage.
            unsafe {
                assert_eq!(
                    GetSecurityInfo(
                        file.as_raw_handle(),
                        SE_FILE_OBJECT,
                        DACL_SECURITY_INFORMATION,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        &mut descriptor,
                    ),
                    0
                );
                assert_ne!(
                    ConvertSecurityDescriptorToStringSecurityDescriptorW(
                        descriptor,
                        SDDL_REVISION_1,
                        DACL_SECURITY_INFORMATION,
                        &mut string,
                        &mut size,
                    ),
                    0
                );
                let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(
                    string,
                    (size - 1) as usize,
                ));
                LocalFree(string.cast());
                LocalFree(descriptor);
                sddl
            }
        }

        // Exercise default-token inheritance as well as inherited denies, file-only,
        // directory-only, no-propagate, inherit-only and a Creator Owner ACE.
        let policies = [
            concat!(
                "D:P(D;OICI;GW;;;AN)(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)",
                "(A;OICI;FA;;;CO)(A;OIIO;FR;;;WD)(A;CINP;FR;;;BG)"
            ),
            "D:P(A;;FA;;;SY)(A;;FA;;;OW)",
        ];
        for (existing, policy) in [false, true]
            .into_iter()
            .flat_map(|existing| policies.into_iter().map(move |policy| (existing, policy)))
        {
            let root = tempfile::tempdir().unwrap();
            let parent = root.path().join("destination");
            let target = parent.join("target");
            let control = parent.join("ordinary");
            create_policy_directory(&parent, policy);
            if existing {
                create_policy_directory(&target, policy);
                create_policy_directory(&control, policy);
                fs::write(target.join("neighbour"), b"foreign").unwrap();
            }
            tree(&control);
            let before = existing.then(|| (dacl(&target), dacl(&target.join("neighbour"))));

            let private =
                crate::support::temp::windows_private_temp_dir(&parent, ".private-").unwrap();
            let staged = private.path().join("ib");
            tree(&staged);
            assert!(dacl(private.path()).starts_with("D:P"));
            assert_ne!(dacl(&staged.join(DATABASE)), dacl(&control.join(DATABASE)));

            let observed = observe(&target).unwrap();
            assert!(matches!(
                publish(&staged, &target, observed).unwrap(),
                Publication::Bound(_)
            ));
            for relative in [
                DATABASE,
                "log",
                "log/header",
                "log/nested",
                "log/nested/item",
            ] {
                assert_eq!(
                    dacl(&target.join(relative)),
                    dacl(&control.join(relative)),
                    "{relative}, existing={existing}, policy={policy}"
                );
            }
            if let Some((directory, neighbour)) = before {
                assert_eq!(dacl(&target), directory);
                assert_eq!(dacl(&target.join("neighbour")), neighbour);
                assert_eq!(fs::read(target.join("neighbour")).unwrap(), b"foreign");
            } else {
                assert_eq!(dacl(&target), dacl(&control));
            }
        }
    }

    fn create_policy_directory(path: &Path, sddl: &str) {
        use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;

        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let result = crate::support::temp::with_security(sddl, |security| {
            // SAFETY: name is null-terminated and the attributes remain live in the callback.
            unsafe { CreateDirectoryW(name.as_ptr(), security) }
        })
        .unwrap();
        assert_ne!(result, 0, "{}", io::Error::last_os_error());
    }

    #[test]
    fn mismatched_integrity_policy_refuses_before_moving_the_staged_tree() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        let private =
            crate::support::temp::windows_private_temp_dir(root.path(), ".private-").unwrap();
        let staged = private.path().join("ib");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join(DATABASE), b"restored bytes").unwrap();
        fs::write(staged.join("log"), b"log bytes").unwrap();
        create_policy_directory(
            &target,
            "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)S:(ML;OICI;NXNW;;;ME)",
        );
        fs::write(target.join("neighbour"), b"foreign").unwrap();
        let observed = observe(&target).unwrap();

        let error = publish(&staged, &target, observed).err().unwrap();
        assert!(
            error.to_string().contains("mandatory integrity label"),
            "{error}"
        );
        assert!(!target.join(DATABASE).exists());
        assert!(!target.join("log").exists());
        assert_eq!(fs::read(target.join("neighbour")).unwrap(), b"foreign");
        assert_eq!(fs::read(staged.join(DATABASE)).unwrap(), b"restored bytes");
    }

    #[test]
    fn publication_collision_is_precommit_and_preserves_the_foreign_marker() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("stage");
        let target = root.path().join("target");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(stage.join(DATABASE), b"staged").unwrap();
        let observed = observe(&target).unwrap();
        fs::write(target.join(DATABASE), b"foreign").unwrap();

        assert!(publish(&stage, &target, observed).is_err());
        assert_eq!(fs::read(stage.join(DATABASE)).unwrap(), b"staged");
        assert_eq!(fs::read(target.join(DATABASE)).unwrap(), b"foreign");
    }

    #[test]
    fn indeterminate_forward_rename_does_not_attempt_rollback() {
        assert!(matches!(
            completed_rename(STATUS_PENDING),
            Err(NativeRenameFailure::Uncertain(_))
        ));
        let root = tempfile::tempdir().unwrap();
        let stage_path = root.path().join("stage");
        let target_path = root.path().join("target");
        fs::create_dir(&stage_path).unwrap();
        fs::create_dir(&target_path).unwrap();
        fs::write(target_path.join("first"), b"already moved").unwrap();
        let stage = open_directory(&stage_path, OpenFor::Parent).unwrap();
        let first = Entry {
            name: "first".into(),
            file: open_path(&target_path.join("first"), OpenFor::Move).unwrap(),
            kind: NodeKind::Regular,
        };

        let failure = rollback_confirmed_failure(
            &[first],
            &stage,
            &stage_path,
            &target_path,
            MoveFailure::Uncertain(AppError::Runtime("mock pending move".into())),
        );

        assert!(matches!(failure, MoveFailure::Uncertain(_)));
        assert_eq!(
            fs::read(target_path.join("first")).unwrap(),
            b"already moved"
        );
        assert!(!stage_path.join("first").exists());
    }

    #[test]
    fn pinned_stage_accepts_child_writes_and_cleanup_stays_inside_the_original_directory() {
        let root = tempfile::tempdir().unwrap();
        let stage_path = root.path().join("stage");
        let outside = root.path().join("outside");
        fs::create_dir(&stage_path).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("foreign"), b"untouched").unwrap();

        let stage = pin_stage(&stage_path).unwrap();
        fs::create_dir_all(stage_path.join("ib/журнал")).unwrap();
        fs::write(stage_path.join("ib/журнал/данные"), b"staged").unwrap();
        junction::create(&outside, stage_path.join("ib/link")).unwrap();
        assert!(fs::rename(&stage_path, root.path().join("moved")).is_err());
        stage.verify().unwrap();
        stage.cleanup().unwrap();

        assert!(!stage_path.exists());
        assert_eq!(fs::read(outside.join("foreign")).unwrap(), b"untouched");
    }

    #[test]
    fn native_rename_refuses_to_replace_even_an_empty_destination_directory() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("stage");
        let foreign = root.path().join("foreign");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(&foreign).unwrap();
        fs::write(stage.join(DATABASE), b"staged").unwrap();

        let parent = open_directory(root.path(), OpenFor::Parent).unwrap();
        let staged = open_directory(&stage, OpenFor::Move).unwrap();
        let before =
            open_file_identity(&open_directory(&foreign, OpenFor::Inspect).unwrap()).unwrap();
        check_directory_binding(root.path(), &parent).unwrap();
        assert!(rename_no_replace(&staged, &parent, OsStr::new("foreign")).is_err());
        let after =
            open_file_identity(&open_directory(&foreign, OpenFor::Inspect).unwrap()).unwrap();
        assert_eq!(before, after);
        assert_eq!(fs::read(stage.join(DATABASE)).unwrap(), b"staged");
        assert!(!foreign.join(DATABASE).exists());
    }

    #[test]
    fn rollback_uses_the_moved_handles_and_leaves_an_exposed_subtree() {
        let root = tempfile::tempdir().unwrap();
        let stage_path = root.path().join("stage");
        let target_path = root.path().join("target");
        fs::create_dir(&stage_path).unwrap();
        fs::create_dir(&target_path).unwrap();
        fs::write(stage_path.join("companion"), b"owned").unwrap();
        fs::create_dir(stage_path.join("log")).unwrap();
        fs::write(stage_path.join("log/platform"), b"owned log").unwrap();

        let stage = open_directory(&stage_path, OpenFor::Parent).unwrap();
        let target = open_directory(&target_path, OpenFor::Parent).unwrap();
        let entries = [
            ("companion", NodeKind::Regular),
            ("log", NodeKind::Directory),
        ]
        .map(|(name, kind)| Entry {
            name: name.into(),
            file: open_path(&stage_path.join(name), OpenFor::Move).unwrap(),
            kind,
        });
        for entry in &entries {
            check_directory_binding(&target_path, &target).unwrap();
            rename_no_replace(&entry.file, &target, &entry.name).unwrap();
        }
        fs::write(target_path.join("log/foreign"), b"externally added").unwrap();
        let collision = target_path.join(DATABASE);
        fs::write(&collision, b"foreign base").unwrap();

        let failure = rollback_confirmed_failure(
            &entries,
            &stage,
            &stage_path,
            &target_path,
            MoveFailure::Refused(super::collision(&collision)),
        );
        let MoveFailure::Refused(error) = failure else {
            panic!("rollback returned an unconfirmed outcome");
        };
        assert!(error.to_string().contains("inspect retained entries"));
        assert_eq!(fs::read(stage_path.join("companion")).unwrap(), b"owned");
        assert!(!target_path.join("companion").exists());
        assert_eq!(fs::read(&collision).unwrap(), b"foreign base");
        assert_eq!(
            fs::read(target_path.join("log/foreign")).unwrap(),
            b"externally added"
        );
        assert_eq!(
            fs::read(target_path.join("log/platform")).unwrap(),
            b"owned log"
        );
    }
}
