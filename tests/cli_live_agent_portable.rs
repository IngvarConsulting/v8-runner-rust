//! Живой агент Конфигуратора через командную строку на любой ОС (#577): поддельный `1cv8` —
//! исполняемый файл, собранный `rustc` из `support/fake_agent_designer.rs`, а не сценарий
//! оболочки, поэтому стенд работает и на Windows. Команда берёт агента у настоящего сторожа
//! `v8-runner agent keeper`, а тот держит двойника агента (`support::fake_agent`).
//!
//! У каждого стенда свой каталог состояния учётной записи (`V8_RUNNER_STATE_DIR`: он называет
//! реестр живых агентов учётной записи) и своя рабочая копия, в которой живут его агенты; в конце
//! стенд снимает своих сторожей и их агентов.
#![cfg(any(unix, windows))]

mod support;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use support::fake_agent::{
    fingerprint_of, launch_request_file, random_host_key, read_or_empty,
    serve_managed_launches_on_a_reserved_port, wait_for_reserved_launch_key, write_host_key_file,
    FakeAgent, Hold, HoldReply, AGENT_PASSWORD,
};
use support::{temp_workspace, v8_runner_command};

/// Поддельный `1cv8`, собранный один раз на прогон.
fn fake_designer() -> &'static Path {
    static BUILT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    compiled(&BUILT, "fake_agent_designer.rs", "1cv8")
}

/// Поддельный `ibcmd` со списком расширений, собранный один раз на прогон.
fn fake_ibcmd() -> &'static Path {
    static BUILT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    compiled(&BUILT, "fake_extension_ibcmd.rs", "ibcmd")
}

/// Исполняемый файл `stem` из `tests/support/<source>`, собранный `rustc` один раз на прогон.
fn compiled(
    built: &'static OnceLock<(tempfile::TempDir, PathBuf)>,
    source: &str,
    stem: &str,
) -> &'static Path {
    &built
        .get_or_init(|| {
            let dir = tempfile::tempdir().expect("fake tool dir");
            let target = dir
                .path()
                .join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/support")
                .join(source);
            let compiled = Command::new("rustc")
                .args(["--edition=2021", "-O"])
                .arg(&source)
                .arg("-o")
                .arg(&target)
                .output()
                .expect("run rustc for a fake tool");
            assert!(
                compiled.status.success(),
                "{}",
                String::from_utf8_lossy(&compiled.stderr)
            );
            (dir, target)
        })
        .1
}

/// Стенд: файловая база, двойник агента, поддельный `1cv8` и свой каталог состояния.
struct Bench {
    dir: tempfile::TempDir,
    state: std::rc::Rc<tempfile::TempDir>,
    config_path: PathBuf,
    /// Каталог файлов поддельного `1cv8`.
    marks: PathBuf,
    fail_connect: Arc<AtomicBool>,
}

impl Bench {
    fn new() -> Self {
        Self::with_hold(None)
    }

    fn held() -> Self {
        Self::with_hold(Some(("config dump-cfg", HoldReply::Normal)))
    }

    fn with_hold(command: Option<(&str, HoldReply)>) -> Self {
        Self::sharing(Self::state_dir(), command, false)
    }

    fn state_dir() -> std::rc::Rc<tempfile::TempDir> {
        let state = if cfg!(unix) {
            tempfile::Builder::new()
                .prefix("v8rp")
                .tempdir_in("/tmp")
                .expect("state dir")
        } else {
            tempfile::tempdir().expect("state dir")
        };
        std::rc::Rc::new(state)
    }

    fn held_started(&self) -> PathBuf {
        self.marks.join("held.started")
    }

    fn release_held(&self) {
        fs::write(self.marks.join("held.release"), "go").expect("release the held command");
    }

    /// Другая база и рабочая копия той же учётной записи.
    fn beside(&self) -> Self {
        Self::sharing(std::rc::Rc::clone(&self.state), None, false)
    }

    fn beside_same_base(&self) -> Self {
        let other = self.beside();
        let config = fs::read_to_string(&other.config_path).unwrap();
        fs::write(
            &other.config_path,
            config.replace(
                &format!("File={}", other.dir.path().join("dev").display()),
                &format!("File={}", self.dir.path().join("dev").display()),
            ),
        )
        .unwrap();
        other
    }

    fn sharing(
        state: std::rc::Rc<tempfile::TempDir>,
        held: Option<(&str, HoldReply)>,
        any_credentials: bool,
    ) -> Self {
        let dir = temp_workspace();
        let root = dir.path().to_path_buf();
        let project = root.join("project").join("configuration");
        fs::create_dir_all(&project).expect("configuration");
        fs::write(project.join("Configuration.xml"), "<Configuration/>").expect("root");
        fs::create_dir_all(root.join("work")).expect("work dir");
        let ib = root.join("dev");
        fs::create_dir_all(&ib).expect("ib");
        fs::write(ib.join("1Cv8.1CD"), "db").expect("ib file");
        let bin = root.join("platform").join("8.3.27.2074").join("bin");
        fs::create_dir_all(&bin).expect("platform dir");
        fs::copy(
            fake_designer(),
            bin.join(format!("1cv8{}", std::env::consts::EXE_SUFFIX)),
        )
        .expect("fake 1cv8");
        let marks = root.join("marks");
        fs::create_dir_all(&marks).expect("marks");
        let mut agent = FakeAgent::new(
            true,
            marks.join("agent-commands.log"),
            None,
            marks.join("base-dir.txt"),
            marks.join("designer.pid"),
        );
        agent.hold = held.map(|(command, reply)| Hold {
            command: command.to_owned(),
            started: marks.join("held.started"),
            release: marks.join("held.release"),
            reply,
        });
        agent.any_credentials = any_credentials;
        let fail_connect = agent.fail_connect.clone();
        let port = serve_managed_launches_on_a_reserved_port(agent, None);
        let config_path = root.join("v8project.yaml");
        fs::write(
            &config_path,
            format!(
                "workPath: '{work}'\nformat: DESIGNER\nproviders:\n  infobase.configuration.export: agent\ninfobase:\n  connection: 'File={ib}'\n  password: '{password}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/configuration\ntools:\n  platform:\n    path: '{platform}'\n    strict: true\n    version: '8.3.27.2074'\n  designer_agent:\n    port: {port}\n",
                work = root.join("work").display(),
                ib = ib.display(),
                password = AGENT_PASSWORD,
                platform = root.join("platform").display(),
            ),
        )
        .expect("write config");
        Self {
            dir,
            state,
            config_path,
            marks,
            fail_connect,
        }
    }

    fn install_client(&self) -> PathBuf {
        static CLIENT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
        let client = compiled(&CLIENT, "fake_platform.rs", "1cv8c");
        fs::copy(
            client,
            self.dir
                .path()
                .join("platform/8.3.27.2074/bin")
                .join(client.file_name().unwrap()),
        )
        .unwrap();
        self.marks.join("client.log")
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = v8_runner_command();
        command
            .env("V8_RUNNER_STATE_DIR", self.state.path())
            .env_remove("V8_RUNNER_AGENT_IDLE_MS")
            .env("V8R_FAKE_DESIGNER_DIR", &self.marks)
            .args([
                "--config",
                &self.config_path.display().to_string(),
                "--json-message",
            ])
            .args(arguments);
        command
    }

    fn run(&self, arguments: &[&str]) -> (i32, Value) {
        let output = self.command(arguments).output().expect("run command");
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "no json envelope: {error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.code().unwrap_or(-1), payload)
    }

    /// Команда без проекта: в пустом каталоге, без `--config`, с тем же каталогом состояния.
    fn run_without_project(&self, arguments: &[&str]) -> (i32, Value) {
        let empty = tempfile::tempdir().expect("empty dir");
        let output = v8_runner_command()
            .current_dir(empty.path())
            .env("V8_RUNNER_STATE_DIR", self.state.path())
            .arg("--json-message")
            .args(arguments)
            .output()
            .expect("run command");
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "no json envelope: {error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.code().unwrap_or(-1), payload)
    }

    /// `download` рабочей конфигурации через агента.
    fn download(&self) -> (i32, Value) {
        let output = self.download_command().output().expect("run download");
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "no json envelope: {error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.code().unwrap_or(-1), payload)
    }

    fn download_command(&self) -> Command {
        let output = self
            .dir
            .path()
            .join("dist")
            .join(format!("{}.cf", uuid::Uuid::new_v4().simple()));
        self.command(&[
            "download",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
    }

    /// Команды, которые получил двойник агента.
    fn agent_commands(&self) -> Vec<String> {
        read_or_empty(&self.marks.join("agent-commands.log"))
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Сколько раз двойник получил команду `command`.
    fn sent(&self, command: &str) -> usize {
        self.agent_commands()
            .iter()
            .filter(|line| line.as_str() == command)
            .count()
    }

    /// Кладёт поддельный `ibcmd` рядом с поддельным `1cv8`.
    fn with_ibcmd(&self) {
        let bin = self
            .dir
            .path()
            .join("platform")
            .join("8.3.27.2074")
            .join("bin");
        fs::copy(
            fake_ibcmd(),
            bin.join(format!("ibcmd{}", std::env::consts::EXE_SUFFIX)),
        )
        .expect("fake ibcmd");
    }

    /// Запуски поддельного `ibcmd`: его ключи, по строке на запуск.
    fn ibcmd_calls(&self) -> Vec<String> {
        read_or_empty(&self.marks.join("ibcmd-args.log"))
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Назначает исполнителя операции ключом `providers.*`.
    fn assign(&self, operation: &str, provider: &str) {
        let config = fs::read_to_string(&self.config_path).expect("config");
        fs::write(
            &self.config_path,
            config.replacen(
                "providers:
",
                &format!(
                    "providers:
  {operation}: {provider}
"
                ),
                1,
            ),
        )
        .expect("assign the executor");
    }

    /// Запуски поддельного `1cv8`.
    fn launches(&self) -> usize {
        read_or_empty(&self.marks.join("designer-args.log"))
            .lines()
            .count()
    }

    fn designer_pid(&self) -> u32 {
        read_or_empty(&self.marks.join("designer.pid"))
            .trim()
            .parse()
            .expect("designer pid")
    }

    /// Каталог живых агентов рабочей копии стенда: `workPath/agent/live` (#735).
    fn live_dir(&self) -> PathBuf {
        self.dir.path().join("work").join("agent").join("live")
    }

    /// Дома живых агентов рабочей копии стенда: `workPath/agent/live/<key16>`.
    fn homes(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.live_dir()) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_dir()
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.len() == 16)
            })
            .collect()
    }

    /// Записи сторожей этой рабочей копии.
    fn records(&self) -> Vec<Value> {
        self.homes()
            .iter()
            .filter_map(|home| fs::read(home.join("record.json")).ok())
            .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
            .collect()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        for record in self.records() {
            for pid in [&record["pid"], &record["agent"]["pid"]] {
                if let Some(pid) = pid.as_u64() {
                    kill(pid as u32);
                }
            }
        }
        if let Ok(pid) = read_or_empty(&self.marks.join("designer.pid"))
            .trim()
            .parse::<u32>()
        {
            kill(pid);
        }
    }
}

#[cfg(unix)]
fn kill(pid: u32) {
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
}

#[cfg(windows)]
fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output();
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    support::fake_agent::process_is_alive(pid)
        && !fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z'))
        })
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: plain values; the handle is checked and closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        running
    }
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

fn live(payload: &Value) -> &Value {
    let data = &payload["data"];
    let target = if payload["command"] == "status" {
        &data["infobases"][0]
    } else {
        data
    };
    &target["provider"]["endpoint"]["live"]
}

/// В закрытом Job сторож не переживёт команду. Проверяем возможность запуска один раз
/// на отдельной базе, до сценариев, ожидающих сигнал агента или читающих составной ответ.
fn in_a_closed_job() -> bool {
    if !cfg!(windows) {
        return false;
    }
    static CLOSED: OnceLock<bool> = OnceLock::new();
    let closed = *CLOSED.get_or_init(|| {
        let probe = Bench::new();
        let (code, reply) = probe.run(&["agent", "hold", "--ttl", "60"]);
        if reply["error"]["code"] == "live_agent_job" {
            assert_eq!(code, 2, "{reply}");
            assert_eq!(probe.launches(), 0);
            return true;
        }
        assert_eq!(code, 0, "{reply}");
        false
    });
    if closed {
        eprintln!("skipped: the runner runs in a Job its keeper cannot leave");
    }
    closed
}

/// Закрытый Job запрещает запуск и обычной команде, и удержанию.
#[cfg(windows)]
#[test]
fn a_closed_job_refuses_download_and_hold_without_launching_an_agent() {
    use std::io::{self, Read, Write};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Stdio;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    const COMPLETION_FILE: &str = "V8_RUNNER_CLOSED_JOB_COMPLETION_FILE";

    if let Some(completion) = std::env::var_os(COMPLETION_FILE) {
        // Родитель сначала помещает этот процесс в Job; команды наследуют его.
        let mut start = [0; 2];
        io::stdin().read_exact(&mut start).expect("Job admission");
        assert_eq!(&start, b"go");

        let download = Bench::new();
        let hold = Bench::new();
        let (download_code, receipt) = download.download();
        let (hold_code, refusal) = hold.run(&["agent", "hold", "--ttl", "60"]);
        assert_eq!(download_code, 2, "{receipt}");
        assert_eq!(receipt["error"]["code"], "live_agent_job", "{receipt}");
        assert_eq!(
            download.launches(),
            0,
            "the refused download starts no fake 1cv8"
        );
        assert_eq!(hold_code, 2, "{refusal}");
        assert_eq!(refusal["error"]["code"], "live_agent_job", "{refusal}");
        assert_eq!(hold.launches(), 0, "the refused hold starts no fake 1cv8");
        fs::write(completion, b"passed").expect("record fixture completion");
        return;
    }

    let temp = tempfile::tempdir().expect("closed Job fixture dir");
    let completion = temp.path().join("completed");
    // SAFETY: null arguments create an unnamed Job with a non-inheritable handle.
    let job = unsafe { CreateJobObjectW(null(), null()) };
    assert!(!job.is_null(), "create Job: {}", io::Error::last_os_error());
    // SAFETY: the successful creation returned a handle owned only by this test.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the Job is live and the pointer and length describe the expected structure.
    let configured = unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    };
    assert_ne!(
        configured,
        0,
        "set Job limits: {}",
        io::Error::last_os_error()
    );

    let mut fixture = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "a_closed_job_refuses_download_and_hold_without_launching_an_agent",
            "--nocapture",
        ])
        .env(COMPLETION_FILE, &completion)
        .env("TEMP", temp.path())
        .env("TMP", temp.path())
        .stdin(Stdio::piped())
        .spawn()
        .expect("start gated fixture");
    // SAFETY: both handles are live and belong to this test.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), fixture.as_raw_handle()) } == 0 {
        let error = io::Error::last_os_error();
        let _ = fixture.kill();
        let _ = fixture.wait();
        panic!("assign fixture to closed Job: {error}");
    }
    fixture
        .stdin
        .take()
        .expect("admission pipe")
        .write_all(b"go")
        .expect("admit fixture");
    // SAFETY: the child process handle is valid throughout the bounded wait.
    let wait = unsafe { WaitForSingleObject(fixture.as_raw_handle(), 60_000) };
    // Closing the Job also ends any descendants left by a failure or timeout.
    drop(job);
    let status = fixture.wait().expect("reap closed Job fixture");
    assert_eq!(wait, WAIT_OBJECT_0, "closed Job fixture wait: {wait:#x}");
    assert!(status.success(), "closed Job fixture: {status}");
    assert!(completion.is_file(), "closed Job fixture did not run");
}

/// Вторая команда берёт живого агента и на Windows: `1cv8` поднят один раз, агент живёт между
/// командами (`INV.PLATFORM.A-MANAGED-AGENT-OUTLIVES-THE-COMMAND`), квитанция говорит, был ли
/// он живым (`INV.WIRE.A-RECEIPT-SAYS-WHETHER-THE-AGENT-WAS-LIVE`).
#[test]
fn a_second_command_reuses_the_live_agent_on_any_os() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, first) = bench.download();
    assert_eq!(code, 0, "{first}");
    assert_eq!(
        live(&first),
        &json!({"reused": false, "holders": [], "kept": true}),
        "{first}"
    );
    let (code, second) = bench.download();
    assert_eq!(code, 0, "{second}");
    assert_eq!(
        live(&second),
        &json!({"reused": true, "holders": [], "kept": true}),
        "{second}"
    );
    assert_eq!(bench.launches(), 1, "one 1cv8 for both commands");
    assert!(alive(bench.designer_pid()), "the agent lives on");
}

/// Отказ называет владельца базы и подсказывает, как освободить её (#591).
fn assert_owner_refusal(reply: &Value, owner: &Bench) {
    let error = reply["error"].to_string();
    let keeper = owner.records()[0]["pid"].as_u64().expect("keeper pid");
    assert!(error.contains("agent stop"), "{reply}");
    assert!(
        error.contains(&keeper.to_string()) || error.contains(&owner.designer_pid().to_string()),
        "{reply}"
    );
    assert!(!error.contains(AGENT_PASSWORD));
}

#[test]
fn a_password_change_requires_an_explicit_stop() {
    if in_a_closed_job() {
        return;
    }
    let owner = Bench::sharing(Bench::state_dir(), None, true);
    let (code, first) = owner.download();
    assert_eq!(code, 0, "{first}");
    let agent = owner.designer_pid();
    let commands = owner.agent_commands();
    let config = fs::read_to_string(&owner.config_path).unwrap();
    let changed = config.replace(AGENT_PASSWORD, "changed-password");
    fs::write(&owner.config_path, &changed).unwrap();
    let (code, refusal) = owner.download();
    assert_ne!(code, 0, "{refusal}");
    assert!(
        refusal["error"].to_string().contains("agent stop"),
        "{refusal}"
    );
    assert!(!refusal.to_string().contains("changed-password"));
    assert!(!refusal.to_string().contains(AGENT_PASSWORD));
    assert_eq!(owner.agent_commands(), commands);

    fs::write(&owner.config_path, config).unwrap();
    let (code, reused) = owner.download();
    assert_eq!(code, 0, "{reused}");
    assert_eq!(live(&reused)["reused"], true);
    assert_eq!(owner.designer_pid(), agent);
    assert_eq!(owner.launches(), 1);

    fs::write(&owner.config_path, changed).unwrap();
    let (code, stopped) = owner.run(&["agent", "stop"]);
    assert_eq!(code, 0, "{stopped}");
    let (code, fresh) = owner.download();
    assert_eq!(code, 0, "{fresh}");
    assert_eq!(live(&fresh)["reused"], false);
    assert_eq!(owner.launches(), 2);
}

#[test]
fn the_unlock_code_reaches_only_the_agent_launch_and_changes_require_a_stop() {
    if in_a_closed_job() {
        return;
    }
    let owner = Bench::new();
    let local = owner.dir.path().join("v8project.local.yaml");
    let set_code = |value: &str| {
        fs::write(
            &local,
            format!("infobases:\n  origin:\n    unlock-code: '{value}'\n"),
        )
        .unwrap();
    };
    let rejected = || {
        let before = owner.agent_commands();
        let (status, refusal) = owner.download();
        assert_ne!(status, 0);
        let text = refusal.to_string();
        assert!(text.contains("agent stop"));
        assert!(!text.contains("fixture-uc"));
        assert_eq!(owner.agent_commands(), before);
    };
    let code = r#"fixture-uc доступ "разрешён""#;
    let (status, first) = owner.download();
    assert_eq!(status, 0, "{first}");
    let home = owner.homes();
    set_code(code);
    rejected();
    assert_eq!(owner.launches(), 1);
    assert_eq!(owner.run(&["agent", "stop"]).0, 0);

    let run = owner.download_command().output().unwrap();
    assert!(run.status.success());
    assert!(!String::from_utf8_lossy(&run.stdout).contains("fixture-uc"));
    assert!(!String::from_utf8_lossy(&run.stderr).contains("fixture-uc"));
    assert_eq!(owner.homes(), home, "the code is not part of the agent key");
    assert!(!json!(owner.records()).to_string().contains("fixture-uc"));
    let argv = fs::read_to_string(owner.marks.join("designer-argv.txt")).unwrap();
    let args: Vec<_> = argv.split('\0').collect();
    assert_eq!(args.iter().filter(|&&arg| arg == "/UC").count(), 1);
    assert!(args.windows(2).any(|pair| pair == ["/UC", code]));
    let out = args.windows(2).find(|pair| pair[0] == "/Out").unwrap();
    assert!(!Path::new(out[1]).exists(), "startup log survived");
    assert!(!home[0].join("agent.stderr.log").exists());
    assert!(!owner.agent_commands().join("\n").contains("fixture-uc"));
    let pid = owner.designer_pid();
    set_code("fixture-uc changed");
    rejected();
    fs::remove_file(&local).unwrap();
    rejected();
    set_code(code);
    let (status, reused) = owner.download();
    assert_eq!(status, 0);
    assert_eq!(live(&reused)["reused"], true);
    assert_eq!(owner.designer_pid(), pid);
    assert_eq!(owner.launches(), 2);
}

#[test]
fn a_different_workspace_or_user_cannot_take_the_base_before_agent_stop() {
    if in_a_closed_job() {
        return;
    }
    let owner = Bench::new();
    let other = owner.beside_same_base();
    let hold = ["agent", "hold", "--ttl", "600"];
    let (code, first) = owner.download();
    assert_eq!(code, 0, "{first}");
    let agent = owner.designer_pid();
    let commands = owner.agent_commands();

    let (code, refusal) = other.run(&hold);
    assert_ne!(code, 0, "{refusal}");
    assert_owner_refusal(&refusal, &owner);
    assert_eq!(other.launches(), 0);
    assert_eq!(owner.agent_commands(), commands);

    // Даже в той же рабочей копии смена пользователя меняет ключ агента.
    let config = fs::read_to_string(&owner.config_path).unwrap();
    fs::write(
        &owner.config_path,
        config.replace("infobase:\n", "infobase:\n  user: Other\n"),
    )
    .unwrap();
    let (code, refusal) = owner.download();
    fs::write(&owner.config_path, config).unwrap();
    assert_ne!(code, 0, "{refusal}");
    assert_owner_refusal(&refusal, &owner);
    assert_eq!(owner.agent_commands(), commands);
    assert!(alive(agent));

    let (code, second) = owner.download();
    assert_eq!(code, 0, "{second}");
    assert_eq!(live(&second)["reused"], true, "{second}");
    assert_eq!(owner.designer_pid(), agent);
    assert_eq!(owner.launches(), 1);
    assert_eq!(owner.sent("common connect-ib"), 1);
    assert_eq!(owner.sent("common disconnect-ib"), 0);

    let (code, stopped) = owner.run(&["agent", "stop"]);
    assert_eq!(code, 0, "{stopped}");
    let (code, reply) = other.run(&hold);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(reply["data"]["reused"], false, "{reply}");
    assert_eq!(other.launches(), 1);
}

/// Удержание не требует подключения к базе. Монополия самой 1С не скроет двойной запуск.
#[test]
fn concurrent_holds_from_two_workspaces_start_one_agent_for_the_base() {
    if in_a_closed_job() {
        return;
    }
    let a = Bench::new();
    let b = a.beside_same_base();
    let hold = ["agent", "hold", "--ttl", "600"];
    let first = a.command(&hold).stdout(Stdio::piped()).spawn().unwrap();
    let (code, second) = b.run(&hold);
    let output = first.wait_with_output().unwrap();
    let first: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_ne!(output.status.success(), code == 0, "{first} / {second}");
    let (owner, other, refusal) = if code == 0 {
        (&b, &a, first)
    } else {
        (&a, &b, second)
    };
    assert_eq!(owner.launches(), 1);
    assert_eq!(other.launches(), 0);
    assert_owner_refusal(&refusal, owner);
    let (code, reply) = owner.run(&hold);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(reply["data"]["reused"], true, "{reply}");
    assert_eq!(owner.launches(), 1);
}

/// Живой PID без правильного времени старта и неподтверждённый ключ хоста исключают
/// и повторное взятие, и запуск замены (#591).
#[test]
fn a_mismatched_live_record_refuses_reuse_without_replacing_the_agent() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, first) = bench.download();
    assert_eq!(code, 0, "{first}");
    let agent = bench.designer_pid();
    let commands = bench.agent_commands();
    let path = bench.homes()[0].join("record.json");
    let original = fs::read(&path).unwrap();
    let record: Value = serde_json::from_slice(&original).unwrap();
    let keeper = record["pid"].as_u64().unwrap() as u32;
    // Даже согласованная запись другого живого процесса не подтверждает владельца канала.
    let other = bench.beside();
    let (code, first) = other.download();
    assert_eq!(code, 0, "{first}");
    let foreign = &other.records()[0];
    let mut altered = record.clone();
    for field in ["pid", "started", "image"] {
        altered[field] = foreign[field].clone();
    }
    fs::write(&path, serde_json::to_vec(&altered).unwrap()).unwrap();
    let started = Instant::now();
    let (code, refusal) = bench.download();
    assert_ne!(code, 0, "{refusal}");
    assert!(
        refusal["error"].to_string().contains("identity"),
        "{refusal}"
    );
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(alive(other.designer_pid()));
    assert_eq!(other.launches(), 1);
    for (field, replacement, reason) in [
        (
            "/started",
            json!(record["started"].as_u64().unwrap() + 1),
            "identity",
        ),
        (
            "/agent/started",
            json!(record["agent"]["started"].as_u64().unwrap() + 1),
            "identity",
        ),
        (
            "/agent/fingerprint",
            json!(fingerprint_of(&random_host_key())),
            "host key",
        ),
        ("/agent/fingerprint", Value::Null, "host key"),
    ] {
        let mut altered = record.clone();
        *altered.pointer_mut(field).unwrap() = replacement;
        fs::write(&path, serde_json::to_vec(&altered).unwrap()).unwrap();
        let (code, refusal) = bench.download();
        assert_ne!(code, 0, "{field}: {refusal}");
        assert!(
            refusal["error"].to_string().contains(reason),
            "{field}: {refusal}"
        );
        assert_eq!(bench.agent_commands(), commands, "{field}");
        assert_eq!(bench.launches(), 1, "{field}");
        assert!(alive(keeper) && alive(agent), "{field}");
    }
    fs::write(path, original).unwrap();
    let (code, reply) = bench.download();
    assert_eq!(code, 0, "{reply}");
    assert_eq!(live(&reply)["reused"], true, "{reply}");
    assert_eq!(bench.designer_pid(), agent);
    assert_eq!(bench.launches(), 1);
}

#[test]
fn status_reports_reusing_the_generation_agent() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let config = fs::read_to_string(&bench.config_path).expect("config");
    fs::write(
        &bench.config_path,
        config.replacen("providers:\n", "providers:\n  extensions: agent\n", 1),
    )
    .expect("read extensions with the same agent");

    for reused in [false, true] {
        let (code, payload) = bench.run(&["status"]);
        assert_eq!(code, 0, "{payload}");
        let base = &payload["data"]["infobases"][0]["source_sets"][0]["base"];
        assert_eq!(base["tool"], "agent", "{payload}");
        assert!(base["token"].is_string(), "{payload}");
        assert!(base.get("unapplied").is_none(), "{payload}");
        assert_eq!(
            payload["data"]["infobases"][0]["provider"]["selected"], "agent",
            "{payload}"
        );
        let extensions = &payload["data"]["infobases"][0]["extensions"];
        assert_eq!(extensions["provider"]["selected"], "agent", "{payload}");
        assert!(extensions["installed"].is_array(), "{payload}");
        assert_eq!(
            live(&payload),
            &json!({"reused": reused, "holders": [], "kept": true}),
            "{payload}"
        );
    }
    assert_eq!(bench.launches(), 1, "one 1cv8 for both status commands");
}

/// `status`, поколение которого спросил агент, читает состав расширений в той же сессии
/// (#631). Агент стоит первым, поэтому пропущенных исполнителей нет. Ответ сверяется
/// с ответом явно назначенного ibcmd той же базы.
#[test]
fn status_lists_the_extensions_in_the_generation_agent_session() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    bench.with_ibcmd();

    let (code, payload) = bench.run(&["status"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["infobases"][0]["provider"]["selected"], "agent",
        "{payload}"
    );
    let extensions = &payload["data"]["infobases"][0]["extensions"];
    assert_eq!(extensions["provider"]["selected"], "agent", "{payload}");
    assert!(extensions["provider"]["endpoint"].is_object(), "{payload}");
    assert_eq!(
        extensions["provider"]["endpoint"], payload["data"]["infobases"][0]["provider"]["endpoint"],
        "one session for the generation and the extensions: {payload}"
    );
    assert!(extensions["provider"].get("skipped").is_none(), "{payload}");
    assert_eq!(
        bench.sent("config extensions properties get --all-extensions"),
        1,
        "{:?}",
        bench.agent_commands()
    );
    assert_eq!(
        bench.ibcmd_calls(),
        Vec::<String>::new(),
        "no ibcmd process"
    );
    assert_eq!(
        bench.sent("common connect-ib"),
        1,
        "the agent connects once, for the generation and the extensions: {:?}",
        bench.agent_commands()
    );
    assert_eq!(
        bench.sent("common disconnect-ib"),
        0,
        "no other executor needs the base, so the agent is not let go: {:?}",
        bench.agent_commands()
    );
    let through_agent = extensions["installed"].clone();
    assert_eq!(
        through_agent,
        json!([{"name": "Зонд", "active": true, "source_set": null, "tool": false}]),
        "{payload}"
    );

    // Тот же вопрос `ibcmd` той же базы: ключ `providers.extensions` назначает его, и агент
    // поколения состав больше не читает.
    bench.assign("extensions", "ibcmd");
    let (code, payload) = bench.run(&["status"]);

    assert_eq!(code, 0, "{payload}");
    let extensions = &payload["data"]["infobases"][0]["extensions"];
    assert_eq!(extensions["provider"]["selected"], "ibcmd", "{payload}");
    let calls = bench.ibcmd_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("extension list"), "{calls:?}");
    assert_eq!(
        bench.sent("config extensions properties get --all-extensions"),
        1,
        "{:?}",
        bench.agent_commands()
    );
    assert_eq!(extensions["installed"], through_agent, "{payload}");
}

/// Агент получает список расширений и при первом обращении, и в живой сессии.
/// Явный выбор ibcmd даёт те же поля и дополнительно префикс имени (#631).
#[test]
fn extensions_list_takes_the_live_agent_and_reports_no_prefix() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    bench.with_ibcmd();

    let (code, first) = bench.run(&["extensions", "list"]);
    assert_eq!(code, 0, "{first}");
    let provider = &first["data"]["provider"];
    assert_eq!(provider["selected"], "agent", "{first}");
    assert_eq!(provider["origin"]["kind"], "default", "{first}");
    assert!(provider.get("skipped").is_none(), "{first}");
    let entries = &first["data"]["extensions"];
    assert_eq!(entries.as_array().map(Vec::len), Some(1), "{first}");
    assert!(entries[0]["name_prefix"].is_null(), "{first}");

    let (code, status) = bench.run(&["status"]);
    assert_eq!(code, 0, "{status}");
    assert_eq!(live(&status)["reused"], true, "{status}");
    let (code, reused) = bench.run(&["extensions", "list"]);
    assert_eq!(code, 0, "{reused}");
    assert_eq!(reused["data"]["provider"]["selected"], "agent", "{reused}");
    assert_eq!(live(&reused)["reused"], true, "{reused}");
    assert_eq!(&reused["data"]["extensions"], entries, "{reused}");
    assert!(bench.ibcmd_calls().is_empty(), "no ibcmd process");

    bench.assign("extensions", "ibcmd");
    let (code, assigned) = bench.run(&["extensions", "list"]);
    assert_eq!(code, 0, "{assigned}");
    assert_eq!(
        assigned["data"]["provider"]["selected"], "ibcmd",
        "{assigned}"
    );
    assert!(!bench.ibcmd_calls().is_empty(), "ibcmd read the list");
    let mut by_ibcmd = assigned["data"]["extensions"][0].clone();
    assert_eq!(by_ibcmd["name_prefix"], "Зо_", "{assigned}");
    by_ibcmd["name_prefix"] = Value::Null;
    assert_eq!(entries[0], by_ibcmd, "the other fields agree");
}

#[test]
fn extension_reads_reuse_the_live_agent_directory() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, result) = bench.run(&["extensions", "list"]);
    assert_eq!(code, 0, "{result}");
    let base_dir = || PathBuf::from(read_or_empty(&bench.marks.join("base-dir.txt")));
    let base = base_dir();
    assert!(
        base.canonicalize()
            .unwrap()
            .starts_with(bench.live_dir().canonicalize().unwrap()),
        "{base:?}"
    );
    assert!(base.is_dir(), "{base:?}");

    let (code, result) = bench.run(&["status"]);
    assert_eq!(code, 0, "{result}");
    assert!(
        result["data"]["infobases"][0]["source_sets"][0]["base"]["token"].is_string(),
        "{result}"
    );
    assert_eq!(base_dir(), base);
    assert_eq!(bench.launches(), 1);

    let (code, result) = bench.run(&["agent", "stop"]);
    assert_eq!(code, 0, "{result}");
    assert!(
        wait_until(Duration::from_secs(20), || !base.exists()),
        "{base:?}"
    );
}

#[test]
fn extension_reads_isolate_ibcmd_and_keep_the_file_and_shared_agent_locks() {
    let bench = Bench::new();
    let root = bench.dir.path();
    let work = root.join("work");
    let _workspace = support::hold_workspace_lock(&work);
    let list = &["extensions", "list"][..];
    let info = &["extensions", "info", "--name", "Зонд"][..];

    // The fixture uses one fixed agent port. Both reads still need the workspace.
    for args in [list, info] {
        let (_, refused) = bench.run(args);
        assert_eq!(refused["error"]["code"], "workspace_busy", "{refused}");
    }

    bench.with_ibcmd();
    bench.assign("extensions", "ibcmd");
    let mut dirs = Vec::new();
    for args in [list, info] {
        let (code, result) = bench.run(args);
        assert_eq!(code, 0, "{result}");
        assert_eq!(result["data"]["extensions"][0]["name_prefix"], "Зо_");
        let calls = bench.ibcmd_calls();
        let batch = &calls[dirs.len() * 4..];
        assert_eq!(batch.len(), 4);
        let data = batch[0]
            .split_once("--data ")
            .unwrap()
            .1
            .split_once(" --db-path")
            .unwrap()
            .0;
        let dir = PathBuf::from(data);
        assert!(dir.starts_with(work.join("temp")), "{dir:?}");
        assert!(batch.iter().all(|args| args.contains(data)));
        assert!(!dir.exists());
        dirs.push(dir);
    }
    assert_ne!(dirs[0], dirs[1]);
    let base = fs::File::create(root.join(".dev.v8-runner.infobase.lock")).unwrap();
    base.try_lock().unwrap();
    for args in [list, info] {
        let (_, refused) = bench.run(args);
        assert_eq!(refused["error"]["code"], "infobase_busy", "{refused}");
    }
    assert_eq!(bench.ibcmd_calls().len(), 8);
}

/// `pull --all` читает состав расширений своим исполнителем — агентом (#631).
/// Даже с установленным ibcmd команда не запускает его для чтения состава.
#[test]
fn pull_all_lists_the_extensions_with_the_agent_and_not_with_ibcmd() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    bench.with_ibcmd();

    let (_, payload) = bench.run(&["pull", "--all"]);

    // Предмет — только чтение состава (`INV.CLI.PULL-ALL-READS-THE-INSTALLED-EXTENSIONS-WITH-THE-PULL-PROVIDER`),
    // исход полной выгрузки в каталог без git здесь не проверяется. О чтении говорит `declared`:
    // обход ставит его, только прочитав состав базы.
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert!(
        payload["data"]["declared"].is_array(),
        "the inventory was read: {payload}"
    );
    assert_eq!(
        bench.sent("config extensions properties get --all-extensions"),
        1,
        "{:?}",
        bench.agent_commands()
    );
    let calls = bench.ibcmd_calls();
    assert!(
        calls.iter().all(|call| !call.contains("extension list")),
        "{calls:?}"
    );
}

/// Рукопожатие может начаться, пока новый поддельный `1cv8` ещё не опубликовал ключ.
#[tokio::test]
async fn reserved_agent_waits_for_a_new_key_after_the_previous_launch_ends() {
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    let dir = temp_workspace();
    let request = launch_request_file(&dir.path().join("base-dir.txt"));
    let publish = |name: &str| {
        let path = dir.path().join(name);
        let key = random_host_key();
        write_host_key_file(&path, &key);
        let staged = request.with_extension("tmp");
        fs::write(&staged, format!("12345\n{}\n", path.display())).expect("stage launch request");
        fs::rename(staged, &request).expect("publish launch request");
        (path, fingerprint_of(&key))
    };

    let (first_path, first_fingerprint) = publish("first");
    let first = wait_for_reserved_launch_key(&request)
        .await
        .expect("first launch key");
    assert_eq!(fingerprint_of(&first), first_fingerprint);
    fs::remove_file(first_path).expect("retire the first launch key");

    let mut next = std::pin::pin!(wait_for_reserved_launch_key(&request));
    let mut context = Context::from_waker(Waker::noop());
    match next.as_mut().poll(&mut context) {
        Poll::Pending => {}
        Poll::Ready(key) => panic!(
            "answered before the second launch published its key: {:?}",
            key.as_ref().map(fingerprint_of)
        ),
    }

    let (_, second_fingerprint) = publish("second");
    let second = next.await.expect("second launch key");
    assert_eq!(fingerprint_of(&second), second_fingerprint);
}

#[test]
fn a_managed_agent_gets_a_spaced_file_path_as_one_argument() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let old_ib = bench.dir.path().join("dev");
    let ib = bench.dir.path().join("Тестовая БСП");
    fs::rename(&old_ib, &ib).expect("move the fake infobase");
    let config = fs::read_to_string(&bench.config_path).expect("config");
    fs::write(
        &bench.config_path,
        config.replace(
            &format!("File={}", old_ib.display()),
            &format!("File=\"{}\"", ib.display()),
        ),
    )
    .expect("configure a quoted File address");

    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(live(&payload)["kept"], true, "{payload}");
    let argv = fs::read_to_string(bench.marks.join("designer-argv.txt")).expect("Designer argv");
    let address = argv.split('\0').take(4).collect::<Vec<_>>();
    assert_eq!(
        address,
        [
            "DESIGNER",
            "/F",
            ib.to_str().expect("infobase path"),
            "/AgentMode"
        ]
    );
}

fn holders(payload: &Value) -> &Vec<Value> {
    payload["data"]["holders"]
        .as_array()
        .unwrap_or_else(|| panic!("no holders: {payload}"))
}

/// `agent hold` поднимает живого агента, если его нет, и ставит держателя; повторный `hold`
/// того же держателя второй отметки не ставит, держатели разных видов складываются, команда
/// берёт удержанного агента; `release` снимает отметку своего держателя, а без отметки ничего
/// не меняет и не отказывает (`INV.CLI.AN-AGENT-HOLD-IS-IDEMPOTENT-PER-HOLDER`,
/// `INV.PLATFORM.AN-AGENT-HOLDER-IS-A-LIVE-PROCESS`).
#[test]
fn agent_hold_is_idempotent_and_release_removes_the_mark() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let workspace = support::hold_workspace_lock(&bench.dir.path().join("work"));
    let own = std::process::id().to_string();

    let (code, payload) = bench.run(&["agent", "hold", "--ttl", "600"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["command"], "agent hold", "{payload}");
    assert_eq!(payload["data"]["reused"], false, "{payload}");
    assert!(holders(&payload)[0]["until"].is_string(), "{payload}");
    let (code, payload) = bench.run(&["agent", "hold", "--ttl", "600"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["reused"], true, "{payload}");
    assert_eq!(
        holders(&payload).len(),
        1,
        "a repeated hold adds no mark: {payload}"
    );
    for _ in 0..2 {
        let (code, payload) = bench.run(&["agent", "hold", "--holder-pid", &own]);
        assert_eq!(code, 0, "{payload}");
        assert_eq!(holders(&payload).len(), 2, "{payload}");
    }
    assert_eq!(bench.launches(), 1, "hold starts the agent once");

    drop(workspace);
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(live(&payload)["reused"], true, "{payload}");
    assert_eq!(
        live(&payload)["holders"].as_array().map(Vec::len),
        Some(2),
        "{payload}"
    );

    let _workspace = support::hold_workspace_lock(&bench.dir.path().join("work"));
    let (code, payload) = bench.run(&["agent", "release", "--ttl"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["released"], true, "{payload}");
    assert_eq!(holders(&payload).len(), 1, "{payload}");
    let (code, payload) = bench.run(&["agent", "release", "--ttl"]);
    assert_eq!(code, 0, "a release without a mark is no refusal: {payload}");
    assert_eq!(payload["data"]["released"], false, "{payload}");
    let (code, payload) = bench.run(&["agent", "release", "--holder-pid", &own]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["released"], true, "{payload}");
    assert!(holders(&payload).is_empty(), "{payload}");
    assert!(
        alive(bench.designer_pid()),
        "release does not stop the agent"
    );
}

/// Держатель — живой процесс: процесса, которого нет, и pid с другим временем старта `hold`
/// не принимает и платформу не запускает (`INV.PLATFORM.AN-AGENT-HOLDER-IS-A-LIVE-PROCESS`).
#[test]
fn agent_hold_refuses_a_holder_that_is_not_that_live_process() {
    let bench = Bench::new();
    let mut gone = if cfg!(windows) {
        Command::new("cmd").args(["/C", "exit 0"]).spawn()
    } else {
        Command::new("true").spawn()
    }
    .expect("short process");
    let gone_pid = gone.id().to_string();
    gone.wait().expect("short process ends");

    let (code, payload) = bench.run(&["agent", "hold", "--holder-pid", &gone_pid]);
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["code"], "invalid_argument", "{payload}");
    let own = std::process::id().to_string();
    let (code, payload) = bench.run(&[
        "agent",
        "hold",
        "--holder-pid",
        &own,
        "--holder-started-at",
        "2000-01-01T00:00:00Z",
    ]);
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["code"], "invalid_argument", "{payload}");
    assert_eq!(bench.launches(), 0, "a refused hold launches nothing");
}

/// Первая база удержана, на второй идёт выгрузка. Третью можно удержать до
/// завершения выгрузки. Затем обычная команда не вытесняет простаивающего агента.
#[test]
fn three_bases_keep_their_agents_without_waiting_or_eviction() {
    if in_a_closed_job() {
        return;
    }
    let busy = Bench::held();
    let held = busy.beside();
    let third = busy.beside();
    let hold = ["agent", "hold", "--ttl", "600"];
    let (code, reply) = held.run(&hold);
    assert_eq!(code, 0, "{reply}");
    let held_pid = held.designer_pid();
    let mut running = busy
        .download_command()
        .stdout(Stdio::null())
        .spawn()
        .expect("start the busy command");
    assert!(wait_until(Duration::from_secs(30), || busy
        .held_started()
        .exists()));
    let busy_pid = busy.designer_pid();
    let (code, reply) = third.run(&hold);
    let still_busy = running.try_wait().unwrap().is_none();
    busy.release_held();
    assert!(running.wait().unwrap().success());
    assert_eq!(code, 0, "{reply}");
    assert!(still_busy, "hold waited for another base");
    assert_eq!(third.launches(), 1);
    let (code, reply) = third.download();
    assert_eq!(code, 0, "{reply}");
    assert_eq!(live(&reply)["reused"], true, "{reply}");

    // Освобождаем только третью базу и открываем её обычной командой.
    let (code, reply) = third.run(&["agent", "stop"]);
    assert_eq!(code, 0, "{reply}");
    let (code, reply) = third.download();
    assert_eq!(code, 0, "{reply}");
    assert_eq!(live(&reply)["reused"], false, "{reply}");
    for (bench, pid, launches) in [
        (&held, held_pid, 1),
        (&busy, busy_pid, 1),
        (&third, third.designer_pid(), 2),
    ] {
        assert!(alive(pid));
        let (code, receipt) = bench.download();
        assert_eq!(code, 0, "{receipt}");
        assert_eq!(live(&receipt)["reused"], true, "{receipt}");
        assert_eq!(live(&receipt)["kept"], true, "{receipt}");
        assert_eq!(bench.designer_pid(), pid);
        assert_eq!(bench.launches(), launches);
    }
}

/// Каталог для копии раннера занят файлом. Сторож не запустится, и обычная
/// команда не должна пытаться запустить Конфигуратор самостоятельно.
#[test]
fn an_unavailable_keeper_does_not_launch_an_agent() {
    let bench = Bench::new();
    fs::create_dir_all(bench.live_dir()).unwrap();
    fs::write(bench.live_dir().join("bin"), b"occupied").unwrap();
    let (code, reply) = bench.download();
    assert_eq!(code, 2, "{reply}");
    assert_eq!(reply["error"]["kind"], "environment", "{reply}");
    assert_eq!(reply["error"]["layer"], "agent_start", "{reply}");
    assert_eq!(bench.launches(), 0);
}

#[test]
fn starting_a_live_agent_leaves_the_former_registry_untouched() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let state = bench.state.path();
    let agents = state.join("agents");
    let record = agents.join("0a".repeat(16)).join("agent/record.json");
    let salt = state.join("account-salt");
    let bin = state.join("bin/0.17.3/abcdef/v8-runner");
    for path in [&record, &salt, &bin] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"old").unwrap();
    }
    fs::File::options()
        .write(true)
        .open(&bin)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(86400))
        .unwrap();

    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(bench.homes().len(), 1, "{payload}");
    for path in [record, salt, bin] {
        assert_eq!(fs::read(path).unwrap(), b"old");
    }
    assert!(!agents.join("registry.lock").exists());
}

/// Живой агент живёт в рабочей копии: его `AgentBaseDir`, текущий каталог и запись — в
/// `workPath/agent/live/<key16>`, соль ключа — в `localPath`, а в каталоге состояния учётной
/// записи раннер ничего не держит. Дом, убранный при живом стороже, следующая команда поднимает
/// заново; `agent stop` убирает дом (#735, `INV.PLATFORM.RUNNER-FILES-STAY-IN-THE-WORKING-COPY`).
#[test]
fn the_live_agent_lives_in_the_working_copy_and_comes_back_when_its_home_is_gone() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    // `AgentBaseDir` и текущий каталог живого агента — в его доме в `workPath`, не в каталоге
    // состояния учётной записи (#735, `INV.PLATFORM.RUNNER-FILES-STAY-IN-THE-WORKING-COPY`).
    let base = PathBuf::from(read_or_empty(&bench.marks.join("base-dir.txt")));
    let cwd = PathBuf::from(read_or_empty(&bench.marks.join("designer-cwd.txt")));
    let homes = bench.homes();
    assert_eq!(homes.len(), 1, "{homes:?}");
    let home = homes[0].canonicalize().expect("home");
    assert!(
        base.canonicalize().expect("base").starts_with(&home),
        "{} is not in {}",
        base.display(),
        home.display()
    );
    assert!(
        cwd.canonicalize().expect("cwd").starts_with(&home),
        "{} is not in {}",
        cwd.display(),
        home.display()
    );
    let state = bench.state.path();
    assert!(
        !state.join("agents").exists()
            && !state.join("account-salt").exists()
            && !state.join("bin").exists(),
        "the runner keeps nothing of the live agent in the account state directory"
    );
    if cfg!(windows) {
        assert!(
            fs::read_dir(state).map_or(true, |mut entries| entries.next().is_none()),
            "nothing at all in the account state directory on Windows"
        );
    }
    assert!(
        bench
            .dir
            .path()
            .join(".local")
            .join("agent")
            .join("account-salt")
            .is_file(),
        "the key salt lives in localPath"
    );

    // Дом агента убрали, пока сторож жив (`git clean`): запись пропала — сторож уходит сам, а
    // следующая команда ждёт его ухода и поднимает нового агента, а не отказывает.
    let first = bench.designer_pid();
    let _ = fs::remove_file(homes[0].join("record.json"));
    let _ = fs::remove_dir_all(homes[0].join("base"));
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(bench.launches(), 2, "a new agent comes up: {payload}");
    assert!(
        wait_until(Duration::from_secs(20), || !alive(first)),
        "the agent of the keeper without a record is gone"
    );

    // `agent stop` снимает агента, и сторож убирает его дом.
    let (code, payload) = bench.run(&["agent", "stop"]);
    assert_eq!(code, 0, "{payload}");
    assert!(
        wait_until(Duration::from_secs(20), || bench.homes().is_empty()),
        "the keeper removes the agent's home when it closes: {:?}",
        bench.homes()
    );
}

/// `agent status` называет живого агента цели проекта без замка рабочего каталога, а
/// `agent stop` снимает его; с `--all` обе команды работают со всеми живыми агентами учётной
/// записи ОС и проекта не требуют (`INV.CLI.AGENT-STOP-AND-STATUS-ARE-ACCOUNT-WIDE`).
#[test]
fn agent_stop_removes_the_live_agent_and_status_lists_it() {
    let bench = Bench::new();
    let (code, payload) = bench.run(&["agent", "status"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["agents"], json!([]), "{payload}");
    let (code, payload) = bench.run_without_project(&["agent", "status", "--all"]);
    assert_eq!(code, 0, "status --all needs no project: {payload}");
    assert_eq!(payload["data"]["agents"], json!([]), "{payload}");
    if in_a_closed_job() {
        return;
    }
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    let agent = bench.designer_pid();

    let (code, payload) = bench.run(&["agent", "status"]);
    assert_eq!(code, 0, "{payload}");
    let agents = payload["data"]["agents"].as_array().expect("agents");
    assert_eq!(agents.len(), 1, "{payload}");
    assert_eq!(agents[0]["this_project"], true, "{payload}");
    assert_eq!(agents[0]["connected"], false, "{payload}");
    assert_eq!(
        agents[0]["attached"], true,
        "the idle agent stays connected to the infobase: {payload}"
    );
    assert!(
        agents[0]["infobase"]
            .as_str()
            .is_some_and(|infobase| infobase.starts_with("file:")),
        "{payload}"
    );
    assert!(
        !payload.to_string().contains(AGENT_PASSWORD),
        "status carries no credentials: {payload}"
    );

    let other = bench.beside();
    let (code, payload) = other.run(&["agent", "stop"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["stopped"],
        json!([]),
        "another project stops only its own agent: {payload}"
    );
    let (code, payload) = bench.run(&["agent", "stop"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["stopped"].as_array().map(Vec::len),
        Some(1),
        "{payload}"
    );
    assert!(
        wait_until(Duration::from_secs(20), || !alive(agent)),
        "the stopped agent is gone"
    );
    let (code, payload) = bench.run(&["agent", "status"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["agents"], json!([]), "{payload}");

    let (code, payload) = other.download();
    assert_eq!(code, 0, "{payload}");
    let (code, payload) = bench.run(&["agent", "status"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["agents"],
        json!([]),
        "status names only the agent of its project: {payload}"
    );
    let (code, payload) = bench.run_without_project(&["agent", "status", "--all"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["agents"].as_array().map(Vec::len),
        Some(1),
        "status --all names the agents of every project: {payload}"
    );
    let (code, payload) = bench.run_without_project(&["agent", "stop", "--all"]);
    assert_eq!(code, 0, "stop --all needs no project: {payload}");
    assert_eq!(
        payload["data"]["stopped"].as_array().map(Vec::len),
        Some(1),
        "--all stops the agents of every project: {payload}"
    );
    assert_eq!(payload["data"]["refused"], json!([]), "{payload}");
}

/// Вторая команда берёт подключение к базе, оставшееся от первой: `common connect-ib` идёт один
/// раз на агента (`INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`).
#[test]
fn a_second_command_takes_the_kept_connection_without_connect_ib() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, first) = bench.download();
    assert_eq!(code, 0, "{first}");
    let (code, second) = bench.download();
    assert_eq!(code, 0, "{second}");
    assert_eq!(
        bench.sent("common connect-ib"),
        1,
        "{:?}",
        bench.agent_commands()
    );
    assert_eq!(
        bench.sent("common disconnect-ib"),
        0,
        "{:?}",
        bench.agent_commands()
    );
}

#[test]
fn full_push_reconnects_before_apply_and_keeps_the_new_connection() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, reply) = bench.run(&["push", "--full", "--force"]);
    assert_eq!(code, 0, "{reply}");
    let lines = bench.agent_commands();
    let load = lines
        .iter()
        .position(|s| s.starts_with("config load-config-from-files"))
        .unwrap();
    assert!(!lines[load].contains("--partial"));
    assert_eq!(
        &lines[load + 1..load + 4],
        &[
            "common disconnect-ib",
            "common connect-ib",
            "config update-db-cfg --dynamic-disable",
        ]
    );
    assert_eq!(lines[load + 4], "config generation-id", "{lines:?}");
    let (code, reply) = bench.download();
    assert_eq!(code, 0, "{reply}");
    assert_eq!(bench.sent("common connect-ib"), 2);
    assert_eq!(bench.sent("common disconnect-ib"), 1);
}

#[test]
fn failed_disconnect_stops_before_connect_and_apply() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::with_hold(Some(("common disconnect-ib", HoldReply::Error)));
    bench.release_held();
    let (code, reply) = bench.run(&["push", "--full", "--force"]);
    assert_ne!(code, 0, "{reply}");
    assert_eq!(reply["data"]["steps"][0]["applied"], false, "{reply}");
    assert_eq!(reply["error"]["next"]["command"], "apply", "{reply}");
    assert_eq!(bench.sent("common connect-ib"), 1);
    assert!(bench.sent("common disconnect-ib") >= 1);
    assert!(!bench
        .agent_commands()
        .iter()
        .any(|s| s.starts_with("config update-db-cfg")));
}

#[test]
fn failed_reconnect_neither_applies_nor_repeats_the_load() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::with_hold(Some(("config load-config-from-files", HoldReply::Normal)));
    let child = bench
        .command(&["push", "--full", "--force"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let loading = wait_until(Duration::from_secs(30), || bench.held_started().exists());
    bench.fail_connect.store(true, Ordering::SeqCst);
    bench.release_held();
    let output = child.wait_with_output().unwrap();
    assert!(loading);
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    let code = output.status.code().unwrap();
    assert_ne!(code, 0, "{reply}");
    assert_eq!(reply["data"]["steps"][0]["applied"], false, "{reply}");
    assert_eq!(reply["error"]["next"]["command"], "apply", "{reply}");
    let lines = bench.agent_commands();
    assert_eq!(
        lines
            .iter()
            .filter(|s| s.starts_with("config load-config-from-files"))
            .count(),
        1,
        "{lines:?}"
    );
    assert!(bench.sent("common disconnect-ib") >= 1);
    assert_eq!(bench.sent("common connect-ib"), 2);
    assert!(!lines.iter().any(|s| s.starts_with("config update-db-cfg")));
    bench.fail_connect.store(false, Ordering::SeqCst);
    let (code, reply) = bench.download();
    assert_eq!(code, 0, "{reply}");
    assert_eq!(bench.sent("common connect-ib"), 3);
}

fn extension_project() -> Bench {
    use support::memory::{remember_base, Base, Set};
    let bench = Bench::new();
    let root = bench.dir.path();
    let ext = root.join("sales");
    fs::create_dir(&ext).unwrap();
    fs::write(
        ext.join("Configuration.xml"),
        include_str!("fixtures/designer/extension/Configuration.xml")
            .replace("Расширение1", "Зонд"),
    )
    .unwrap();
    let yaml = fs::read_to_string(&bench.config_path).unwrap();
    fs::write(
        &bench.config_path,
        yaml.replace(
            "\ntools:",
            "\n  - name: sales\n    type: EXTENSION\n    path: sales\n    dependsOn: [main]\ntools:",
        ),
    )
    .unwrap();
    remember_base(
        root,
        "origin",
        Base::File(&root.join("dev")),
        &[
            Set::configuration("main", &root.join("project/configuration")),
            Set::extension("sales", &ext),
        ],
    );
    bench
}

#[test]
fn file_main_switch_checks_the_record_tool_before_the_load() {
    use support::memory::{remember_base, Base, Set};
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let root = bench.dir.path();
    bench.with_ibcmd();
    bench.assign("push", "agent");
    remember_base(
        root,
        "origin",
        Base::File(&root.join("dev")),
        &[Set::configuration(
            "main",
            &root.join("project/configuration"),
        )],
    );
    let ledger = root.join(".local/infobases/origin/generation.json");
    let read = || serde_json::from_slice::<Value>(&fs::read(&ledger).unwrap()).unwrap();
    let mut records = read();
    records["main"]["tool"] = json!("ibcmd");
    let saved = "0123456789abcdef0123456789abcdef01234567";
    records["main"]["token"] = json!(saved);
    fs::write(&ledger, records.to_string()).unwrap();
    let status = || {
        let (code, reply) = bench.run(&["status"]);
        assert_eq!(code, 0, "{reply}");
        reply["data"]["infobases"][0]["source_sets"][0]["base"].clone()
    };
    for (answer, verdict) in [
        ("not-a-token", "no_answer"),
        (&"a".repeat(40), "moved_ahead"),
    ] {
        fs::write(bench.marks.join("generation"), answer).unwrap();
        let base = status();
        assert_eq!(base["tool"], "ibcmd", "{base}");
        assert_eq!(base["comparison"], verdict, "{base}");
        let (code, reply) = bench.run(&["push"]);
        assert_ne!(code, 0, "{reply}");
        assert_eq!(reply["error"]["code"], "non_fast_forward", "{reply}");
        assert_eq!(read(), records);
        assert!(!bench
            .agent_commands()
            .iter()
            .any(|s| s.starts_with("config load-config-from-files")));
    }
    fs::write(bench.marks.join("generation"), saved).unwrap();
    assert_eq!(status()["comparison"], "unchanged");
    let (code, reply) = bench.run(&["push"]);
    assert_eq!(code, 0, "{reply}");
    assert_eq!(read()["main"]["tool"], "agent");
    assert_ne!(read()["main"]["token"], saved);
    let yaml = fs::read_to_string(&bench.config_path).unwrap();
    fs::write(
        &bench.config_path,
        yaml.replace("push: agent", "push: ibcmd"),
    )
    .unwrap();
    let base = status();
    assert_eq!(base["tool"], "agent", "{base}");
    assert_eq!(base["comparison"], "unchanged", "{base}");
    let mut stale = read();
    stale["main"]["token"] = json!(saved);
    fs::write(&ledger, stale.to_string()).unwrap();
    let (code, reply) = bench.run(&["push", "--full"]);
    assert_ne!(code, 0, "{reply}");
    assert_eq!(reply["error"]["code"], "non_fast_forward", "{reply}");
    assert!(!bench
        .ibcmd_calls()
        .iter()
        .any(|s| s.contains("config import")));
}

#[test]
fn extension_plans_prefer_the_loaded_generation_without_releasing_the_agent() {
    if in_a_closed_job() {
        return;
    }
    let bench = extension_project();
    let preview = |args: &[&str], provider: &str| {
        let (code, reply) = bench.run(args);
        assert_eq!(code, 0, "{args:?} {reply}");
        assert_eq!(
            reply["data"]["provider"]["selected"], provider,
            "{args:?} {reply}"
        );
    };
    let create = &["extensions", "create", "--source-set", "sales", "--dry-run"];
    let push = &["push", "sales", "--dry-run"];
    preview(create, "agent");
    preview(push, "agent");
    bench.with_ibcmd();
    let (code, first) = bench.download();
    assert_eq!(code, 0, "{first}");
    assert_eq!(live(&first)["kept"], true, "{first}");
    let disconnects = bench.sent("common disconnect-ib");
    preview(create, "ibcmd");
    preview(push, "ibcmd");
    preview(&["push", "--full", "--dry-run"], "ibcmd");
    preview(&["push", "main", "--dry-run"], "agent");
    preview(&["push", "--force", "--dry-run"], "agent");
    preview(&["extensions", "list", "--dry-run"], "agent");
    bench.assign("extensions", "agent");
    bench.assign("push", "agent");
    preview(create, "agent");
    preview(push, "agent");
    assert_eq!(bench.sent("common disconnect-ib"), disconnects);
    assert!(bench.ibcmd_calls().is_empty());
}

#[test]
fn status_checks_the_loaded_extension_by_its_metadata_name() {
    if in_a_closed_job() {
        return;
    }
    let bench = extension_project();
    let root = bench.dir.path();
    let ledger = root.join(".local/infobases/origin/generation.json");
    let mut records: Value = serde_json::from_slice(&fs::read(&ledger).unwrap()).unwrap();
    let status = || {
        let (code, reply) = bench.run(&["status"]);
        assert_eq!(code, 0, "{reply}");
        reply["data"]["infobases"][0].clone()
    };
    let fallback = status();
    assert_eq!(fallback["provider"]["selected"], "agent", "{fallback}");
    assert_eq!(
        fallback["source_sets"][1]["base"]["comparison"],
        "no_answer"
    );
    bench.with_ibcmd();
    let missing = status();
    let base = &missing["source_sets"][1]["base"];
    assert_eq!(base["tool"], "ibcmd", "{missing}");
    assert_eq!(base["comparison"], "no_answer", "{missing}");
    assert!(base["reason"].is_string());
    records["sales"]["tool"] = json!("ibcmd");
    for (token, verdict) in [
        ("0123456789abcdef0123456789abcdef01234567", "unchanged"),
        ("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "moved_ahead"),
    ] {
        records["sales"]["token"] = json!(token);
        let bytes = serde_json::to_vec(&records).unwrap();
        fs::write(&ledger, &bytes).unwrap();
        let ib = status();
        assert_eq!(ib["provider"]["selected"], "ibcmd", "{ib}");
        assert!(ib["provider"].get("endpoint").is_none(), "{ib}");
        let set = &ib["source_sets"][1];
        assert_eq!(set["name"], "sales", "{ib}");
        assert_eq!(set["base"]["comparison"], verdict, "{ib}");
        assert_eq!(ib["extensions"]["provider"]["selected"], "agent", "{ib}");
        assert!(
            ib["extensions"]["provider"]["endpoint"]["live"].is_object(),
            "{ib}"
        );
        assert_eq!(
            ib["extensions"]["installed"][0]["source_set"], "sales",
            "{ib}"
        );
        assert_eq!(ib["extensions"]["missing_in_base"], json!([]), "{ib}");
        assert_eq!(fs::read(&ledger).unwrap(), bytes);
    }
    let calls = bench.ibcmd_calls();
    assert_eq!(
        calls
            .iter()
            .filter(|s| s.contains("--extension Зонд"))
            .count(),
        2,
        "{calls:?}"
    );
    assert!(!calls.iter().any(|s| s.contains("--extension sales")));

    fs::write(root.join("sales/Configuration.xml"), "<Configuration/>").unwrap();
    let invalid = status();
    let refused = &invalid["source_sets"][1]["base"];
    assert_eq!(refused["comparison"], "no_answer", "{invalid}");
    assert!(refused["reason"].is_string());
    assert!(invalid["source_sets"][0]["base"]["token"].is_string());
    assert_eq!(bench.ibcmd_calls().len(), calls.len() + 1, "only main");

    bench.assign("push", "agent");
    let explicit = status();
    assert_eq!(explicit["provider"]["selected"], "agent", "{explicit}");
    assert_eq!(
        explicit["source_sets"][1]["base"]["comparison"],
        "no_answer"
    );
}

/// Один и тот же 1cv8 запускает и Предприятие, и Конфигуратор.
/// Только реальный запуск Конфигуратора должен освободить базу.
#[test]
fn only_a_designer_launch_disconnects_the_idle_agent() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, first) = bench.download();
    assert_eq!(code, 0, "{first}");
    let pid = bench.designer_pid();
    let (code, preview) = bench.run(&["launch", "designer", "--dry-run"]);
    assert_eq!(code, 0, "{preview}");
    assert_eq!(bench.sent("common disconnect-ib"), 0);

    let _workspace = support::hold_workspace_lock(&bench.dir.path().join("work"));
    for target in ["thick", "ordinary", "designer"] {
        // У каждого запуска свой журнал, чтобы не затереть PID работающего агента.
        let marks = bench.dir.path().join(target);
        fs::create_dir(&marks).unwrap();
        let hold = marks.join("interactive.hold");
        fs::write(&hold, "").unwrap();
        let out = bench
            .command(&["launch", target])
            .env("V8R_FAKE_DESIGNER_DIR", &marks)
            .output()
            .unwrap();
        assert!(out.status.success(), "{target}: {out:?}");
        assert!(wait_until(Duration::from_secs(5), || marks
            .join("designer.pid")
            .exists()));
        fs::remove_file(hold).unwrap();
        let (code, status) = bench.run(&["agent", "status"]);
        assert_eq!(code, 0, "{status}");
        let agent = &status["data"]["agents"][0];
        assert_eq!(agent["agent_pid"], pid, "{status}");
        assert_eq!(
            agent["attached"],
            target != "designer",
            "{target}: {status}"
        );
        assert_eq!(
            bench.sent("common disconnect-ib"),
            usize::from(target == "designer")
        );
        assert!(alive(pid));
    }
}

#[test]
fn agent_hold_skips_the_workspace_lock() {
    let bench = Bench::new();
    let _workspace = support::hold_workspace_lock(&bench.dir.path().join("work"));
    let pid = std::process::id().to_string();
    let closed = in_a_closed_job();
    for args in [
        ["agent", "hold", "--ttl", "60"],
        ["agent", "hold", "--holder-pid", &pid],
    ] {
        let (code, payload) = bench.run(&args);
        if closed {
            assert_eq!(code, 2, "{args:?}: {payload}");
            assert_eq!(payload["error"]["code"], "live_agent_job", "{payload}");
        } else {
            assert_eq!(code, 0, "{args:?}: {payload}");
            assert!(!holders(&payload).is_empty(), "{payload}");
        }
    }
    assert_eq!(bench.launches(), usize::from(!closed));
}

#[test]
fn agent_release_skips_the_workspace_lock() {
    let bench = Bench::new();
    let _workspace = support::hold_workspace_lock(&bench.dir.path().join("work"));
    let pid = std::process::id().to_string();
    for args in [
        &["agent", "release"][..],
        &["agent", "release", "--ttl"],
        &["agent", "release", "--holder-pid", &pid],
    ] {
        let (code, payload) = bench.run(args);
        assert_eq!(code, 0, "{args:?}: {payload}");
        assert_eq!(payload["data"]["released"], false, "{payload}");
        assert_eq!(payload["data"]["disconnected"], false, "{payload}");
    }
    assert_eq!(bench.launches(), 0);
}

#[test]
fn full_ibcmd_pull_uses_only_an_already_connected_generation_agent() {
    let bench = Bench::new();
    bench.with_ibcmd();
    bench.assign("dump", "ibcmd");
    let pull = || bench.run(&["pull", "main", "--force"]);
    let ledger = || {
        let path = bench
            .dir
            .path()
            .join(".local/infobases/origin/generation.json");
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap()
    };
    let (code, payload) = pull();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(bench.launches(), 0);
    assert!(payload["data"]["provider"].get("endpoint").is_none());
    assert_eq!(ledger()["main"]["tool"], "ibcmd");
    assert_eq!(bench.ibcmd_calls().len(), 3);

    if in_a_closed_job() {
        return;
    }
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    let commands = bench.agent_commands().len();
    let (code, payload) = pull();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["provider"]["selected"], "ibcmd");
    assert_eq!(ledger()["main"]["tool"], "agent");
    assert_eq!(live(&payload)["reused"], true, "{payload}");
    assert_eq!(live(&payload)["kept"], true, "{payload}");
    assert_eq!(
        &bench.agent_commands()[commands..],
        &[
            "config generation-id",
            "common disconnect-ib",
            "common connect-ib",
            "config generation-id"
        ]
    );
    let calls = bench.ibcmd_calls();
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert!(calls[3].contains("export"));
    assert_eq!(bench.launches(), 1);

    let (_, released) = bench.run(&["agent", "release"]);
    assert_eq!(released["data"]["disconnected"], true, "{released}");
    let commands = bench.agent_commands();
    let (code, payload) = pull();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(bench.agent_commands(), commands);
    assert_eq!(ledger()["main"]["tool"], "ibcmd");
    assert_eq!(bench.ibcmd_calls().len(), 7);
    assert_eq!(bench.launches(), 1);
}

#[test]
fn full_ibcmd_pull_restores_the_agent_after_failure_and_never_mixes_readers() {
    let bench = Bench::new();
    bench.with_ibcmd();
    bench.assign("dump", "ibcmd");
    let pull = || bench.run(&["pull", "main", "--force"]);
    let (code, payload) = pull();
    assert_eq!(code, 0, "{payload}");
    let ledger = bench
        .dir
        .path()
        .join(".local/infobases/origin/generation.json");
    let previous = fs::read(&ledger).unwrap();
    let calls = bench.ibcmd_calls().len();
    if in_a_closed_job() {
        return;
    }
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    let fail = bench.marks.join("fail-export");
    fs::write(&fail, "").unwrap();
    let (code, payload) = pull();
    assert_ne!(code, 0, "{payload}");
    let (_, status) = bench.run(&["agent", "status"]);
    assert_eq!(status["data"]["agents"][0]["attached"], true, "{status}");
    assert_eq!(bench.sent("config generation-id"), 1);
    fs::remove_file(fail).unwrap();

    bench.fail_connect.store(true, Ordering::SeqCst);
    let (code, payload) = pull();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(bench.sent("config generation-id"), 2);
    assert_eq!(bench.ibcmd_calls().len(), calls + 2, "only exports");
    assert_eq!(fs::read(ledger).unwrap(), previous);
}

/// `agent release` отключает живого агента от базы — так её отпускают чужому Конфигуратору или
/// чужой монопольной операции, — а сам агент остаётся; следующая команда подключает его заново
/// (`INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`, `CTR.WIRE.AGENT-RELEASE-DATA`).
#[test]
fn agent_release_disconnects_the_live_agent_from_the_infobase() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    let workspace = support::hold_workspace_lock(&bench.dir.path().join("work"));
    let (code, payload) = bench.run(&["agent", "release"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["released"], false, "{payload}");
    assert_eq!(payload["data"]["disconnected"], true, "{payload}");
    assert_eq!(
        bench.sent("common disconnect-ib"),
        1,
        "{:?}",
        bench.agent_commands()
    );
    let (code, payload) = bench.run(&["agent", "status"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["agents"][0]["attached"], false, "{payload}");
    assert!(
        alive(bench.designer_pid()),
        "release does not stop the agent"
    );

    drop(workspace);
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(live(&payload)["reused"], true, "{payload}");
    assert_eq!(
        bench.sent("common connect-ib"),
        2,
        "{:?}",
        bench.agent_commands()
    );
}

#[test]
fn agent_release_removes_the_mark_without_disconnecting_a_busy_agent() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::held();
    let (code, payload) = bench.run(&["agent", "hold", "--ttl", "600"]);
    assert_eq!(code, 0, "{payload}");
    let mut download = bench
        .download_command()
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start download");
    let started = wait_until(Duration::from_secs(30), || bench.held_started().exists());
    let (renew_code, renewed) = bench.run(&["agent", "hold", "--ttl", "1200"]);
    // Сторож снимает отметку сразу, но обрабатывает отключение в очереди за выгрузкой.
    let release = bench
        .command(&["agent", "release", "--ttl"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start release");
    let unheld = wait_until(Duration::from_secs(10), || {
        let (_, status) = bench.run(&["agent", "status"]);
        let agent = &status["data"]["agents"][0];
        agent["connected"] == true && agent["attached"] == true && agent["holders"] == json!([])
    });
    bench.release_held();
    let status = download.wait().expect("finish download");
    let output = release.wait_with_output().expect("finish release");

    assert!(started, "the dump reached the agent");
    assert_eq!(renew_code, 0, "{renewed}");
    assert_eq!(renewed["data"]["reused"], true, "{renewed}");
    assert_eq!(holders(&renewed).len(), 1, "{renewed}");
    let before = holders(&payload)[0]["until"].as_str().expect("initial TTL");
    let after = holders(&renewed)[0]["until"].as_str().expect("renewed TTL");
    assert!(after > before, "{renewed}");
    assert!(unheld, "the holder left while the session was active");
    assert!(status.success(), "{status}");
    assert!(output.status.success(), "{output:?}");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("release envelope");
    assert_eq!(payload["data"]["released"], true, "{payload}");
    assert!(holders(&payload).is_empty(), "{payload}");
}

/// Команда, выбравшая другого исполнителя той же базы, сначала отключает от неё живого агента:
/// пакетный Конфигуратор или `ibcmd` не застают базу подключённой к нему (#644,
/// `INV.PLATFORM.ANOTHER-LAUNCH-MODE-WAITS-ONLY-FOR-A-BUSY-AGENT`).
#[test]
fn another_executor_finds_the_infobase_released_by_the_live_agent() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::new();
    let (code, payload) = bench.download();
    assert_eq!(code, 0, "{payload}");
    let config = fs::read_to_string(&bench.config_path).expect("config");
    fs::write(
        &bench.config_path,
        config.replace(
            "infobase.configuration.export: agent",
            "infobase.configuration.export: designer",
        ),
    )
    .expect("designer for download");

    // Поддельный `1cv8` пакетного запуска не умеет выгрузку: исход команды здесь не важен.
    let _ = bench.download();

    assert_eq!(
        bench.sent("common disconnect-ib"),
        1,
        "{:?}",
        bench.agent_commands()
    );
    let (code, payload) = bench.run(&["agent", "status"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["agents"][0]["attached"], false, "{payload}");
}

/// Держатель ушёл, пока команда работала: сторож снимает агента после её сессии, и квитанция
/// говорит `kept: false` с причиной `removed` (`INV.WIRE.A-RECEIPT-SAYS-WHETHER-THE-AGENT-WAS-LIVE`,
/// `INV.PLATFORM.A-LIVE-AGENT-CLOSES-WITH-ITS-HOLDER`).
#[test]
fn a_receipt_says_removed_when_the_last_holder_left_during_the_command() {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::held();
    let held_at = Instant::now();
    let (code, payload) = bench.run(&["agent", "hold", "--ttl", "8"]);
    assert_eq!(code, 0, "{payload}");
    let download = bench
        .download_command()
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start download");
    let started = wait_until(Duration::from_secs(30), || bench.held_started().exists());
    // Срок держателя кончается, пока выгрузка удержана.
    let expired = held_at + Duration::from_millis(10_500);
    std::thread::sleep(expired.saturating_duration_since(Instant::now()));
    bench.release_held();
    let output = download.wait_with_output().expect("download output");
    assert!(started, "the dump reached the agent");
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "no json envelope: {error}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.code(), Some(0), "{payload}");
    assert_eq!(live(&payload)["kept"], false, "{payload}");
    assert_eq!(live(&payload)["reason"], "removed", "{payload}");
}

#[derive(Clone, Copy, Debug)]
enum AttachScenario {
    Analysis,
    Connection,
    #[cfg(unix)]
    CancelDuringJoin,
    RefuseAnalysis,
}

#[test]
fn skipped_push_finishes_its_attach_before_launch() {
    check_early_attach(AttachScenario::Analysis);
}

#[test]
fn skipped_push_keeps_an_already_finished_attach_until_launch() {
    check_early_attach(AttachScenario::Connection);
}

#[cfg(unix)]
#[test]
fn cancellation_interrupts_the_wait_for_a_skipped_push_connection() {
    check_early_attach(AttachScenario::CancelDuringJoin);
}

#[test]
fn refused_analysis_does_not_wait_for_an_early_attach() {
    check_early_attach(AttachScenario::RefuseAnalysis);
}

fn check_early_attach(order: AttachScenario) {
    if in_a_closed_job() {
        return;
    }
    let bench = Bench::with_hold(Some(("common connect-ib", HoldReply::Normal)));
    let log = bench.install_client();
    let root = bench.dir.path();
    fs::write(
        root.join("dev/applied.bsl"),
        "Procedure Version1()\nEndProcedure\n",
    )
    .unwrap();
    let launch = || {
        let out = bench
            .command(&["launch", "thin"])
            .env("V8_RUNNER_FAKE_F5", root)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &log)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    bench.release_held();
    let (code, seed) = bench.run(&["push", "--force"]);
    assert_eq!(code, 0, "{seed}");
    let pid = bench.designer_pid();
    let (code, release) = bench.run(&["agent", "release"]);
    assert_eq!(code, 0, "{release}");
    assert_eq!(release["data"]["disconnected"], true, "{release}");
    fs::remove_file(bench.held_started()).unwrap();
    fs::remove_file(bench.marks.join("held.release")).unwrap();
    let connects = bench.sent("common connect-ib");
    let disconnects = bench.sent("common disconnect-ib");
    let (code, preview) = bench.run(&["push", "--dry-run"]);
    assert_eq!(code, 0, "{preview}");
    assert_eq!(preview["data"]["steps"][0]["mode"], "skipped", "{preview}");

    // The source history request pauses analysis. The fake agent independently
    // holds connect-ib inside the real keeper until the test releases it.
    let mut child = support::RunnerGuard(
        bench
            .command(&["--verbose", "push", "--source-history-stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let push = &mut child.0;
    let mut output = BufReader::new(push.stdout.take().unwrap()).lines();
    let request: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
    assert_eq!(request["phase"], "request", "{request}");
    assert!(wait_until(Duration::from_secs(4), || bench
        .held_started()
        .exists()));
    if matches!(order, AttachScenario::Connection) {
        bench.release_held();
        assert!(wait_until(Duration::from_secs(4), || {
            bench.run_without_project(&["agent", "status", "--all"]).1["data"]["agents"][0]
                ["attached"]
                == true
        }));
    }
    // A real version proves analysis was still at the attach barrier.
    let response = if matches!(order, AttachScenario::RefuseAnalysis) {
        "{}".to_owned()
    } else {
        use sha1::{Digest, Sha1};
        let bytes = b"<Configuration/>";
        let mut hash = Sha1::new();
        hash.update(format!("blob {}\0", bytes.len()));
        hash.update(bytes);
        format!(
            r#"{{"version":2,"phase":"project","nonce":{},"binding":{},"base":null,"position":{{"epoch":"test","number":0}},"entries":[["Configuration.xml","{:x}"]],"count":1}}"#,
            request["nonce"],
            request["binding"],
            hash.finalize()
        )
    };
    writeln!(push.stdin.take().unwrap(), "{response}").unwrap();
    let mut trace = BufReader::new(push.stderr.take().unwrap()).lines();
    let waiting = trace.any(|line| line.unwrap().contains("start=agent.finish-attach "));
    #[cfg(unix)]
    if matches!(order, AttachScenario::CancelDuringJoin) {
        assert!(waiting);
        assert!(support::terminate_and_wait(push, Duration::from_secs(5)));
    }
    if waiting && matches!(order, AttachScenario::Analysis) {
        // Another workPath cannot take the same base while the first push
        // finishes connecting. Its refusal must not disrupt that push.
        let other = bench.beside();
        other.install_client();
        let base = format!("File={}", root.join("dev").display());
        let out = other
            .command(&["--infobase", &base, "launch", "thin"])
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &log)
            .output()
            .unwrap();
        let busy: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(busy["error"]["code"], "infobase_busy", "{busy}");
        assert!(
            busy["error"]["message"]
                .as_str()
                .unwrap()
                .contains("'push'"),
            "{busy}"
        );
        assert!(!log.exists());
        assert_eq!(bench.sent("common disconnect-ib"), disconnects);
        bench.release_held();
    }
    let terminal: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
    let result = &terminal["result"];
    let success = push.wait().unwrap().success();
    if !matches!(order, AttachScenario::Analysis | AttachScenario::Connection) {
        assert!(!success, "{terminal}");
        assert!(!bench.marks.join("held.release").exists());
        assert_eq!(bench.sent("common connect-ib"), connects);
        if matches!(order, AttachScenario::RefuseAnalysis) {
            assert!(
                result["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Invalid source history"),
                "{terminal}"
            );
        } else {
            assert_eq!(result["error"]["code"], "cancelled", "{terminal}");
        }
        // The push has released both locks, but the keeper is still busy.
        // Listing sessions must reach the file target refusal even with a busy agent.
        let (_, list) = bench.run(&["sessions", "list"]);
        assert_eq!(list["error"]["code"], "target", "{list}");
        let _workspace = support::hold_workspace_lock(&root.join("work"));
        let (_, check) = bench.run(&["check"]);
        assert_eq!(check["error"]["code"], "infobase_busy", "{check}");
        let (_, diff) = bench.run(&["diff", "--against", "db"]);
        assert_eq!(diff["error"]["code"], "infobase_busy", "{diff}");
        let (_, test) = bench.run(&["test", "yaxunit", "all"]);
        assert_eq!(test["error"]["code"], "infobase_busy", "{test}");
        let busy = launch();
        assert_eq!(busy["ok"], false, "{busy}");
        assert!(!log.exists());
        assert_eq!(busy["error"]["code"], "infobase_busy", "{busy}");
        assert_eq!(bench.sent("common disconnect-ib"), disconnects);
        assert!(alive(pid));
        bench.release_held();
        assert!(wait_until(Duration::from_secs(5), || bench
            .sent("common connect-ib")
            == connects + 1));
        return;
    }
    assert_eq!(
        terminal["analyses"][0]["checked"],
        json!({"epoch":"test","number":0}),
        "{terminal}"
    );
    assert_eq!(result["data"]["provider_dispatched"], false, "{terminal}");
    assert_eq!(result["data"]["steps"][0]["mode"], "skipped", "{terminal}");
    assert!(success, "{terminal}");
    let launched = launch();
    assert_eq!(launched["ok"], true, "{order:?} {launched}");
    if matches!(order, AttachScenario::Analysis) {
        assert!(waiting, "push did not wait for the pending connection");
    }
    let ready = root.join(format!("dev/ready-{}", launched["data"]["pid"]));
    assert!(wait_until(Duration::from_secs(5), || ready.exists()));
    fs::remove_file(ready).unwrap();
    assert_eq!(read_or_empty(&log).lines().count(), 1);
    assert_eq!(bench.sent("common connect-ib"), connects + 1);
    assert_eq!(bench.sent("common disconnect-ib"), disconnects);
    let (code, status) = bench.run(&["agent", "status"]);
    assert_eq!(code, 0, "{status}");
    assert_eq!(status["data"]["agents"][0]["attached"], true, "{status}");
    let (code, next) = bench.download();
    assert_eq!(code, 0, "{next}");
    assert_eq!(live(&next)["reused"], true, "{next}");
    assert_eq!(bench.sent("common connect-ib"), connects + 1);
    assert_eq!(bench.sent("common disconnect-ib"), disconnects);
    assert_eq!(bench.designer_pid(), pid);
    assert!(alive(pid));
}

fn recreate_from(other: &Bench, owner: &Bench) -> Command {
    static CREATOR: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let creator = compiled(&CREATOR, "fake_create_platform.rs", "1cv8");
    fs::copy(
        creator,
        other
            .dir
            .path()
            .join("platform/8.3.27.2074/bin")
            .join(creator.file_name().unwrap()),
    )
    .unwrap();
    let base = format!("File={}", owner.dir.path().join("dev").display());
    let mut command = other.command(&["--infobase", &base, "infobase", "create", "--recreate"]);
    command.env(
        "V8_RUNNER_FAKE_PLATFORM_CALLS",
        other.marks.join("create.log"),
    );
    command
}

#[test]
fn infobase_recreate_stops_the_idle_agent_before_creation() {
    if in_a_closed_job() {
        return;
    }
    let owner = Bench::new();
    let other = owner.beside();
    let (code, payload) = owner.download();
    assert_eq!(code, 0, "{payload}");
    let pid = owner.designer_pid();
    assert!(alive(pid));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = recreate_from(&other, &owner)
        .env(
            "V8_RUNNER_FAKE_CREATE_RENDEZVOUS",
            listener.local_addr().unwrap().to_string(),
        )
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stopped = false;
    let reached = wait_until(Duration::from_secs(30), || {
        if let Ok((mut socket, _)) = listener.accept() {
            stopped = !alive(pid);
            socket.write_all(b"1").unwrap();
            return true;
        }
        child.try_wait().unwrap().is_some()
    });
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(reached && stopped, "agent still alive at CREATEINFOBASE");
    assert_eq!(
        fs::read(owner.dir.path().join("dev/1Cv8.1CD")).unwrap(),
        b"new"
    );
}

#[test]
fn infobase_recreate_names_the_busy_agent_command() {
    if in_a_closed_job() {
        return;
    }
    let owner = Bench::held();
    let other = owner.beside();
    let mut create = recreate_from(&other, &owner);
    let running = owner
        .download_command()
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let reached = wait_until(Duration::from_secs(30), || owner.held_started().exists());
    let out = create.output();
    owner.release_held();
    let download = running.wait_with_output().unwrap();
    assert!(download.status.success());
    assert!(reached);
    let out = out.unwrap();
    let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!out.status.success(), "{payload}");
    assert_eq!(payload["error"]["code"], "infobase_busy", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .unwrap()
            .contains("config dump-cfg"),
        "{payload}"
    );
    assert!(!other.marks.join("create.log").exists());
    assert_eq!(
        fs::read(owner.dir.path().join("dev/1Cv8.1CD")).unwrap(),
        b"db"
    );
}
