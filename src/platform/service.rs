//! Долгоживущая служба стенда: запуск, переживающий выход раннера, и то, что о таком процессе
//! можно узнать у системы.
//!
//! Единственный владелец запуска службы — режим `ProcessRunner::spawn_service`; прямой
//! `CreateProcessW` живёт только здесь (`INV.PLATFORM.A-SERVICE-OUTLIVES-THE-RUNNER`). Команда
//! `std::process::Command` сюда не подходит: у неё нет `STARTUPINFO` для скрытой консоли и списка
//! наследуемых дескрипторов, а без консоли службу нельзя остановить мягко (замер #534). На Unix
//! служба уходит в свой сеанс (`setsid`), и этот вызов тоже живёт только здесь.

use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Что запустить службой.
#[cfg_attr(
    not(any(unix, windows)),
    allow(dead_code, reason = "запуска службы на этой системе нет")
)]
pub struct ServiceRequest {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub workdir: Option<PathBuf>,
    /// Куда идут stdout и stderr службы.
    pub log_path: PathBuf,
    /// Что служба прочитает из stdin: пароль СУБД `ibsrv -W`, чтобы его не было в командной строке.
    pub stdin: Option<String>,
}

/// Ошибка запуска службы.
#[derive(Debug, thiserror::Error)]
pub enum ServiceSpawnError {
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "читает только запуск на Windows")
    )]
    #[error("the service cannot start outside all Windows Jobs")]
    WouldNotSurvive,
    #[cfg(not(any(unix, windows)))]
    #[error("services run on Windows and Unix only")]
    Unsupported,
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Делят ли два набора портов хотя бы один порт — общее тело `overlaps` блоков `ibsrv` и кластера.
pub fn ports_overlap(
    left: impl IntoIterator<Item = u16>,
    right: impl IntoIterator<Item = u16>,
) -> bool {
    let right: Vec<u16> = right.into_iter().collect();
    left.into_iter().any(|port| right.contains(&port))
}

/// Слушает ли кто-нибудь порт на петле.
pub fn port_answers(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_millis(500),
    )
    .is_ok()
}

/// Whether this process owns the IPv4 listener reached through the local endpoint.
#[cfg(windows)]
pub(crate) fn listens_on(pid: u32, port: u16) -> bool {
    imp::loopback_listener_pid(port) == Some(pid)
}

#[cfg(target_os = "linux")]
mod linux_listener;

#[cfg(target_os = "linux")]
pub(crate) use linux_listener::{debug_connection_generation, debug_loopback_owner, listens_on};

#[cfg(target_os = "macos")]
mod macos_listener;
#[cfg(target_os = "macos")]
mod macos_process;
#[cfg(target_os = "macos")]
pub(crate) use macos_listener::owns_port as listens_on;
#[cfg(target_os = "macos")]
pub(super) use macos_process::with_args as with_process_args;

#[cfg(target_os = "macos")]
pub(crate) use macos_listener::{
    connection_generation as macos_debug_connection_generation,
    listens_on as macos_debug_loopback_owner,
};

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn listens_on(_pid: u32, _port: u16) -> bool {
    false
}

/// Что система знает о процессе: опознание своего — `INV.PLATFORM.A-SERVICE-IS-TOLD-APART-BY-ITS-IDENTITY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessFacts {
    /// Время старта в единицах системы; сравнивается только на равенство.
    pub started: u64,
    /// Имя образа без пути, в нижнем регистре.
    pub image: String,
}

#[cfg(windows)]
pub(crate) use imp::soft_stop_windows_service;
pub use imp::{listening_pid, process_facts, spawn_hidden};

/// Unix: сигнал группе службы. `spawn_hidden` уводит службу в свой сеанс (`setsid`), поэтому её
/// pid — номер её группы, и сигнал доходит до всех её потомков. Мягкий — `SIGTERM`, жёсткий —
/// `SIGKILL`. Успех вызова ничего не доказывает: конец процесса подтверждает ожидание
/// (`INV.PLATFORM.A-SERVICE-STOP-IS-CONFIRMED`).
#[cfg(unix)]
#[cfg_attr(
    target_os = "linux",
    allow(
        dead_code,
        reason = "на Linux службу гасит signal_owned_process; группе сигнал шлёт macOS"
    )
)]
pub fn signal_service_group(pid: u32, hard: bool) {
    imp::signal_group(pid, hard);
}

/// Мгновение старта процесса по [`ProcessFacts::started`]: тики FILETIME на Windows, тики часов
/// после загрузки на Linux, микросекунды эпохи на macOS. `None` — система мгновения не называет.
#[cfg(windows)]
pub fn started_at(started: u64) -> Option<std::time::SystemTime> {
    /// Секунд между 1601-01-01 и 1970-01-01.
    const FILETIME_TO_UNIX: u64 = 11_644_473_600;
    let since_unix = (started / 10).checked_sub(FILETIME_TO_UNIX * 1_000_000)?;
    std::time::UNIX_EPOCH.checked_add(Duration::from_micros(since_unix))
}

#[cfg(target_os = "linux")]
pub fn started_at(started: u64) -> Option<std::time::SystemTime> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let boot: u64 = stat
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()?;
    // SAFETY: `sysconf` takes a plain value and cannot fail in a way that harms memory.
    let ticks = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
        .ok()
        .filter(|ticks| *ticks > 0)?;
    let micros = boot
        .checked_mul(1_000_000)?
        .checked_add(started.checked_mul(1_000_000)? / ticks)?;
    std::time::UNIX_EPOCH.checked_add(Duration::from_micros(micros))
}

#[cfg(target_vendor = "apple")]
pub fn started_at(started: u64) -> Option<std::time::SystemTime> {
    std::time::UNIX_EPOCH.checked_add(Duration::from_micros(started))
}

#[cfg(not(any(windows, target_os = "linux", target_vendor = "apple")))]
pub fn started_at(_started: u64) -> Option<std::time::SystemTime> {
    None
}

/// Процесс из перечня системы: кто его родитель и с какой командной строкой он запущен.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRow {
    pub pid: u32,
    pub parent: u32,
    pub command: String,
}

/// Процессы с этими именами образов. Единственный перечень процессов раннера: по командной строке
/// узнают чужой сервер, по родителю — остатки упавшего агента кластера. `None` — перечня нет (запрос
/// не запустился или не ответил вовремя): это не «процессов нет», и разрушительные шаги по нему не
/// идут.
pub fn processes(images: &[&str]) -> Option<Vec<ProcessRow>> {
    #[cfg(target_os = "linux")]
    {
        linux_processes(images)
    }
    #[cfg(target_os = "macos")]
    {
        macos_process::processes(images)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        windows_processes(images, || false)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn windows_processes(images: &[&str], cancelled: impl Fn() -> bool) -> Option<Vec<ProcessRow>> {
    use std::io::Read as _;

    if !cfg!(windows) || images.is_empty() {
        return Some(Vec::new());
    }
    let filter = images
        .iter()
        .map(|image| format!("Name='{image}'"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let query = format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new(); Get-CimInstance Win32_Process -ErrorAction Stop -Filter \"{filter}\" | ForEach-Object {{ [string]$_.ProcessId + ' ' + [string]$_.ParentProcessId + ' ' + $_.CommandLine }}"
    );
    let mut powershell = std::process::Command::new("powershell");
    // CTRL_BREAK to the runner must not interrupt the child during cleanup.
    #[cfg(windows)]
    crate::platform::process::outside_the_runner_process_group(&mut powershell);
    let mut child = powershell
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take().expect("piped process inventory stdout");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    std::thread::scope(|scope| {
        // Drain while the child is running, so a full pipe cannot prevent it from exiting.
        let reader = scope.spawn(move || {
            let mut listing = Vec::new();
            let limit = 8 * 1024 * 1024;
            stdout.take(limit + 1).read_to_end(&mut listing).ok()?;
            (listing.len() as u64 <= limit).then_some(listing)
        });
        let status = loop {
            if cancelled() {
                break None;
            }
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => break None,
            }
        };
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let listing = reader.join().ok()??;
        status?
            .success()
            .then(|| process_rows(&String::from_utf8_lossy(&listing)))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
pub(crate) enum ProcessInspectionError {
    #[error("process inventory unavailable")]
    Inventory,
    #[error("could not inspect ibsrv pid {0}")]
    Process(u32),
}

#[derive(Clone, Copy)]
pub(super) enum ArgumentScope {
    Filesystem,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    ManagedFilesystem,
    #[cfg(target_os = "linux")]
    Network,
}

/// Finds a matching live process, or reports an inventory or candidate we could not inspect.
pub(super) fn first_process_with_arguments(
    image: &str,
    _scope: ArgumentScope,
    cancelled: impl Fn() -> bool,
    matches: impl Fn(&[&std::ffi::OsStr]) -> Option<bool>,
) -> Result<Option<u32>, ProcessInspectionError> {
    #[cfg(windows)]
    {
        let image = format!("{image}.exe");
        let candidates = imp::image_pids(&image).ok_or(ProcessInspectionError::Inventory)?;
        if candidates.is_empty() || cancelled() {
            return Ok(None);
        }
        let rows =
            windows_processes(&[&image], &cancelled).ok_or(ProcessInspectionError::Inventory)?;
        let missing = |pid: &u32| !rows.iter().any(|row| row.pid == *pid);
        if candidates.iter().any(missing) {
            // CIM can omit individual processes. Only ignore a missing PID after a fresh snapshot.
            let live = imp::image_pids(&image).ok_or(ProcessInspectionError::Inventory)?;
            if live.iter().any(missing) {
                return Err(ProcessInspectionError::Inventory);
            }
        }
        let mut unverified = None;
        for row in rows.into_iter().take_while(|_| !cancelled()) {
            let tokens = command_tokens(&row.command);
            let argv: Vec<_> = tokens.iter().map(std::ffi::OsStr::new).collect();
            match (!argv.is_empty()).then(|| matches(&argv)).flatten() {
                Some(false) => {}
                Some(true) => match process_facts(row.pid) {
                    Some(facts) if facts.image == image => return Ok(Some(row.pid)),
                    Some(_) => {}
                    None => {
                        unverified.get_or_insert(row.pid);
                    }
                },
                None => {
                    unverified.get_or_insert(row.pid);
                }
            }
        }
        unverified.map_or(Ok(None), |pid| Err(ProcessInspectionError::Process(pid)))
    }
    #[cfg(target_os = "linux")]
    {
        linux_process_with_arguments(Path::new("/proc"), image, _scope, cancelled, matches)
    }
    #[cfg(target_os = "macos")]
    {
        macos_process::first(image, cancelled, matches)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (image, cancelled, matches);
        Ok(None)
    }
}

#[cfg(target_os = "linux")]
fn linux_process_with_arguments(
    proc_root: &Path,
    image: &str,
    scope: ArgumentScope,
    cancelled: impl Fn() -> bool,
    matches: impl Fn(&[&std::ffi::OsStr]) -> Option<bool>,
) -> Result<Option<u32>, ProcessInspectionError> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    use crate::support::path::filesystem_object_identity;

    let mountinfo = std::fs::read(proc_root.join("self/mountinfo"))
        .map_err(|_| ProcessInspectionError::Inventory)?;
    if !has_unfiltered_proc_mount(&mountinfo) {
        return Err(ProcessInspectionError::Inventory);
    }
    let filesystem = match scope {
        ArgumentScope::Filesystem | ArgumentScope::ManagedFilesystem => Some((
            std::fs::read_link("/proc/self/ns/mnt")
                .map_err(|_| ProcessInspectionError::Inventory)?,
            filesystem_object_identity(Path::new("/"))
                .map_err(|_| ProcessInspectionError::Inventory)?,
        )),
        ArgumentScope::Network => None,
    };
    let mut unverified = None;
    let found = visit_linux_processes(
        proc_root,
        cancelled,
        |name| name == image,
        LinuxProcessImage::Executable,
        |process| {
            let checked = || {
                if !process.image_confirmed {
                    return None;
                }
                // Identical path strings may identify different bases across container roots.
                if let Some((mounts, root)) = &filesystem {
                    if std::fs::read_link(process.dir.join("ns/mnt"))
                        .ok()?
                        .as_path()
                        != mounts
                        || &filesystem_object_identity(&process.dir.join("root")).ok()? != root
                    {
                        // A bind mount can expose the same data across namespaces.
                        return matches!(scope, ArgumentScope::Filesystem).then_some(false);
                    }
                }
                let argv = process
                    .argv?
                    .strip_suffix(b"\0")
                    .filter(|argv| !argv.is_empty())?;
                let args: Vec<_> = argv
                    .split(|&byte| byte == 0)
                    .map(OsStr::from_bytes)
                    .collect();
                if !matches(&args)? {
                    return Some(false);
                }
                // The PID may have executed another image while being inspected.
                linux_executable_name(process.dir)
                    .ok()
                    .map(|name| name == image)
            };
            let result = checked();
            if result == Some(false) || !process.still_running()? {
                return Ok(false);
            }
            match result {
                Some(true) => Ok(true),
                Some(false) => Ok(false),
                None => {
                    unverified.get_or_insert(process.pid);
                    Ok(false)
                }
            }
        },
    )
    .map_err(|_| ProcessInspectionError::Inventory)?;
    found.map_or_else(
        || unverified.map_or(Ok(None), |pid| Err(ProcessInspectionError::Process(pid))),
        |pid| Ok(Some(pid)),
    )
}

#[cfg(target_os = "linux")]
fn has_unfiltered_proc_mount(mountinfo: &[u8]) -> bool {
    let mut found = false;
    for line in mountinfo.split(|&byte| byte == b'\n') {
        let mut fields = line.split(|&byte| byte == b' ');
        let root = fields.nth(3);
        if fields.next() != Some(b"/proc") {
            continue;
        }
        // The variable-length optional fields end at '-'. Filesystem options follow the source.
        let mount_options = fields.next();
        if !fields.any(|field| field == b"-") {
            return false;
        }
        if found || root != Some(b"/") || fields.next() != Some(b"proc") {
            return false;
        }
        let Some(super_options) = fields.nth(1) else {
            return false;
        };
        let restricted = mount_options
            .into_iter()
            .chain([super_options])
            .flat_map(|options| options.split(|&byte| byte == b','))
            .filter_map(|option| option.strip_prefix(b"hidepid="))
            .any(|mode| mode != b"0" && mode != b"off");
        if restricted {
            return false;
        }
        found = true;
    }
    found
}

#[cfg(all(test, target_os = "linux"))]
mod process_inspection_tests {
    use super::*;

    fn process_inventory_fixture(mountinfo: &str) -> tempfile::TempDir {
        let proc = tempfile::tempdir().unwrap();
        let info = proc.path().join("self");
        std::fs::create_dir(&info).unwrap();
        std::fs::write(info.join("mountinfo"), mountinfo).unwrap();
        proc
    }

    const UNRESTRICTED_PROC: &str = "10 9 0:5 / /proc rw - proc proc rw\n";

    #[test]
    fn restricted_procfs_is_not_an_empty_process_list() {
        let listed = |mountinfo: &str| {
            let proc = process_inventory_fixture(mountinfo);
            linux_process_with_arguments(
                proc.path(),
                "ibsrv",
                ArgumentScope::Filesystem,
                || false,
                |_| Some(false),
            )
        };
        assert_eq!(listed(UNRESTRICTED_PROC), Ok(None));
        assert_eq!(
            listed(concat!(
                "10 9 0:5 / /proc rw - proc proc rw,hidepid=off\n",
                "11 9 0:6 / /other-proc rw - proc proc rw,hidepid=2\n"
            )),
            Ok(None)
        );
        for opts in ["noaccess", "2", "invisible", "4", "ptraceable", "future"] {
            let restricted = format!("10 9 0:5 / /proc rw - proc proc rw,hidepid={opts}\n");
            assert_eq!(listed(&restricted), Err(ProcessInspectionError::Inventory));
        }
        assert_eq!(
            listed("11 9 0:6 / /other-proc rw - proc proc rw\n"),
            Err(ProcessInspectionError::Inventory)
        );
        assert_eq!(
            listed(concat!(
                "10 9 0:5 / /proc rw - proc proc rw\n",
                "11 10 0:6 / /proc rw - proc proc rw\n"
            )),
            Err(ProcessInspectionError::Inventory)
        );
    }

    #[test]
    fn unreadable_ibsrv_image_is_not_an_empty_process_list() {
        let proc = process_inventory_fixture(UNRESTRICTED_PROC);
        let row = proc.path().join("42");
        std::fs::create_dir(&row).unwrap();
        std::fs::write(row.join("comm"), "ibsrv\n").unwrap();
        std::fs::write(
            row.join("stat"),
            "42 (ibsrv) S 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 123",
        )
        .unwrap();

        assert_eq!(
            linux_process_with_arguments(
                proc.path(),
                "ibsrv",
                ArgumentScope::Filesystem,
                || false,
                |_| Some(false)
            ),
            Err(ProcessInspectionError::Process(42))
        );
    }

    #[test]
    fn a_managed_file_server_in_another_namespace_cannot_be_ruled_out() {
        use std::os::unix::fs::symlink;

        let proc = process_inventory_fixture(UNRESTRICTED_PROC);
        let row = proc.path().join("42");
        std::fs::create_dir_all(row.join("ns")).unwrap();
        symlink("/opt/1cv8/ibsrv", row.join("exe")).unwrap();
        symlink("mnt:[1]", row.join("ns/mnt")).unwrap();
        std::fs::write(
            row.join("stat"),
            "42 (ibsrv) S 1 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 123",
        )
        .unwrap();
        std::fs::write(row.join("cmdline"), b"ibsrv\0--db-path=/data\0").unwrap();

        let find = |scope| {
            linux_process_with_arguments(
                proc.path(),
                "ibsrv",
                scope,
                || false,
                |_| panic!("arguments from another mount namespace cannot rule out a shared file"),
            )
        };
        assert_eq!(find(ArgumentScope::Filesystem), Ok(None));
        assert_eq!(
            find(ArgumentScope::ManagedFilesystem),
            Err(ProcessInspectionError::Process(42))
        );
    }

    #[test]
    fn a_reaped_pid_is_not_an_inventory_failure() {
        use std::io::Error;

        for code in [libc::ENOENT, libc::ESRCH] {
            assert!(linux_pid_disappeared(&Error::from_raw_os_error(code)));
        }
        for code in [libc::EACCES, libc::EPERM, libc::EIO] {
            assert!(!linux_pid_disappeared(&Error::from_raw_os_error(code)));
        }
    }

    #[test]
    fn inaccessible_process_inventory_is_not_an_empty_process_list() {
        let proc = tempfile::tempdir().unwrap();
        assert_eq!(
            linux_process_with_arguments(
                &proc.path().join("missing"),
                "ibsrv",
                ArgumentScope::Filesystem,
                || false,
                |_| Some(false)
            ),
            Err(ProcessInspectionError::Inventory)
        );
    }
}

#[cfg(target_os = "linux")]
fn proc_pids(proc_root: &Path) -> std::io::Result<impl Iterator<Item = std::io::Result<u32>>> {
    Ok(
        std::fs::read_dir(proc_root)?.filter_map(|entry| match entry {
            Ok(entry) => entry.file_name().to_str()?.parse().ok().map(Ok),
            Err(error) => Some(Err(error)),
        }),
    )
}

#[cfg(target_os = "linux")]
enum LinuxProcessImage {
    Comm,
    Executable,
}

#[cfg(target_os = "linux")]
struct LinuxProcess<'a> {
    pid: u32,
    parent: u32,
    dir: &'a Path,
    stat: &'a str,
    image_confirmed: bool,
    argv: Option<&'a [u8]>,
}

#[cfg(target_os = "linux")]
fn linux_pid_disappeared(error: &std::io::Error) -> bool {
    // A procfs entry disappears with ENOENT before open, or ESRCH on a read
    // of an already open file after the task has been reaped.
    error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(target_os = "linux")]
impl LinuxProcess<'_> {
    fn still_running(&self) -> std::io::Result<bool> {
        use crate::support::machine::proc_stat_field;

        match std::fs::read_to_string(self.dir.join("stat")) {
            Ok(stat) => Ok(!matches!(proc_stat_field(&stat, 3), Some("Z" | "X"))
                && proc_stat_field(&stat, 22).is_some()
                && proc_stat_field(&stat, 22) == proc_stat_field(self.stat, 22)),
            Err(error) if linux_pid_disappeared(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(target_os = "linux")]
fn visit_linux_processes(
    proc_root: &Path,
    cancelled: impl Fn() -> bool,
    name_matches: impl Fn(&str) -> bool,
    image: LinuxProcessImage,
    mut visit: impl FnMut(LinuxProcess<'_>) -> std::io::Result<bool>,
) -> std::io::Result<Option<u32>> {
    use crate::support::machine::proc_stat_field;

    for pid in proc_pids(proc_root)?.take_while(|_| !cancelled()) {
        let pid = pid?;
        let dir = proc_root.join(pid.to_string());
        let comm_matches = || {
            std::fs::read(dir.join("comm"))
                .map(|name| name_matches(String::from_utf8_lossy(&name).trim_end()))
        };
        let image_confirmed = match image {
            LinuxProcessImage::Comm if comm_matches().unwrap_or(false) => true,
            LinuxProcessImage::Comm => continue,
            LinuxProcessImage::Executable => match linux_executable_name(&dir) {
                Ok(name) if name_matches(&name) => true,
                Ok(_) => continue,
                Err(_) => match comm_matches() {
                    Ok(true) => false,
                    Ok(false) => continue,
                    Err(error) if linux_pid_disappeared(&error) => continue,
                    Err(error) => return Err(error),
                },
            },
        };
        let stat = match std::fs::read_to_string(dir.join("stat")) {
            Ok(stat) => stat,
            Err(error) if linux_pid_disappeared(&error) => continue,
            Err(error) if matches!(image, LinuxProcessImage::Executable) => return Err(error),
            Err(_) => continue,
        };
        let Some(parent) = proc_stat_field(&stat, 4).and_then(|value| value.parse().ok()) else {
            continue;
        };
        if matches!(proc_stat_field(&stat, 3), Some("Z" | "X")) {
            continue;
        }
        let argv = match std::fs::read(dir.join("cmdline")) {
            Ok(argv) => Some(argv),
            Err(_) if matches!(image, LinuxProcessImage::Executable) => None,
            Err(error) if linux_pid_disappeared(&error) => continue,
            Err(error) => return Err(error),
        };
        if visit(LinuxProcess {
            pid,
            parent,
            dir: &dir,
            stat: &stat,
            image_confirmed,
            argv: argv.as_deref(),
        })? {
            return Ok(Some(pid));
        }
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn linux_executable_name(dir: &Path) -> std::io::Result<String> {
    std::fs::read_link(dir.join("exe")).map(|path| image_name(&imp::without_deleted_mark(path)))
}

#[cfg(target_os = "linux")]
fn linux_processes(images: &[&str]) -> Option<Vec<ProcessRow>> {
    let mut rows = Vec::new();
    visit_linux_processes(
        Path::new("/proc"),
        || false,
        |name| images.contains(&name),
        LinuxProcessImage::Comm,
        |process| {
            if let Some(command) = process.argv {
                rows.push(ProcessRow {
                    pid: process.pid,
                    parent: process.parent,
                    command: String::from_utf8_lossy(command).into_owned(),
                });
            }
            Ok(false)
        },
    )
    .ok()?;
    Some(rows)
}

/// Разбор строк `pid родитель командная строка`.
#[cfg(any(test, not(any(target_os = "linux", target_os = "macos"))))]
fn process_rows(listing: &str) -> Vec<ProcessRow> {
    listing
        .lines()
        .filter_map(|line| {
            let mut parts = line.trim().splitn(3, ' ');
            Some(ProcessRow {
                pid: parts.next()?.parse().ok()?,
                parent: parts.next()?.parse().ok()?,
                command: parts.next().unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

/// Владелец файла или каталога (uid), не следуя ссылке; `None` — система владельцев не называет.
pub fn file_owner(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        std::fs::symlink_metadata(path).ok().map(|meta| meta.uid())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Программа системы по имени: каталоги `PATH`, затем стандартные каталоги.
pub fn system_program(name: &str, standard: &[&str]) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .chain(standard.iter().map(PathBuf::from))
        .map(|directory| directory.join(name))
        .find(|path| path.is_file())
}

/// Find a process using the same Apache configuration, including absolute aliases.
pub fn process_using_config(rows: &[ProcessRow], config: &Path) -> Option<u32> {
    let wanted = crate::support::path::compared_path(config);
    rows.iter().find_map(|row| {
        let tokens = if row.command.contains('\0') {
            row.command
                .split_terminator('\0')
                .map(str::to_owned)
                .collect()
        } else {
            command_tokens(&row.command)
        };
        let arg = tokens
            .windows(2)
            .find_map(|pair| (pair[0] == "-f").then_some(&pair[1]))?;
        let path = PathBuf::from(arg);
        let path = if path.is_absolute() {
            path
        } else {
            #[cfg(target_os = "linux")]
            {
                let cwd = std::fs::read_link(format!("/proc/{}/cwd", row.pid)).ok()?;
                crate::support::path::resolve_from(&cwd, &path)
            }
            #[cfg(not(target_os = "linux"))]
            {
                return None;
            }
        };
        (crate::support::path::compared_path(&path) == wanted).then_some(row.pid)
    })
}

/// Первый процесс, в чьей командной строке есть все эти ключи.
pub fn first_with_keys(rows: &[ProcessRow], keys: &[String]) -> Option<u32> {
    let keys: Vec<String> = keys.iter().map(|key| key.to_lowercase()).collect();
    rows.iter().find_map(|row| {
        let command = row.command.to_lowercase();
        let tokens = if command.contains('\0') {
            command.split_terminator('\0').map(str::to_owned).collect()
        } else {
            command_tokens(&command)
        };
        let tokens = spelled_keys(tokens);
        keys.iter()
            .all(|key| tokens.contains(key))
            .then_some(row.pid)
    })
}

/// Ключи одного вида независимо от написания: `--database-x` то же, что `--db-x`, а значение
/// отдельным словом то же, что через `=`.
fn spelled_keys(tokens: Vec<String>) -> Vec<String> {
    let tokens: Vec<String> = tokens
        .into_iter()
        .map(|token| token.replacen("--database-", "--db-", 1))
        .collect();
    let joined = tokens
        .windows(2)
        .filter(|pair| {
            pair[0].starts_with("--") && !pair[0].contains('=') && !pair[1].starts_with('-')
        })
        .map(|pair| format!("{}={}", pair[0], pair[1]));
    joined.chain(tokens.iter().cloned()).collect()
}

/// Слова командной строки по правилам Windows: пробел внутри кавычек их не делит, а косые черты
/// перед кавычкой экранируют её и друг друга.
fn command_tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut slashes = 0usize;
    for symbol in command.chars() {
        if symbol == BACKSLASH {
            started = true;
            slashes += 1;
            continue;
        }
        if symbol == QUOTE_MARK {
            started = true;
            token.extend(std::iter::repeat_n(BACKSLASH, slashes / 2));
            if slashes % 2 == 1 {
                token.push(QUOTE_MARK);
            } else {
                quoted = !quoted;
            }
            slashes = 0;
            continue;
        }
        token.extend(std::iter::repeat_n(BACKSLASH, slashes));
        slashes = 0;
        if matches!(symbol, ' ' | '\t') && !quoted {
            if started {
                tokens.push(std::mem::take(&mut token));
                started = false;
            }
        } else {
            started = true;
            token.push(symbol);
        }
    }
    token.extend(std::iter::repeat_n(BACKSLASH, slashes));
    if started {
        tokens.push(token);
    }
    tokens
}

const QUOTE_MARK: char = '"';
const BACKSLASH: char = '\\';

/// Имя файла образа в виде, в котором его сравнивает запись.
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "читает только запуск на Windows")
)]
pub fn image_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod listing_tests {
    use super::*;

    /// Строки перечня в старом виде `pid командная строка`, с родителем 1.
    fn server_with(listing: &str, keys: &[String]) -> Option<u32> {
        let rows: Vec<ProcessRow> = listing
            .lines()
            .filter_map(|line| {
                let (pid, command) = line.trim().split_once(' ')?;
                Some(ProcessRow {
                    pid: pid.parse().ok()?,
                    parent: 1,
                    command: command.to_owned(),
                })
            })
            .collect();
        first_with_keys(&rows, keys)
    }

    #[test]
    fn a_listing_names_the_parent_and_keeps_the_command_whole() {
        let rows = process_rows("10 4 C:\\1cv8\\rmngr.exe -port 24001 -host w\n11 4 \n bad\n");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].parent, 4);
        assert_eq!(rows[0].command, "C:\\1cv8\\rmngr.exe -port 24001 -host w");
        assert_eq!(rows[1].command, "");
    }

    #[test]
    fn windows_arguments_keep_unicode_spaces_and_empty_quoted_values() {
        let path = "C:\\my\u{a0}base";
        assert_eq!(
            command_tokens(&format!("ibsrv.exe \"\" --db-path={path}\t--name=main")),
            ["ibsrv.exe", "", &format!("--db-path={path}"), "--name=main"]
        );
    }

    #[test]
    fn a_trailing_backslash_before_the_quote_is_one_backslash() {
        let listing = r#"10 ibsrv.exe "--db-path=E:\my base\\" --name=x"#;
        assert_eq!(
            server_with(listing, &[r"--db-path=E:\my base\".to_owned()]),
            Some(10)
        );
    }

    #[test]
    fn a_server_is_found_by_any_spelling_of_its_keys() {
        let keys = [
            "--db-server=127.0.0.1 port=24432".to_owned(),
            "--db-name=demo".to_owned(),
        ];
        let long = r#"10 ibsrv.exe --dbms=PostgreSQL "--database-server=127.0.0.1 port=24432" --database-name=demo"#;
        assert_eq!(server_with(long, &keys), Some(10));
        let separate = r#"20 ibsrv.exe --db-server "127.0.0.1 port=24432" --db-name demo -W"#;
        assert_eq!(server_with(separate, &keys), Some(20));
    }

    #[test]
    fn a_server_is_found_by_all_of_its_keys_only() {
        let listing = r#"10 "C:\1cv8\ibsrv.exe" "--data=E:\a\data" "--db-path=E:\a\ib" --name=x
20 C:\1cv8\ibsrv.exe --data=E:\b --db-path=E:\b\ib2 --name=y
30 C:\1cv8\ibsrv.exe --data=E:\c --dbms=PostgreSQL "--db-server=127.0.0.1 port=24432" --db-name=demo -W"#;
        let keys = |values: &[&str]| {
            values
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            server_with(listing, &keys(&[r"--db-path=E:\A\IB"])),
            Some(10)
        );
        assert_eq!(
            server_with(listing, &keys(&[r"--db-path=E:\b\ib2"])),
            Some(20)
        );
        assert_eq!(server_with(listing, &keys(&[r"--db-path=E:\a\i"])), None);
        assert_eq!(
            server_with(
                listing,
                &keys(&["--db-server=127.0.0.1 port=24432", "--db-name=demo"])
            ),
            Some(30)
        );
        assert_eq!(
            server_with(
                listing,
                &keys(&["--db-server=127.0.0.1 port=24432", "--db-name=other"])
            ),
            None
        );
    }
}

#[cfg(windows)]
mod imp {
    use std::borrow::Cow;
    use std::ffi::{OsStr, OsString};
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::io::Write as _;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        CloseHandle, SetHandleInformation, ERROR_ACCESS_DENIED, ERROR_NO_MORE_FILES, FALSE,
        FILETIME, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, TRUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetProcessTimes,
        InitializeProcThreadAttributeList, OpenProcess, QueryFullProcessImageNameW, ResumeThread,
        TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_CONSOLE, CREATE_SUSPENDED,
        CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES,
        STARTUPINFOEXW,
    };

    use super::{image_name, ProcessFacts, ServiceRequest, ServiceSpawnError};

    pub(super) fn image_pids(image: &str) -> Option<Vec<u32>> {
        // SAFETY: TH32CS_SNAPPROCESS ignores the PID and returns an owned snapshot handle.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: a successful snapshot returns a live handle which must be closed.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: the handle and the correctly sized output live for the call.
        let mut present = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
        let mut pids = Vec::new();
        while present != FALSE {
            let end = entry.szExeFile.iter().position(|&unit| unit == 0)?;
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if name.eq_ignore_ascii_case(image) {
                pids.push(entry.th32ProcessID);
            }
            // SAFETY: the same valid snapshot and output are used for each entry.
            present = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
        }
        (io::Error::last_os_error().raw_os_error() == Some(ERROR_NO_MORE_FILES as i32))
            .then_some(pids)
    }

    const SW_HIDE: u16 = 0;
    const AF_INET: u32 = 2;

    fn in_job(process: HANDLE) -> io::Result<bool> {
        let mut member = FALSE;
        // SAFETY: процесс открыт на время запроса, NULL проверяет членство в любом Job.
        if unsafe { IsProcessInJob(process, null_mut(), &mut member) } == FALSE {
            return Err(io::Error::last_os_error());
        }
        Ok(member != FALSE)
    }

    /// Кавычки по правилам MSVC: их разбирает и `pg_ctl`, и платформа.
    fn quote(arg: &OsStr, out: &mut Vec<u16>) {
        let wide: Vec<u16> = arg.encode_wide().collect();
        let plain = !wide.is_empty()
            && !wide
                .iter()
                .any(|&c| c == u16::from(b' ') || c == u16::from(b'\t') || c == u16::from(b'"'));
        if plain {
            out.extend(wide);
            return;
        }
        out.push(u16::from(b'"'));
        let mut backslashes = 0usize;
        for c in wide {
            if c == u16::from(b'\\') {
                backslashes += 1;
                continue;
            }
            if c == u16::from(b'"') {
                out.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2 + 1));
            } else {
                out.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
            }
            backslashes = 0;
            out.push(c);
        }
        out.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes * 2));
        out.push(u16::from(b'"'));
    }

    /// Командная строка службы из аргументов, которые уже прошли
    /// [`crate::support::path::child_line`].
    fn command_line(program: &Path, args: &[Cow<'_, str>]) -> Vec<u16> {
        let mut line = Vec::new();
        quote(program.as_os_str(), &mut line);
        for arg in args {
            line.push(u16::from(b' '));
            quote(OsStr::new(arg.as_ref()), &mut line);
        }
        line.push(0);
        line
    }

    fn wide(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Окружение ребёнка без закрытого протокола раннера с его хозяином.
    fn environment_block() -> Vec<u16> {
        let mut block = Vec::new();
        for (name, value) in std::env::vars_os() {
            if name.eq_ignore_ascii_case("V8_RUNNER_CLIENT_OWNER") {
                continue;
            }
            block.extend(name.encode_wide());
            block.push(u16::from(b'='));
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);
        block
    }

    fn inheritable(file: &File) -> std::io::Result<HANDLE> {
        let handle = file.as_raw_handle().cast();
        // SAFETY: дескриптор принадлежит живому `file`; владение не передаётся.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(handle)
    }

    /// Список атрибутов с перечнем наследуемых дескрипторов. Владеет буфером.
    struct HandleList {
        buffer: Vec<u8>,
        handles: Box<[HANDLE; 2]>,
        initialized: bool,
    }

    impl HandleList {
        fn new(handles: [HANDLE; 2]) -> std::io::Result<Self> {
            let mut size = 0usize;
            // SAFETY: первый вызов только спрашивает размер, буфера нет; он и должен вернуть ошибку.
            unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
            let mut list = Self {
                buffer: vec![0; size],
                handles: Box::new(handles),
                initialized: false,
            };
            // SAFETY: буфер запрошенного размера живёт столько же, сколько список.
            if unsafe { InitializeProcThreadAttributeList(list.raw(), 1, 0, &mut size) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            list.initialized = true;
            // SAFETY: значение атрибута — массив дескрипторов в куче, живущий вместе со списком.
            let updated = unsafe {
                UpdateProcThreadAttribute(
                    list.raw(),
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    list.handles.as_ptr().cast(),
                    std::mem::size_of::<[HANDLE; 2]>(),
                    null_mut(),
                    null(),
                )
            };
            if updated == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(list)
        }

        fn raw(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            self.buffer.as_mut_ptr().cast()
        }
    }

    impl Drop for HandleList {
        fn drop(&mut self) {
            if self.initialized {
                // SAFETY: список инициализирован в `new` и удаляется один раз.
                unsafe { DeleteProcThreadAttributeList(self.raw()) };
            }
        }
    }

    /// Чтение из канала, в котором уже лежит этот текст; запись закрыта, поэтому читатель увидит конец.
    fn input_with(text: &str) -> std::io::Result<File> {
        let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
        // Читателя ещё нет: запись не должна ждать, поэтому буфер вмещает весь текст.
        let size = u32::try_from(text.len() + 1)
            .map_err(|_| std::io::Error::other("the text for stdin is too long"))?;
        // SAFETY: указатели смотрят на живые переменные, атрибуты по умолчанию.
        if unsafe { CreatePipe(&mut read, &mut write, null(), size) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: оба дескриптора только что созданы и переходят во владение `File`.
        let (read, mut write) = unsafe {
            (
                File::from_raw_handle(read.cast()),
                File::from_raw_handle(write.cast()),
            )
        };
        write.write_all(text.as_bytes())?;
        write.write_all(b"\n")?;
        Ok(read)
    }

    /// Запускает службу со скрытой консолью. Наследуются только стандартные потоки.
    pub fn spawn_hidden(request: &ServiceRequest) -> Result<u32, ServiceSpawnError> {
        // SAFETY: псевдодескриптор текущего процесса не требует закрытия.
        let breakaway = if in_job(unsafe { GetCurrentProcess() })? {
            CREATE_BREAKAWAY_FROM_JOB
        } else {
            0
        };
        let child = create_suspended(request, breakaway)?;
        // Во вложенных Job успешный CreateProcessW допускает частичное отделение (#704).
        // Только проверка самого потомка до ResumeThread подтверждает полный выход.
        match in_job(child.process.as_raw_handle()) {
            Ok(false) => child.resume(),
            Ok(true) => child.abort(ServiceSpawnError::WouldNotSurvive),
            Err(error) => child.abort(error.into()),
        }
    }

    struct SuspendedService {
        process: OwnedHandle,
        thread: OwnedHandle,
        pid: u32,
    }

    impl SuspendedService {
        fn resume(self) -> Result<u32, ServiceSpawnError> {
            // SAFETY: это первичный поток созданного с CREATE_SUSPENDED процесса.
            match unsafe { ResumeThread(self.thread.as_raw_handle()) } {
                1 => Ok(self.pid),
                u32::MAX => self.abort(io::Error::last_os_error().into()),
                _ => self.abort(io::Error::other("unexpected service suspend count").into()),
            }
        }

        fn abort(self, failure: ServiceSpawnError) -> Result<u32, ServiceSpawnError> {
            let process = self.process.as_raw_handle();
            // SAFETY: CreateProcessW вернул нам право завершить этот процесс.
            if unsafe { TerminateProcess(process, 1) } == FALSE {
                let error = io::Error::last_os_error();
                // SAFETY: Job мог уже завершить процесс. Дескриптор остаётся у нас.
                if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
                    return Err(error.into());
                }
            }
            // SAFETY: завершение асинхронно, ждём с открытым дескриптором.
            match unsafe { WaitForSingleObject(process, 5000) } {
                WAIT_OBJECT_0 => Err(failure),
                WAIT_TIMEOUT => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "service termination timed out",
                )
                .into()),
                _ => Err(io::Error::last_os_error().into()),
            }
        }
    }

    fn create_suspended(
        request: &ServiceRequest,
        breakaway: u32,
    ) -> Result<SuspendedService, ServiceSpawnError> {
        if let Some(parent) = request.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&request.log_path)?;
        let input = match &request.stdin {
            Some(text) => input_with(text)?,
            None => OpenOptions::new().read(true).open("NUL")?,
        };
        let stdout = inheritable(&log)?;
        let stdin = inheritable(&input)?;
        let mut list = HandleList::new([stdout, stdin])?;

        // SAFETY: нулевая структура — допустимое значение этого C-типа.
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
        startup.StartupInfo.wShowWindow = SW_HIDE;
        startup.StartupInfo.hStdInput = stdin;
        startup.StartupInfo.hStdOutput = stdout;
        startup.StartupInfo.hStdError = stdout;
        startup.lpAttributeList = list.raw();

        // Служба получает пути без приставки `\\?\`
        // (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`).
        let child = crate::support::path::child_line(&request.args, request.workdir.as_deref())
            .map_err(|refused| io::Error::new(io::ErrorKind::InvalidInput, refused))?;
        let program = wide(request.program.as_os_str());
        let mut line = command_line(&request.program, &child.args);
        let environment = environment_block();
        let workdir = child.workdir.as_deref().map(|dir| wide(dir.as_os_str()));
        // SAFETY: нулевая структура — допустимое значение этого C-типа.
        let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: все указатели смотрят на живые буферы с завершающим нулём; `line` изменяем, как
        // требует функция; `startup` — расширенная форма, о чём говорит флаг.
        let created = unsafe {
            CreateProcessW(
                program.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                TRUE,
                CREATE_NEW_CONSOLE
                    | CREATE_SUSPENDED
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT
                    | breakaway,
                environment.as_ptr().cast(),
                workdir.as_ref().map_or(null(), |dir| dir.as_ptr()),
                (&raw const startup).cast(),
                &mut process,
            )
        };
        if created == 0 {
            let error = std::io::Error::last_os_error();
            if breakaway != 0 && error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
                return Err(ServiceSpawnError::WouldNotSurvive);
            }
            return Err(error.into());
        }
        // SAFETY: оба дескриптора получены от CreateProcessW и передаются во владение один раз.
        unsafe {
            Ok(SuspendedService {
                process: OwnedHandle::from_raw_handle(process.hProcess),
                thread: OwnedHandle::from_raw_handle(process.hThread),
                pid: process.dwProcessId,
            })
        }
    }

    /// Факты о процессе; `None`, если его нет или он недоступен.
    pub fn process_facts(pid: u32) -> Option<ProcessFacts> {
        // SAFETY: значения передаются по значению, результат проверяется.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                FALSE,
                pid,
            )
        };
        if handle.is_null() {
            return None;
        }
        // Завершённый процесс отвечает, пока кто-то держит его дескриптор.
        // SAFETY: дескриптор открыт выше, нулевое ожидание только опрашивает состояние.
        if unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0 {
            // SAFETY: дескриптор открыт выше и закрывается один раз.
            unsafe { CloseHandle(handle) };
            return None;
        }
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: дескриптор открыт выше, указатели смотрят на живые переменные.
        let timed =
            unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }
                != 0;
        let mut buffer = vec![0u16; 32_768];
        let mut size = buffer.len() as u32;
        // SAFETY: размер равен длине буфера, функция пишет не больше него.
        let named =
            unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) } != 0;
        // SAFETY: дескриптор открыт выше и закрывается один раз.
        unsafe { CloseHandle(handle) };
        if !timed || !named {
            return None;
        }
        let path = OsString::from_wide(&buffer[..size as usize]);
        Some(ProcessFacts {
            started: (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
            image: image_name(std::path::Path::new(&path)),
        })
    }

    /// Какой процесс слушает порт на IPv4.
    pub fn listening_pid(port: u16) -> Option<u32> {
        listener_pid(port, false)
    }

    /// Сервер, до которого дойдёт подключение на 127.0.0.1.
    pub(super) fn loopback_listener_pid(port: u16) -> Option<u32> {
        listener_pid(port, true)
    }

    fn listener_pid(port: u16, loopback: bool) -> Option<u32> {
        let mut size = 0u32;
        // SAFETY: первый вызов спрашивает размер: пустой буфер допустим.
        unsafe {
            GetExtendedTcpTable(
                null_mut(),
                &mut size,
                FALSE,
                AF_INET,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        let mut buffer = Vec::new();
        // Таблица могла вырасти между вызовами: новый размер называет сам отказ.
        let answered = (0..3).any(|_| {
            buffer.resize(size as usize, 0u8);
            // SAFETY: буфер запрошенного размера, функция пишет не больше `size`.
            let code = unsafe {
                GetExtendedTcpTable(
                    buffer.as_mut_ptr().cast(),
                    &mut size,
                    FALSE,
                    AF_INET,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            code == 0
        });
        if !answered {
            return None;
        }
        let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
        // SAFETY: успешный вызов записал таблицу в начало буфера; поля читаются без выравнивания,
        // потому что буфер байтовый; записей ровно `dwNumEntries`.
        unsafe {
            let count = std::ptr::addr_of!((*table).dwNumEntries).read_unaligned() as usize;
            let rows = std::ptr::addr_of!((*table).table)
                .cast::<windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID>(
            );
            let mut owner = None;
            for index in 0..count {
                let row = rows.add(index).read_unaligned();
                // Порт в таблице — младшие 16 бит в сетевом порядке.
                if u16::from_be(row.dwLocalPort as u16) != port {
                    continue;
                }
                let address = std::net::Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                if !loopback {
                    return Some(row.dwOwningPid);
                }
                if address == std::net::Ipv4Addr::LOCALHOST || address.is_unspecified() {
                    if owner.is_some_and(|pid| pid != row.dwOwningPid) {
                        return None;
                    }
                    owner = Some(row.dwOwningPid);
                }
            }
            owner
        }
    }

    // Срок самой утилиты, отдельно от ожидания конца службы после запроса остановки.
    const SOFT_STOP_HELPER_TIMEOUT_MS: u32 = 5_000;

    pub(crate) fn soft_stop_windows_service(
        pid: u32,
        started: Option<u64>,
        work: &crate::platform::process::WorkGiven,
    ) {
        super::with_process_identity(pid, started, || {
            let mut command = Command::new("taskkill");
            command.args(["/PID", &pid.to_string()]);
            tracing::debug!(
                pid,
                timeout_ms = SOFT_STOP_HELPER_TIMEOUT_MS,
                "starting soft taskkill"
            );
            match spawn_soft_stop_helper(command, work).and_then(|mut child| {
                await_soft_stop_helper(&mut child, SOFT_STOP_HELPER_TIMEOUT_MS)
            }) {
                Ok(status) => tracing::debug!(pid, ?status, "soft taskkill exited"),
                Err(error) => tracing::debug!(pid, %error, "soft taskkill failed"),
            }
        });
    }

    fn spawn_soft_stop_helper(
        mut command: Command,
        work: &crate::platform::process::WorkGiven,
    ) -> io::Result<Child> {
        crate::platform::process::outside_the_runner_process_group(&mut command);
        let child = command
            .env_remove("V8_RUNNER_CLIENT_OWNER")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        work.mark_work_given();
        Ok(child)
    }

    fn await_soft_stop_helper(child: &mut Child, timeout_ms: u32) -> io::Result<ExitStatus> {
        let failure = match wait_for_soft_stop_helper(child, timeout_ms) {
            Ok(true) => return child.wait(),
            Ok(false) => io::Error::new(
                io::ErrorKind::TimedOut,
                "soft taskkill exceeded its timeout",
            ),
            Err(error) => error,
        };
        // CreateProcess даёт дескриптор с PROCESS_TERMINATE. Успешный TerminateProcess
        // останавливает потоки утилиты сразу, а сигнал дескриптора может ждать отмены её I/O.
        let termination = child.kill();
        if wait_for_soft_stop_helper(child, SOFT_STOP_HELPER_TIMEOUT_MS)? {
            return Err(failure);
        }
        termination?;
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "soft taskkill did not exit after termination",
        ))
    }

    fn wait_for_soft_stop_helper(child: &Child, timeout_ms: u32) -> io::Result<bool> {
        // SAFETY: child owns the live process handle for the duration of the wait.
        match unsafe { WaitForSingleObject(child.as_raw_handle(), timeout_ms) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_stalled_soft_stop_helper_is_terminated_at_its_deadline() {
            let mut command = std::process::Command::new("powershell");
            command.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ]);
            let work = crate::platform::process::WorkGiven::for_command();
            let mut helper = spawn_soft_stop_helper(command, &work).unwrap();

            let result = await_soft_stop_helper(&mut helper, 100);

            assert!(work.given());
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert!(helper.try_wait().unwrap().is_some(), "helper still running");
        }

        #[test]
        fn a_service_must_leave_every_job_before_running() {
            use std::fs;
            use std::io::Read as _;
            use std::os::windows::process::CommandExt as _;
            use windows_sys::Win32::System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
                SetInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK as LEAVE,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE as KILL,
            };

            const CASE: &str = "V8_RUNNER_NESTED_JOB_CASE";
            const TEST: &str =
                "platform::service::imp::tests::a_service_must_leave_every_job_before_running";

            // В отдельном процессе этот же тест играет роль раннера, затем службы.
            if let Some(dir) = std::env::var_os(CASE) {
                let dir = Path::new(&dir);
                if std::env::current_dir().unwrap() == dir {
                    fs::write("started", b"").unwrap();
                    // SAFETY: псевдодескриптор действителен в текущем процессе.
                    assert!(!in_job(unsafe { GetCurrentProcess() }).unwrap());
                    for _ in 0..500 {
                        if Path::new("closed").exists() {
                            fs::write("survived", b"").unwrap();
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    panic!("the controller did not close the Jobs");
                }

                // Контроллер разрешает запуск только после назначения обоих Job.
                std::io::stdin().read_exact(&mut [0]).unwrap();
                let result = spawn_hidden(&ServiceRequest {
                    program: std::env::current_exe().unwrap(),
                    args: vec!["--exact".into(), TEST.into()],
                    workdir: Some(dir.to_owned()),
                    log_path: dir.join("service.log"),
                    stdin: None,
                });
                let outcome = match result {
                    Ok(pid) => pid.to_string(),
                    Err(ServiceSpawnError::WouldNotSurvive) => "refused".to_owned(),
                    Err(e) => panic!("unexpected launch failure: {e}"),
                };
                fs::write(dir.join("result"), outcome).unwrap();
                return;
            }

            fn assign(child: &Child, flags: u32) -> OwnedHandle {
                // SAFETY: безымянный Job с ненаследуемым дескриптором.
                let raw = unsafe { CreateJobObjectW(null(), null()) };
                assert!(!raw.is_null(), "{}", io::Error::last_os_error());
                // SAFETY: создавший Job контроллер единолично владеет дескриптором.
                let job = unsafe { OwnedHandle::from_raw_handle(raw) };
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = flags;
                // SAFETY: оба дескриптора и буфер указанного размера действительны.
                unsafe {
                    assert_ne!(
                        SetInformationJobObject(
                            raw,
                            JobObjectExtendedLimitInformation,
                            (&raw const limits).cast(),
                            std::mem::size_of_val(&limits) as u32,
                        ),
                        FALSE,
                        "{}",
                        io::Error::last_os_error()
                    );
                    assert_ne!(
                        AssignProcessToJobObject(raw, child.as_raw_handle()),
                        FALSE,
                        "{}",
                        io::Error::last_os_error()
                    );
                }
                job
            }

            // Шесть цепочек замера и внешний Job без kill-on-close, но без права выхода.
            let mut refused = 0;
            let mut survived = 0;
            for (outer, inner) in [
                (KILL, LEAVE),
                (KILL, KILL),
                (KILL, 0),
                (KILL | LEAVE, LEAVE),
                (KILL | LEAVE, KILL),
                (KILL | LEAVE, 0),
                (0, LEAVE),
            ] {
                let temp = tempfile::tempdir().unwrap();
                let dir = temp.path();
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args(["--exact", TEST, "--nocapture"])
                    .env(CASE, dir)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .creation_flags(CREATE_BREAKAWAY_FROM_JOB);
                // Если среда не выпустила процесс из своего Job, даже два разрешения
                // ниже него не обеспечат полного выхода. Проверяем до назначения пары.
                let mut runner = match command.spawn() {
                    Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                        command.creation_flags(0).spawn().unwrap()
                    }
                    other => other.unwrap(),
                };
                let enclosed = in_job(runner.as_raw_handle()).unwrap();
                let jobs = [assign(&runner, outer), assign(&runner, inner)];
                runner.stdin.take().unwrap().write_all(b"x").unwrap();
                // SAFETY: контроллер удерживает дескриптор до выхода тестового раннера.
                let wait = unsafe { WaitForSingleObject(runner.as_raw_handle(), 15000) };
                assert_eq!(wait, WAIT_OBJECT_0);
                assert!(runner.wait().unwrap().success());
                let outcome = fs::read_to_string(dir.join("result")).unwrap();
                if enclosed || (outer, inner) != (KILL | LEAVE, LEAVE) {
                    assert_eq!(outcome, "refused", "outer={outer:#x}, inner={inner:#x}");
                    assert!(!dir.join("started").exists());
                    // Приостановленный, но не завершённый потомок тоже не оставил бы маркера.
                    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                    // SAFETY: контроллер ещё держит внешний Job, размер соответствует буферу.
                    let queried = unsafe {
                        QueryInformationJobObject(
                            jobs[0].as_raw_handle(),
                            JobObjectBasicAccountingInformation,
                            (&raw mut info).cast(),
                            std::mem::size_of_val(&info) as u32,
                            null_mut(),
                        )
                    };
                    assert_ne!(queried, FALSE, "{}", io::Error::last_os_error());
                    assert_eq!(
                        info.ActiveProcesses, 0,
                        "a suspended service was left behind"
                    );
                    refused += 1;
                    continue;
                }
                let pid = outcome.parse().expect("service PID");
                // SAFETY: запрашиваем ожидание и проверку членства только что созданной службы.
                let raw = unsafe {
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                        FALSE,
                        pid,
                    )
                };
                assert!(!raw.is_null(), "{}", io::Error::last_os_error());
                // SAFETY: OpenProcess передал владение дескриптором.
                let service = unsafe { OwnedHandle::from_raw_handle(raw) };
                assert!(!in_job(service.as_raw_handle()).unwrap());
                drop(jobs);
                fs::write(dir.join("closed"), b"").unwrap();
                // SAFETY: дескриптор службы открыт до конца ожидания.
                assert_eq!(
                    unsafe { WaitForSingleObject(service.as_raw_handle(), 15000) },
                    WAIT_OBJECT_0
                );
                assert!(dir.join("survived").exists());
                survived += 1;
            }
            assert_eq!(refused + survived, 7);
            println!("Nested Windows Jobs passed ({refused} refused, {survived} survived)");
        }

        // Эти короткие команды проверяют ввод, вывод и пути внутри Job тестовой среды.
        fn run_console_command(request: &ServiceRequest) -> Result<u32, ServiceSpawnError> {
            create_suspended(request, 0)?.resume()
        }

        #[test]
        fn a_hidden_service_writes_to_its_log_and_gets_a_real_pid() {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("sub").join("service.log");
            let system = std::env::var_os("ComSpec").expect("ComSpec");
            let pid = run_console_command(&ServiceRequest {
                program: system.into(),
                args: vec!["/C".to_owned(), "echo hello".to_owned()],
                workdir: Some(dir.path().to_path_buf()),
                log_path: log.clone(),
                stdin: None,
            })
            .unwrap();
            assert_ne!(pid, 0);
            for _ in 0..100 {
                if std::fs::read_to_string(&log).is_ok_and(|text| text.contains("hello")) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("the service did not write to its log");
        }

        /// Служба получает путь без приставки `\\?\`, а путь тома без буквы до запуска не доходит
        /// (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`).
        #[test]
        fn a_service_receives_paths_without_the_verbatim_prefix() {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("service.log");
            let system = std::env::var_os("ComSpec").expect("ComSpec");
            let verbatim = format!(r"\\?\{}", dir.path().display());
            run_console_command(&ServiceRequest {
                program: system.clone().into(),
                // Одним аргументом, как в соседнем тесте: `cmd /C` с несколькими кавычками
                // кавычки не снимает.
                args: vec!["/C".to_owned(), r"echo \\?\C:\dir\base.dt".to_owned()],
                workdir: Some(verbatim.into()),
                log_path: log.clone(),
                stdin: None,
            })
            .unwrap();
            let mut text = String::new();
            for _ in 0..100 {
                text =
                    String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
                if text.contains("base.dt") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert!(
                text.contains("base.dt"),
                "the service did not run: {text:?}"
            );
            assert!(!text.contains(r"\\?\"), "{text}");

            let refused = run_console_command(&ServiceRequest {
                program: system.into(),
                args: vec![r"\\?\Volume{0b2c1f4e-1111-2222-3333-444455556666}\x".to_owned()],
                workdir: None,
                log_path: dir.path().join("refused.log"),
                stdin: None,
            })
            .expect_err("a volume path is refused before the start");
            assert!(refused.to_string().contains("Volume{"), "{refused}");
        }

        #[test]
        fn a_service_reads_what_was_given_to_its_stdin_and_the_argument_stays_clean() {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("service.log");
            let system = std::env::var_os("ComSpec").expect("ComSpec");
            run_console_command(&ServiceRequest {
                program: system.into(),
                args: vec!["/C".to_owned(), "findstr .".to_owned()],
                workdir: Some(dir.path().to_path_buf()),
                log_path: log.clone(),
                stdin: Some("secret-value".to_owned()),
            })
            .unwrap();
            for _ in 0..100 {
                if std::fs::read_to_string(&log).is_ok_and(|text| text.contains("secret-value")) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("the service did not read its stdin");
        }

        #[test]
        fn a_listener_is_found_by_its_port_and_a_process_by_its_pid() {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            assert_eq!(listening_pid(port), Some(std::process::id()));
            let facts = process_facts(std::process::id()).unwrap();
            assert!(
                facts.started > 0 && facts.image.ends_with(".exe"),
                "{facts:?}"
            );
        }

        #[test]
        fn arguments_are_quoted_by_the_msvc_rules() {
            let render = |arg: &str| {
                let mut out = Vec::new();
                quote(OsStr::new(arg), &mut out);
                String::from_utf16(&out).unwrap()
            };
            assert_eq!(render("plain"), "plain");
            assert_eq!(render("two words"), "\"two words\"");
            assert_eq!(render("a\"b"), "\"a\\\"b\"");
            assert_eq!(render("C:\\dir with\\"), "\"C:\\dir with\\\\\"");
            assert_eq!(render(""), "\"\"");
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::fs::OpenOptions;
    use std::io::Write as _;
    use std::os::unix::process::CommandExt as _;
    use std::process::{Command, Stdio};

    use super::{ProcessFacts, ServiceRequest, ServiceSpawnError};

    /// Запускает службу в своём сеансе и своей группе процессов (`setsid`): сигнал терминала или
    /// группы раннера до неё не доходит. Наследует она только журнал на stdout и stderr и stdin;
    /// остальные дескрипторы закрываются при `exec`. Job на Unix нет, поэтому отказа
    /// `WouldNotSurvive` здесь не бывает.
    pub fn spawn_hidden(request: &ServiceRequest) -> Result<u32, ServiceSpawnError> {
        if let Some(parent) = request.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&request.log_path)?;
        let mut command = Command::new(&request.program);
        command
            .args(&request.args)
            .stdout(log.try_clone()?)
            .stderr(log)
            .stdin(if request.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        if let Some(workdir) = &request.workdir {
            command.current_dir(workdir);
        }
        // SAFETY: между `fork` и `exec` вызываются только безопасные для сигналов `setsid`,
        // `close_range`, `getdtablesize` и `fcntl`; память не выделяется.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                close_on_exec_beyond_stdio();
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let pid = child.id();
        if let (Some(text), Some(mut input)) = (&request.stdin, child.stdin.take()) {
            // Служба могла выйти, не прочитав: это видно по её журналу, а не по записи сюда.
            let written = input
                .write_all(text.as_bytes())
                .and_then(|()| input.write_all(b"\n"));
            if let Err(error) = written {
                if error.kind() != std::io::ErrorKind::BrokenPipe {
                    // Без pid в ответе запись о службе не появится, и снять её потом будет
                    // некому: служба снимается здесь же и не остаётся зомби.
                    drop(input);
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error.into());
                }
            }
        }
        // Пока раннер жив, завершённая служба без ожидания остаётся зомби; поток ждёт её и не
        // держит выход раннера.
        std::thread::spawn(move || child.wait());
        Ok(pid)
    }

    #[cfg_attr(
        target_os = "linux",
        allow(
            dead_code,
            reason = "на Linux службу гасит signal_owned_process; группе сигнал шлёт macOS"
        )
    )]
    pub fn signal_group(pid: u32, hard: bool) {
        // Номер 0 и 1 — не служба: сигнал своей группе или `init` раннер не шлёт.
        let Ok(group) = libc::pid_t::try_from(pid) else {
            return;
        };
        if group <= 1 {
            return;
        }
        let signal = if hard { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: `kill` с числовыми аргументами; отсутствующая группа отвечает `ESRCH`. Тот ли
        // это процесс, вызывающий сверил по записи (pid и время старта) перед остановкой: пока
        // жива группа, её номер система другому процессу не отдаёт.
        let sent = unsafe { libc::kill(-group, signal) };
        if sent == -1 {
            // Процесс не лидер своей группы — например, pid PostgreSQL из `postmaster.pid`, а не
            // из `spawn_hidden`: сигнал идёт ему самому.
            // SAFETY: то же.
            unsafe {
                libc::kill(group, signal);
            }
        }
    }

    /// Помечает «закрыть при `exec`» все дескрипторы, кроме stdin, stdout и stderr, даже
    /// открытые чужим кодом без `O_CLOEXEC`. Вызывается между `fork` и `exec`.
    fn close_on_exec_beyond_stdio() {
        #[cfg(target_os = "linux")]
        {
            const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
            // SAFETY: системный вызов с числовыми аргументами; ядро старее 5.11 отвечает ошибкой,
            // и тогда дескрипторы помечает цикл ниже.
            let marked = unsafe {
                libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC)
            };
            if marked == 0 {
                return;
            }
        }
        // SAFETY: `getdtablesize` и `fcntl` безопасны для сигналов; незанятый номер отвечает
        // `EBADF` и пропускается.
        unsafe {
            let limit = libc::getdtablesize().clamp(3, 65_536);
            for fd in 3..limit {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                }
            }
        }
    }

    /// Факты о процессе по `/proc/<pid>`; `None`, если его нет, он чужой учётной записи или уже
    /// завершён и ждёт родителя. Время старта — поле 22 `stat`, тики часов после загрузки. Это
    /// значение у процесса не меняется, а пересчёт в секунды от эпохи через `btime` сдвигается
    /// вместе с часами системы и дал бы своему процессу другое время. Сравнивается оно только
    /// на равенство.
    #[cfg(target_os = "linux")]
    pub fn process_facts(pid: u32) -> Option<ProcessFacts> {
        use crate::support::machine::proc_stat_field;

        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        if matches!(proc_stat_field(&stat, 3), Some("Z" | "X")) {
            return None;
        }
        let started = proc_stat_field(&stat, 22)?.parse().ok()?;
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        Some(ProcessFacts {
            started,
            image: super::image_name(&without_deleted_mark(exe)),
        })
    }

    /// Путь образа из `/proc/<pid>/exe` без приписки ` (deleted)`, которую ядро ставит, когда
    /// файл образа заменён или удалён после старта: процесс остаётся тем же.
    #[cfg(any(target_os = "linux", test))]
    pub(super) fn without_deleted_mark(exe: std::path::PathBuf) -> std::path::PathBuf {
        use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};

        const MARK: &[u8] = b" (deleted)";
        match exe.as_os_str().as_bytes().strip_suffix(MARK) {
            Some(kept) => std::ffi::OsString::from_vec(kept.to_vec()).into(),
            None => exe,
        }
    }

    /// Факты о процессе по `proc_pidinfo`; время старта — микросекунды от эпохи.
    #[cfg(target_vendor = "apple")]
    pub fn process_facts(pid: u32) -> Option<ProcessFacts> {
        use std::os::unix::ffi::OsStringExt as _;

        /// `SZOMB` из `sys/proc.h`: процесс завершён и ждёт родителя.
        const SZOMB: u32 = 5;
        let pid = libc::c_int::try_from(pid).ok().filter(|pid| *pid > 0)?;
        // SAFETY: нулевая структура — допустимое значение этого C-типа.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>()).ok()?;
        // SAFETY: буфер — живая структура указанного размера.
        let written = unsafe {
            libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
        };
        if written != size || info.pbi_status == SZOMB {
            return None;
        }
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: размер равен длине буфера, функция пишет не больше него.
        let length =
            unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
        path.truncate(length);
        let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(path));
        Some(ProcessFacts {
            started: info
                .pbi_start_tvsec
                .checked_mul(1_000_000)?
                .checked_add(info.pbi_start_tvusec)?,
            image: super::image_name(&path),
        })
    }

    // TODO(#577): на других Unix раннер не знает, как спросить время старта процесса. Там свой
    // процесс не опознаётся, и запись о нём считается устаревшей.
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    pub fn process_facts(_pid: u32) -> Option<ProcessFacts> {
        None
    }

    /// /proc lists socket inodes before file descriptors. Apache may share a listener
    /// with workers, so prefer the oldest process holding that exact inode.
    #[cfg(target_os = "linux")]
    pub fn listening_pid(port: u16) -> Option<u32> {
        use std::collections::HashSet;

        let listeners: HashSet<String> = ["/proc/net/tcp", "/proc/net/tcp6"]
            .into_iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .flat_map(|table| {
                super::linux_listener::tcp_entries(&table)
                    .filter(|row| row.is_listener() && row.local_port() == Some(port))
                    .map(|row| format!("socket:[{}]", row.inode))
                    .collect::<Vec<_>>()
            })
            .collect();
        if listeners.is_empty() {
            return None;
        }
        super::proc_pids(std::path::Path::new("/proc"))
            .ok()?
            .filter_map(Result::ok)
            .filter_map(|pid| {
                let owns_socket =
                    super::linux_listener::process_fd_links(std::path::Path::new("/proc"), pid)
                        .ok()?
                        .any(|target| listeners.contains(target.to_string_lossy().as_ref()));
                owns_socket
                    .then(|| process_facts(pid).map(|facts| (facts.started, pid)))
                    .flatten()
            })
            .min()
            .map(|(_, pid)| pid)
    }

    #[cfg(target_os = "macos")]
    pub fn listening_pid(port: u16) -> Option<u32> {
        super::macos_process::listening_pid(port)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn listening_pid(_port: u16) -> Option<u32> {
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::Path;
        use std::time::Duration;

        fn wait_for(log: &Path, text: &str) -> bool {
            (0..100).any(|_| {
                if std::fs::read_to_string(log).is_ok_and(|seen| seen.contains(text)) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(100));
                false
            })
        }

        fn shell(script: &str, log: &Path, stdin: Option<&str>) -> ServiceRequest {
            ServiceRequest {
                program: "/bin/sh".into(),
                args: vec!["-c".to_owned(), script.to_owned()],
                workdir: log.parent().map(Path::to_path_buf),
                log_path: log.to_path_buf(),
                stdin: stdin.map(str::to_owned),
            }
        }

        #[test]
        fn a_hidden_service_writes_to_its_log_and_gets_a_real_pid() {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("sub").join("service.log");
            let pid = spawn_hidden(&shell("echo hello", &log, None)).unwrap();
            assert_ne!(pid, 0);
            assert!(
                wait_for(&log, "hello"),
                "the service did not write to its log"
            );
        }

        #[test]
        fn a_service_reads_what_was_given_to_its_stdin_and_the_argument_stays_clean() {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("service.log");
            let request = shell("cat", &log, Some("secret-value"));
            spawn_hidden(&request).unwrap();
            assert!(
                wait_for(&log, "secret-value"),
                "the service did not read its stdin"
            );
            assert!(!request.args.iter().any(|arg| arg.contains("secret-value")));
        }

        #[test]
        fn a_service_runs_in_its_own_session_and_keeps_no_descriptor_of_the_runner() {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("service.log");
            // Дескриптор без `O_CLOEXEC`: служба его наследовать не должна.
            // SAFETY: `dup` возвращает новый дескриптор или -1; он закрывается ниже.
            let leaked = unsafe { libc::dup(2) };
            assert!(leaked > 2);
            let script = format!(
                "if [ -e /dev/fd/{leaked} ]; then echo leaked; else echo clean; fi; exec sleep 30"
            );
            let pid = spawn_hidden(&shell(&script, &log, None));
            // SAFETY: дескриптор открыт выше и закрывается один раз.
            unsafe { libc::close(leaked) };
            let pid = libc::pid_t::try_from(pid.unwrap()).unwrap();
            let answered = wait_for(&log, "clean") || wait_for(&log, "leaked");
            // SAFETY: числовые аргументы; процесс — служба этого теста.
            let (session, group) = unsafe { (libc::getsid(pid), libc::getpgid(pid)) };
            // SAFETY: снимаем службу этого теста.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            assert!(answered, "the service did not answer");
            assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "clean");
            assert_eq!(session, pid);
            assert_eq!(group, pid);
        }

        /// Мягкая остановка доходит до всей группы службы: её потомки не переживают её.
        #[test]
        fn a_signal_to_the_service_group_ends_its_children_too() {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("service.log");
            let pid = spawn_hidden(&shell("sleep 30 & echo started; wait", &log, None)).unwrap();
            assert!(wait_for(&log, "started"), "the service did not start");
            super::super::signal_service_group(pid, false);
            let group = libc::pid_t::try_from(pid).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            // SAFETY: сигнал 0 только спрашивает, есть ли ещё процессы группы.
            while unsafe { libc::kill(-group, 0) } == 0 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the group outlived SIGTERM"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn a_linux_listener_is_identified_by_its_socket() {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            assert_eq!(listening_pid(port), Some(std::process::id()));
        }

        #[test]
        fn a_missing_program_is_refused_at_the_start() {
            let dir = tempfile::tempdir().unwrap();
            let mut request = shell("true", &dir.path().join("service.log"), None);
            request.program = dir.path().join("no-such-program");
            assert!(matches!(
                spawn_hidden(&request),
                Err(ServiceSpawnError::Io(_))
            ));
        }

        #[test]
        fn a_replaced_image_keeps_its_name() {
            use std::path::PathBuf;
            assert_eq!(
                without_deleted_mark(PathBuf::from("/opt/v8-runner/keeper (deleted)")),
                PathBuf::from("/opt/v8-runner/keeper")
            );
            assert_eq!(
                without_deleted_mark(PathBuf::from("/usr/bin/sleep")),
                PathBuf::from("/usr/bin/sleep")
            );
            assert_eq!(
                without_deleted_mark(PathBuf::from("/tmp/(deleted)")),
                PathBuf::from("/tmp/(deleted)")
            );
        }

        #[cfg(any(target_os = "linux", target_vendor = "apple"))]
        #[test]
        fn a_process_is_known_by_its_start_and_image_and_a_gone_one_is_not() {
            let facts = process_facts(std::process::id()).unwrap();
            let image = std::env::current_exe().unwrap();
            assert_eq!(facts.image, super::super::image_name(&image));
            assert!(facts.started > 0, "{facts:?}");
            assert_eq!(process_facts(std::process::id()), Some(facts));

            // `sleep` бывает ссылкой (на busybox, coreutils): образ — файл, куда она ведёт.
            let sleep = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|dir| dir.join("sleep"))
                .find(|path| path.is_file())
                .expect("sleep on PATH");
            let mut child = Command::new(&sleep).arg("30").spawn().unwrap();
            let child_facts = process_facts(child.id()).unwrap();
            assert_eq!(
                child_facts.image,
                super::super::image_name(&std::fs::canonicalize(&sleep).unwrap())
            );
            child.kill().unwrap();
            child.wait().unwrap();
            assert_eq!(process_facts(child.id()), None);
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::{ProcessFacts, ServiceRequest, ServiceSpawnError};

    pub fn spawn_hidden(_request: &ServiceRequest) -> Result<u32, ServiceSpawnError> {
        Err(ServiceSpawnError::Unsupported)
    }

    pub fn process_facts(_pid: u32) -> Option<ProcessFacts> {
        None
    }

    pub fn listening_pid(_port: u16) -> Option<u32> {
        None
    }
}

#[cfg(target_os = "linux")]
pub fn signal_owned_process(
    pid: u32,
    started: Option<u64>,
    signal: libc::c_int,
) -> std::io::Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let pid = libc::pid_t::try_from(pid).map_err(std::io::Error::other)?;
    // SAFETY: pidfd_open takes a PID and flags, and returns a new file descriptor.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the successful syscall returned an owned descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
    if process_facts(pid as u32).is_none_or(|facts| Some(facts.started) != started) {
        return Err(std::io::Error::other("process identity changed"));
    }
    // SAFETY: fd is an open pidfd, and a null signal-info pointer requests the default signal data.
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            signal,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if result < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub fn process_session(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    crate::support::machine::proc_stat_field(&stat, 6)?
        .parse()
        .ok()
}

/// Keep the Windows process object alive until the taskkill operation finishes.
#[cfg(windows)]
pub fn with_process_identity(pid: u32, started: Option<u64>, action: impl FnOnce()) {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // SAFETY: OpenProcess returns an owned handle when it succeeds.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return;
    }
    // SAFETY: handle is non-null and was allocated by OpenProcess above.
    let guard = unsafe { OwnedHandle::from_raw_handle(handle) };
    if process_facts(pid).is_some_and(|facts| Some(facts.started) == started) {
        action();
    }
    drop(guard);
}
