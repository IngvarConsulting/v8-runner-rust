//! Живой агент Конфигуратора через командную строку (#577): команда берёт агента у сторожа,
//! настоящего процесса `v8-runner agent keeper`, а тот держит двойника агента
//! (`support::fake_agent`) между командами.
//!
//! У каждого стенда свой каталог состояния учётной записи (`V8_RUNNER_STATE_DIR`: он называет
//! реестр живых агентов учётной записи). В конце стенд снимает своих сторожей и их агентов.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use support::fake_agent::{
    process_is_alive, read_or_empty, serve_managed_launches_on_a_reserved_port,
    write_fake_designer, FakeAgent, Hold, HoldReply, AGENT_PASSWORD,
};
use support::{interrupt_at_hold, temp_workspace, v8_runner_command, AGENT_COMMAND_ABANDONED};

/// Каталог состояния стенда: короткий путь в `/tmp`, потому что путь сокета сторожа ограничен.
/// Записи сторожей лежат в рабочих копиях стендов (`workPath/agent/live`, #735): каталог
/// состояния помнит их.
struct State(tempfile::TempDir, std::cell::RefCell<Vec<PathBuf>>);

impl State {
    fn new() -> Self {
        Self(
            tempfile::Builder::new()
                .prefix("v8rl")
                .tempdir_in("/tmp")
                .expect("state dir"),
            std::cell::RefCell::new(Vec::new()),
        )
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// Рабочая копия стенда с этим каталогом состояния.
    fn remember(&self, work: PathBuf) {
        self.1.borrow_mut().push(work);
    }

    /// Записи сторожей рабочих копий с этим каталогом состояния.
    fn records(&self) -> Vec<Value> {
        self.1
            .borrow()
            .iter()
            .filter_map(|work| fs::read_dir(work.join("agent").join("live")).ok())
            .flat_map(|homes| homes.flatten())
            .filter_map(|home| fs::read(home.path().join("record.json")).ok())
            .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
            .collect()
    }

    /// Живые сторожа этого каталога состояния.
    fn keepers(&self) -> Vec<Value> {
        self.records()
            .into_iter()
            .filter(|record| {
                record["pid"]
                    .as_u64()
                    .is_some_and(|pid| process_is_alive(pid as u32))
            })
            .collect()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        kill_keepers(self.records());
    }
}

/// Снимает сторожей и агентов по их записям.
fn kill_keepers(records: Vec<Value>) {
    for record in records {
        for pid in [&record["pid"], &record["agent"]["pid"]] {
            if let Some(pid) = pid.as_u64() {
                let _ = std::process::Command::new("kill")
                    .args(["-9", &pid.to_string()])
                    .status();
            }
        }
    }
}

/// Стенд уходит раньше каталога состояния: его сторожей снимают по записям в его рабочей копии,
/// пока она есть.
impl Drop for Harness {
    fn drop(&mut self) {
        let live = self.dir.path().join("work").join("agent").join("live");
        let records = fs::read_dir(live)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|home| fs::read(home.path().join("record.json")).ok())
            .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
            .collect();
        kill_keepers(records);
    }
}

struct Harness {
    dir: tempfile::TempDir,
    config_path: PathBuf,
    commands_log: PathBuf,
    designer_args_log: PathBuf,
    designer_pid_file: PathBuf,
    state: PathBuf,
}

/// Стенд с файловой базой `ib` (своей, если не назван), своим двойником агента и каталогом
/// состояния `state`.
fn harness(state: &State, ib: Option<&Path>, hold: Option<Hold>) -> Harness {
    let dir = temp_workspace();
    let root = dir.path().to_path_buf();
    let project = root.join("project").join("configuration");
    fs::create_dir_all(&project).expect("configuration");
    fs::write(project.join("Configuration.xml"), "<Configuration/>").expect("root");
    fs::create_dir_all(root.join("work")).expect("work dir");
    state.remember(root.join("work"));
    let ib = ib.map_or_else(
        || {
            let ib = root.join("ib");
            fs::create_dir_all(&ib).expect("ib");
            fs::write(ib.join("1Cv8.1CD"), "db").expect("ib file");
            ib
        },
        Path::to_path_buf,
    );
    let bin = root.join("platform").join("8.3.27.2074").join("bin");
    fs::create_dir_all(&bin).expect("platform dir");
    let commands_log = root.join("agent-commands.log");
    let base_dir_file = root.join("base-dir.txt");
    let designer_pid_file = root.join("designer.pid");
    let designer_args_log = root.join("designer-args.log");
    let mut agent = FakeAgent::new(
        true,
        commands_log.clone(),
        None,
        base_dir_file.clone(),
        designer_pid_file.clone(),
    );
    agent.hold = hold;
    let port = serve_managed_launches_on_a_reserved_port(agent, None);
    write_fake_designer(
        &bin.join("1cv8"),
        &designer_args_log,
        &designer_pid_file,
        &base_dir_file,
    );
    let config_path = root.join("v8project.yaml");
    fs::write(
        &config_path,
        format!(
            "workPath: {work}\nformat: DESIGNER\nproviders:\n  infobase.configuration.export: agent\ninfobase:\n  connection: 'File={ib}'\n  password: '{password}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/configuration\ntools:\n  platform:\n    path: {platform}\n    strict: true\n    version: '8.3.27.2074'\n  designer_agent:\n    port: {port}\n",
            work = root.join("work").display(),
            ib = ib.display(),
            password = AGENT_PASSWORD,
            platform = root.join("platform").display(),
        ),
    )
    .expect("write config");
    Harness {
        dir,
        config_path,
        commands_log,
        designer_args_log,
        designer_pid_file,
        state: state.path().to_path_buf(),
    }
}

impl Harness {
    fn ib(&self) -> PathBuf {
        self.dir.path().join("ib")
    }

    fn command(&self, arguments: &[&str]) -> std::process::Command {
        let mut command = v8_runner_command();
        command
            .env("V8_RUNNER_STATE_DIR", &self.state)
            .env_remove("V8_RUNNER_AGENT_IDLE_MS")
            .args([
                "--config",
                &self.config_path.display().to_string(),
                "--json-message",
            ])
            .args(arguments);
        command
    }

    /// `download` рабочей конфигурации через агента: ответ и код выхода.
    fn download(&self) -> (i32, Value) {
        let output = self.dir.path().join("dist").join(format!(
            "{}.cf",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let output = output.display().to_string();
        let ran = self
            .command(&[
                "download", "main", "--state", "working", "--output", &output,
            ])
            .output()
            .expect("run command");
        let payload: Value = serde_json::from_slice(&ran.stdout).unwrap_or_else(|error| {
            panic!(
                "no json envelope: {error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&ran.stdout),
                String::from_utf8_lossy(&ran.stderr)
            )
        });
        (ran.status.code().unwrap_or(-1), payload)
    }

    /// Запуски поддельного `1cv8`: по строке на запуск.
    fn launches(&self) -> usize {
        read_or_empty(&self.designer_args_log).lines().count()
    }

    fn commands(&self) -> Vec<String> {
        read_or_empty(&self.commands_log)
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn designer_pid(&self) -> u32 {
        read_or_empty(&self.designer_pid_file)
            .trim()
            .parse()
            .expect("designer pid")
    }
}

fn live(payload: &Value) -> &Value {
    &payload["data"]["provider"]["endpoint"]["live"]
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

/// Вторая команда берёт живого агента: `1cv8` поднят один раз, и его подключение к базе тоже
/// (`INV.PLATFORM.A-MANAGED-AGENT-OUTLIVES-THE-COMMAND`,
/// `INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`); квитанция говорит,
/// был ли агент живым (`INV.WIRE.A-RECEIPT-SAYS-WHETHER-THE-AGENT-WAS-LIVE`).
#[test]
fn a_second_command_reuses_the_live_agent() {
    let state = State::new();
    let harness = harness(&state, None, None);

    let (code, first) = harness.download();
    assert_eq!(code, 0, "{first}");
    assert_eq!(
        live(&first),
        &json!({"reused": false, "holders": [], "kept": true}),
        "{first}"
    );
    let (code, second) = harness.download();
    assert_eq!(code, 0, "{second}");
    assert_eq!(
        live(&second),
        &json!({"reused": true, "holders": [], "kept": true}),
        "{second}"
    );
    assert_eq!(harness.launches(), 1, "one 1cv8 for both commands");
    let commands = harness.commands();
    assert_eq!(
        commands
            .iter()
            .filter(|line| line.starts_with("config dump-cfg"))
            .count(),
        2,
        "{commands:?}"
    );
    assert_eq!(
        commands
            .iter()
            .filter(|line| line.as_str() == "common connect-ib")
            .count(),
        1,
        "the second command takes the kept connection: {commands:?}"
    );
    assert!(
        process_is_alive(harness.designer_pid()),
        "the agent lives on"
    );
    assert_eq!(state.keepers().len(), 1);
}

/// Команда, прерванная посреди запроса агенту, снимает живого агента
/// (`INV.PLATFORM.AN-INTERRUPTED-COMMAND-REMOVES-THE-LIVE-AGENT`).
#[test]
fn an_interrupted_command_removes_the_live_agent() {
    let state = State::new();
    let marks = temp_workspace();
    let hold = Hold {
        command: "config dump-cfg".to_owned(),
        started: marks.path().join("started"),
        release: marks.path().join("release"),
        reply: HoldReply::Normal,
    };
    let (started, release) = (hold.started.clone(), hold.release.clone());
    let harness = harness(&state, None, Some(hold));
    let output = harness.dir.path().join("dist").join("main.cf");
    let output = output.display().to_string();

    let (code, payload) = interrupt_at_hold(
        harness.command(&[
            "download", "main", "--state", "working", "--output", &output,
        ]),
        &marks.path().join("actions.log"),
        &started,
        &release,
        AGENT_COMMAND_ABANDONED,
    );

    assert_ne!(code, 0, "{payload}");
    assert_eq!(live(&payload)["kept"], false, "{payload}");
    assert_eq!(live(&payload)["reason"], "interrupted", "{payload}");
    let agent = harness.designer_pid();
    assert!(
        wait_until(Duration::from_secs(30), || state.keepers().is_empty()
            && !process_is_alive(agent)),
        "the interrupted live agent is removed"
    );
}

/// Пока идёт команда, другая копия видит занятую базу. После команды база по-прежнему
/// закреплена за первым агентом до явного `agent stop` (#591).
#[test]
fn another_workspace_cannot_start_an_agent_while_the_owner_is_busy_or_idle() {
    let state = State::new();
    let marks = temp_workspace();
    let hold = Hold {
        command: "config dump-cfg".to_owned(),
        started: marks.path().join("started"),
        release: marks.path().join("release"),
        reply: HoldReply::Normal,
    };
    let (started, release) = (hold.started.clone(), hold.release.clone());
    let owner = harness(&state, None, Some(hold));
    let other = harness(&state, Some(&owner.ib()), None);
    let output = owner.dir.path().join("dist").join("main.cf");
    let mut running = owner
        .command(&[
            "download",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn the owner");
    struct Release<'a>(&'a Path);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            let _ = fs::write(self.0, "");
        }
    }
    let guard = Release(&release);
    assert!(
        wait_until(Duration::from_secs(60), || started.exists()),
        "the owner's command reached the agent"
    );

    let (code, payload) = other.download();
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["code"], "infobase_busy", "{payload}");
    assert!(
        payload.to_string().contains("config dump-cfg"),
        "the refusal names the agent's command: {payload}"
    );
    assert_eq!(other.launches(), 0, "the refused command launched nothing");

    drop(guard);
    assert!(running.wait().expect("owner").success());
    let commands = owner.commands();
    let agent = owner.designer_pid();
    let (code, payload) = other.download();
    assert_ne!(code, 0, "{payload}");
    assert!(
        payload["error"].to_string().contains("agent stop"),
        "{payload}"
    );
    assert_eq!(other.launches(), 0);
    assert_eq!(owner.commands(), commands);
    assert!(process_is_alive(agent));

    let stopped = owner.command(&["agent", "stop"]).output().expect("stop");
    assert!(stopped.status.success(), "{stopped:?}");
    let (code, payload) = other.download();
    assert_eq!(code, 0, "{payload}");
    assert_eq!(other.launches(), 1);
}

/// Команды двух баз одной учётной записи независимо берут своих агентов.
#[test]
fn concurrent_commands_on_distinct_bases_keep_both_agents() {
    let state = State::new();
    let first = harness(&state, None, None);
    let second = harness(&state, None, None);
    for _ in 0..3 {
        let runs = [&first, &second].map(|harness| {
            let output = harness
                .dir
                .path()
                .join("dist")
                .join(format!("{}.cf", uuid::Uuid::new_v4().simple()));
            harness
                .command(&[
                    "download",
                    "main",
                    "--state",
                    "working",
                    "--output",
                    &output.display().to_string(),
                ])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn")
        });
        for run in runs {
            let output = run.wait_with_output().expect("wait");
            let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
                panic!(
                    "no json envelope: {error}\n{}",
                    String::from_utf8_lossy(&output.stderr)
                )
            });
            assert!(output.status.success(), "{payload}");
            assert_eq!(live(&payload)["kept"], true, "{payload}");
        }
    }
    assert_eq!(state.keepers().len(), 2);
    assert_eq!(first.launches(), 1);
    assert_eq!(second.launches(), 1);
}

/// Следующая выгрузка в существующий каталог использует того же агента.
#[test]
fn a_live_agent_pulls_into_an_existing_directory() {
    let state = State::new();
    let harness = harness(&state, None, None);
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(
        &harness.config_path,
        config.replacen(
            "providers:
",
            "providers:
  dump: agent
",
            1,
        ),
    )
    .expect("pull through the agent");
    let pull = || {
        let ran = harness
            .command(&["pull", "main"])
            .output()
            .expect("run pull");
        let payload: Value = serde_json::from_slice(&ran.stdout).expect("json envelope");
        (ran.status.code().unwrap_or(-1), payload)
    };

    let (code, early) = pull();
    assert_eq!(code, 0, "{early}");
    let target = harness
        .dir
        .path()
        .join("project/configuration/Configuration.xml");
    assert_eq!(fs::read_to_string(&target).unwrap(), "<Configuration/>\n");
    assert!(harness
        .commands()
        .iter()
        .any(|line| line.starts_with("config dump-config-to-files")));
    fs::write(&target, "local edit").unwrap();

    let (code, second) = pull();
    assert_eq!(code, 0, "{second}");
    assert_eq!(early["data"]["source_set"], second["data"]["source_set"]);
    assert_eq!(harness.launches(), 1);
    if second["data"]["up_to_date"] == true {
        assert_eq!(fs::read_to_string(target).unwrap(), "local edit");
    } else {
        assert_eq!(fs::read_to_string(target).unwrap(), "<Configuration/>\n");
    }
}
