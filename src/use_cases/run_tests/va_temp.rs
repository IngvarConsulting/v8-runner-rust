use super::{filesystem_object_identity, fs, open_file_identity, Path, PathBuf};
use serde_json::{Map, Value};
use std::io;

pub(super) struct ManagerTemp {
    pub(super) path: PathBuf,
    directory: fs::File,
}

impl ManagerTemp {
    pub(super) fn create(run: &Path) -> io::Result<Self> {
        let path = std::path::absolute(run.join("va-tmp"))?;
        crate::support::temp::create_private_dir(&path)?;
        let mut options = fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::*;
            // Pin the directory against renames while the manager and cleanup use it.
            options
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let directory = options.read(true).open(&path)?;
        let temp = Self { path, directory };
        temp.check()?;
        Ok(temp)
    }

    fn check(&self) -> io::Result<()> {
        let id = open_file_identity(&self.directory)?;
        if !id.reliable() || filesystem_object_identity(&self.path)? != id {
            return Err(io::Error::other("Vanessa temporary directory changed"));
        }
        Ok(())
    }

    pub(super) fn overlay(&self, obj: &mut Map<String, Value>) -> io::Result<()> {
        let dir = self
            .path
            .to_str()
            .ok_or_else(|| io::Error::other("invalid Vanessa temporary path"))?;
        // A template may contain both spellings. Never leave a second override.
        let key = "КаталогВременныхФайлов";
        let folded = key.to_lowercase();
        obj.retain(|k, _| {
            !k.eq_ignore_ascii_case("TemporaryFilesDirectory") && k.to_lowercase() != folded
        });
        obj.insert(key.into(), Value::String(dir.into()));
        Ok(())
    }

    pub(super) fn clean(&self) -> io::Result<()> {
        let mut result = Ok(());
        // One shared retry budget, independent of the number of busy files.
        for delay in [0, 50, 150, 400] {
            if delay != 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            self.check()?;
            let mut busy = None;
            for entry in fs::read_dir(&self.path)? {
                let entry = match entry {
                    Ok(v) => v,
                    Err(e) => {
                        result = result.and(Err(e));
                        continue;
                    }
                };
                let file = entry.path();
                if !file
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("bat"))
                {
                    continue;
                }
                if let Err(e) = self.check().and_then(|_| remove_batch(&file)) {
                    match e.raw_os_error() {
                        Some(32 | 33) => busy = Some(e),
                        _ if e.kind() == io::ErrorKind::NotFound => (),
                        _ => result = result.and(Err(e)),
                    }
                }
            }
            match busy {
                None => return result,
                Some(e) if delay == 400 => return result.and(Err(e)),
                _ => {}
            }
        }
        result
    }
}

#[cfg(windows)]
fn remove_batch(path: &Path) -> io::Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::*;
    let file = fs::OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns the handle throughout both calls. Both buffers
    // are initialized Windows structures and live through the respective call.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0
        || info.nNumberOfLinks != 1
    {
        return Err(io::Error::other(
            "refusing to remove a linked Vanessa BAT file",
        ));
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: disposition is passed by address with its exact type and size.
    if unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            (&raw const disposition).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

// The separate manager is only supported on Windows.
#[cfg(not(windows))]
fn remove_batch(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn va_manager_skips_hardlinks_and_continues_after_a_sharing_violation() {
        let root = tempfile::tempdir().unwrap();
        let tmp = ManagerTemp::create(root.path()).unwrap();
        let foreign = root.path().join("outside.bat");
        fs::write(&foreign, b"control").unwrap();
        let alias = tmp.path.join("linked.bat");
        fs::hard_link(&foreign, &alias).unwrap();
        let busy = tmp.path.join("busy.bat");
        fs::write(&busy, b"locked").unwrap();
        let lock = fs::OpenOptions::new()
            .share_mode(1)
            .read(true)
            .open(&busy)
            .unwrap();
        let regular = tmp.path.join("other.bat");
        fs::write(&regular, b"regular").unwrap();
        assert!(tmp.clean().is_err());
        assert!(alias.exists() && busy.exists() && !regular.exists());
        assert_eq!(fs::read(&foreign).unwrap(), b"control");
        fs::remove_file(alias).unwrap();
        let unlock = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(80));
            drop(lock);
        });
        tmp.clean().unwrap();
        unlock.join().unwrap();
        assert!(!busy.exists());
    }
}
