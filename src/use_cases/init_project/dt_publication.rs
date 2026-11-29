//! Publish a completed Windows DT restore without replacing another filesystem object.

use std::ffi::{c_void, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    RtlNtStatusToDosError, ERROR_NO_MORE_FILES, HANDLE, NTSTATUS, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileDispositionInfo, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, FileRenameInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, SetFileInformationByHandle,
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    SYNCHRONIZE,
};

use crate::support::error::AppError;
use crate::support::path::open_file_identity;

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
            let child = open_child(parent, &name)?;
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
}

pub(super) fn observe(target: &Path) -> Result<Target, AppError> {
    let parent = parent_of(target)?;
    let parent =
        open_directory(parent, OpenFor::Parent).map_err(|error| access_error(parent, error))?;
    let directory = match open_directory(target, OpenFor::Parent) {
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
    })
}

pub(super) fn publish(stage_base: &Path, target: &Path, observed: &Target) -> Result<(), AppError> {
    if target != observed.path.as_path() {
        return Err(AppError::Runtime(
            "DT publication target differs from the path observed before restore".into(),
        ));
    }
    match &observed.directory {
        None => {
            let stage = open_directory(stage_base, OpenFor::Move)
                .map_err(|error| access_error(stage_base, error))?;
            validate_stage(stage_base)?;
            check_directory_binding(stage_base, &stage)?;
            check_directory_binding(parent_of(target)?, &observed.parent)?;
            require_absent(target)?;
            rename_no_replace(&stage, target).map_err(|error| publication_error(target, error))
        }
        Some(directory) => {
            check_directory_binding(target, directory)?;
            publish_into_existing(stage_base, target, directory)
        }
    }
}

fn publish_into_existing(
    stage_base: &Path,
    target: &Path,
    directory: &File,
) -> Result<(), AppError> {
    let stage = open_directory(stage_base, OpenFor::Parent)
        .map_err(|error| access_error(stage_base, error))?;
    validate_stage(stage_base)?;
    let mut entries = fs::read_dir(stage_base)
        .and_then(|entries| {
            entries
                .map(|entry| {
                    let entry = entry?;
                    let file = open_path(&entry.path(), OpenFor::Move)?;
                    let kind = node_kind(&file)?;
                    Ok(Entry {
                        name: entry.file_name(),
                        file,
                        kind,
                    })
                })
                .collect::<io::Result<Vec<_>>>()
        })
        .map_err(|error| access_error(stage_base, error))?;

    // The inventory must contain a regular marker, held with the same exclusion as its peers.
    if !entries
        .iter()
        .any(|entry| entry.name == OsStr::new(DATABASE) && entry.kind == NodeKind::Regular)
    {
        return Err(missing_database(stage_base));
    }
    check_directory_binding(stage_base, &stage)?;
    check_directory_binding(target, directory)?;
    // Refuse known collisions before the first mutation. The rename itself protects against
    // names that appear after this check.
    for entry in &entries {
        require_absent(&target.join(&entry.name))?;
    }
    entries.sort_by_key(|entry| entry.name == OsStr::new(DATABASE));
    for (index, entry) in entries.iter().enumerate() {
        let destination = target.join(&entry.name);
        let moved = check_directory_binding(target, directory).and_then(|()| {
            rename_no_replace(&entry.file, &destination)
                .map_err(|error| publication_error(&destination, error))
        });
        if let Err(cause) = moved {
            return Err(rollback(
                &entries[..index],
                &stage,
                stage_base,
                target,
                cause,
            ));
        }
    }
    Ok(())
}

struct Entry {
    name: OsString,
    file: File,
    kind: NodeKind,
}

fn rollback(
    published: &[Entry],
    stage: &File,
    stage_path: &Path,
    target: &Path,
    cause: AppError,
) -> AppError {
    let mut retained = Vec::new();
    for entry in published.iter().rev() {
        let path = target.join(&entry.name);
        match entry.kind {
            NodeKind::Regular => {
                // Use the original moved handle. A path lookup could resolve to another writer's
                // replacement. The handle excludes additional write/delete access throughout.
                let reversed = check_directory_binding(stage_path, stage).and_then(|()| {
                    let destination = stage_path.join(&entry.name);
                    rename_no_replace(&entry.file, &destination)
                        .map_err(|error| publication_error(&destination, error))
                });
                if let Err(error) = reversed {
                    retained.push(format!("'{}' ({error})", path.display()));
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
    if retained.is_empty() {
        cause
    } else {
        cause.with_context(format!(
            "DT publication did not finish; inspect retained entries before retrying: {}",
            retained.join(", ")
        ))
    }
}

fn validate_stage(stage: &Path) -> Result<(), AppError> {
    let marker = stage.join(DATABASE);
    match inspect(&marker) {
        Ok(NodeKind::Regular) => {}
        Ok(NodeKind::Directory) => return Err(missing_database(stage)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(missing_database(stage));
        }
        Err(error) => return Err(access_error(&marker, error)),
    }
    let mut directories = vec![stage.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory).map_err(|error| access_error(&directory, error))? {
            let entry = entry.map_err(|error| access_error(&directory, error))?;
            let path = entry.path();
            if inspect(&path).map_err(|error| access_error(&path, error))? == NodeKind::Directory {
                directories.push(path);
            }
        }
    }
    Ok(())
}

fn missing_database(stage: &Path) -> AppError {
    AppError::Runtime(format!(
        "DT staging directory '{}' did not contain a regular {DATABASE}",
        stage.display()
    ))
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
    Move,
    Cleanup,
}

fn open_path(path: &Path, purpose: OpenFor) -> io::Result<File> {
    let (access, share) = match purpose {
        OpenFor::Inspect => (
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        ),
        // Allow writes to the directory but exclude delete sharing so the observed location
        // cannot be renamed or replaced while the handle lives.
        OpenFor::Parent => (
            FILE_TRAVERSE | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        ),
        OpenFor::Move => (DELETE | FILE_READ_ATTRIBUTES, FILE_SHARE_READ),
        // The directory itself stays pinned while child creation and writes remain available.
        OpenFor::Cleanup => (STAGE_CLEANUP_ACCESS, FILE_SHARE_READ | FILE_SHARE_WRITE),
    };
    OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn inspect(path: &Path) -> io::Result<NodeKind> {
    node_kind(&open_path(path, OpenFor::Inspect)?)
}

fn open_directory(path: &Path, purpose: OpenFor) -> io::Result<File> {
    let file = open_path(path, purpose)?;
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
}

fn open_child(parent: &File, name: &OsStr) -> io::Result<File> {
    const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0020;
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid stage child name");
    let mut wide: Vec<_> = name.encode_wide().collect();
    if wide.is_empty()
        || wide
            .iter()
            .any(|&unit| matches!(unit, 0 | 0x2f | 0x3a | 0x5c))
    {
        return Err(invalid());
    }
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
    // SAFETY: the initialized ABI structs, counted string, and observed parent handle
    // outlive this synchronous call. The output handle is consumed only on success.
    let result = unsafe {
        NtOpenFile(
            &mut handle,
            STAGE_CLEANUP_ACCESS | SYNCHRONIZE,
            &attributes,
            &mut status,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )
    };
    if result < 0 {
        // SAFETY: this maps the NTSTATUS returned above, without touching a pointer.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    if handle.is_null() {
        return Err(io::Error::other(
            "NtOpenFile succeeded without returning a handle",
        ));
    }
    // SAFETY: a successful NtOpenFile call transfers exactly one handle to the caller.
    Ok(unsafe { File::from_raw_handle(handle) })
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

/// FileRenameInfo with an absolute path, ReplaceIfExists=FALSE and RootDirectory=NULL.
fn rename_no_replace(source: &File, destination: &Path) -> io::Result<()> {
    let name: Vec<u16> = destination.as_os_str().encode_wide().collect();
    if !destination.is_absolute() || name.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an absolute Windows destination path",
        ));
    }
    let name_bytes = name.len() * size_of::<u16>();
    let size = size_of::<FILE_RENAME_INFO>() + name_bytes + size_of::<u16>();
    let size_arg = u32::try_from(size)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Windows path too long"))?;
    let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
    let base = buffer.as_mut_ptr();
    let info = base.cast::<FILE_RENAME_INFO>();
    // SAFETY: the zeroed buffer is aligned for FILE_RENAME_INFO and allocated for the header,
    // UTF-16 name and terminator. Zero sets ReplaceIfExists to FALSE and RootDirectory to
    // NULL. The caller holds the source and the validated destination directory open.
    let moved = unsafe {
        (&raw mut (*info).FileNameLength).write(name_bytes as u32);
        let name_buffer = base
            .cast::<u8>()
            .add(offset_of!(FILE_RENAME_INFO, FileName))
            .cast::<u16>();
        name.as_ptr()
            .copy_to_nonoverlapping(name_buffer, name.len());
        SetFileInformationByHandle(
            source.as_raw_handle(),
            FileRenameInfo,
            base.cast(),
            size_arg,
        )
    };
    if moved == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(rename_no_replace(&staged, &foreign).is_err());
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
            rename_no_replace(&entry.file, &target_path.join(&entry.name)).unwrap();
        }
        fs::write(target_path.join("log/foreign"), b"externally added").unwrap();
        let collision = target_path.join(DATABASE);
        fs::write(&collision, b"foreign base").unwrap();

        let error = rollback(
            &entries,
            &stage,
            &stage_path,
            &target_path,
            super::collision(&collision),
        );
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
