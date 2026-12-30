mod support;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use support::command_data::assert_full_pull_publication_contract;
use support::fake_agent::{start_fake_agent, FakeAgent, Hold, HoldReply, Recovery, AGENT_PASSWORD};

fn assert_ready_receipt(ready: &Value, extension: bool) {
    assert_eq!(ready["command"], "pull");
    assert_eq!(ready["requested_mode"], "FULL");
    assert_eq!(ready["mode"], "FULL");
    assert!(ready["mode_reason"].is_null());
    assert_eq!(ready["provider_dispatched"], true);
    assert_eq!(ready["extension"], json!(extension.then_some("main")));
}

fn assert_reported_path(reported: &Value, expected: &Path) {
    let reported = reported.as_str().expect("reported filesystem path");
    #[cfg(windows)]
    {
        // The loader presents DOS paths, while canonicalize returns the equivalent
        // verbatim prefix. These tests compare the selected target, not that spelling.
        let ordinary = |path: &str| {
            path.strip_prefix(r"\\?\UNC\")
                .map(|tail| format!(r"\\{tail}"))
                .unwrap_or_else(|| path.strip_prefix(r"\\?\").unwrap_or(path).to_owned())
        };
        assert_eq!(ordinary(reported), ordinary(expected.to_str().unwrap()));
    }
    #[cfg(not(windows))]
    assert_eq!(Path::new(reported), expected);
}

struct Platform {
    _directory: tempfile::TempDir,
    directory: PathBuf,
}

fn platform() -> &'static Platform {
    static PLATFORM: OnceLock<Platform> = OnceLock::new();
    PLATFORM.get_or_init(|| {
        let directory = tempfile::tempdir().expect("platform directory");
        let bin = directory.path().join("8.3.27.2074/bin");
        fs::create_dir_all(&bin).expect("platform bin");
        let executable = bin.join(format!("1cv8{}", std::env::consts::EXE_SUFFIX));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/fake_platform.rs");
        let compile = Command::new("rustc")
            .arg("--edition=2021")
            .arg(source)
            .arg("-o")
            .arg(&executable)
            .output()
            .expect("compile controlled platform");
        assert!(
            compile.status.success(),
            "controlled platform compilation failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        fs::copy(
            &executable,
            bin.join(format!("ibcmd{}", std::env::consts::EXE_SUFFIX)),
        )
        .expect("ibcmd fixture");
        Platform {
            directory: fs::canonicalize(bin).expect("canonical platform"),
            _directory: directory,
        }
    })
}

struct Project {
    _directory: tempfile::TempDir,
    config: PathBuf,
    sources: PathBuf,
    stage: PathBuf,
    work: PathBuf,
    calls: PathBuf,
    provider: &'static str,
    extension: bool,
}

impl Project {
    /// `localPath` по умолчанию: память о базе лежит под ним.
    fn local(&self) -> PathBuf {
        self.config.with_file_name(".local")
    }

    fn new(provider: &'static str, extension: bool) -> Self {
        let directory = tempfile::tempdir().expect("project directory");
        let root = fs::canonicalize(directory.path()).expect("canonical project");
        let config = root.join("v8project.yaml");
        let sources = root.join("sources");
        let stage = root.join("private-stage");
        let work = root.join("work");
        let calls = root.join("platform-calls.log");
        fs::create_dir(&sources).expect("source directory");
        fs::create_dir(&stage).expect("external stage");
        fs::create_dir(root.join("ib")).expect("file infobase");
        fs::write(root.join("ib/1Cv8.1CD"), "controlled file infobase").expect("database");
        fs::write(sources.join("Configuration.xml"), "<Configuration/>\n").expect("source");
        fs::write(sources.join("before.txt"), "original local sources").expect("local source");
        let mut source_sets = Vec::new();
        if extension {
            fs::create_dir(root.join("base")).expect("base configuration source");
            fs::write(root.join("base/Configuration.xml"), "<Configuration/>\n").unwrap();
            source_sets.push(json!({
                "name": "base", "type": "CONFIGURATION", "path": "base"
            }));
        }
        source_sets.push(json!({
            "name": "main",
            "type": if extension { "EXTENSION" } else { "CONFIGURATION" },
            "path": "sources"
        }));
        let executable = platform().directory.join(format!(
            "{}{}",
            if provider == "ibcmd" { "ibcmd" } else { "1cv8" },
            std::env::consts::EXE_SUFFIX
        ));
        fs::write(
            &config,
            serde_yaml::to_string(&json!({
                "workPath": work,
                "format": "DESIGNER",
                "providers": {"push": provider, "pull": provider},
                "source-set": source_sets,
                "tools": {"platform": {
                    "path": executable,
                    "strict": true,
                    "version": "8.3.27.2074"
                }}
            }))
            .expect("project YAML"),
        )
        .expect("project config");
        fs::write(
            root.join("v8project.local.yaml"),
            serde_yaml::to_string(&json!({
                "infobases": {"origin": {
                    "connection": format!("File={}", root.join("ib").display())
                }}
            }))
            .expect("local YAML"),
        )
        .expect("local config");
        Self {
            _directory: directory,
            config,
            sources,
            stage,
            work,
            calls,
            provider,
            extension,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
        command
            .arg("--config")
            .arg(&self.config)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &self.calls);
        command
    }

    fn native(&self, arguments: &[&str]) -> Value {
        let output = self
            .command()
            .arg("--json-message")
            .args(arguments)
            .output()
            .expect("native command");
        assert!(
            output.status.success(),
            "native command {arguments:?} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).expect("ordinary single JSON envelope")
    }

    fn seed_baseline(&self) {
        self.native(&["pull", "main", "--force"]);
        assert!(self
            .local()
            .join("infobases/origin/hashes/main.redb")
            .is_file());
        fs::write(&self.calls, "").expect("clear calls after baseline");
    }

    fn baseline(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        snapshot(&self.local().join("infobases/origin"))
    }

    fn generation(&self) -> Value {
        let path = self.local().join("infobases/origin/generation.json");
        let ledger: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        ledger["main"].clone()
    }

    fn calls(&self) -> Vec<u8> {
        fs::read(&self.calls).unwrap_or_default()
    }

    fn start(&self) -> Session {
        Session::start(
            self.command()
                .args(["pull", "main", "--force", "--publication-stdio"])
                .arg(&self.stage),
        )
    }

    fn snapshot_command(&self) -> Command {
        let mut command = self.command();
        command
            .args(["pull", "main", "--force", "--publication-stdio"])
            .arg(&self.stage)
            .arg("--snapshot-only");
        command
    }

    fn owner(&self) -> Option<Vec<u8>> {
        match fs::read(self.config.with_file_name(".ib.v8-runner.owners.json")) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => panic!("read owner: {error}"),
        }
    }

    fn selected(&self, session: &mut Session) -> Value {
        self.selected_provider(session, self.provider)
    }

    fn selected_provider(&self, session: &mut Session, provider: &str) -> Value {
        let selected = session.next("selected");
        assert_eq!(selected["version"], 1);
        assert_eq!(selected["provider"]["selected"], provider);
        assert_eq!(selected["executor"]["kind"], "local");
        let expected_executable = platform().directory.join(format!(
            "{}{}",
            if provider == "ibcmd" { "ibcmd" } else { "1cv8" },
            std::env::consts::EXE_SUFFIX
        ));
        assert_reported_path(&selected["executor"]["executable"], &expected_executable);
        assert!(selected["executor"]["endpoint"].is_null());
        #[cfg(windows)]
        assert!(!selected.to_string().contains(r"\\\\?\\"), "{selected}");
        assert!(self.calls().is_empty(), "provider ran before authorization");
        selected
    }

    fn prepared(&self, session: &mut Session, selected: &Value) -> Value {
        let ready = self.ready_frame(session, selected);
        assert_eq!(ready["snapshot"], "prepared");
        ready
    }

    fn ready_frame(&self, session: &mut Session, selected: &Value) -> Value {
        let ready = session.next("ready");
        assert_eq!(ready["nonce"], selected["nonce"]);
        assert_eq!(ready["source_set"], "main");
        assert_reported_path(&ready["target_path"], &self.sources);
        assert_reported_path(&ready["stage_path"], &self.stage);
        assert_ready_receipt(&ready, self.extension);
        assert!(self.stage.join("Configuration.xml").is_file());
        ready
    }

    fn snapshot_ready(&self, session: &mut Session) -> Value {
        let selected = self.selected_provider(session, "ibcmd");
        session.decide(&selected, "continue");
        let ready = self.ready_frame(session, &selected);
        assert_eq!(ready["snapshot"], "unavailable");
        ready
    }

    fn ready(&self, session: &mut Session) -> Value {
        let selected = self.selected(session);
        session.decide(&selected, "continue");
        self.prepared(session, &selected)
    }

    fn publish(&self) {
        fs::rename(
            &self.sources,
            self.sources.with_file_name("previous-sources"),
        )
        .expect("caller retains old sources");
        fs::rename(&self.stage, &self.sources).expect("caller publishes prepared sources");
    }
}

#[test]
fn designer_failure_hides_the_infobase_password_for_a_cluster() {
    // The known password overlaps the keys of other credentials in the same report.
    assert_designer_failure_hides_the_infobase_password(None, "Pwd");
}

#[test]
fn designer_failure_hides_the_infobase_password_for_a_direct_gateway() {
    assert_designer_failure_hides_the_infobase_password(
        Some(json!({})),
        "fake infobase ёжик secret",
    );
}

#[test]
fn designer_receives_quoted_credentials_and_keeps_failure_logs_safe() {
    let project = Project::new("designer", false);
    let password = r#"Проба "март" с пробелом"#;
    let local = project.config.with_file_name("v8project.local.yaml");
    let mut yaml: Value = serde_yaml::from_slice(&fs::read(&local).unwrap()).unwrap();
    let origin = &mut yaml["infobases"]["origin"];
    origin["user"] = json!(r#"Оператор "Тест""#);
    origin["password"] = json!(password);
    fs::write(local, serde_yaml::to_string(&yaml).unwrap()).unwrap();

    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_FAIL_WITH_PASSWORD", "1")
        .env("V8_RUNNER_FAKE_EXPECT_DESIGNER_PASSWORD", password)
        .args(["--json-message", "pull", "main", "--force"])
        .output()
        .expect("forced pull");
    assert!(!output.status.success());
    let calls = String::from_utf8(project.calls()).unwrap();
    assert!(calls.contains("/GetConfigGenerationID"));
    assert!(calls.contains("/DumpConfigToFiles"));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Designer /Out authentication rejected")
    );
    let logs = snapshot(&project.work.join("logs"));
    for bytes in logs.values().chain([&output.stdout, &output.stderr]) {
        assert!(
            !String::from_utf8_lossy(bytes).contains("Проба"),
            "unmasked credential"
        );
    }
}

fn assert_designer_failure_hides_the_infobase_password(standalone: Option<Value>, password: &str) {
    let project = Project::new("designer", false);
    let mut origin = json!({
        "connection": "Srvr=srv:1541;Ref=demo",
        "user": r#"Оператор "Тест""#,
        "password": password,
    });
    if let Some(standalone) = standalone {
        origin["standalone"] = standalone;
    }
    fs::write(
        project.config.with_file_name("v8project.local.yaml"),
        serde_yaml::to_string(&json!({"infobases": {"origin": origin}}))
            .expect("server infobase YAML"),
    )
    .expect("server infobase overlay");

    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_FAIL_WITH_PASSWORD", "1")
        .args(["--json-message", "pull", "main", "--force"])
        .output()
        .expect("run pull");
    assert!(!output.status.success());
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("JSON refusal");
    let refusal = envelope.to_string();
    let journal =
        fs::read_to_string(project.work.join("logs/mcp/actions.log")).expect("MCP action journal");
    for surface in [&refusal, &journal] {
        for diagnostic in [
            "Designer /Out authentication rejected",
            "Designer stdout rejected",
            "Designer stderr rejected",
        ] {
            assert!(surface.contains(diagnostic), "{surface}");
        }
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let leaks = [
        ("refusal", refusal.as_str()),
        ("actions.log", journal.as_str()),
        ("CLI stderr", stderr.as_ref()),
    ]
    .into_iter()
    .filter_map(|(name, text)| {
        [password, "fake-database-secret", "fake-cluster-secret"]
            .into_iter()
            .any(|secret| text.contains(secret))
            .then_some(name)
    })
    .collect::<Vec<_>>();
    assert!(leaks.is_empty(), "known password exposed in {leaks:?}");
}

#[test]
fn designer_syntax_masks_diagnostics_after_parsing_the_issue() {
    assert_designer_syntax_masks_diagnostics("{", "***");
    assert_designer_syntax_masks_diagnostics("private phrase  ", "");
    assert_designer_syntax_masks_diagnostics("private-first\nprivate-last", "***");
}

fn assert_designer_syntax_masks_diagnostics(password: &str, masked_suffix: &str) {
    let project = Project::new("designer", false);
    let overlay = project.config.with_file_name("v8project.local.yaml");
    let mut local: Value =
        serde_yaml::from_slice(&fs::read(&overlay).expect("overlay")).expect("local YAML");
    local["infobases"]["origin"]["password"] = json!(password);
    fs::write(
        &overlay,
        serde_yaml::to_string(&local).expect("overlay YAML"),
    )
    .expect("write password");

    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_FAIL_WITH_PASSWORD", "1")
        .args(["--json-message", "check", "--server"])
        .output()
        .expect("run check");
    assert!(!output.status.success());
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("JSON refusal");
    let data = &envelope["data"];
    assert_eq!(data["status"], "issues_found");
    assert_eq!(data["exit_code"], 101);
    assert_eq!(
        data["issues"][0],
        json!({
            "kind": "module",
            "occurrences": [{"context": null, "count": 1}],
            "path": format!("CommonModules.TestModule{masked_suffix}"),
            "line": 4,
            "column": 2,
            "message": "compile error: ***",
            "severity": "ERROR",
        })
    );
    assert_eq!(
        data["issues"][1],
        json!({
            "kind": "object",
            "occurrences": [{"context": null, "count": 1}],
            "object": format!("Catalogs.Demo{masked_suffix}"),
            "message": "object error: ***",
            "severity": "ERROR",
        })
    );
    assert_eq!(data["stderr"], "Designer stderr rejected [***]\n");
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn collect(root: &Path, directory: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        if !directory.exists() {
            return;
        }
        for entry in fs::read_dir(directory).expect("snapshot directory") {
            let entry = entry.expect("snapshot entry");
            let path = entry.path();
            // Замок памяти базы держит идущая команда: он не память.
            if entry.file_name().to_string_lossy().starts_with(".lock") {
                continue;
            }
            if entry.file_type().expect("entry kind").is_dir() {
                collect(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root)
                        .expect("relative snapshot")
                        .to_path_buf(),
                    fs::read(path).expect("snapshot bytes"),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    collect(root, root, &mut files);
    files
}

struct AttachedAgent {
    calls: PathBuf,
    endpoint: String,
    disconnect_started: PathBuf,
    disconnect_release: PathBuf,
}

impl AttachedAgent {
    fn configure(project: &Project, teardown: HoldReply, accept_password: bool) -> Self {
        Self::with_reply(
            project,
            accept_password,
            ("", AGENT_PASSWORD),
            "common disconnect-ib",
            teardown,
        )
    }

    fn with_reply(
        project: &Project,
        accept_password: bool,
        credentials: (&'static str, &'static str),
        command: &str,
        reply: HoldReply,
    ) -> Self {
        let root = project.config.parent().unwrap();
        let base = root.join("agent-base");
        fs::create_dir_all(base.join("0")).expect("attached agent user directory");
        fs::write(
            base.join("agentbasedir.json"),
            json!({"usersInfo": [{"name": credentials.0, "dir": "0"}]}).to_string(),
        )
        .expect("attached agent user map");
        let calls = root.join("agent-commands.log");
        let disconnect_started = root.join("disconnect-started");
        let disconnect_release = root.join("disconnect-release");
        let mut agent = FakeAgent::new(
            accept_password,
            calls.clone(),
            Some(base.clone()),
            root.join("agent-base-dir.txt"),
            root.join("designer.pid"),
        );
        agent.expected_credentials = credentials;
        agent.hold = Some(Hold {
            command: command.into(),
            started: disconnect_started.clone(),
            release: disconnect_release.clone(),
            reply,
        });
        let port = start_fake_agent(agent);
        let endpoint = format!("127.0.0.1:{port}");
        let mut config: Value =
            serde_yaml::from_slice(&fs::read(&project.config).unwrap()).unwrap();
        config["providers"] = json!({"push": "agent", "pull": "agent"});
        if matches!(command, LIST | PROGRESS_SETUP | CONNECT_IB) {
            config["providers"]["extensions"] = json!("agent");
        }
        config["tools"]["designer_agent"] = json!({
            "attach": endpoint,
            "base-dir": base
        });
        fs::write(&project.config, serde_yaml::to_string(&config).unwrap()).unwrap();
        let local = root.join("v8project.local.yaml");
        let mut config: Value = serde_yaml::from_slice(&fs::read(&local).unwrap()).unwrap();
        if !credentials.0.is_empty() {
            config["infobases"]["origin"]["user"] = json!(credentials.0);
        }
        config["infobases"]["origin"]["password"] = json!(credentials.1);
        fs::write(local, serde_yaml::to_string(&config).unwrap()).unwrap();
        Self {
            calls,
            endpoint,
            disconnect_started,
            disconnect_release,
        }
    }

    fn selected(&self, project: &Project, session: &mut Session) -> Value {
        let selected = session.next("selected");
        assert_eq!(selected["provider"]["selected"], "agent");
        assert_eq!(selected["executor"]["kind"], "attached");
        assert!(selected["executor"]["executable"].is_null());
        assert_eq!(selected["executor"]["endpoint"], self.endpoint);
        assert!(
            project.calls().is_empty(),
            "local provider started before authorization"
        );
        assert!(
            fs::read(&self.calls).unwrap_or_default().is_empty(),
            "attached agent received a command before authorization"
        );
        selected
    }

    fn ready(&self, project: &Project, session: &mut Session) -> Value {
        let selected = self.selected(project, session);
        session.decide(&selected, "continue");
        let ready = session.next("ready");
        assert_eq!(ready["nonce"], selected["nonce"]);
        assert_eq!(ready["source_set"], "main");
        assert_reported_path(&ready["target_path"], &project.sources);
        assert_reported_path(&ready["stage_path"], &project.stage);
        assert_eq!(ready["snapshot"], "prepared");
        assert_ready_receipt(&ready, project.extension);
        assert!(project.stage.join("Configuration.xml").is_file());
        assert!(
            !self.disconnect_started.exists(),
            "agent was released before publication"
        );
        ready
    }
}

// This observer is local to the publication test: retain the gated dump process,
// rather than infer its exit from a PID lookup, a fixture marker or pipe EOF.
struct WriterExit {
    #[cfg(target_os = "macos")]
    pid: u32,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    event: std::os::fd::OwnedFd,
    #[cfg(windows)]
    event: std::os::windows::io::OwnedHandle,
}

impl WriterExit {
    #[cfg(target_os = "linux")]
    fn retain(pid: u32) -> io::Result<Self> {
        use std::os::fd::FromRawFd;
        // SAFETY: pid names the fixture held by our connected gate; flags is zero.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            // SAFETY: pidfd_open returned a fresh descriptor owned by this observer.
            event: unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) },
        })
    }

    #[cfg(target_os = "macos")]
    fn retain(pid: u32) -> io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: kqueue has no pointer arguments.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: kqueue returned a fresh descriptor owned by this observer.
        let event = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        let change = libc::kevent {
            ident: pid as usize,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: change is initialized; no output events are requested. Register
        // while the fixture is held, before its PID could be reaped or reused.
        if unsafe {
            libc::kevent(
                event.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { pid, event })
    }

    #[cfg(windows)]
    fn retain(pid: u32) -> io::Result<Self> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
        // SAFETY: the gated fixture is alive; only synchronization access is requested.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            // SAFETY: OpenProcess returned a fresh handle owned by this observer.
            event: unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) },
        })
    }

    #[cfg(target_os = "linux")]
    fn exited(&self) -> io::Result<bool> {
        use std::os::fd::AsRawFd;
        let mut descriptor = libc::pollfd {
            fd: self.event.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            // SAFETY: descriptor is initialized and remains live for this poll.
            let count = unsafe { libc::poll(&mut descriptor, 1, 0) };
            if count < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if descriptor.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
                return Err(io::Error::other("invalid writer pidfd event"));
            }
            // A retained pidfd becomes readable on exit; HUP also covers reaping.
            return Ok(descriptor.revents & (libc::POLLIN | libc::POLLHUP) != 0);
        }
    }

    #[cfg(target_os = "macos")]
    fn exited(&self) -> io::Result<bool> {
        use std::os::fd::AsRawFd;
        let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
        let timeout = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        loop {
            // SAFETY: one output slot and initialized zero timeout are valid;
            // assume_init is used only when kevent reports one initialized event.
            let count = unsafe {
                libc::kevent(
                    self.event.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    event.as_mut_ptr(),
                    1,
                    &timeout,
                )
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if count == 0 {
                return Ok(false);
            }
            // SAFETY: count is one, so the single output slot was initialized.
            let event = unsafe { event.assume_init() };
            if event.flags & libc::EV_ERROR != 0 {
                return Err(io::Error::from_raw_os_error(event.data as i32));
            }
            if event.ident != self.pid as usize || event.fflags & libc::NOTE_EXIT == 0 {
                return Err(io::Error::other("unexpected writer process event"));
            }
            return Ok(true);
        }
    }

    #[cfg(windows)]
    fn exited(&self) -> io::Result<bool> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: this observer retains the exact process handle throughout the wait.
        match unsafe { WaitForSingleObject(self.event.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("unexpected writer process wait result")),
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    fn retain(_pid: u32) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native writer-exit observer",
        ))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    fn exited(&self) -> io::Result<bool> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native writer-exit observer",
        ))
    }
}

enum WriterReadyCheck {
    Disabled,
    Waiting,
    Watching(WriterExit),
}

struct Session {
    child: Child,
    input: Option<ChildStdin>,
    frames: mpsc::Receiver<Result<Value, String>>,
    output_reader: Option<thread::JoinHandle<()>>,
    error_reader: Option<thread::JoinHandle<Vec<u8>>>,
    ready_receipt: Option<Value>,
    writer_ready: Arc<Mutex<WriterReadyCheck>>,
}

impl Session {
    fn start(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn external-publication CLI");
        let input = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout pipe");
        let mut stderr = child.stderr.take().expect("stderr pipe");
        let (send, frames) = mpsc::channel();
        let writer_ready = Arc::new(Mutex::new(WriterReadyCheck::Disabled));
        let ready_check = Arc::clone(&writer_ready);
        let output_reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let frame = line.map_err(|error| error.to_string()).and_then(|line| {
                    let frame: Value = serde_json::from_str(&line)
                        .map_err(|error| format!("invalid protocol frame {line:?}: {error}"))?;
                    if frame["phase"] == "ready" {
                        let check = ready_check.lock().map_err(|_| "writer observer poisoned")?;
                        match &*check {
                            WriterReadyCheck::Disabled => {}
                            WriterReadyCheck::Waiting => {
                                return Err(
                                    "Ready received before retaining the held writer".into()
                                );
                            }
                            WriterReadyCheck::Watching(writer) => {
                                let exited = writer.exited().map_err(|error| {
                                    format!("cannot observe writer exit at Ready: {error}")
                                })?;
                                if !exited {
                                    return Err(
                                        "Ready received while the dump writer is alive".into()
                                    );
                                }
                            }
                        }
                    }
                    Ok(frame)
                });
                if send.send(frame).is_err() {
                    return;
                }
            }
        });
        let error_reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).expect("read CLI stderr");
            bytes
        });
        Self {
            child,
            input,
            frames,
            output_reader: Some(output_reader),
            error_reader: Some(error_reader),
            ready_receipt: None,
            writer_ready,
        }
    }

    fn next(&mut self, phase: &str) -> Value {
        let received = self.frames.recv_timeout(Duration::from_secs(30));
        let received = received.unwrap_or_else(|error| {
            let stderr = if self.child.try_wait().expect("inspect CLI exit").is_some() {
                self.error_reader
                    .take()
                    .unwrap()
                    .join()
                    .expect("stderr reader")
            } else {
                Vec::new()
            };
            panic!(
                "no {phase} frame: {error}; stderr={}",
                String::from_utf8_lossy(&stderr)
            );
        });
        let frame = received.unwrap_or_else(|error| panic!("{error}"));
        assert_full_pull_publication_contract(&frame);
        assert_eq!(frame["phase"], phase, "{frame}");
        assert_eq!(frame["version"], 1, "{frame}");
        if phase == "ready" {
            self.ready_receipt = Some(frame.clone());
        } else if phase == "terminal" {
            if let Some(ready) = &self.ready_receipt {
                assert_eq!(ready["command"], frame["result"]["command"], "{frame}");
                for field in [
                    "requested_mode",
                    "mode",
                    "extension",
                    "mode_reason",
                    "provider_dispatched",
                ] {
                    assert_eq!(
                        ready[field], frame["result"]["data"][field],
                        "Ready and terminal disagree on {field}: Ready={ready}, terminal={frame}"
                    );
                }
            }
        }
        frame
    }

    fn decide(&mut self, frame: &Value, decision: &str) {
        let reply = json!({
            "version": 1,
            "nonce": frame["nonce"],
            "phase": frame["phase"],
            "decision": decision
        });
        assert_full_pull_publication_contract(&reply);
        self.send(&reply);
    }

    fn send(&mut self, frame: &Value) {
        let mut bytes = serde_json::to_vec(frame).expect("control frame");
        bytes.push(b'\n');
        self.raw(&bytes).expect("send control frame");
    }

    fn raw(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let input = self.input.as_mut().expect("open stdin");
        input.write_all(bytes)?;
        input.flush()
    }

    fn close_input(&mut self) {
        self.input.take();
    }

    fn finish(self) -> (ExitStatus, Value) {
        let (status, terminal, _) = self.finish_verbose();
        (status, terminal)
    }

    fn finish_verbose(mut self) -> (ExitStatus, Value, Vec<u8>) {
        let terminal = self.next("terminal");
        self.close_input();
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("wait for CLI") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "CLI retained its process after terminal frame"
            );
            thread::sleep(Duration::from_millis(10));
        };
        self.output_reader
            .take()
            .unwrap()
            .join()
            .expect("stdout reader");
        let stderr = self
            .error_reader
            .take()
            .unwrap()
            .join()
            .expect("stderr reader");
        assert!(
            self.frames.try_recv().is_err(),
            "CLI printed an extra protocol frame after terminal; stderr={}",
            String::from_utf8_lossy(&stderr)
        );
        (status, terminal, stderr)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close_input();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn rejecting_the_selected_executor_starts_no_platform_and_preserves_baseline() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let before = snapshot(&project.sources);
    let baseline = project.baseline();
    let mut session = project.start();
    let selected = session.next("selected");
    assert_eq!(selected["executor"]["kind"], "local");
    assert!(project.calls().is_empty());
    session.decide(&selected, "reject");
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert!(
        project.calls().is_empty(),
        "rejected executable received work"
    );
    assert_eq!(snapshot(&project.sources), before);
    assert_eq!(project.baseline(), baseline);
}

#[test]
fn the_terminal_frame_ignores_an_obsolete_marker() {
    let project = Project::new("designer", false);
    let root = project.config.parent().expect("project root").to_path_buf();
    let marker = root.join(".ib.v8-runner.owners.json");
    // Абсолютный путь на любой системе: копия другой машины отсюда не проверяется.
    let elsewhere = root.join("elsewhere");
    let foreign = json!({
        "version": 2,
        "owners": [{
            "machine": "a".repeat(64),
            "host": "build-agent",
            "project": elsewhere,
            "since": "2026-10-01T00:00:00Z"
        }]
    })
    .to_string();
    fs::write(&marker, &foreign).expect("marker of another copy");

    let mut session = project.start();
    let selected = session.next("selected");
    session.decide(&selected, "reject");
    let (_, terminal) = session.finish();

    let result = &terminal["result"];
    assert!(
        !result.to_string().contains("infobase_of_another_copy"),
        "{terminal}"
    );
    assert_eq!(fs::read_to_string(&marker).expect("marker"), foreign);
}

const LIST: &str = "config extensions properties get --all-extensions";
const PROGRESS_SETUP: &str = "options set --notify-progress=yes";
const CONNECT_IB: &str = "common connect-ib";
const LOAD: &str = "config load-config-from-files";

fn broken_agent_reply(command: &str, text: &'static str, next: Recovery, sends: usize) -> Value {
    let project = Project::new("designer", false);
    let agent = AttachedAgent::with_reply(
        &project,
        true,
        ("", AGENT_PASSWORD),
        command,
        HoldReply::BrokenJson { text, next },
    );
    fs::write(&agent.disconnect_release, []).unwrap();
    let args: &[&str] = match command {
        LIST | PROGRESS_SETUP | CONNECT_IB => &["extensions", "list"],
        LOAD => &["push", "main", "--force"],
        _ => unreachable!(),
    };
    let output = project.config.with_file_name("response.json");
    let mut runner = support::RunnerGuard(
        project
            .command()
            .arg("--json-message")
            .args(args)
            .stdout(fs::File::create(&output).unwrap())
            .spawn()
            .unwrap(),
    );
    // The agent leaves the channel open. Bound even a non-abortable operation externally.
    let finished = support::wait_until(Duration::from_secs(15), Duration::from_millis(20), || {
        runner.0.try_wait().unwrap().is_some()
    });
    let calls = fs::read_to_string(&agent.calls).unwrap_or_default();
    assert!(finished, "runner waited for EOF: {calls}");
    let payload: Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
    const JSON_MODE: &str = "options set --show-prompt=no --output-format=json";
    let sessions: Vec<_> = calls.split("SSH session").skip(1).collect();
    assert_eq!(sessions.len(), 2, "{calls} {payload}");
    assert!(
        sessions[0]
            .trim_end()
            .lines()
            .last()
            .unwrap()
            .starts_with(command),
        "another request reached the damaged SSH session: {calls}"
    );
    for (index, session) in sessions.iter().enumerate() {
        let steps: Vec<_> = session
            .lines()
            .filter_map(|line| match line {
                JSON_MODE | PROGRESS_SETUP | CONNECT_IB | LIST => Some(line),
                _ if line.starts_with(LOAD) => Some(LOAD),
                _ => None,
            })
            .collect();
        let mut expected = vec![JSON_MODE, PROGRESS_SETUP];
        if command != PROGRESS_SETUP || (index == 1 && next == Recovery::Normal) {
            expected.push(CONNECT_IB);
        }
        if matches!(command, PROGRESS_SETUP | CONNECT_IB) {
            if index == 1 && next == Recovery::Normal {
                expected.push(LIST);
            }
        } else if index < sends {
            expected.push(command);
        }
        assert_eq!(steps, expected, "{calls} {payload}");
    }
    assert!(!calls.contains("config update-db-cfg"), "{calls}");
    if next == Recovery::Normal && sends == 2 {
        assert!(runner.0.wait().unwrap().success(), "{payload}");
        assert_eq!(
            payload["data"]["extensions"][0]["name"], "Зонд",
            "{payload}"
        );
    } else {
        assert_eq!(runner.0.wait().unwrap().code(), Some(4), "{payload}");
        assert_eq!(payload["error"]["code"], "invalid_output", "{payload}");
    }
    payload
}

#[test]
fn agent_json_recovery_replays_one_read_in_a_new_session() {
    broken_agent_reply(LIST, "unexpected prose", Recovery::Normal, 2);
    broken_agent_reply(
        LIST,
        r#"[{"type":"success"}] unexpected prose"#,
        Recovery::Normal,
        2,
    );
}

#[test]
fn agent_json_recovery_during_setup_is_not_recursive() {
    for command in [PROGRESS_SETUP, CONNECT_IB] {
        broken_agent_reply(command, "unexpected prose", Recovery::Normal, 2);
        broken_agent_reply(command, "unexpected prose", Recovery::BrokenAgain, 2);
    }
}

#[test]
fn agent_json_recovery_stops_after_a_failed_reconnect_or_another_bad_reply() {
    broken_agent_reply(LIST, "unexpected prose", Recovery::RefuseInfobase, 1);
    broken_agent_reply(LIST, "unexpected prose", Recovery::BrokenAgain, 2);
}

#[test]
fn agent_json_recovery_never_replays_a_partially_delivered_read() {
    broken_agent_reply(
        LIST,
        r#"[{"type":"log","message":"started"}]unexpected prose"#,
        Recovery::Normal,
        1,
    );
}

#[test]
fn agent_json_recovery_never_repeats_the_load_or_applies_it() {
    for text in [
        "unexpected prose",
        r#"[{"type":"success"}] unexpected prose"#,
    ] {
        let payload = broken_agent_reply(LOAD, text, Recovery::Normal, 1);
        assert!(
            payload["error"]["message"]
                .as_str()
                .unwrap()
                .contains("outcome is unknown"),
            "{payload}"
        );
    }
}

/// The first progress request proves that both SSH credentials arrived unchanged.
fn agent_refusal_at_progress(reply: HoldReply) -> Value {
    const PROGRESS: &str = "options set --notify-progress=yes";
    let project = Project::new("designer", false);
    let agent = AttachedAgent::with_reply(
        &project,
        true,
        ("Оператор \"Тест\"", "fixture914 \"Проверка\""),
        PROGRESS,
        reply,
    );
    fs::write(&agent.disconnect_release, []).unwrap();
    let output = project
        .command()
        .args(["--json-message", "pull", "main", "--force"])
        .output()
        .expect("pull");
    assert!(!output.status.success());
    let logs = snapshot(&project.work);
    for bytes in [&output.stdout, &output.stderr]
        .into_iter()
        .chain(logs.values())
    {
        assert!(!String::from_utf8_lossy(bytes).contains("fixture914"));
    }
    let calls = fs::read_to_string(&agent.calls).expect("authenticated agent");
    assert!(calls.lines().any(|line| line == PROGRESS));
    assert!(!calls.contains("common connect-ib"));
    assert!(project.calls().is_empty());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("JSON envelope");
    payload["error"].clone()
}

#[test]
fn agent_requires_administrative_rights_on_the_first_progress_command() {
    let error = agent_refusal_at_progress(HoldReply::JsonMessages(
        r#"[{"type":"error","error-type":"AdministrationAccessRightRequired","message":"Отказ: fixture914 \"Проверка\""}]"#,
    ));
    assert_eq!(error["code"], "environment_unavailable");
    assert_eq!(error["layer"], "infobase_user");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("administrative rights"));
    assert!(message.contains("Отказ"));
}

#[test]
fn agent_reports_the_ssh_disconnect_description_without_guessing_permissions() {
    let error = agent_refusal_at_progress(HoldReply::Disconnect(
        "Разрыв сессии: fixture914 \"Проверка\"",
    ));
    assert_ne!(error["layer"], "infobase_user");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("Разрыв сессии"));
    assert!(!message.contains("administrative rights"));
}

#[test]
fn rejecting_the_selected_attached_agent_starts_no_session_and_preserves_baseline() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    // An early session attempt would fail authentication before Selected; rejection
    // must be possible without ever starting that session.
    let agent = AttachedAgent::configure(&project, HoldReply::Normal, false);
    let sources = snapshot(&project.sources);
    let baseline = project.baseline();
    let mut session = project.start();
    let selected = agent.selected(&project, &mut session);
    session.decide(&selected, "reject");
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert!(fs::read(&agent.calls).unwrap_or_default().is_empty());
    assert!(!agent.disconnect_started.exists());
    assert!(project.calls().is_empty());
    assert!(snapshot(&project.stage).is_empty());
    assert_eq!(snapshot(&project.sources), sources);
    assert_eq!(project.baseline(), baseline);
}

#[test]
fn an_attached_agent_teardown_failure_preserves_the_acknowledged_publication() {
    for teardown in [HoldReply::Error, HoldReply::Close] {
        let project = Project::new("designer", false);
        project.seed_baseline();
        let agent = AttachedAgent::configure(&project, teardown, true);
        fs::write(&agent.disconnect_release, "reply immediately").unwrap();
        let baseline = project.baseline();
        let mut session = project.start();
        let ready = agent.ready(&project, &mut session);
        assert_eq!(project.baseline(), baseline);
        project.publish();
        session.decide(&ready, "published");
        let (status, terminal) = session.finish();
        assert!(status.success(), "{terminal}");
        assert_eq!(terminal["publication"], "published");
        assert_eq!(terminal["memory"], "saved");
        assert_eq!(terminal["result"]["ok"], true);
        support::command_data::assert_data_matches_its_command_form(
            &terminal["result"],
            "published full pull after attached-agent teardown failure",
        );
        assert!(
            agent.disconnect_started.exists(),
            "teardown failure was not exercised"
        );
        assert!(project.sources.join("Configuration.xml").is_file());
        assert!(!project.sources.join("before.txt").exists());
        let calls = fs::read(&agent.calls).unwrap();
        let push = project.native(&["push", "main"]);
        assert!(
            push["data"]["steps"]
                .as_array()
                .unwrap()
                .iter()
                .all(|step| step["mode"] == "skipped"),
            "{push}"
        );
        assert_eq!(
            fs::read(&agent.calls).unwrap(),
            calls,
            "unchanged push started an agent session"
        );
    }
}

#[cfg(unix)]
#[test]
fn cancellation_during_postpublication_agent_release_keeps_the_saved_publication() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let agent = AttachedAgent::configure(&project, HoldReply::Normal, true);
    let mut session = project.start();
    let ready = agent.ready(&project, &mut session);
    project.publish();
    session.decide(&ready, "published");
    assert!(
        support::wait_for_file(&agent.disconnect_started, Duration::from_secs(10)),
        "runner never entered its postpublication release"
    );
    // SAFETY: the child is owned by this session. The observed disconnect command
    // runs after baseline commit, so this signal cannot race the Published decision.
    assert_eq!(
        unsafe { libc::kill(session.child.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    fs::write(&agent.disconnect_release, "finish release").unwrap();
    let (status, terminal) = session.finish();
    assert!(status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "published");
    assert_eq!(terminal["memory"], "saved");
    assert_eq!(terminal["result"]["ok"], true);
    assert!(project.sources.join("Configuration.xml").is_file());
    assert!(!project.sources.join("before.txt").exists());
    let push = project.native(&["push", "main"]);
    assert!(
        push["data"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| step["mode"] == "skipped"),
        "{push}"
    );
}

#[test]
fn rejecting_the_ready_tree_keeps_every_baseline_and_the_existing_sources() {
    let project = Project::new("ibcmd", false);
    project.seed_baseline();
    fs::write(project.sources.join("local.bsl"), "keep this local edit").unwrap();
    let before = snapshot(&project.sources);
    let baseline = project.baseline();
    let mut session = project.start();
    let ready = project.ready(&mut session);
    assert_eq!(
        project.baseline(),
        baseline,
        "baseline was written before publication"
    );
    session.decide(&ready, "rejected");
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert_eq!(snapshot(&project.sources), before);
    assert_eq!(project.baseline(), baseline);
}

#[test]
fn a_rejected_ready_tree_stays_in_the_stage_untouched() {
    const LEFT_DESCRIPTION: &str = "left in the sources by an earlier runner";
    for executor in ["designer", "ibcmd", "attached agent"] {
        for extension in [false, true] {
            for left in [None, Some(LEFT_DESCRIPTION)] {
                let case = format!("{executor} extension={extension} left={}", left.is_some());
                let provider = if executor == "ibcmd" {
                    "ibcmd"
                } else {
                    "designer"
                };
                let project = Project::new(provider, extension);
                project.seed_baseline();
                let agent = (executor == "attached agent")
                    .then(|| AttachedAgent::configure(&project, HoldReply::Normal, true));
                if let Some(agent) = &agent {
                    // Отказ отпускает агента сразу: удержание его отключения тест не проверяет.
                    fs::write(&agent.disconnect_release, "release at once").unwrap();
                }
                if let Some(left) = left {
                    fs::write(project.sources.join("ConfigDumpInfo.xml"), left).unwrap();
                }
                let mut session = project.start();
                let ready = match &agent {
                    Some(agent) => agent.ready(&project, &mut session),
                    None => project.ready(&mut session),
                };
                let prepared = snapshot(&project.stage);
                assert!(
                    prepared.contains_key(Path::new("Configuration.xml")),
                    "{case}: {:?}",
                    prepared.keys()
                );
                // Опись платформы уходит в копию раннера; опись, оставленная в каталоге
                // набора, переходит в дерево как была и только в корень.
                assert!(
                    prepared.keys().all(|path| {
                        path.file_name() != Some("ConfigDumpInfo.xml".as_ref())
                            || path == Path::new("ConfigDumpInfo.xml")
                    }),
                    "{case}: {:?}",
                    prepared.keys()
                );
                assert_eq!(
                    prepared
                        .get(Path::new("ConfigDumpInfo.xml"))
                        .map(Vec::as_slice),
                    left.map(str::as_bytes),
                    "{case}"
                );
                session.decide(&ready, "rejected");
                let (status, terminal) = session.finish();
                assert!(!status.success(), "{case}: {terminal}");
                assert_eq!(terminal["publication"], "not_published", "{case}");
                assert_eq!(terminal["memory"], "unchanged", "{case}");
                assert_eq!(
                    snapshot(&project.stage),
                    prepared,
                    "{case}: the runner changed the stage after ready"
                );
            }
        }
    }
}

#[test]
fn snapshot_only_keeps_owner_memory_and_the_ready_tree() {
    for (decision, seeded) in [("rejected", false), ("rejected", true), ("published", true)] {
        let project = Project::new("designer", false);
        if seeded {
            project.seed_baseline();
            fs::write(
                project.config.with_file_name(".ib.v8-runner.owners.json"),
                b"obsolete",
            )
            .unwrap();
            fs::write(
                project.sources.join("ConfigDumpInfo.xml"),
                b"old description",
            )
            .unwrap();
        }
        let owner = project.owner();
        let baseline = project.baseline();
        let sources = snapshot(&project.sources);
        let mut session = Session::start(&mut project.snapshot_command());
        let selected = project.selected_provider(&mut session, "ibcmd");
        assert_eq!(project.owner(), owner);
        assert_eq!(project.baseline(), baseline);
        session.decide(&selected, "continue");
        let ready = project.ready_frame(&mut session, &selected);
        assert_eq!(ready["snapshot"], "unavailable");
        let tree = snapshot(&project.stage);
        assert!(tree.contains_key(Path::new("Module.bsl")));
        assert_eq!(
            tree.get(Path::new("ConfigDumpInfo.xml")).map(Vec::as_slice),
            seeded.then_some(b"old description".as_slice())
        );

        // A distinct workPath and source tree force the conflict to occur at the IB lock.
        let competing = Project::new("designer", false);
        fs::copy(
            project.config.with_file_name("v8project.local.yaml"),
            competing.config.with_file_name("v8project.local.yaml"),
        )
        .unwrap();
        let output = competing
            .command()
            .args(["--json-message", "pull", "main", "--force"])
            .output()
            .expect("run competing ordinary pull");
        let busy: Value = serde_json::from_slice(&output.stdout).expect("ordinary pull envelope");
        assert!(!output.status.success(), "{busy}");
        assert_eq!(busy["error"]["code"], "infobase_busy", "{busy}");
        assert!(competing.calls().is_empty());
        assert!(competing.baseline().is_empty());

        session.decide(&ready, decision);
        let (status, terminal) = session.finish();
        assert!(!status.success(), "{terminal}");
        assert_eq!(terminal["memory"], "unchanged");
        if decision == "published" {
            assert_eq!(terminal["publication"], "unknown");
            assert_eq!(terminal["result"]["error"]["code"], "invalid_argument");
            assert!(terminal["result"]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--snapshot-only"));
        } else {
            assert_eq!(terminal["publication"], "not_published");
        }
        assert_eq!(snapshot(&project.stage), tree);
        assert_eq!(snapshot(&project.sources), sources);
        assert_eq!(project.owner(), owner);
        assert_eq!(project.baseline(), baseline);
    }
}

#[test]
fn snapshot_only_ready_names_the_explicit_extension_and_keeps_memory() {
    let project = Project::new("designer", true);
    project.seed_baseline();
    let owner = project.owner();
    let baseline = project.baseline();
    let sources = snapshot(&project.sources);
    let mut session = Session::start(project.snapshot_command().args([
        "--infobase",
        "origin",
        "--extension",
        "main",
    ]));
    let ready = project.snapshot_ready(&mut session);
    assert_eq!(ready["source_set"], "main");
    assert_eq!(ready["extension"], "main");
    let tree = snapshot(&project.stage);
    assert!(tree.contains_key(Path::new("Module.bsl")));
    assert!(!tree.contains_key(Path::new("ConfigDumpInfo.xml")));
    session.decide(&ready, "rejected");
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert_eq!(snapshot(&project.stage), tree);
    assert_eq!(snapshot(&project.sources), sources);
    assert_eq!(project.owner(), owner);
    assert_eq!(project.baseline(), baseline);
}

#[test]
fn snapshot_only_refuses_an_unavailable_base_lock_before_platform() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let owner = project.owner();
    let baseline = project.baseline();
    fs::create_dir(project.config.with_file_name(".ib.v8-runner.infobase.lock")).unwrap();
    let (status, terminal) = Session::start(&mut project.snapshot_command()).finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(
        terminal["result"]["error"]["code"], "runtime_failure",
        "{terminal}"
    );
    assert!(terminal["result"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("lock"));
    assert!(project.calls().is_empty());
    assert_eq!(project.owner(), owner);
    assert_eq!(project.baseline(), baseline);
    assert!(snapshot(&project.stage).is_empty());
}

#[test]
fn a_file_snapshot_requires_ibcmd_even_when_designer_is_ready() {
    let project = Project::new("designer", false);
    let recipe = fs::read_to_string(&project.config).unwrap();
    let mut recipe: serde_yaml::Value = serde_yaml::from_str(&recipe).unwrap();
    let only_designer = project
        .config
        .with_file_name("platform")
        .join("8.3.27.2074/bin");
    fs::create_dir_all(&only_designer).unwrap();
    let executable = format!("1cv8{}", std::env::consts::EXE_SUFFIX);
    fs::copy(
        platform().directory.join(&executable),
        only_designer.join(&executable),
    )
    .unwrap();
    recipe["tools"]["platform"]["path"] =
        serde_yaml::to_value(only_designer.join(executable)).unwrap();
    fs::write(&project.config, serde_yaml::to_string(&recipe).unwrap()).unwrap();

    let (status, terminal) = Session::start(&mut project.snapshot_command()).finish();
    assert!(!status.success(), "{terminal}");
    let error = &terminal["result"]["error"];
    assert_eq!(error["code"], "environment_unavailable", "{terminal}");
    assert!(
        error["message"].as_str().unwrap().contains("ibcmd"),
        "{terminal}"
    );
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert!(project.calls().is_empty());
    assert!(snapshot(&project.stage).is_empty());
    assert!(project.baseline().is_empty());
    assert!(project.owner().is_none());

    let mut ordinary = project.start();
    let selected = ordinary.next("selected");
    assert_eq!(selected["provider"]["selected"], "designer");
    ordinary.decide(&selected, "reject");
    ordinary.finish();
}

#[test]
fn snapshot_only_preview_without_stage_returns_a_read_only_plan() {
    let project = Project::new("designer", true);
    let sources = snapshot(&project.sources);
    let mut command = project.command();
    let output = command
        .args([
            "--json-message",
            "pull",
            "main",
            "--force",
            "--snapshot-only",
            "--dry-run",
            "--extension",
            "main",
        ])
        .output()
        .expect("run snapshot preview");
    let plan: Value = serde_json::from_slice(&output.stdout).expect("ordinary pull envelope");
    assert!(output.status.success(), "{plan}");
    assert_eq!(plan["command"], "pull");
    assert_eq!(plan["ok"], true);
    assert_eq!(plan["data"]["requested_mode"], "FULL");
    assert_eq!(plan["data"]["mode"], "FULL");
    assert_eq!(plan["data"]["source_set"], "main");
    assert_eq!(plan["data"]["extension"], "main");
    assert_eq!(plan["data"]["provider_dispatched"], false);
    assert!(plan["data"]["mode_reason"].is_null());
    let target_path = &plan["data"]["target_path"];
    assert!(Path::new(target_path.as_str().unwrap()).is_absolute());
    assert_reported_path(target_path, &project.sources);
    let ordinary = project.native(&[
        "pull",
        "main",
        "--force",
        "--dry-run",
        "--extension",
        "main",
    ]);
    assert_eq!(target_path, &ordinary["data"]["target_path"]);
    assert!(plan["data"]["losses"].is_null());
    let text = project
        .command()
        .args(["pull", "main", "--force", "--snapshot-only", "--dry-run"])
        .output()
        .expect("run text snapshot preview");
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("would export source set 'main'"), "{text}");
    assert!(
        !text.contains("output:") && !text.contains("[warning]"),
        "{text}"
    );
    assert_eq!(snapshot(&project.sources), sources);
    assert!(!project.work.exists());
    assert!(!project.local().exists());
    assert!(project.calls().is_empty());
    assert!(project.owner().is_none());
}

#[test]
fn a_project_root_snapshot_uses_a_sibling_stage_without_replacing_the_project() {
    let mut project = Project::new("designer", false);
    let recipe = fs::read_to_string(&project.config).unwrap();
    let mut recipe: serde_yaml::Value = serde_yaml::from_str(&recipe).unwrap();
    let overlay = project.config.with_file_name("v8project.local.yaml");
    fs::rename(overlay, project.sources.join("v8project.local.yaml")).unwrap();
    fs::remove_file(&project.config).unwrap();
    project.config = project.sources.join("v8project.yaml");
    project.work = project.sources.join("work");
    recipe["source-set"][0]["path"] = serde_yaml::to_value(".").unwrap();
    recipe["workPath"] = serde_yaml::to_value(&project.work).unwrap();
    fs::write(&project.config, serde_yaml::to_string(&recipe).unwrap()).unwrap();

    let plan = project.native(&["pull", "main", "--force", "--snapshot-only", "--dry-run"]);
    assert_reported_path(&plan["data"]["target_path"], &project.sources);
    assert!(project.calls().is_empty());
    assert!(!project.local().exists());
    assert!(!project.work.exists());

    let inner_stage = project.sources.join("stage-inside-sources");
    fs::create_dir(&inner_stage).unwrap();
    let mut inside = project.command();
    inside
        .args([
            "pull",
            "main",
            "--force",
            "--snapshot-only",
            "--publication-stdio",
        ])
        .arg(&inner_stage);
    let (_, terminal) = Session::start(&mut inside).finish();
    assert_eq!(
        terminal["result"]["error"]["code"], "invalid_argument",
        "{terminal}"
    );
    assert!(terminal["result"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("must not overlap"));
    assert!(project.calls().is_empty());

    let mut ordinary = project.command();
    ordinary
        .args([
            "pull",
            "main",
            "--force",
            "--dry-run",
            "--publication-stdio",
        ])
        .arg(&project.stage);
    let (_, ordinary) = Session::start(&mut ordinary).finish();
    assert_eq!(
        ordinary["result"]["error"]["code"], "invalid_argument",
        "{ordinary}"
    );
    assert!(ordinary["result"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("must not contain workPath or localPath"));
    assert!(project.calls().is_empty());

    let configs = [
        project.config.clone(),
        project.config.with_file_name("v8project.local.yaml"),
    ];
    let recipes = configs.clone().map(|path| fs::read(path).unwrap());
    let mut session = Session::start(project.snapshot_command().arg("--prepare-merge-baseline"));
    let ready = project.snapshot_ready(&mut session);
    let receipt = ready["merge_baseline"]["id"]
        .as_str()
        .expect("merge baseline receipt");
    session.decide(&ready, "rejected");
    let (status, terminal) = session.finish();
    assert_eq!(status.code(), Some(2), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert!(project.stage.join("Module.bsl").is_file());
    assert!(!project.stage.join("ConfigDumpInfo.xml").exists());
    assert_eq!(configs.map(|path| fs::read(path).unwrap()), recipes);
    assert_eq!(
        fs::read(project.sources.join("before.txt")).unwrap(),
        b"original local sources"
    );
    assert_eq!(
        project.native(&["pull", "main", "--check-merge-baseline", receipt])["data"]["baseline"],
        "ready"
    );
    assert!(project.baseline().is_empty());
    assert!(!project
        .sources
        .parent()
        .unwrap()
        .join(".ib.v8-runner.owners.json")
        .exists());
}

#[test]
fn a_named_cluster_snapshot_uses_designer_and_leaves_published_memory_alone() {
    let project = Project::new("designer", false);
    let local_recipe = project.config.with_file_name("v8project.local.yaml");
    fs::write(
        &local_recipe,
        "infobases:\n  origin:\n    connection: 'Srvr=example.invalid;Ref=demo'\n",
    )
    .unwrap();
    let mut yaml: Value = serde_yaml::from_slice(&fs::read(&project.config).unwrap()).unwrap();
    yaml["providers"]["pull"] = json!("agent");
    fs::write(&project.config, serde_yaml::to_string(&yaml).unwrap()).unwrap();
    let recipe = fs::read(&project.config).unwrap();
    let overlay = fs::read(&local_recipe).unwrap();
    let sources = snapshot(&project.sources);
    let memory = project.baseline();
    let preview = [
        "pull",
        "main",
        "--force",
        "--dry-run",
        "--snapshot-only",
        "--snapshot-platform-from-sources",
    ];
    for _ in 0..2 {
        let result = project.native(&preview);
        assert_eq!(result["command"], "pull");
        assert_reported_path(&result["data"]["target_path"], &project.sources);
        assert!(
            result["data"]["message"]
                .as_str()
                .unwrap()
                .contains("platform configuration lock during export"),
            "{result}"
        );
        assert!(!project.work.exists());
        assert!(project.calls().is_empty());
    }

    let mut refusal = Session::start(&mut project.snapshot_command());
    let selected = project.selected(&mut refusal);
    refusal.decide(&selected, "reject");
    let (_, terminal) = refusal.finish();
    assert_eq!(terminal["publication"], "not_published");
    assert!(project.calls().is_empty());
    let mut session = Session::start(&mut project.snapshot_command());
    let selected = project.selected(&mut session);
    session.decide(&selected, "continue");
    let ready = project.ready_frame(&mut session, &selected);
    assert!(ready.get("merge_baseline").is_none(), "{ready}");
    session.decide(&ready, "rejected");
    let (status, terminal) = session.finish();
    assert_eq!(status.code(), Some(2), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    let calls = String::from_utf8(project.calls()).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.contains("/DumpConfigToFiles"), "{calls}");
    assert!(project.stage.join("Configuration.xml").is_file());
    assert!(!project.stage.join("ConfigDumpInfo.xml").exists());
    assert_eq!(fs::read(&project.config).unwrap(), recipe);
    assert_eq!(fs::read(&local_recipe).unwrap(), overlay);
    assert_eq!(snapshot(&project.sources), sources);
    assert_eq!(project.baseline(), memory);
    assert_eq!(project.owner(), None);
}

#[test]
fn snapshots_refuse_ambiguous_targets_before_selecting_an_executor() {
    for connection in [
        "/F ib /DisableStartupDialogs",
        r"/S example.invalid\demo /DisableStartupDialogs",
        "File=ib;File=other-ib",
        "File=ib;Usr=snapshot-reader;Pwd=fake-password",
        "File=ib;Locale=ru_RU",
        "Srvr=example.invalid;Ref=demo;Ref=other-base",
    ] {
        let project = Project::new("designer", false);
        fs::write(
            project.config.with_file_name("v8project.local.yaml"),
            serde_yaml::to_string(&json!({"infobases": {"origin": {"connection": connection}}}))
                .unwrap(),
        )
        .unwrap();
        let (status, terminal) = Session::start(&mut project.snapshot_command()).finish();
        assert_eq!(status.code(), Some(2), "{terminal}");
        assert_eq!(
            terminal["result"]["error"]["code"], "invalid_argument",
            "{terminal}"
        );
        assert!(
            terminal["result"]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("one unambiguous"),
            "{terminal}"
        );
        assert!(project.calls().is_empty());
        assert!(!project.work.exists());
        assert!(snapshot(&project.stage).is_empty());
    }
}

#[test]
fn a_cluster_merge_baseline_is_refused_before_source_resolution_or_platform() {
    let project = Project::new("designer", false);
    fs::write(
        project.config.with_file_name("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: 'Srvr=example.invalid;Ref=demo'\n",
    )
    .unwrap();
    fs::rename(&project.sources, project.sources.with_extension("missing")).unwrap();

    let mut command = project.snapshot_command();
    command.arg("--prepare-merge-baseline");
    let (status, terminal) = Session::start(&mut command).finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    let error = &terminal["result"]["error"];
    assert_eq!(error["code"], "invalid_argument");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("a merge baseline"),
        "{error}"
    );
    assert!(project.calls().is_empty());
    assert!(!project.work.exists());
    assert!(!project.local().exists());
    assert!(snapshot(&project.stage).is_empty());
}

#[test]
fn snapshot_only_preview_and_live_refuse_unsupported_bases_before_sources() {
    for unsupported in ["standalone", "ad hoc"] {
        let project = Project::new("designer", false);
        fs::rename(&project.sources, project.sources.with_extension("missing")).unwrap();
        if unsupported != "ad hoc" {
            let mut origin = json!({"connection": "Srvr=example.invalid;Ref=demo"});
            if unsupported == "standalone" {
                origin["standalone"] = json!({});
            }
            fs::write(
                project.config.with_file_name("v8project.local.yaml"),
                serde_yaml::to_string(&json!({"infobases": {"origin": origin}})).unwrap(),
            )
            .unwrap();
        }
        let ad_hoc = format!("File={}", project.config.with_file_name("ib").display());
        let mut preview = project.command();
        preview.args([
            "--json-message",
            "pull",
            "main",
            "--force",
            "--snapshot-only",
            "--dry-run",
        ]);
        let mut live = project.snapshot_command();
        if unsupported == "ad hoc" {
            preview.args(["--infobase", &ad_hoc]);
            live.args(["--infobase", &ad_hoc]);
        }
        let preview = preview.output().expect("run snapshot preview");
        let envelope: Value = serde_json::from_slice(&preview.stdout).expect("ordinary envelope");
        let (status, terminal) = Session::start(&mut live).finish();
        assert!(!preview.status.success(), "{envelope}");
        assert!(!status.success(), "{terminal}");
        let error = &envelope["error"];
        assert_eq!(error, &terminal["result"]["error"]);
        assert_eq!(error["code"], "invalid_argument");
        assert!(
            error["message"].as_str().unwrap().contains(unsupported),
            "{error}"
        );
        assert_eq!(terminal["publication"], "not_published");
        assert_eq!(terminal["memory"], "unchanged");
        assert!(!project.work.exists());
        assert!(!project.local().exists());
        assert!(project.calls().is_empty());
        assert!(snapshot(&project.stage).is_empty());
    }
}

#[test]
fn snapshot_only_live_requires_a_stage() {
    let project = Project::new("designer", false);
    let output = project
        .command()
        .args([
            "--json-message",
            "pull",
            "main",
            "--force",
            "--snapshot-only",
        ])
        .output()
        .expect("run snapshot without stage");
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("ordinary envelope");
    assert!(!output.status.success(), "{envelope}");
    assert_eq!(envelope["error"]["code"], "invalid_argument");
    assert!(envelope["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--publication-stdio"));
    assert!(!project.work.exists());
    assert!(project.calls().is_empty());
}

#[test]
fn snapshot_only_refuses_an_ad_hoc_base_before_workspace_preparation() {
    let project = Project::new("designer", false);
    let (status, terminal) = Session::start(project.snapshot_command().arg("--infobase").arg(
        format!("File={}", project.config.with_file_name("ib").display()),
    ))
    .finish();
    assert!(!status.success(), "{terminal}");
    assert!(terminal["result"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("an ad hoc connection is unsupported"));
    assert!(!project.work.exists());
    assert!(!project.local().exists());
    assert!(project.calls().is_empty());
    assert!(project.owner().is_none());
}

#[test]
fn snapshot_only_refuses_a_mismatched_extension_before_workspace_preparation() {
    let project = Project::new("designer", true);
    let (status, terminal) =
        Session::start(project.snapshot_command().args(["--extension", "other"])).finish();
    assert!(!status.success(), "{terminal}");
    assert!(terminal["result"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("does not match --extension"));
    assert!(!project.work.exists());
    assert!(!project.local().exists());
    assert!(project.calls().is_empty());
    assert!(project.owner().is_none());
}

#[cfg(unix)]
#[test]
fn snapshot_only_refuses_a_stage_redirected_during_authorization() {
    let project = Project::new("designer", false);
    let sources = snapshot(&project.sources);
    let mut session = Session::start(&mut project.snapshot_command());
    let selected = project.selected_provider(&mut session, "ibcmd");
    fs::rename(&project.stage, project.stage.with_extension("original")).unwrap();
    std::os::unix::fs::symlink(&project.sources, &project.stage).unwrap();
    session.decide(&selected, "continue");
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert!(terminal["result"]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("snapshot stage changed"));
    assert!(project.calls().is_empty());
    assert_eq!(snapshot(&project.sources), sources);
    assert!(project.owner().is_none());
    assert!(project.baseline().is_empty());
}

#[test]
fn snapshot_only_platform_failure_preserves_owner_and_memory() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let owner = project.owner();
    let baseline = project.baseline();
    let mut session = Session::start(
        project
            .snapshot_command()
            .env("V8_RUNNER_FAKE_PLATFORM_FAIL_DUMP", "1"),
    );
    let selected = project.selected_provider(&mut session, "ibcmd");
    session.decide(&selected, "continue");
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert!(String::from_utf8_lossy(&project.calls()).contains("\"export\""));
    assert_eq!(
        terminal["result"]["error"]["code"], "platform_failure",
        "{terminal}"
    );
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert_eq!(project.owner(), owner);
    assert_eq!(project.baseline(), baseline);
}

#[cfg(unix)]
#[test]
fn snapshot_only_cancellation_at_ready_preserves_owner_and_memory() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let owner = project.owner();
    let baseline = project.baseline();
    let mut session = Session::start(&mut project.snapshot_command());
    project.snapshot_ready(&mut session);
    let tree = snapshot(&project.stage);
    // SAFETY: this session owns the live CLI process.
    assert_eq!(
        unsafe { libc::kill(session.child.id() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(
        terminal["result"]["error"]["code"], "cancelled",
        "{terminal}"
    );
    assert_eq!(terminal["publication"], "unknown");
    assert_eq!(terminal["memory"], "unchanged");
    assert_eq!(snapshot(&project.stage), tree);
    assert_eq!(project.owner(), owner);
    assert_eq!(project.baseline(), baseline);
}

#[test]
fn snapshot_only_eof_after_ready_leaves_publication_unknown() {
    assert_snapshot_only_unconfirmed_after_ready(Session::close_input);
}

#[test]
fn snapshot_only_malformed_reply_after_ready_leaves_publication_unknown() {
    assert_snapshot_only_unconfirmed_after_ready(|session| {
        session.raw(b"{invalid\n").expect("send malformed reply");
    });
}

fn assert_snapshot_only_unconfirmed_after_ready(reply: impl FnOnce(&mut Session)) {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let owner = project.owner();
    let baseline = project.baseline();
    let sources = snapshot(&project.sources);
    let mut session = Session::start(&mut project.snapshot_command());
    project.snapshot_ready(&mut session);
    let tree = snapshot(&project.stage);
    reply(&mut session);
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "unknown");
    assert_eq!(terminal["memory"], "unchanged");
    assert_eq!(snapshot(&project.stage), tree);
    assert_eq!(snapshot(&project.sources), sources);
    assert_eq!(project.owner(), owner);
    assert_eq!(project.baseline(), baseline);
}

#[test]
fn accepted_external_full_pull_remembers_the_original_source_for_the_next_push() {
    for provider in ["designer", "ibcmd"] {
        for extension in [false, true] {
            let project = Project::new(provider, extension);
            project.seed_baseline();
            fs::write(
                project.sources.join("local.bsl"),
                "replace only after acceptance",
            )
            .unwrap();
            let config = fs::read(&project.config).unwrap();
            let baseline = project.baseline();
            let gate = TcpListener::bind("127.0.0.1:0").expect("own dump-writer gate");
            gate.set_nonblocking(true).expect("bounded gate accept");
            let mut session = Session::start(
                project
                    .command()
                    .env(
                        "V8_RUNNER_FAKE_PLATFORM_DUMP_GATE",
                        gate.local_addr().unwrap().to_string(),
                    )
                    .args(["pull", "main", "--force", "--publication-stdio"])
                    .arg(&project.stage),
            );
            // Arm before Continue: any Ready before retaining the held writer is a failure.
            *session.writer_ready.lock().unwrap() = WriterReadyCheck::Waiting;
            let selected = project.selected(&mut session);
            session.decide(&selected, "continue");
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut writer_gate = loop {
                match gate.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "dump writer never reached its gate"
                        );
                        assert!(
                            session.child.try_wait().unwrap().is_none(),
                            "CLI exited before dump gate"
                        );
                        let before_gate = session.frames.try_recv();
                        assert!(
                            matches!(&before_gate, Err(mpsc::TryRecvError::Empty)),
                            "CLI produced a frame or EOF before dump gate: {before_gate:?}"
                        );
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept own writer gate: {error}"),
                }
            };
            // Winsock may inherit nonblocking mode from the listener.
            writer_gate
                .set_nonblocking(false)
                .expect("blocking writer gate");
            writer_gate
                .set_read_timeout(Some(Duration::from_secs(30)))
                .unwrap();
            writer_gate
                .set_write_timeout(Some(Duration::from_secs(30)))
                .unwrap();
            let mut pid = [0; 4];
            writer_gate
                .read_exact(&mut pid)
                .expect("held writing process PID");
            let pid = u32::from_le_bytes(pid);
            assert_ne!(
                pid,
                session.child.id(),
                "writer must be the dispatched platform"
            );
            let writer = WriterExit::retain(pid).expect("retain held writer's native exit event");
            assert!(
                !writer.exited().unwrap(),
                "fixture writer must still be held alive"
            );
            *session.writer_ready.lock().unwrap() = WriterReadyCheck::Watching(writer);
            // Keep the finite writer held while the real reader can observe an
            // illegal Ready. This bounded observation is not an emission-time proof.
            let held_frame = session.frames.recv_timeout(Duration::from_secs(2));
            assert!(
                matches!(&held_frame, Err(mpsc::RecvTimeoutError::Timeout)),
                "CLI produced Ready, terminal or EOF while the dump writer was held: {held_frame:?}"
            );
            {
                let check = session.writer_ready.lock().unwrap();
                match &*check {
                    WriterReadyCheck::Watching(writer) => assert!(
                        !writer.exited().unwrap(),
                        "finite dump writer exited before its gate was released"
                    ),
                    WriterReadyCheck::Disabled | WriterReadyCheck::Waiting => {
                        panic!("held writer observer changed before gate release");
                    }
                }
            }
            writer_gate
                .write_all(&[1])
                .expect("release finite dump writer");
            drop(writer_gate);
            // The stdout reader checks native exit BEFORE enqueueing this Ready.
            let ready = project.prepared(&mut session, &selected);
            assert!(
                session.child.try_wait().unwrap().is_none(),
                "coordinator must stay alive to receive Published"
            );
            let before_publication = session.frames.try_recv();
            assert!(
                matches!(&before_publication, Err(mpsc::TryRecvError::Empty)),
                "coordinator sent a terminal frame or EOF before Published: {before_publication:?}"
            );
            assert_eq!(project.baseline(), baseline);
            assert!(project.sources.join("local.bsl").is_file());
            let calls = project.calls();
            project.publish();
            session.decide(&ready, "published");
            session.close_input();
            let (status, terminal) = session.finish();
            assert!(
                status.success(),
                "{provider} extension={extension}: {terminal}"
            );
            assert_eq!(terminal["publication"], "published");
            assert_eq!(terminal["memory"], "saved");
            assert_eq!(terminal["result"]["ok"], true);
            assert_reported_path(&terminal["result"]["data"]["target_path"], &project.sources);
            // `ready` отдаёт вызывающему операнд публикации как есть, а конверт в `result` —
            // обычный ответ команды: путь в нём без приставки.
            #[cfg(windows)]
            {
                let stage = ready["stage_path"].as_str().expect("stage path");
                assert!(stage.starts_with(r"\\?\"), "{ready}");
                assert!(!terminal.to_string().contains(r"\\\\?\\"), "{terminal}");
            }
            // Замену делает вызывающий, но ответ называет уничтоженное, как и своя замена.
            let losses = &terminal["result"]["data"]["losses"];
            assert!(losses["count"].as_u64() >= Some(1), "{terminal}");
            assert!(
                terminal["result"]["data"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("discarded on request")),
                "{terminal}"
            );
            assert!(
                losses["named"]
                    .as_array()
                    .is_some_and(|named| named.iter().any(|path| path
                        .as_str()
                        .is_some_and(|path| path.ends_with("local.bsl")))),
                "{provider} extension={extension}: {terminal}"
            );
            assert_eq!(
                project.calls(),
                calls,
                "platform ran after Published acknowledgement"
            );
            assert!(!project.sources.join("local.bsl").exists());
            assert_eq!(fs::read(&project.config).unwrap(), config);
            let push = project.native(&["push", "main"]);
            let steps = push["data"]["steps"].as_array().expect("push steps");
            assert!(!steps.is_empty(), "{push}");
            assert!(steps.iter().all(|step| step["mode"] == "skipped"), "{push}");
            assert_eq!(
                project.calls(),
                calls,
                "unchanged push dispatched a provider"
            );
        }
    }
}

#[test]
fn invalid_decisions_after_ready_are_unknown_and_do_not_commit_memory() {
    for defect in [
        "nonce",
        "version",
        "phase",
        "unknown_field",
        "malformed",
        "oversize",
        "eof",
    ] {
        let project = Project::new("designer", false);
        project.seed_baseline();
        let before = snapshot(&project.sources);
        let baseline = project.baseline();
        let mut session = project.start();
        let ready = project.ready(&mut session);
        let mut decision = json!({
            "version": 1, "nonce": ready["nonce"], "phase": "ready", "decision": "published"
        });
        match defect {
            "nonce" => {
                let mut foreign = ready["nonce"].as_str().unwrap().to_owned();
                let replacement = if foreign.starts_with('0') { "1" } else { "0" };
                foreign.replace_range(..1, replacement);
                decision["nonce"] = json!(foreign);
            }
            "version" => decision["version"] = json!(2),
            "phase" => decision["phase"] = json!("selected"),
            "unknown_field" => decision["unexpected"] = json!(true),
            "malformed" => {
                let _ = session.raw(b"{invalid\n");
            }
            "oversize" => {
                let _ = session.raw(&vec![b'x'; 2 * 1024 * 1024]);
            }
            "eof" => session.close_input(),
            _ => unreachable!(),
        }
        if !matches!(defect, "malformed" | "oversize" | "eof") {
            session.send(&decision);
        }
        session.close_input();
        let (status, terminal) = session.finish();
        assert!(!status.success(), "{defect}: {terminal}");
        assert_eq!(terminal["publication"], "unknown", "{defect}: {terminal}");
        assert_eq!(terminal["memory"], "unchanged", "{defect}: {terminal}");
        assert_eq!(snapshot(&project.sources), before, "{defect}");
        assert_eq!(project.baseline(), baseline, "{defect}");
    }
}

#[test]
fn eof_after_the_callers_publication_keeps_its_fact_and_does_not_fabricate_memory() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    fs::write(project.sources.join("local.bsl"), "old sources").unwrap();
    let baseline = project.baseline();
    let mut session = project.start();
    project.ready(&mut session);
    project.publish();
    let published = snapshot(&project.sources);
    session.close_input();
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "unknown");
    assert_eq!(terminal["memory"], "unchanged");
    assert_eq!(snapshot(&project.sources), published);
    assert!(!project.sources.join("local.bsl").exists());
    assert_eq!(project.baseline(), baseline);
}

#[test]
fn a_handed_off_stage_name_replacement_is_not_deleted_after_losing_the_caller() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let before = snapshot(&project.sources);
    let baseline = project.baseline();
    let mut session = project.start();
    project.ready(&mut session);
    let retained = project.stage.with_file_name("caller-retained-stage");
    fs::rename(&project.stage, &retained).unwrap();
    fs::create_dir(&project.stage).unwrap();
    fs::write(
        project.stage.join("foreign.txt"),
        "belongs to another owner",
    )
    .unwrap();
    session.close_input();
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "unknown");
    assert_eq!(
        fs::read(project.stage.join("foreign.txt")).unwrap(),
        b"belongs to another owner"
    );
    assert!(retained.join("Configuration.xml").is_file());
    assert_eq!(snapshot(&project.sources), before);
    assert_eq!(project.baseline(), baseline);
}

fn nested_target_project() -> Project {
    let mut project = Project::new("designer", false);
    let root = project.config.parent().unwrap().to_path_buf();
    project.sources = root.join("not-created/nested/sources");
    let mut config: serde_yaml::Value =
        serde_yaml::from_slice(&fs::read(&project.config).unwrap()).unwrap();
    config["source-set"][0]["path"] =
        serde_yaml::Value::String("not-created/nested/sources".into());
    fs::write(&project.config, serde_yaml::to_string(&config).unwrap()).unwrap();
    project
}

fn assert_no_sync_baseline(project: &Project) {
    let memory = project.local().join("infobases/origin");
    for name in ["hashes", "generation.json", "dump-info"] {
        assert!(
            !memory.join(name).exists(),
            "unpublished export wrote {name}"
        );
    }
}

#[test]
fn an_external_apply_without_a_target_parent_refuses_before_platform_or_memory_writes() {
    let project = nested_target_project();
    let root = project.config.parent().unwrap();
    let sources = snapshot(&root.join("sources"));
    let mut session = project.start();
    let selected = project.selected(&mut session);
    let baseline = project.baseline();
    assert_no_sync_baseline(&project);
    assert!(!root.join("not-created").exists());
    session.decide(&selected, "continue");
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(terminal["memory"], "unchanged");
    assert_eq!(
        terminal["result"]["error"]["code"], "invalid_argument",
        "{terminal}"
    );
    assert!(
        !root.join("not-created").exists(),
        "refused apply created public ancestors"
    );
    assert!(
        project.calls().is_empty(),
        "refused apply dispatched its platform"
    );
    assert!(snapshot(&project.stage).is_empty());
    assert_no_sync_baseline(&project);
    assert_eq!(project.baseline(), baseline);
    assert_eq!(snapshot(&root.join("sources")), sources);
}

#[test]
fn the_caller_may_create_target_parents_between_executor_selection_and_authorization() {
    let project = nested_target_project();
    let mut session = project.start();
    let selected = project.selected(&mut session);
    let baseline = project.baseline();
    assert_no_sync_baseline(&project);
    assert!(
        !project.sources.parent().unwrap().exists(),
        "selection created source ancestors"
    );
    fs::create_dir_all(project.sources.parent().unwrap()).unwrap();
    session.decide(&selected, "continue");
    let ready = project.prepared(&mut session, &selected);
    assert!(
        !project.sources.exists(),
        "export published before the caller decision"
    );
    assert_no_sync_baseline(&project);
    assert_eq!(
        project.baseline(),
        baseline,
        "memory changed before publication"
    );
    fs::rename(&project.stage, &project.sources).unwrap();
    session.decide(&ready, "published");
    let (status, terminal) = session.finish();
    assert!(status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "published");
    assert_eq!(terminal["memory"], "saved");
    let push = project.native(&["push", "main"]);
    assert!(
        push["data"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| step["mode"] == "skipped"),
        "{push}"
    );
}

#[test]
fn external_preview_authorizes_the_executor_and_leaves_sources_stage_and_work_unchanged() {
    for nested in [false, true] {
        let project = if nested {
            nested_target_project()
        } else {
            Project::new("designer", false)
        };
        let before = snapshot(&project.sources);
        let original = snapshot(&project.config.parent().unwrap().join("sources"));
        let mut session = Session::start(
            project
                .command()
                .args([
                    "pull",
                    "main",
                    "--force",
                    "--dry-run",
                    "--publication-stdio",
                ])
                .arg(&project.stage),
        );
        let selected = session.next("selected");
        session.decide(&selected, "continue");
        let (status, terminal) = session.finish();
        assert!(status.success(), "{terminal}");
        assert_eq!(terminal["publication"], "not_published");
        assert_eq!(terminal["memory"], "unchanged");
        assert_eq!(terminal["result"]["data"]["provider_dispatched"], false);
        assert!(project.calls().is_empty());
        assert!(!project.work.exists());
        assert_eq!(snapshot(&project.sources), before);
        assert_eq!(
            snapshot(&project.config.parent().unwrap().join("sources")),
            original
        );
        assert!(snapshot(&project.stage).is_empty());
        if nested {
            assert!(
                !project.sources.parent().unwrap().exists(),
                "preview created source ancestors"
            );
        }
    }
}

#[test]
fn the_workspace_lock_is_held_while_waiting_for_both_caller_decisions() {
    for after_ready in [false, true] {
        let project = Project::new("designer", false);
        project.seed_baseline();
        let mut session = project.start();
        let frame = if after_ready {
            project.ready(&mut session)
        } else {
            session.next("selected")
        };
        let calls = project.calls();
        let contender = project
            .command()
            .args(["--json-message", "push", "main"])
            .output()
            .expect("run contending command");
        assert!(
            !contender.status.success(),
            "contender entered a held workspace"
        );
        let rejection: Value =
            serde_json::from_slice(&contender.stdout).expect("contender envelope");
        assert_eq!(rejection["error"]["code"], "workspace_busy", "{rejection}");
        assert_eq!(
            project.calls(),
            calls,
            "contender dispatched while publisher held the workspace"
        );
        session.decide(&frame, if after_ready { "rejected" } else { "reject" });
        session.finish();
    }
}

#[test]
fn native_full_ibcmd_pull_checks_generation_once_after_export_even_without_an_answer() {
    let before = "2".repeat(40);
    let changed = "3".repeat(40);
    for after in [before.as_str(), changed.as_str(), ""] {
        let project = Project::new("ibcmd", false);
        project.seed_baseline();
        let old = project.generation();
        let pulled = project
            .command()
            .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", &before)
            .env("V8_RUNNER_FAKE_PLATFORM_GENERATION_AFTER_DUMP", after)
            .args(["--json-message", "pull", "main", "--force"])
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&pulled.stdout).unwrap();
        assert!(pulled.status.success(), "{reply}");
        let calls = fs::read_to_string(&project.calls).unwrap();
        let (first, last) = calls
            .split_once(r#""config", "export""#)
            .expect("full export");
        assert_eq!(first.matches(r#""generation-id""#).count(), 1, "{calls}");
        assert_eq!(last.matches(r#""generation-id""#).count(), 1, "{calls}");
        assert!(!last.contains(r#""config", "export""#), "{calls}");
        if after.is_empty() {
            assert_eq!(project.generation(), old);
            continue;
        }
        assert_eq!(project.generation()["token"], before);
        assert_eq!(
            reply["data"]["message"]
                .to_string()
                .contains("was changed while"),
            after == changed,
            "{reply}"
        );
        if after == changed {
            fs::write(project.sources.join("Module.bsl"), "local edit").unwrap();
            let pushed = project
                .command()
                .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", after)
                .args(["--json-message", "push", "main"])
                .output()
                .unwrap();
            let error: Value = serde_json::from_slice(&pushed.stdout).unwrap();
            assert_eq!(error["error"]["code"], "non_fast_forward", "{error}");
        }
    }
}

#[test]
fn ordinary_external_publication_records_the_generation_before_a_concurrent_change() {
    for provider in ["designer", "ibcmd"] {
        let project = Project::new(provider, false);
        let mut command = project.command();
        command
            .env(
                "V8_RUNNER_FAKE_PLATFORM_GENERATION_AFTER_DUMP",
                "2".repeat(40),
            )
            .args(["pull", "main", "--force", "--publication-stdio"])
            .arg(&project.stage);
        let mut session = Session::start(&mut command);
        let ready = project.ready(&mut session);
        project.publish();
        session.decide(&ready, "published");
        let (status, terminal) = session.finish();
        assert!(status.success(), "{terminal}");
        assert_eq!(terminal["publication"], "published");
        assert_eq!(terminal["memory"], "not_saved");
        assert_eq!(project.generation()["token"], "1".repeat(40));
        assert!(
            terminal["result"]["data"]["message"]
                .to_string()
                .contains("was changed while"),
            "{terminal}"
        );
    }
}

fn push_after_edit(project: &Project, generations: &[&str]) -> Command {
    project.seed_baseline();
    assert_eq!(project.generation()["token"], "1".repeat(40));
    fs::write(
        project.sources.join("Module.bsl"),
        "Procedure Changed()\nEndProcedure\n",
    )
    .unwrap();
    let mut command = project.command();
    command.args(["--json-message", "push", "main"]).env(
        "V8_RUNNER_FAKE_PLATFORM_GENERATIONS_AFTER_LOAD",
        generations.join(","),
    );
    command
}

fn assert_push_calls(project: &Project, expected: &[&str]) {
    let calls = fs::read_to_string(&project.calls).unwrap();
    let operations: Vec<_> = calls
        .lines()
        .filter_map(|line| {
            if line.contains("/GetConfigGenerationID") || line.contains(r#""generation-id""#) {
                Some("read")
            } else if line.contains("/LoadConfigFromFiles")
                || line.contains(r#""config", "import""#)
            {
                Some("load")
            } else if line.contains("/UpdateDBCfg") || line.contains(r#""config", "apply""#) {
                Some("apply")
            } else {
                None
            }
        })
        .collect();
    assert_eq!(operations, expected, "{}: {calls}", project.provider);
}

#[test]
fn a_push_applies_once_when_the_loaded_generation_matches_or_a_read_is_missing() {
    let loaded = "2".repeat(40);
    let applied = "4".repeat(40);
    for provider in ["designer", "ibcmd"] {
        let loaded = loaded.as_str();
        for pair in [[loaded, loaded], ["", loaded], [loaded, ""]] {
            let project = Project::new(provider, false);
            let output = push_after_edit(&project, &[pair[0], pair[1], &applied])
                .output()
                .unwrap();
            let result: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(output.status.success(), "{provider} {pair:?}: {result}");
            assert_eq!(result["data"]["steps"][0]["applied"], true, "{result}");
            assert_push_calls(&project, &["read", "load", "read", "read", "apply", "read"]);
            let record = project.generation();
            assert_eq!(record["token"], applied, "{record}");
            assert!(record.get("applied").is_none(), "{record}");
        }
    }
}

#[test]
fn a_push_keeps_its_load_unapplied_when_the_generation_changes_before_apply() {
    let loaded = "2".repeat(40);
    let foreign = "3".repeat(40);
    for provider in ["designer", "ibcmd"] {
        let project = Project::new(provider, false);
        let output = push_after_edit(&project, &[&loaded, &foreign])
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            output.status.code(),
            Some(3),
            "{provider}: {result}\nplatform calls: {:#?}\nstderr: {}",
            fs::read_to_string(&project.calls),
            String::from_utf8_lossy(&output.stderr),
        );
        assert_push_calls(&project, &["read", "load", "read", "read"]);
        let step = &result["data"]["steps"][0];
        assert_eq!(step["ok"], false, "{result}");
        assert_eq!(step["applied"], false, "{result}");
        let error = &result["error"];
        assert_eq!(error["code"], "non_fast_forward", "{result}");
        assert_eq!(error["local_generation"], loaded, "{result}");
        assert_eq!(error["base_generation"], foreign, "{result}");
        let message = error["message"].as_str().unwrap();
        for part in ["loaded", "generation", "not applied", &loaded, &foreign] {
            assert!(message.contains(part), "{result}");
        }
        assert_eq!(error["next"]["command"], "pull", "{result}");
        assert_eq!(error["next"]["source_set"], "main", "{result}");
        assert!(!result.to_string().contains("apply main"), "{result}");
        let record = project.generation();
        assert_eq!(record["token"], loaded, "{record}");
        assert_eq!(record["after"], "build", "{record}");
        assert_eq!(record["applied"], false, "{record}");

        fs::write(&project.calls, "").unwrap();
        let retry = project
            .command()
            .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", &foreign)
            .args(["--json-message", "push", "main"])
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&retry.stdout).unwrap();
        assert!(retry.status.success(), "{result}");
        let step = &result["data"]["steps"][0];
        assert_eq!(step["mode"], "skipped", "{result}");
        assert_eq!(step["applied"], false, "{result}");
        assert_push_calls(&project, &["read"]);
        assert_eq!(project.generation(), record);
    }
}

#[test]
fn a_push_without_apply_reads_the_loaded_generation_once() {
    let loaded = "2".repeat(40);
    for provider in ["designer", "ibcmd"] {
        let project = Project::new(provider, false);
        let output = push_after_edit(&project, &[&loaded])
            .arg("--no-apply")
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{provider}: {result}");
        assert_eq!(result["data"]["steps"][0]["applied"], false, "{result}");
        assert_push_calls(&project, &["read", "load", "read"]);
        let record = project.generation();
        assert_eq!(record["token"], loaded, "{record}");
        assert_eq!(record["applied"], false, "{record}");
    }
}

#[test]
fn an_edit_after_publication_is_not_absorbed_into_the_prepared_baseline() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let mut session = project.start();
    let ready = project.ready(&mut session);
    // Опись в публикуемое дерево не попадает (#646): её запомнила память раннера.
    assert!(!project.stage.join("ConfigDumpInfo.xml").exists());
    let prepared_version = b"<ConfigDumpInfo version=\"2.20\"/>\n".to_vec();
    project.publish();
    let edited = b"Procedure UserEditedAfterPublication()\nEndProcedure\n";
    fs::write(project.sources.join("Module.bsl"), edited).unwrap();
    let edited_version = b"<ConfigDumpInfo version=\"2.20\"><UserEdit/></ConfigDumpInfo>\n";
    fs::write(project.sources.join("ConfigDumpInfo.xml"), edited_version).unwrap();
    session.decide(&ready, "published");
    let (status, terminal) = session.finish();
    assert!(status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "published");
    assert_eq!(terminal["memory"], "saved");
    assert_eq!(
        fs::read(project.sources.join("Module.bsl")).unwrap(),
        edited
    );
    assert_eq!(
        fs::read(project.sources.join("ConfigDumpInfo.xml")).unwrap(),
        edited_version
    );
    assert_eq!(
        fs::read(
            project
                .local()
                .join("infobases/origin/dump-info/main/ConfigDumpInfo.xml")
        )
        .unwrap(),
        prepared_version,
        "version memory absorbed an edit made after external publication"
    );
    let push = project.native(&["push", "main", "--dry-run"]);
    let steps = push["data"]["steps"]
        .as_array()
        .expect("planned push steps");
    assert!(
        steps.iter().any(|step| step["mode"] != "skipped"),
        "edit became baseline: {push}"
    );
}

#[test]
fn a_memory_write_failure_keeps_the_published_sources_and_names_the_unsaved_baseline() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    fs::write(project.sources.join("local.bsl"), "previous target").unwrap();
    let mut session = project.start();
    let ready = project.ready(&mut session);
    let memory = project.local().join("infobases/origin/hashes/main.redb");
    fs::rename(&memory, memory.with_file_name("retained-main.redb")).unwrap();
    fs::create_dir(&memory).unwrap();
    project.publish();
    session.decide(&ready, "published");
    let (status, terminal) = session.finish();
    assert!(status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "published");
    assert_eq!(terminal["memory"], "not_saved");
    assert_eq!(terminal["result"]["ok"], true);
    assert!(
        terminal["result"]["data"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "{terminal}"
    );
    assert!(!project.sources.join("local.bsl").exists());
    assert!(project.sources.join("Module.bsl").is_file());
}

#[cfg(unix)]
#[test]
fn cancellation_interrupts_stdin_wait_before_and_after_ready_without_committing_memory() {
    for after_ready in [false, true] {
        let project = Project::new("designer", false);
        project.seed_baseline();
        let before = snapshot(&project.sources);
        let baseline = project.baseline();
        let mut session = project.start();
        if after_ready {
            project.ready(&mut session);
        } else {
            session.next("selected");
        }
        // SAFETY: child.id() is the live process owned by this session; SIGTERM is its
        // documented operator cancellation signal. The stdin pipe deliberately stays open.
        assert_eq!(
            unsafe { libc::kill(session.child.id() as libc::pid_t, libc::SIGTERM) },
            0
        );
        let (status, terminal) = session.finish();
        assert!(!status.success(), "{terminal}");
        assert_eq!(
            terminal["publication"],
            if after_ready {
                "unknown"
            } else {
                "not_published"
            }
        );
        assert_eq!(terminal["memory"], "unchanged");
        assert_eq!(snapshot(&project.sources), before);
        assert_eq!(project.baseline(), baseline);
    }
}

/// Стадия внешней публикации не пересекается с каталогами раннера: стадия внутри `localPath` —
/// отказ до платформы, стадия и состояние раннера целы
/// (`INV.CHANGE-DETECTION.RUNNER-DIRECTORIES-ARE-NOT-SOURCES`).
#[test]
fn an_external_stage_inside_the_local_path_is_refused_before_the_platform() {
    let mut project = Project::new("designer", false);
    let root = project.config.parent().unwrap().to_path_buf();
    project.stage = root.join(".local").join("stage");
    fs::create_dir_all(&project.stage).expect("stage under localPath");
    let session = project.start();
    let (status, terminal) = session.finish();
    assert!(!status.success(), "{terminal}");
    assert_eq!(terminal["publication"], "not_published", "{terminal}");
    assert_eq!(
        terminal["result"]["error"]["code"], "invalid_argument",
        "{terminal}"
    );
    assert!(
        terminal.to_string().contains("localPath"),
        "the refusal names the runner directory: {terminal}"
    );
    assert!(project.calls().is_empty(), "the platform was not started");
    assert!(snapshot(&project.stage).is_empty());
}

#[test]
fn verbose_designer_times_the_selected_executor() {
    let project = Project::new("designer", false);
    let mut session = Session::start(
        project
            .command()
            .args(["-v", "pull", "main", "--force", "--publication-stdio"])
            .arg(&project.stage),
    );
    let ready = project.ready(&mut session);
    session.decide(&ready, "rejected");
    let (status, terminal, stderr) = session.finish_verbose();
    assert!(!status.success());
    assert_eq!(terminal["publication"], "not_published");
    let trace = String::from_utf8(stderr).unwrap();
    assert_eq!(trace.matches("[verbose] end=designer.export ").count(), 1);
}

#[test]
fn verbose_snapshot_times_platform_and_client_without_polluting_protocol() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let previous = project.baseline();
    let mut session = Session::start(
        project
            .snapshot_command()
            .args(["--prepare-merge-baseline", "--verbose"]),
    );
    let ready = project.snapshot_ready(&mut session);
    let id = ready["merge_baseline"]["id"].as_str().unwrap();
    session.decide(&ready, "rejected");
    let (status, terminal, stderr) = session.finish_verbose();
    assert_eq!(status.code(), Some(2));
    assert_eq!(terminal["publication"], "not_published");
    assert_eq!(project.baseline(), previous);
    let trace = String::from_utf8(stderr).unwrap();
    assert_eq!(trace.matches("[verbose] end=ibcmd.generation ").count(), 2);
    assert_eq!(trace.matches("[verbose] end=ibcmd.export ").count(), 1);
    assert!(trace.contains("[verbose] end=client.ready "));
    assert_eq!(trace.matches("[verbose] total_ms=").count(), 1);
    assert!(!trace.contains(project.stage.to_str().unwrap()));
    assert!(!trace.contains('\x1b'));

    let output = project
        .command()
        .args([
            "--json-message",
            "-v",
            "pull",
            "main",
            "--check-merge-baseline",
            id,
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["data"]["baseline"], "ready");
    let trace = String::from_utf8(output.stderr).unwrap();
    assert_eq!(trace.matches("[verbose] end=ibcmd.generation ").count(), 1);
    assert_eq!(trace.matches("[verbose] total_ms=").count(), 1);
}

#[test]
fn accepting_a_merge_baseline_preserves_outgoing_changes_and_refuses_a_moved_base() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let previous_baseline = project.baseline();
    let mut command = project.snapshot_command();
    command.arg("--prepare-merge-baseline");
    let mut session = Session::start(&mut command);
    let ready = project.snapshot_ready(&mut session);
    let id = ready["merge_baseline"]["id"]
        .as_str()
        .expect("merge receipt");
    assert_eq!(ready["merge_baseline"]["provider"], "ibcmd");
    assert_eq!(ready["merge_baseline"]["generation"], "1".repeat(40));
    session.decide(&ready, "rejected");
    session.finish();
    assert_eq!(project.baseline(), previous_baseline);

    assert!(merge_receipt_directory(&project, id)
        .join("baseline.json")
        .is_file());
    let temp = project.work.join("temp");
    if temp.exists() {
        fs::remove_dir_all(temp).unwrap();
    }

    // The caller owns the stage after ready. Updating it to the same local
    // merge bytes must not remove the outbound change against the original IB.
    fs::write(
        project.stage.join("Module.bsl"),
        "Procedure Merged()\nEndProcedure\n",
    )
    .unwrap();

    let checked = project.native(&["pull", "main", "--check-merge-baseline", id]);
    assert_eq!(checked["data"]["baseline"], "ready");
    assert_eq!(project.baseline(), previous_baseline);
    fs::write(
        project.sources.join("Module.bsl"),
        "Procedure Merged()\nEndProcedure\n",
    )
    .unwrap();

    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", "2".repeat(40))
        .args([
            "--json-message",
            "pull",
            "main",
            "--accept-merge-baseline",
            id,
        ])
        .output()
        .unwrap();
    let failure: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{failure}");
    assert_eq!(failure["error"]["code"], "non_fast_forward", "{failure}");
    assert_eq!(project.baseline(), previous_baseline);

    let accepted = project.native(&["pull", "main", "--accept-merge-baseline", id]);
    assert_eq!(accepted["data"]["baseline"], "accepted");
    let accepted_baseline = project.baseline();
    assert_eq!(
        project.native(&["pull", "main", "--accept-merge-baseline", id])["data"],
        accepted["data"]
    );
    assert_eq!(project.baseline(), accepted_baseline);
    assert!(fs::read_to_string(project.sources.join("Module.bsl"))
        .unwrap()
        .contains("Merged"));

    fs::write(&project.calls, "").unwrap();
    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", "2".repeat(40))
        .args(["--json-message", "push", "main", "--no-apply"])
        .output()
        .unwrap();
    let failure: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{failure}");
    assert_eq!(failure["error"]["code"], "non_fast_forward", "{failure}");
    let calls = String::from_utf8(project.calls()).unwrap();
    assert!(!calls.contains("/LoadConfigFromFiles"), "{calls}");

    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", "")
        .args(["--json-message", "push", "main", "--no-apply"])
        .output()
        .unwrap();
    let failure: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{failure}");
    assert_eq!(failure["error"]["code"], "non_fast_forward", "{failure}");
    let calls = String::from_utf8(project.calls()).unwrap();
    assert!(!calls.contains("/LoadConfigFromFiles"), "{calls}");

    fs::write(&project.calls, "").unwrap();
    let pushed = project.native(&["push", "main", "--no-apply"]);
    assert!(
        pushed["data"]["steps"][0]["message"]
            .as_str()
            .is_some_and(|message| message.contains("partial")),
        "{pushed}"
    );
    let calls = String::from_utf8(project.calls()).unwrap();
    assert!(
        calls
            .lines()
            .any(|call| call.contains("/LoadConfigFromFiles") && call.contains("-partial")),
        "{calls}"
    );
}

fn prepare_merge_receipt(project: &Project, accept: bool) -> String {
    let mut command = project.snapshot_command();
    command.arg("--prepare-merge-baseline");
    let mut session = Session::start(&mut command);
    let ready = project.snapshot_ready(&mut session);
    let id = ready["merge_baseline"]["id"].as_str().unwrap().to_owned();
    session.decide(&ready, "rejected");
    session.finish();
    if accept {
        assert_eq!(
            project.native(&["pull", "main", "--accept-merge-baseline", &id])["data"]["baseline"],
            "accepted",
        );
    }
    id
}

fn merge_receipt_directory(project: &Project, id: &str) -> PathBuf {
    project.work.join(format!("working-merge-{id}"))
}

fn prune_merge_receipt(project: &Project, id: &str) {
    let directory = merge_receipt_directory(project, id);
    let receipt = directory.join("baseline.json");
    if receipt.exists() {
        fs::remove_file(receipt).unwrap();
    }
    let version_file = directory.join("ConfigDumpInfo.xml");
    if version_file.exists() {
        fs::remove_file(version_file).unwrap();
    }
    fs::remove_dir(directory).unwrap();
}

#[test]
fn an_unconfirmed_unapplied_load_blocks_both_merge_check_and_acceptance() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let path = project.local().join("infobases/origin/generation.json");
    let mut records: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    records["main"]["applied"] = json!(false);
    fs::write(&path, records.to_string()).unwrap();
    let id = prepare_merge_receipt(&project, false);
    for tool in ["designer", "agent"] {
        records["main"]["tool"] = json!(tool);
        fs::write(&path, records.to_string()).unwrap();
        let memory = project.baseline();
        for action in ["--check-merge-baseline", "--accept-merge-baseline"] {
            let output = project
                .command()
                .args(["--json-message", "pull", "main", action, &id])
                .output()
                .unwrap();
            let response: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(!output.status.success(), "{response}");
            assert!(
                response["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("unapplied load"),
                "{response}"
            );
            assert_eq!(project.baseline(), memory);
            assert_eq!(project.generation(), records["main"]);
        }
    }
}

#[test]
fn a_pruned_accepted_merge_is_confirmed_without_rewriting_its_memory() {
    let project = Project::new("designer", false);
    let id = prepare_merge_receipt(&project, true);
    prune_merge_receipt(&project, &id);
    let memory = project.baseline();
    fs::write(&project.calls, "").unwrap();
    for action in ["--check-merge-baseline", "--accept-merge-baseline"] {
        let answer = project.native(&["pull", "main", action, &id]);
        assert_eq!(answer["data"]["baseline"], "accepted");
        assert_eq!(answer["data"]["generation"], "1".repeat(40));
        assert_eq!(project.baseline(), memory);
    }
    let calls = String::from_utf8(project.calls()).unwrap();
    assert_eq!(calls.matches("\"generation-id\"").count(), 2, "{calls}");

    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", "2".repeat(40))
        .args([
            "--json-message",
            "pull",
            "main",
            "--accept-merge-baseline",
            &id,
        ])
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{envelope}");
    assert_eq!(envelope["error"]["code"], "non_fast_forward", "{envelope}");
    assert_eq!(project.baseline(), memory);

    let other_work = project.work.with_file_name("other-work");
    fs::write(&project.calls, "").unwrap();
    let output = project
        .command()
        .arg("--workdir")
        .arg(&other_work)
        .args([
            "--json-message",
            "pull",
            "main",
            "--check-merge-baseline",
            &id,
        ])
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["error"]["code"], "invalid_argument", "{envelope}");
    assert!(project.calls().is_empty());
    assert_eq!(project.baseline(), memory);

    let base = project.config.with_file_name("ib").join("1Cv8.1CD");
    fs::rename(&base, base.with_file_name("previous.1CD")).unwrap();
    fs::write(&base, "new file identity with the same fake generation").unwrap();
    fs::write(&project.calls, "").unwrap();
    let output = project
        .command()
        .args([
            "--json-message",
            "pull",
            "main",
            "--check-merge-baseline",
            &id,
        ])
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{envelope}");
    assert_eq!(envelope["error"]["code"], "invalid_argument", "{envelope}");
    assert!(project.calls().is_empty());
    assert_eq!(project.baseline(), memory);
}

#[test]
fn a_merge_receipt_in_the_old_temp_location_is_ignored() {
    let project = Project::new("designer", false);
    let id = prepare_merge_receipt(&project, false);
    let temp = project.work.join("temp");
    fs::create_dir_all(&temp).unwrap();
    let old = temp.join(format!("working-merge-{id}"));
    fs::rename(merge_receipt_directory(&project, &id), &old).unwrap();
    assert_unavailable_merge_receipt(&project, &id);
    assert!(old.join("baseline.json").is_file());
}

#[test]
fn a_pruned_unaccepted_merge_requires_a_new_fetch_before_platform() {
    let project = Project::new("designer", false);
    let id = prepare_merge_receipt(&project, false);
    fs::remove_file(merge_receipt_directory(&project, &id).join("baseline.json")).unwrap();
    assert_unavailable_merge_receipt(&project, &id);
    prune_merge_receipt(&project, &id);
    assert_unavailable_merge_receipt(&project, &id);
}

#[cfg(any(unix, windows))]
#[test]
fn an_expired_unaccepted_merge_requires_a_new_fetch_before_platform() {
    let project = Project::new("designer", false);
    let id = prepare_merge_receipt(&project, false);
    let path = merge_receipt_directory(&project, &id);
    expire_merge_directory(&path);
    assert_unavailable_merge_receipt(&project, &id);
}

#[test]
fn merge_cleanup_requires_a_matching_receipt_before_removing_files() {
    let project = Project::new("designer", false);
    let id = prepare_merge_receipt(&project, false);
    let own = merge_receipt_directory(&project, &id);
    let receipt = fs::read(own.join("baseline.json")).unwrap();
    expire_merge_directory(&own);

    let mut foreign = Vec::new();
    for contents in [None, Some(b"invalid".as_slice()), Some(receipt.as_slice())] {
        let other = merge_receipt_directory(&project, &uuid::Uuid::new_v4().to_string());
        fs::create_dir(&other).unwrap();
        fs::write(other.join("ConfigDumpInfo.xml"), "keep").unwrap();
        if let Some(bytes) = contents {
            fs::write(other.join("baseline.json"), bytes).unwrap();
        }
        expire_merge_directory(&other);
        foreign.push((other, contents));
    }
    // Чужие свежие каталоги не вытесняют квитанции раннера по лимиту.
    let mut fresh = Vec::new();
    for _ in 0..16 {
        let path = merge_receipt_directory(&project, &uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        fs::write(path.join("baseline.json"), &receipt).unwrap();
        fresh.push(path);
    }
    fs::rename(&project.stage, project.stage.with_extension("first")).unwrap();
    fs::create_dir(&project.stage).unwrap();
    fs::write(&project.calls, "").unwrap();
    prepare_merge_receipt(&project, false);
    assert!(!own.exists());
    for path in fresh {
        assert_eq!(fs::read(path.join("baseline.json")).unwrap(), receipt);
    }
    for (path, contents) in foreign {
        assert_eq!(fs::read(path.join("ConfigDumpInfo.xml")).unwrap(), b"keep");
        assert_eq!(
            fs::read(path.join("baseline.json")).ok().as_deref(),
            contents
        );
    }
}

fn expire_merge_directory(path: &Path) {
    #[cfg(windows)]
    let directory = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    };
    #[cfg(unix)]
    let directory = fs::File::open(path).unwrap();
    directory
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(25 * 3600))
        .unwrap();
}

fn assert_unavailable_merge_receipt(project: &Project, id: &str) {
    let memory = project.baseline();
    fs::write(&project.calls, "").unwrap();
    for action in ["--check-merge-baseline", "--accept-merge-baseline"] {
        let output = project
            .command()
            .args(["--json-message", "pull", "main", action, id])
            .output()
            .unwrap();
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(2), "{envelope}");
        assert_eq!(envelope["error"]["code"], "invalid_argument", "{envelope}");
        assert!(
            envelope["error"]["message"]
                .as_str()
                .unwrap()
                .contains("fetch again"),
            "{envelope}"
        );
        assert_eq!(project.baseline(), memory);
    }
    assert!(project.calls().is_empty());
}

#[test]
fn an_interrupted_merge_baseline_installation_blocks_push_until_retry() {
    let project = Project::new("designer", false);
    project.seed_baseline();
    let mut command = project.snapshot_command();
    command.arg("--prepare-merge-baseline");
    let mut session = Session::start(&mut command);
    let ready = project.snapshot_ready(&mut session);
    let id = ready["merge_baseline"]["id"]
        .as_str()
        .expect("merge receipt");
    session.decide(&ready, "rejected");
    session.finish();

    let version = project
        .local()
        .join("infobases/origin/dump-info/main/ConfigDumpInfo.xml");
    fs::remove_file(&version).unwrap();
    fs::create_dir(&version).unwrap();
    let failed = project
        .command()
        .args([
            "--json-message",
            "pull",
            "main",
            "--accept-merge-baseline",
            id,
        ])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    let failure: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert!(
        failure["error"]["message"]
            .as_str()
            .unwrap()
            .contains("ConfigDumpInfo.xml"),
        "{failure}"
    );

    fs::write(&project.calls, "").unwrap();
    let refused = project
        .command()
        .args(["--json-message", "push", "main", "--no-apply"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    let refusal: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(refusal["error"]["code"], "non_fast_forward", "{refusal}");
    assert!(project.calls().is_empty());

    fs::remove_dir(&version).unwrap();
    let accepted = project.native(&["pull", "main", "--accept-merge-baseline", id]);
    assert_eq!(accepted["data"]["baseline"], "accepted");
    assert!(version.is_file());
}
