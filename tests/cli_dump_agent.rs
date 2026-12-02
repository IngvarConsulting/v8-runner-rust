//! Выгрузка через агентский shell Конфигуратора встроенным SSH-клиентом.
//!
//! Двойник агента — настоящий SSH-сервер в процессе теста (`support::fake_agent`),
//! поддельный `1cv8` записывает ключи запуска и раскладку `AgentBaseDir`. Так
//! фальсифицируется ровно то, что обещают правила: первая команда, готовность по
//! аутентификации, локальная платформа для управляемого агента, чтение результата с
//! диска, типизированный отказ у недоступной чужой точки входа, а также учёт
//! поколения: неизменившаяся конфигурация не выгружается.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use support::fake_agent::{
    collide_with_first_managed_launch, fingerprint_of, process_is_alive, random_host_key,
    read_or_empty, serve_managed_launches_on_a_reserved_port, start_fake_agent_with_host_key,
    write_fake_designer, write_host_key_file, FakeAgent, FakeExtension, AGENT_PASSWORD,
};
use support::{temp_workspace, v8_runner_command, wait_until};

struct Harness {
    dir: tempfile::TempDir,
    config_path: PathBuf,
    commands_log: PathBuf,
    designer_args_log: PathBuf,
    designer_pid_file: PathBuf,
    base_dir_file: PathBuf,
    target: PathBuf,
    port: u16,
    /// Состав расширений базы двойника; `None`, когда двойник не запущен.
    extensions: Option<Arc<Mutex<Vec<FakeExtension>>>>,
}

/// Проект с версионной раскладкой платформы: строгий поиск не уходит за её пределы.
/// `agent` — принимает ли двойник пароль; `None` — на порту никто не слушает.
/// Фиксирует проект в гите с файлом версий в игноре: выгрузка поверх каталога без
/// незафиксированного идёт без согласия.
fn commit_project(harness: &Harness) {
    let project = harness.target.parent().expect("project dir");
    fs::write(project.join(".gitignore"), "ConfigDumpInfo.xml\n").expect("gitignore");
    support::commit_sources(project);
}

/// Копия описи раннера для набора `main`, как её оставляет удачная выгрузка (#646).
fn remember_the_runner_copy(harness: &Harness) -> PathBuf {
    let root = harness.dir.path();
    support::memory::remember_version_file(
        root,
        "origin",
        support::memory::Base::File(&root.join("ib")),
        &support::memory::Set::configuration("main", &harness.target),
        "<ConfigDumpInfo version=\"2.20\"/>",
    )
}

/// Выгрузка агента по копии описи раннера: в стадию раннера, опись — файлом рядом.
fn is_a_dump_by_the_runner_copy(line: &str) -> bool {
    line.starts_with("config dump-config-to-files --dir=target/")
        && line.contains(" --update --config-dump-info-for-changes=dump-info/")
}

fn harness(with_designer: bool, agent: Option<bool>, attach: bool) -> Harness {
    harness_with(with_designer, agent, attach, None, |_| String::new())
}

/// То же, но ключ хоста двойника и добавка к `tools.designer_agent` — от вызывающего.
/// Так проверяется сверка ключа: двойник держит один ключ, конфигурация называет другой.
/// `host_key: None` — управляемый двойник держит ключ, который раннер отдал агенту.
fn harness_with(
    with_designer: bool,
    agent: Option<bool>,
    attach: bool,
    host_key: Option<russh::keys::PrivateKey>,
    agent_extra: impl Fn(&russh::keys::PrivateKey) -> String,
) -> Harness {
    let key = host_key.clone().unwrap_or_else(random_host_key);
    let extra_yaml = agent_extra(&key);
    let dir = temp_workspace();
    let root = dir.path().to_path_buf();
    let base_path = root.join("project");
    let work_path = root.join("work");
    let target = base_path.join("configuration");
    fs::create_dir_all(&target).expect("configuration dir");
    fs::write(target.join("old.txt"), "old").expect("old marker");
    fs::create_dir_all(&work_path).expect("work dir");
    let bin = root.join("platform").join("8.3.27.2074").join("bin");
    fs::create_dir_all(&bin).expect("platform dir");

    let commands_log = root.join("agent-commands.log");
    let base_dir_file = root.join("base-dir.txt");
    let designer_pid_file = root.join("designer.pid");
    let designer_args_log = root.join("designer-args.log");
    // Чужой агент уже имеет свою раскладку: карту и каталог пользователя создал не раннер.
    let attached_base = attach.then(|| {
        let base = root.join("attached-base");
        fs::create_dir_all(base.join("0")).expect("attached user dir");
        fs::write(
            base.join("agentbasedir.json"),
            r#"{"usersInfo":[{"name":"","dir":"0"}]}"#,
        )
        .expect("attached map");
        base
    });
    let (port, extensions) = match agent {
        Some(accept_password) => {
            let agent = FakeAgent::new(
                accept_password,
                commands_log.clone(),
                attached_base.clone(),
                base_dir_file.clone(),
                designer_pid_file.clone(),
            );
            let extensions = Arc::clone(&agent.extensions);
            let port = if attach {
                start_fake_agent_with_host_key(agent, key)
            } else {
                // Управляемый двойник держит объявленный порт занятым весь прогон и
                // отвечает ключом, который раннер передал агенту.
                serve_managed_launches_on_a_reserved_port(agent, host_key)
            };
            (port, Some(extensions))
        }
        None => (support::free_tcp_port(), None),
    };
    if with_designer {
        write_fake_designer(
            &bin.join("1cv8"),
            &designer_args_log,
            &designer_pid_file,
            &base_dir_file,
        );
    }
    let agent_yaml = if let Some(base) = attached_base.as_ref() {
        format!(
            "    attach: 127.0.0.1:{port}\n    base-dir: {}\n{extra_yaml}",
            base.display()
        )
    } else {
        format!("    port: {port}\n{extra_yaml}")
    };
    let config_path = root.join("v8project.yaml");
    fs::write(
        &config_path,
        format!(
            "workPath: {work}\nformat: DESIGNER\nproviders:\n  dump: agent\ninfobase:\n  connection: 'File={ib}'\n  password: '{password}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/configuration\ntools:\n  platform:\n    path: {platform}\n    strict: true\n    version: '8.3.27'\n  designer_agent:\n{agent_yaml}",
            work = work_path.display(),
            ib = root.join("ib").display(),
            password = AGENT_PASSWORD,
            platform = root.join("platform").display(),
        ),
    )
    .expect("write config");
    Harness {
        config_path,
        commands_log,
        designer_args_log,
        designer_pid_file,
        base_dir_file,
        target,
        dir,
        port,
        extensions,
    }
}

/// Чужой агент закрепляется объявленным отпечатком.
#[test]
fn an_attached_agent_that_presents_another_key_is_refused_by_name() {
    let someone_else = fingerprint_of(&random_host_key());
    let expected = someone_else.clone();
    let harness = harness_with(false, Some(true), true, None, move |_| {
        format!("    host-fingerprint: '{someone_else}'\n")
    });

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_ne!(code, 0, "{payload}");
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(&expected), "{message}");
    // Учётные данные не ушли: до аутентификации дело не дошло.
    assert!(
        read_or_empty(&harness.commands_log).is_empty(),
        "the agent saw no command: {}",
        read_or_empty(&harness.commands_log)
    );
}

/// Управляемый агент закрепляется тем же файлом, который раннер отдаёт платформе.
///
/// Ответил не тот, кому раннер отдал ключ: сессия к нему не открывается.
#[test]
fn a_managed_agent_is_pinned_by_the_host_key_file_it_was_given() {
    // Двойник предъявляет свой ключ, а не тот, что объявлен в `host-key`.
    let harness = harness_with(true, Some(true), false, Some(random_host_key()), |_| {
        String::new()
    });
    let key_file = harness.dir.path().join("host_key");
    write_host_key_file(&key_file, &random_host_key());
    let config = std::fs::read_to_string(&harness.config_path).expect("config");
    std::fs::write(
        &harness.config_path,
        config.replace(
            "  designer_agent:\n",
            &format!("  designer_agent:\n    host-key: {}\n", key_file.display()),
        ),
    )
    .expect("rewrite config");

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_ne!(
        code, 0,
        "a key the agent does not hold is refused: {payload}"
    );
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("host key"), "{message}");
}

/// Ключ хоста не объявлен, а на порту агента ответил SSH-сервер с другим ключом: раннер
/// закрепил сессию на одноразовом ключе, который отдал агенту, и к чужому не подключается.
#[test]
fn a_managed_agent_without_a_declared_key_refuses_a_foreign_key_on_its_port() {
    let harness = harness_with(true, Some(true), false, Some(random_host_key()), |_| {
        String::new()
    });

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(
        payload["error"]["code"], "environment_unavailable",
        "{payload}"
    );
    assert_eq!(payload["error"]["layer"], "agent_endpoint", "{payload}");
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("not with the key the runner handed to the agent it launched"),
        "{message}"
    );
    // Одноразовый ключ уходит вместе с агентом и на пути отказа.
    let keys = harness
        .dir
        .path()
        .join("work")
        .join("agent")
        .join("host-keys");
    let left = fs::read_dir(&keys)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert!(
        left.is_empty(),
        "one-time host keys outlived the refusal: {left:?}"
    );
    assert!(
        commands(&harness).is_empty(),
        "no command reaches a foreign agent: {:?}",
        commands(&harness)
    );
}

/// Разовый агент, как до живого: тест проверяет его подъём и снятие на каждую команду.
/// Конфигурация кончается блоком `tools.designer_agent`, и ключ ложится в него.
fn one_shot(harness: &Harness) {
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(&harness.config_path, format!("{config}    live: false\n")).expect("live off");
}

fn run_dump(harness: &Harness, extra: &[&str]) -> (i32, Value) {
    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
            "dump",
        ])
        .args(extra)
        .output()
        .expect("run dump");
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "dump printed no json envelope: {error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code().unwrap_or(-1), payload)
}

fn commands(harness: &Harness) -> Vec<String> {
    read_or_empty(&harness.commands_log)
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_one_shot_agent_relaunches_after_a_foreign_agent_takes_its_automatic_port() {
    let harness = harness(true, None, false);
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(
        &harness.config_path,
        config.replace(&format!("    port: {}\n", harness.port), ""),
    )
    .expect("automatic port");
    one_shot(&harness);
    let ports = collide_with_first_managed_launch(FakeAgent::new(
        true,
        harness.commands_log.clone(),
        None,
        harness.base_dir_file.clone(),
        harness.designer_pid_file.clone(),
    ));

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_eq!(code, 0, "{payload}");
    let ports: Vec<_> = ports.try_iter().collect();
    let [first, second] = ports.as_slice() else {
        panic!("expected two launches, got {ports:?}");
    };
    assert_ne!(first, second);
    assert_eq!(
        payload["data"]["provider"]["endpoint"]["address"],
        format!("127.0.0.1:{second}"),
        "{payload}"
    );
    assert!(harness.target.join("Configuration.xml").is_file());
}

/// Управляемый агент: раннер поднимает Конфигуратор своими ключами, ведёт сессию
/// встроенным клиентом без псевдотерминала, читает результат с диска и гасит агента.
#[test]
fn managed_agent_dumps_through_the_built_in_ssh_client_and_reads_the_result_from_disk() {
    let harness = harness(true, Some(true), false);
    one_shot(&harness);

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert!(
        harness.target.join("Configuration.xml").is_file(),
        "the agent dump was not published into the target"
    );
    assert!(
        !harness.target.join("old.txt").exists(),
        "a full dump replaces the target, it does not merge into it"
    );

    // Ключи запуска: только агентские плюс адрес базы, без `/N` и `/P`.
    let designer_args = read_or_empty(&harness.designer_args_log);
    assert!(
        designer_args.starts_with("DESIGNER /IBConnectionString File="),
        "{designer_args}"
    );
    for key in [
        "/AgentMode",
        &format!("/AgentPort {}", harness.port),
        "/AgentListenAddress 127.0.0.1",
        "/AgentSSHHostKey ",
        "/AgentBaseDir ",
    ] {
        assert!(
            designer_args.contains(key),
            "missing {key}: {designer_args}"
        );
    }
    assert!(!designer_args.contains("/P "), "{designer_args}");
    // Ключ хоста не объявлен: раннер создал одноразовый под `workPath` и после сессии его
    // удалил; ключа платформы (`/AgentSSHHostKeyAuto`) он не берёт.
    assert!(
        !designer_args.contains("/AgentSSHHostKeyAuto"),
        "{designer_args}"
    );
    let key_file = designer_args
        .split("/AgentSSHHostKey ")
        .nth(1)
        .and_then(|rest| rest.split(" /").next())
        .expect("host key argument");
    assert!(
        Path::new(key_file).starts_with(harness.dir.path().join("work").join("agent")),
        "{key_file}"
    );
    assert!(
        !Path::new(key_file).exists(),
        "the one-time host key outlived its agent: {key_file}"
    );
    let base_dir = read_or_empty(&harness.base_dir_file);
    assert!(
        Path::new(&base_dir).starts_with(harness.dir.path().join("work")),
        "the managed agent must live under workPath: {base_dir}"
    );

    // Порядок: JSON, уведомления, подключение к базе, поколение, выгрузка, завершение.
    let lines = commands(&harness);
    assert_eq!(
        lines.first().map(String::as_str),
        Some("options set --show-prompt=no --output-format=json"),
        "{lines:?}"
    );
    assert_eq!(
        lines.get(1).map(String::as_str),
        Some("options set --notify-progress=yes"),
        "{lines:?}"
    );
    assert_eq!(
        lines.get(2).map(String::as_str),
        Some("common connect-ib"),
        "{lines:?}"
    );
    assert_eq!(
        lines.get(3).map(String::as_str),
        Some("config generation-id"),
        "{lines:?}"
    );
    assert!(
        lines
            .get(4)
            .is_some_and(|line| line.starts_with("config dump-config-to-files --dir=dump/")),
        "{lines:?}"
    );
    assert_eq!(
        lines.last().map(String::as_str),
        Some("common disconnect-ib"),
        "{lines:?}"
    );

    // Журнал сессии лежит рядом с журналами платформы; поколение записано.
    assert!(harness
        .dir
        .path()
        .join("work/logs/platform/dump-main-agent.log")
        .is_file());
    let ledgers: Vec<_> = fs::read_dir(harness.dir.path().join(".local/infobases"))
        .expect("base memory")
        .map(|entry| entry.expect("entry").path().join("generation.json"))
        .collect();
    assert!(
        ledgers.len() == 1 && ledgers[0].is_file(),
        "the generation is recorded under the base: {ledgers:?}"
    );

    // Поднятый процесс не переживает команду.
    let pid: u32 = read_or_empty(&harness.designer_pid_file)
        .trim()
        .parse()
        .expect("designer pid");
    assert!(
        wait_until(Duration::from_secs(5), Duration::from_millis(50), || {
            !process_is_alive(pid)
        }),
        "the managed agent must be stopped after the command"
    );
}

/// Инкрементальная выгрузка идёт в стадию раннера, выставленную агенту ссылкой, по копии описи
/// раннера, и ложится поверх цели; опись в цель не попадает (#646).
#[test]
fn incremental_mode_dumps_into_a_stage_through_a_link_and_lays_over_the_target() {
    let harness = harness(true, Some(true), false);
    remember_the_runner_copy(&harness);
    commit_project(&harness);

    let (code, payload) = run_dump(&harness, &[]);

    assert_eq!(code, 0, "{payload}");
    assert!(harness.target.join("Configuration.xml").is_file());
    assert!(
        harness.target.join("updated.txt").is_file(),
        "the agent must have been asked to dump by changes"
    );
    assert!(
        harness.target.join("old.txt").is_file(),
        "an incremental dump merges into the target, it does not replace it"
    );
    assert!(
        !harness.target.join("ConfigDumpInfo.xml").exists(),
        "the description stays in the runner's memory"
    );
    let lines = commands(&harness);
    assert!(
        lines.iter().any(|line| is_a_dump_by_the_runner_copy(line)),
        "{lines:?}"
    );
    let user_dir = PathBuf::from(read_or_empty(&harness.base_dir_file)).join("0");
    assert!(
        !user_dir.join("target").exists()
            || fs::read_dir(user_dir.join("target"))
                .map(|entries| entries.count() == 0)
                .unwrap_or(true),
        "the link is withdrawn after the command"
    );
}

/// Поколение конфигурации, не изменившееся с последней выгрузки, не выгружается снова.
#[test]
fn an_unchanged_generation_skips_an_incremental_dump() {
    let harness = harness(true, Some(true), false);

    let (first, payload) = run_dump(&harness, &["--force"]);
    assert_eq!(first, 0, "{payload}");
    let dumps_after_first = commands(&harness)
        .iter()
        .filter(|line| line.starts_with("config dump-config-to-files"))
        .count();
    assert_eq!(dumps_after_first, 1);
    commit_project(&harness);

    let (second, payload) = run_dump(&harness, &[]);

    assert_eq!(second, 0, "{payload}");
    assert_eq!(payload["data"]["up_to_date"], true, "{payload}");
    // Вопрос о поколении — команда запроса: исполнитель работу получил, хоть выгрузки и не было.
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert!(
        payload["data"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("nothing to dump")),
        "{payload}"
    );
    let dumps_after_second = commands(&harness)
        .iter()
        .filter(|line| line.starts_with("config dump-config-to-files"))
        .count();
    assert_eq!(
        dumps_after_second, 1,
        "the second command must ask for the generation and stop there"
    );
    assert!(
        !commands(&harness)
            .iter()
            .any(|line| line.contains("--get-changes")),
        "a skipped dump asks for no forecast"
    );
}

/// Незакоммиченная работа в каталоге не мешает ответу «всё актуально»: агент сверяет поколение
/// раньше сторожа, как Конфигуратор и `ibcmd`, и выгрузки, которой нет, сторож не спрашивает (#683).
#[test]
fn an_unchanged_generation_answers_up_to_date_over_uncommitted_work() {
    let harness = harness(true, Some(true), false);
    let (first, payload) = run_dump(&harness, &["--force"]);
    assert_eq!(first, 0, "{payload}");
    commit_project(&harness);
    let hand_written = harness.target.join("hand-written.txt");
    fs::write(&hand_written, "exists nowhere else").expect("hand-written");

    let (second, payload) = run_dump(&harness, &[]);

    assert_eq!(second, 0, "{payload}");
    assert_eq!(payload["data"]["up_to_date"], true, "{payload}");
    assert_eq!(
        commands(&harness)
            .iter()
            .filter(|line| line.starts_with("config dump-config-to-files"))
            .count(),
        1,
        "only the first command dumps"
    );
    assert_eq!(
        fs::read_to_string(&hand_written).expect("hand-written"),
        "exists nowhere else"
    );
}

/// Агент прогноза не спрашивает: перед `--update` нет `--get-changes`, а режим называет то,
/// что выгрузка сделала с каталогом — файл, которого она не переписала, оставляет его
/// `INCREMENTAL` (`INV.USE-CASES.THE-DUMP-MODE-IS-FORECAST-IN-THE-SAME-COMMAND`).
#[test]
fn the_agent_asks_no_forecast() {
    let harness = harness(true, Some(true), false);
    remember_the_runner_copy(&harness);
    commit_project(&harness);

    let (code, payload) = run_dump(&harness, &[]);

    assert_eq!(code, 0, "{payload}");
    // Ровно три команды конфигурации: поколение, выгрузка с `--update`, поколение. Вопрос о
    // прогнозе в любом виде был бы лишней командой.
    let lines = commands(&harness);
    let steps: Vec<&str> = lines
        .iter()
        .filter(|line| line.starts_with("config "))
        .map(|line| {
            if line.starts_with("config generation-id") {
                "generation"
            } else if is_a_dump_by_the_runner_copy(line) {
                "dump --update"
            } else {
                line.as_str()
            }
        })
        .collect();
    assert_eq!(
        steps,
        ["generation", "dump --update", "generation"],
        "{lines:?}"
    );
    assert_eq!(payload["data"]["mode"], "INCREMENTAL", "{payload}");
    assert!(payload["data"]["mode_reason"].is_null(), "{payload}");
    let leftovers: Vec<_> = fs::read_dir(&harness.target)
        .expect("target")
        .map(|entry| entry.expect("entry").file_name())
        // `change_detection::scanner::DUMP_START_PROBE`: the binary exports no library.
        .filter(|name| name.to_string_lossy().starts_with(".v8-runner-dump-start-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "the clock probe is removed: {leftovers:?}"
    );
}

/// Основная конфигурация файловой базы (#559): токен, записанный другим инструментом из
/// агента, Конфигуратора и `ibcmd`, сравнивается с токеном агента — равный пропускает
/// выгрузку. Запись без имени инструмента (журнал прежних версий) — отсутствие ответа:
/// выгрузка по изменившемуся не пропускается, и команда не падает.
#[test]
fn a_generation_of_another_tool_skips_a_dump_and_a_record_without_a_tool_does_not() {
    let harness = harness(true, Some(true), false);
    let (first, payload) = run_dump(&harness, &["--force"]);
    assert_eq!(first, 0, "{payload}");
    commit_project(&harness);
    let ledger_file = fs::read_dir(harness.dir.path().join(".local/infobases"))
        .expect("base memory")
        .map(|entry| entry.expect("entry").path().join("generation.json"))
        .next()
        .expect("one remembered base");
    let ledger: Value =
        serde_json::from_str(&read_or_empty(&ledger_file)).expect("generation ledger");
    assert_eq!(ledger["main"]["tool"], "agent", "{ledger}");

    let dumps = |harness: &Harness| {
        commands(harness)
            .iter()
            .filter(|line| line.starts_with("config dump-config-to-files"))
            .count()
    };
    let rewrite = |change: fn(&mut Value)| {
        let mut ledger: Value =
            serde_json::from_str(&read_or_empty(&ledger_file)).expect("generation ledger");
        change(&mut ledger["main"]);
        fs::write(&ledger_file, ledger.to_string()).expect("rewrite ledger");
        // Прошлая выгрузка оставила файлы вне учёта; без фиксации сторож откажет.
        commit_project(&harness);
    };

    // Запись Конфигуратора с тем же токеном: у основной конфигурации файловой базы токены
    // инструментов общие, и выгружать нечего.
    rewrite(|record| record["tool"] = Value::from("designer"));
    let (code, payload) = run_dump(&harness, &[]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["up_to_date"], true, "{payload}");
    assert_eq!(dumps(&harness), 1, "{payload}");

    // Запись без имени инструмента — отсутствие ответа: выгрузка идёт.
    rewrite(|record| {
        record.as_object_mut().expect("record").remove("tool");
    });
    let (code, payload) = run_dump(&harness, &[]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["up_to_date"], false, "{payload}");
    assert_eq!(dumps(&harness), 2, "{payload}");
    // Прогноза нет; двойник переписал каждый файл каталога, и режим по факту — полный.
    assert!(
        !commands(&harness)
            .iter()
            .any(|line| line.contains("--get-changes")),
        "{payload}"
    );
    assert_eq!(payload["data"]["mode"], "FULL", "{payload}");
    assert_eq!(
        payload["data"]["mode_reason"], "platform_rewrote_all",
        "{payload}"
    );
    let ledger: Value =
        serde_json::from_str(&read_or_empty(&ledger_file)).expect("generation ledger");
    assert_eq!(ledger["main"]["tool"], "agent", "{ledger}");

    // Контроль: запись того же инструмента с тем же токеном выгрузку пропускает. Выгрузка
    // выше оставила файлы вне учёта; без фиксации сторож откажет.
    commit_project(&harness);
    let (code, payload) = run_dump(&harness, &[]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["up_to_date"], true, "{payload}");
    assert_eq!(dumps(&harness), 2, "{payload}");
}

/// Без копии описи раннера выгрузка по изменившемуся идёт полной поверх каталога —
/// агенту уходит команда без `--update`, ответ называет `FULL` и причину, а прежнее
/// поколение не даёт её пропустить.
#[test]
fn a_directory_without_a_version_file_is_dumped_full_without_the_generation_skip() {
    let harness = harness(true, Some(true), false);
    let (first, payload) = run_dump(&harness, &["--force"]);
    assert_eq!(first, 0, "{payload}");
    fs::remove_file(
        harness
            .dir
            .path()
            .join(".local/infobases/origin/dump-info/main/ConfigDumpInfo.xml"),
    )
    .expect("the runner copy the full dump recorded");
    commit_project(&harness);

    let (second, payload) = run_dump(&harness, &[]);

    assert_eq!(second, 0, "{payload}");
    assert_eq!(payload["data"]["mode"], "FULL", "{payload}");
    assert_eq!(payload["data"]["up_to_date"], false, "{payload}");
    assert!(
        payload["data"]["message"].as_str().is_some_and(|message| {
            message.contains("no version file ConfigDumpInfo.xml")
                && message.contains("ran full instead of incremental")
        }),
        "{payload}"
    );
    let dumps: Vec<_> = commands(&harness)
        .into_iter()
        .filter(|line| line.starts_with("config dump-config-to-files"))
        .collect();
    assert_eq!(dumps.len(), 2, "{dumps:?}");
    assert!(
        dumps[1].starts_with("config dump-config-to-files --dir=target/")
            && !dumps[1].contains("--update"),
        "{dumps:?}"
    );
}

/// Явная полная выгрузка восстанавливает дерево и память даже при прежнем поколении.
#[test]
fn a_full_dump_repeats_even_when_the_generation_is_unchanged() {
    let harness = harness(true, Some(true), false);
    let (first, payload) = run_dump(&harness, &["--force"]);
    assert_eq!(first, 0, "{payload}");
    fs::write(harness.target.join("local-edit.txt"), "local edit").expect("local edit");

    let (second, payload) = run_dump(&harness, &["--force"]);
    assert_eq!(second, 0, "{payload}");
    assert_eq!(payload["data"]["up_to_date"], false, "{payload}");
    assert!(!harness.target.join("local-edit.txt").exists());
    assert_eq!(
        commands(&harness)
            .iter()
            .filter(|line| line.starts_with("config dump-config-to-files"))
            .count(),
        2
    );
}

/// Чужой агент: раннер ничего не поднимает, подключается по `attach`, читает результат
/// из объявленного `base-dir` и не гасит процесс, который не поднимал.
#[test]
fn an_attached_agent_is_used_without_launching_or_stopping_anything() {
    let harness = harness(true, Some(true), true);

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert!(
        harness.target.join("Configuration.xml").is_file(),
        "the attached agent dump was not published into the target"
    );
    assert!(
        !harness.designer_args_log.exists(),
        "an attached agent is never launched by the runner"
    );
    let lines = commands(&harness);
    assert_eq!(
        lines.first().map(String::as_str),
        Some("options set --show-prompt=no --output-format=json"),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line == "common shutdown"),
        "the runner must not stop an agent it did not start: {lines:?}"
    );
}

/// Квитанция чужого агента называет адрес из `attach` — хост и порт, к которым раннер
/// подключился, без учётных данных.
#[test]
fn an_attached_agent_session_is_named_in_the_receipt() {
    let harness = harness(false, Some(true), true);

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_eq!(code, 0, "{payload}");
    let receipt = &payload["data"]["provider"];
    assert_eq!(
        receipt["endpoint"],
        serde_json::json!({"mode": "attached", "address": format!("127.0.0.1:{}", harness.port)}),
        "{payload}"
    );
    assert!(
        !receipt.to_string().contains(AGENT_PASSWORD),
        "the receipt carries no credentials: {receipt}"
    );
}

/// Чужой агент, которому команда не дала ни одной команды запроса: сессия открыта, соединение
/// с базой закрыто служебной командой, а работы исполнитель не получил. Закрытие чужого
/// агента снимает отметку работы само — как и завершение управляемого.
#[test]
fn an_attached_agent_released_without_a_request_command_gives_no_work() {
    let harness = harness(false, Some(true), true);
    let config = fs::read_to_string(&harness.config_path).expect("config");
    let with_extensions = config.replace(
        "providers:\n  dump: agent\n",
        "providers:\n  dump: agent\n  extensions: agent\n",
    );
    assert_ne!(config, with_extensions, "the sample names its providers");
    fs::write(&harness.config_path, with_extensions).expect("rewrite config");

    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
            "extensions",
        ])
        .output()
        .expect("run extensions");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json envelope");

    assert_eq!(output.status.code(), Some(0), "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], false, "{payload}");
    let lines = commands(&harness);
    assert!(
        lines.iter().any(|line| line == "common disconnect-ib"),
        "the attached agent was released: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("config ")),
        "no request command reached the agent: {lines:?}"
    );
}

/// Готовность агента доказывает аутентификация: открытый порт с отвергнутым паролем —
/// отказ среды, а не попытка работать дальше.
#[test]
fn a_rejected_password_is_an_environment_refusal_even_though_the_port_answers() {
    let harness = harness(true, Some(false), false);

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(
        payload["error"]["code"], "environment_unavailable",
        "{payload}"
    );
    // Слой назван полем, а не прозой (`INV.WIRE.AN-ENVIRONMENT-REFUSAL-NAMES-ITS-LAYER`).
    assert_eq!(payload["error"]["layer"], "infobase_user", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("rejected the credentials")),
        "{payload}"
    );
    // Агент запущен, но сессия не открылась: запуск процесса сессии работой не считается.
    assert_ne!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert!(
        !harness.target.join("Configuration.xml").exists(),
        "nothing may be published after a refused session"
    );
}

/// Агент для файловой цели без платформы на этой машине — отказ на выборе
/// исполнителя: к двойнику никто не подключается.
#[test]
fn a_managed_agent_without_the_local_platform_is_refused_before_any_connection() {
    let harness = harness(false, Some(true), false);

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(
        payload["error"]["code"], "environment_unavailable",
        "{payload}"
    );
    assert_eq!(payload["error"]["layer"], "platform", "{payload}");
    let receipt = &payload["data"]["provider"];
    assert!(receipt["selected"].is_null(), "{payload}");
    assert_eq!(receipt["skipped"][0]["provider"], "agent", "{payload}");
    assert!(
        receipt["skipped"][0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("1cv8")),
        "{payload}"
    );
    assert!(
        !harness.commands_log.exists(),
        "no session may be opened when the local platform is missing"
    );
}

/// Чужая точка входа, которая не отвечает, — типизированный отказ; свой процесс рядом
/// не поднимается.
#[test]
fn an_unreachable_attached_agent_is_refused_and_no_process_is_launched_instead() {
    let harness = harness(true, None, true);

    let (code, payload) = run_dump(&harness, &["--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(
        payload["error"]["code"], "environment_unavailable",
        "{payload}"
    );
    assert_eq!(payload["error"]["layer"], "agent_endpoint", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("unreachable")),
        "{payload}"
    );
    assert_ne!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert!(
        payload["data"]["provider"].get("endpoint").is_none(),
        "{payload}"
    );
    assert!(
        !harness.designer_args_log.exists(),
        "an attached endpoint must never be replaced by a managed launch"
    );
}

/// Ключи двух режимов не смешиваются: `attach` с ключами запуска — ошибка валидации.
#[test]
fn attach_does_not_mix_with_launch_keys() {
    let harness = harness(true, None, false);
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(
        &harness.config_path,
        config.replace(
            &format!("    port: {}\n", harness.port),
            &format!("    attach: 127.0.0.1:{}\n    port: 1600\n", harness.port),
        ),
    )
    .expect("rewrite config");

    let (code, payload) = run_dump(&harness, &["--force", "--dry-run"]);

    assert_ne!(code, 0, "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("tools.designer_agent.attach")),
        "{payload}"
    );
}

/// `pull --all` через агента: состав базы читается `config extensions properties get
/// --all-extensions` (у агента нет команды списка, замер #187), и расширение без набора
/// выгружается в `src/ext/<Name>` и объявляется.
#[test]
fn pull_all_through_the_agent_reads_the_installed_extensions() {
    let harness = harness(true, Some(true), false);
    commit_project(&harness);

    let (code, payload) = run_dump(&harness, &["--all"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["declared"],
        serde_json::json!([{"name": "Зонд", "type": "EXTENSION", "path": "src/ext/Зонд"}]),
        "{payload}"
    );
    let commands = commands(&harness);
    assert!(
        commands.contains(&"config extensions properties get --all-extensions".to_owned()),
        "{commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|command| command.starts_with("config dump-config-to-files")
                && command.contains("--extension=Зонд")),
        "{commands:?}"
    );
    let project = fs::read_to_string(&harness.config_path).expect("project file");
    assert!(project.contains("name: 'Зонд'"), "{project}");
}

/// Имя из ответа агента, не являющееся идентификатором, — неверный вывод: отказ до первой
/// выгрузки, проектный файл не тронут.
#[test]
fn pull_all_through_the_agent_refuses_a_name_that_is_not_an_identifier() {
    let harness = harness(true, Some(true), false);
    commit_project(&harness);
    harness
        .extensions
        .as_ref()
        .expect("agent")
        .lock()
        .expect("extensions")[0]
        .name = "Bad Name".to_owned();
    let before = fs::read_to_string(&harness.config_path).expect("project file");

    let (code, payload) = run_dump(&harness, &["--all"]);

    assert_ne!(code, 0, "{payload}");
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("Bad Name"), "{message}");
    assert!(
        !commands(&harness)
            .iter()
            .any(|command| command.starts_with("config dump-config-to-files")),
        "{:?}",
        commands(&harness)
    );
    assert_eq!(
        fs::read_to_string(&harness.config_path).expect("project file"),
        before
    );
}

/// `upload` исполняется Конфигуратором, но наличие расширения у кластера спрашивает
/// агент. Даже последующий отказ процесса не должен потерять адрес уже открытой сессии.
#[test]
fn an_upload_receipt_names_the_agent_used_by_its_extension_probe() {
    let harness = harness(true, Some(true), true);
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(
        &harness.config_path,
        config.replace(
            &format!("File={}", harness.dir.path().join("ib").display()),
            "Srvr=127.0.0.1:1541;Ref=receipt",
        ),
    )
    .expect("cluster config");
    let artifact = harness.dir.path().join("receipt.cfe");
    fs::write(&artifact, "fixture").expect("artifact");
    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
            "upload",
            "--path",
            &artifact.display().to_string(),
            "--extension",
            "NewReceiptExtension",
        ])
        .output()
        .expect("upload");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    // Двойник Конфигуратора обслуживает только запуск агента, обычную загрузку отвергает.
    assert!(!output.status.success(), "{payload}");
    assert!(
        harness.designer_args_log.exists(),
        "upload reached the Designer: {payload}"
    );
    assert!(
        read_or_empty(&harness.commands_log).contains("config extensions properties get"),
        "the agent was asked: {payload}"
    );
    assert_eq!(
        payload["data"]["provider"]["selected"], "designer",
        "{payload}"
    );
    assert_eq!(
        payload["data"]["provider"]["endpoint"],
        serde_json::json!({
            "mode": "attached", "address": format!("127.0.0.1:{}", harness.port),
        }),
        "{payload}"
    );
}
