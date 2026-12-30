//! The client inherits an empty guard as stdin, so a later invocation cannot
//! sweep its command while it is starting, even if the runner has crashed.
use super::*;
use crate::support::temp::{self, PrivateTempDir};
use std::{
    fs::{self, File, OpenOptions},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE, WAIT_OBJECT_0},
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    System::{RestartManager::*, Threading::*},
};

const PREFIX: &str = "v8-runner-command-";
const CLEAN: &str = "--internal-wait-command-file";
const FILE: &str = "command";
const OUTPUT: &str = "V8_RUNNER_PRIVATE_OUTPUT";

pub(crate) struct CommandFile {
    _guard: File,
    dir: Option<PrivateTempDir>,
    detached: bool,
    out: Option<PathBuf>,
}

fn lock(dir: &Path, create: bool) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(create)
        .share_mode(0)
        .open(dir.join("guard"))
}
fn valid(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix(PREFIX))
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id))
        && dir
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}
fn remove_command(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join(FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

// Retain the guard until the secret is gone. A sharing violation (or
// interruption of this sweep) must leave a recoverable directory.
fn reap(dir: &Path) {
    if let Ok(guard) = lock(dir, false) {
        if remove_command(dir).is_ok() {
            drop(guard);
            let _ = fs::remove_file(dir.join("guard"));
            let _ = fs::remove_dir(dir);
        }
    }
}

fn sweep(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if valid(&path) {
            reap(&path);
        }
    }
}

pub(super) fn prepare(
    root: &Path,
    cmd: &mut Command,
    args: &[Cow<'_, str>],
    mode: IoKind,
    data: &[u8],
) -> io::Result<CommandFile> {
    sweep(root);
    let dir = temp::windows_private_temp_dir(root, PREFIX)?;
    let guard = lock(dir.path(), true)?;
    let path = dir.path().join(FILE);
    let detached = matches!(
        mode,
        IoKind::Detached | IoKind::ManagedDetached | IoKind::UnicaOwnedDetached
    );
    // A batch process may also outlive a crashed runner before it reads /@.
    // Preserve the pipe for commands that actually consume stdin.
    if !matches!(mode, IoKind::CapturedWithInput) {
        cmd.stdin(guard.try_clone()?);
    }
    // The directory also grants LocalSystem access. The command itself only
    // grants access to its owner, from creation, before writing any bytes.
    let mut file = temp::with_security("D:P(A;;FA;;;OW)", |attributes| {
        use windows_sys::Win32::{
            Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE},
            Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL},
        };
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: path and descriptor are live for CreateFileW. A successful
        // exclusive creation returns one owned handle.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_WRITE,
                0,
                attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_handle(raw) })
    })??;
    file.write_all(data)?;
    let argument = [path
        .to_str()
        .ok_or_else(|| io::Error::other("invalid command file path"))?
        .to_owned()];
    let line = crate::support::path::child_line(&argument, None).map_err(io::Error::other)?;
    cmd.arg("/@").arg(line.args[0].as_ref());
    // LaunchCommand appends its explicit /Out as the final pair.
    let out = match args {
        [.., key, value] if key.eq_ignore_ascii_case("/Out") => Some(PathBuf::from(value.as_ref())),
        _ => None,
    };
    Ok(CommandFile {
        _guard: guard,
        dir: Some(dir),
        detached,
        out,
    })
}

impl CommandFile {
    pub(crate) fn watch(&mut self, pid: u32) -> io::Result<()> {
        if !self.detached {
            return Ok(());
        }
        let dir = self.dir.as_ref().unwrap().path();
        // The child object is still owned here, so its PID cannot have been recycled.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful OpenProcess transferred this handle to us.
        let process = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut cmd = super::super::command_file_helper()?;
        cmd.arg(CLEAN)
            .arg(dir)
            .stdin(Stdio::from(process))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_remove(OUTPUT)
            .env_remove(crate::platform::secrets::MAINTENANCE_CODE_ENV)
            .env_remove(crate::platform::secrets::REPOSITORY_PASSWORD_ENV);
        if let Some(out) = &self.out {
            cmd.env(OUTPUT, out);
        }
        cmd.spawn()?;
        self.dir.take().unwrap().leave();
        Ok(())
    }
}

pub(crate) fn cleanup_entry() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()?.as_os_str() != CLEAN {
        return None;
    }
    let Some(name) = args.next() else {
        return Some(1);
    };
    if args.next().is_some() {
        return Some(1);
    }
    let dir = PathBuf::from(name);
    let process = io::stdin().as_raw_handle();
    if !valid(&dir) || unsafe { GetProcessId(process) } == 0 {
        return Some(1);
    }
    let ready = std::env::var_os(OUTPUT).is_some_and(|out| opened(process, Path::new(&out)));
    if !ready && unsafe { WaitForSingleObject(process, INFINITE) } != WAIT_OBJECT_0 {
        return Some(1);
    }
    if remove_command(&dir).is_err()
        && (!ready
            || unsafe { WaitForSingleObject(process, INFINITE) } != WAIT_OBJECT_0
            || remove_command(&dir).is_err())
    {
        return Some(1);
    }
    reap(&dir);
    Some(0)
}

struct Session(u32);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { RmEndSession(self.0) };
    }
}

// Bound active polling. Any doubt falls back to a passive wait on the process.
fn opened(process: HANDLE, path: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut start = FILETIME::default();
    let mut other = [FILETIME::default(); 3];
    // SAFETY: stdin holds the process handle for the helper lifetime. All
    // buffers below are sized for their advertised lengths and outlive the calls.
    unsafe {
        let pid = GetProcessId(process);
        if GetProcessTimes(
            process,
            &mut start,
            &mut other[0],
            &mut other[1],
            &mut other[2],
        ) == 0
        {
            return false;
        }
        while !path.exists() {
            if Instant::now() >= deadline || WaitForSingleObject(process, 150) == WAIT_OBJECT_0 {
                return false;
            }
        }
        let mut session = 0;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        if RmStartSession(&mut session, 0, key.as_mut_ptr()) != 0 {
            return false;
        }
        let _end = Session(session);
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        if RmRegisterResources(
            session,
            1,
            &wide.as_ptr(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        ) != 0
        {
            return false;
        }
        let mut entries = [RM_PROCESS_INFO::default(); 16];
        while Instant::now() < deadline {
            let mut count = entries.len() as u32;
            if RmGetList(session, &mut 0, &mut count, entries.as_mut_ptr(), &mut 0) != 0 {
                return false;
            }
            if entries[..count as usize].iter().any(|e| {
                e.Process.dwProcessId == pid
                    && e.Process.ProcessStartTime.dwLowDateTime == start.dwLowDateTime
                    && e.Process.ProcessStartTime.dwHighDateTime == start.dwHighDateTime
            }) {
                return true;
            }
            if WaitForSingleObject(process, 250) == WAIT_OBJECT_0 {
                break;
            }
        }
    }
    false
}

#[cfg(test)]
#[test]
fn a_waited_client_keeps_its_command_during_a_concurrent_sweep() {
    const CHILD: &str = "V8_RUNNER_TEST_WAITED_COMMAND";
    if let Some(ready) = std::env::var_os(CHILD) {
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(super::super::wait_until(deadline, || Path::new(&ready).exists()));
        let file = std::env::args_os().next_back().unwrap();
        assert_eq!(fs::read(file).unwrap(), b"fixture");
        fs::remove_file(ready).unwrap();
        return;
    }

    for mode in [IoKind::Captured, IoKind::ManagedWait] {
        let root = tempfile::tempdir().unwrap();
        let ready = root.path().join("read");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.arg("a_waited_client_keeps_its_command_during_a_concurrent_sweep")
            .env(CHILD, &ready);
        let mut file = prepare(root.path(), &mut cmd, &[], mode, b"fixture").unwrap();
        let mut child = cmd.spawn().unwrap();
        drop(cmd);
        // Simulate abrupt parent exit. Only the child retains the guard.
        let dir = file.dir.take().unwrap().leave();
        drop(file);
        sweep(root.path());
        fs::write(&ready, "").unwrap();
        assert!(child.wait().unwrap().success());
        assert!(!ready.exists(), "the client did not read its command");
        sweep(root.path());
        assert!(!dir.exists());
    }
}

#[cfg(test)]
#[test]
fn sweep_retries_a_locked_command_but_skips_a_live_client() {
    let root = tempfile::tempdir().unwrap();
    let dir = temp::windows_private_temp_dir(root.path(), PREFIX).unwrap();
    let guard = lock(dir.path(), true).unwrap();
    let path = dir.path().join(FILE);
    fs::write(&path, "test").unwrap();
    sweep(root.path());
    assert!(path.exists());
    drop(guard);
    let busy = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    sweep(root.path());
    assert!(path.exists());
    assert!(dir.path().join("guard").exists());
    drop(busy);
    sweep(root.path());
    assert!(!dir.path().exists());
}
