//! Сборка через агентский shell Конфигуратора: одна сессия на команду.
//!
//! Двойник агента (`support::fake_agent`) принимает загрузку только из каталога, в
//! котором видит исходники, — так проверяется, что раннер выставил их агенту ссылкой.
//! Загрузка и обновление базы идут в одной сессии; сборка без изменений сессию не
//! открывает; изменённый файл грузится частично со списком; после удачной загрузки
//! поколение записано, и выгрузка после сборки ничего не выгружает.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use support::fake_agent::{
    read_or_empty, serve_managed_launches_on_a_reserved_port, write_fake_designer_for_user,
    FakeAgent, Hold, HoldReply, AGENT_PASSWORD,
};
use support::{
    interrupt_at_hold, temp_workspace, v8_runner_command, CRITICAL_INTERRUPTION_DEFERRED,
};

struct Harness {
    dir: tempfile::TempDir,
    config_path: PathBuf,
    commands_log: PathBuf,
    designer_args_log: PathBuf,
    sources: PathBuf,
    /// Порт, объявленный в `tools.designer_agent.port`.
    port: u16,
}

fn harness() -> Harness {
    harness_holding(None)
}

/// Стенд, двойник которого держит команду `hold`, пока тест её не отпустит.
fn harness_holding(hold: Option<Hold>) -> Harness {
    harness_holding_password(hold, AGENT_PASSWORD)
}

fn harness_holding_password(hold: Option<Hold>, password: &str) -> Harness {
    harness_holding_credentials(hold, "", password)
}

fn harness_holding_credentials(hold: Option<Hold>, user: &str, password: &str) -> Harness {
    let dir = temp_workspace();
    let root = dir.path().to_path_buf();
    let sources = root.join("project").join("configuration");
    let work_path = root.join("work");
    fs::create_dir_all(sources.join("Catalogs")).expect("sources");
    fs::write(sources.join("Configuration.xml"), "<Configuration/>").expect("root");
    fs::write(sources.join("Catalogs").join("Items.xml"), "<Catalog/>").expect("catalog");
    fs::create_dir_all(&work_path).expect("work dir");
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
    agent.extensions.lock().unwrap()[0].name = "ext".to_owned();
    agent.hold = hold;
    agent.any_credentials = !user.is_empty() || password != AGENT_PASSWORD;
    agent.connect_log = (password != AGENT_PASSWORD).then_some("previous connection diagnostic");
    // Двойник держит объявленный порт занятым весь прогон и отвечает ключом, который
    // раннер передал агенту.
    let port = serve_managed_launches_on_a_reserved_port(agent, None);
    write_fake_designer_for_user(
        &bin.join("1cv8"),
        &designer_args_log,
        &designer_pid_file,
        &base_dir_file,
        user,
    );
    let config_path = root.join("v8project.yaml");
    fs::write(
        &config_path,
        format!(
            "workPath: {work}\nformat: DESIGNER\nproviders:\n  build: agent\n  dump: agent\ninfobase:\n  connection: 'File={ib}'\n  user: {user}\n  password: {password}\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/configuration\ntools:\n  platform:\n    path: {platform}\n    strict: true\n    version: '8.3.27'\n  designer_agent:\n    port: {port}\n",
            work = work_path.display(),
            ib = root.join("ib").display(),
            user = serde_json::to_string(user).expect("YAML user"),
            password = serde_json::to_string(password).expect("YAML string"),
            platform = root.join("platform").display(),
        ),
    )
    .expect("write config");
    support::memory::remember_base(
        &root,
        "origin",
        support::memory::Base::File(&root.join("ib")),
        &[support::memory::Set::configuration("main", &sources)],
    );
    Harness {
        config_path,
        commands_log,
        designer_args_log,
        sources,
        port,
        dir,
    }
}

/// Разовый агент, как до живого: тест проверяет его подъём и снятие на каждую команду.
/// Конфигурация кончается блоком `tools.designer_agent`, и ключ ложится в него.
fn one_shot(harness: &Harness) {
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(&harness.config_path, format!("{config}    live: false\n")).expect("live off");
}

fn run(harness: &Harness, arguments: &[&str]) -> (i32, Value) {
    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
        ])
        .args(arguments)
        .output()
        .expect("run command");
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "`{}` printed no json envelope: {error}\nstdout: {}\nstderr: {}",
            arguments.join(" "),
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

/// The platform's diagnostic batch must survive a generic terminal error, with
/// decoded credentials hidden in both the failed envelope and the transcript.
#[test]
fn failed_agent_load_keeps_the_file_reason_and_stage_without_escaped_credentials() {
    let signals = temp_workspace();
    let release = signals.path().join("release");
    fs::write(&release, "").expect("release before dispatch");
    let password = concat!("privatecredential", "\"", "\\", "\n", "pass");
    let harness = harness_holding_password(
        Some(Hold {
            command: "config load-config-from-files".into(),
            started: signals.path().join("started"),
            release,
            reply: HoldReply::JsonMessages(
                r#"[{"type":"log","message":"Reports/Sales/Forms/Main/Ext/Form.xml: Invalid data path Rows.Reference; credential \u0070rivatecredential\"\\\npass","body":{"\u0070rivatecredential\"\\\npass":"private response"}}]
[{"type":"error","error-type":"ConfigFilesError","message":"configuration files rejected"}]
"#,
            ),
        }),
        password,
    );
    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
            "push",
        ])
        .output()
        .expect("push");
    assert!(!output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("failed envelope");
    assert_eq!(payload["error"]["code"], "platform_failure", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    for expected in [
        "agent load",
        "ConfigFilesError",
        "Reports/Sales/Forms/Main/Ext/Form.xml",
        "Invalid data path Rows.Reference",
        "configuration files rejected",
    ] {
        assert!(message.contains(expected), "missing {expected}: {message}");
    }
    let transcript = fs::read_to_string(
        harness
            .dir
            .path()
            .join("work/logs/platform/build-agent.log"),
    )
    .expect("transcript");
    let all_display = format!(
        "{}{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        transcript
    );
    for private in [password, "privatecredential", "rivatecredential"] {
        assert!(
            !all_display.contains(private),
            "credential leaked: {all_display}"
        );
    }
    assert!(transcript.contains("previous connection diagnostic"));
    assert!(
        !message.contains("previous connection diagnostic"),
        "another command must not contaminate this failure"
    );
    assert!(transcript.contains("Invalid data path Rows.Reference"));
    assert!(transcript.contains("***"));
    assert!(
        !commands(&harness)
            .iter()
            .any(|line| line.starts_with("config update-db-cfg")),
        "a refused load must not apply"
    );
}

#[test]
fn malformed_and_truncated_agent_replies_keep_their_class_without_raw_secrets() {
    for text in [
        r#"[{"type":"privatecredential\"\\\npass"}]"#,
        r#"[{"type":"error","message":"privatecredential\"\\\npass"}"#,
    ] {
        let signals = temp_workspace();
        let release = signals.path().join("release");
        fs::write(&release, "").expect("release");
        let password = concat!("privatecredential", "\"", "\\", "\n", "pass");
        let harness = harness_holding_password(
            Some(Hold {
                command: "config load-config-from-files".into(),
                started: signals.path().join("started"),
                release,
                reply: HoldReply::Prose { text, close: true },
            }),
            password,
        );
        let (code, payload) = run(&harness, &["push"]);
        assert_ne!(code, 0);
        assert_eq!(payload["error"]["code"], "invalid_output", "{payload}");
        let transcript = fs::read_to_string(
            harness
                .dir
                .path()
                .join("work/logs/platform/build-agent.log"),
        )
        .expect("transcript");
        for display in [payload.to_string(), transcript] {
            assert!(!display.contains("privatecredential"), "{display}");
            assert!(!display.contains(password), "{display}");
        }
        assert!(
            payload["error"]["message"]
                .as_str()
                .unwrap()
                .contains("omitted"),
            "{payload}"
        );
    }
}

#[test]
fn agent_secrets_are_masked_before_the_terminal_excerpt_boundary() {
    let password = concat!("privatecredential", "\"", "\\", "\n", "pass");
    let reply = format!(
        "{}\n",
        serde_json::json!([
            {"type":"log", "message":"Forms/Main/Ext/Form.xml: invalid data path"},
            {"type":"error", "error-type":"ConfigFilesError", "message":format!("{}{password}", "д".repeat(2044))}
        ])
    );
    // The asynchronous fake server needs a static reply. Retain one bounded
    // diagnostic fixture for this integration-test process's lifetime.
    let reply = Box::leak(reply.into_boxed_str());
    let signals = temp_workspace();
    let release = signals.path().join("release");
    fs::write(&release, "").expect("release");
    let harness = harness_holding_password(
        Some(Hold {
            command: "config load-config-from-files".into(),
            started: signals.path().join("started"),
            release,
            reply: HoldReply::JsonMessages(reply),
        }),
        password,
    );
    let (_, payload) = run(&harness, &["push"]);
    assert_eq!(payload["error"]["code"], "platform_failure", "{payload}");
    let message = payload["error"]["message"].as_str().unwrap();
    assert!(
        !message.contains("priv"),
        "a secret prefix must not survive the excerpt boundary"
    );
    assert!(message.contains("Forms/Main/Ext/Form.xml"), "{payload}");
    assert!(message.contains("***"));
    let transcript = fs::read_to_string(
        harness
            .dir
            .path()
            .join("work/logs/platform/build-agent.log"),
    )
    .expect("transcript");
    assert!(!transcript.contains("privatecredential"));
}

#[test]
fn an_agent_closed_with_stderr_keeps_the_failure_class_and_omits_raw_bytes() {
    let signals = temp_workspace();
    let release = signals.path().join("release");
    fs::write(&release, "").expect("release");
    let harness = harness_holding(Some(Hold {
        command: "config load-config-from-files".into(),
        started: signals.path().join("started"),
        release,
        reply: HoldReply::StderrThenClose(r#"{"password":"\u0061gentpass"}"#),
    }));
    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
            "push",
        ])
        .output()
        .expect("push");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("envelope");
    assert!(!output.status.success());
    assert_eq!(payload["error"]["code"], "platform_failure", "{payload}");
    assert!(payload["error"]["message"]
        .as_str()
        .unwrap()
        .contains("omitted"));
    let transcript = fs::read_to_string(
        harness
            .dir
            .path()
            .join("work/logs/platform/build-agent.log"),
    )
    .expect("transcript");
    let display = format!(
        "{}{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        transcript
    );
    assert!(!display.contains("agentpass"));
    assert!(!display.contains("gentpass"));
}

#[test]
fn overlapping_agent_user_and_password_never_disclose_a_password_suffix() {
    let signals = temp_workspace();
    let release = signals.path().join("release");
    fs::write(&release, "").expect("release");
    let harness = harness_holding_credentials(
        Some(Hold {
            command: "config load-config-from-files".into(),
            started: signals.path().join("started"),
            release,
            reply: HoldReply::JsonMessages(
                r#"[{"type":"log","message":"Forms/Main/Ext/Form.xml: alicePrivateSuffix"}]
[{"type":"error","error-type":"ConfigFilesError","message":"alice could not load files"}]
"#,
            ),
        }),
        "alice",
        "alicePrivateSuffix",
    );
    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
            "push",
        ])
        .output()
        .expect("push");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("envelope");
    assert_eq!(payload["error"]["code"], "platform_failure", "{payload}");
    assert!(payload["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Forms/Main/Ext/Form.xml"));
    let transcript = fs::read_to_string(
        harness
            .dir
            .path()
            .join("work/logs/platform/build-agent.log"),
    )
    .expect("transcript");
    let all = format!(
        "{}{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        transcript
    );
    assert!(!all.contains("alicePrivateSuffix"), "{all}");
    assert!(!all.contains("PrivateSuffix"), "{all}");
}

#[test]
fn agent_diagnostics_keep_the_cause_when_a_password_contains_structural_syntax() {
    for (password, reply) in [
        (
            "prefix /P private",
            r#"[{"type":"log","message":"Form.xml: prefix /P private parser rejected"}]
[{"type":"error","error-type":"ConfigFilesError","message":"load failed"}]
"#,
        ),
        (
            "prefix Pwd=private; suffix",
            r#"[{"type":"log","message":"Form.xml: prefix Pwd=private; suffix; parser rejected"}]
[{"type":"error","error-type":"ConfigFilesError","message":"load failed"}]
"#,
        ),
        (
            "prefix http://alice:private@host suffix",
            r#"[{"type":"log","message":"Form.xml: prefix http://alice:private@host suffix parser rejected"}]
[{"type":"error","error-type":"ConfigFilesError","message":"load failed"}]
"#,
        ),
    ] {
        let signals = temp_workspace();
        let release = signals.path().join("release");
        fs::write(&release, "").expect("release");
        let harness = harness_holding_password(
            Some(Hold {
                command: "config load-config-from-files".into(),
                started: signals.path().join("started"),
                release,
                reply: HoldReply::JsonMessages(reply),
            }),
            password,
        );
        let output = v8_runner_command()
            .args([
                "--config",
                &harness.config_path.display().to_string(),
                "--json-message",
                "push",
            ])
            .output()
            .expect("push");
        let payload: Value = serde_json::from_slice(&output.stdout).expect("envelope");
        assert_eq!(payload["error"]["code"], "platform_failure", "{payload}");
        let message = payload["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("Form.xml") && message.contains("parser rejected"),
            "{message}"
        );
        let transcript = fs::read_to_string(
            harness
                .dir
                .path()
                .join("work/logs/platform/build-agent.log"),
        )
        .expect("transcript");
        let display = format!(
            "{}{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
            transcript
        );
        assert!(!display.contains(password), "{display}");
        assert!(
            !display.contains("prefix"),
            "a credential fragment survived: {display}"
        );
    }
}

/// Загрузка исходников и обновление базы — два шага одного разговора; после удачной
/// загрузки записано поколение.
#[test]
fn a_managed_build_loads_and_updates_in_one_session_and_records_the_generation() {
    let harness = harness();
    one_shot(&harness);

    let (code, payload) = run(&harness, &["build"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert_eq!(payload["data"]["steps"][0]["mode"], "full", "{payload}");
    // Объявленный порт уходит агенту как есть.
    let designer_args = read_or_empty(&harness.designer_args_log);
    assert!(
        designer_args.contains(&format!("/AgentPort {} ", harness.port)),
        "{designer_args}"
    );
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
    assert!(
        lines.get(3).is_some_and(|line| line
            .starts_with("config load-config-from-files --dir=build/")
            && !line.contains("--update-config-dump-info")),
        "{lines:?}"
    );
    assert_eq!(
        &lines[4..8],
        &[
            "common disconnect-ib",
            "common connect-ib",
            "config update-db-cfg --dynamic-disable",
            "config generation-id",
        ],
        "{lines:?}"
    );
    assert_eq!(
        lines.last().map(String::as_str),
        Some("common disconnect-ib"),
        "{lines:?}"
    );
    assert_eq!(
        read_or_empty(&harness.designer_args_log).lines().count(),
        1,
        "one agent process per command"
    );
    // Журнал поколений лежит под памятью базы в localPath, запись — на набор.
    let bases: Vec<_> = fs::read_dir(harness.dir.path().join(".local/infobases"))
        .expect("base memory")
        .map(|entry| entry.expect("entry").path())
        .collect();
    let [base] = bases.as_slice() else {
        panic!("one remembered base: {bases:?}");
    };
    let ledger: Value = serde_json::from_str(&read_or_empty(&base.join("generation.json")))
        .expect("generation ledger");
    let record = &ledger["main"];
    assert_eq!(record["after"], "build");
    assert_eq!(record["tool"], "agent");
    assert!(record["token"]
        .as_str()
        .is_some_and(|token| token.len() == 40));
}

/// `push --no-apply` через агента грузит без `update-db-cfg`; `apply` применяет командой
/// своей сессии и переносит запись поколения (`INV.CLI.APPLY-IS-A-SEPARATE-STEP`).
#[test]
fn an_agent_push_without_apply_leaves_the_update_to_apply() {
    let harness = harness();

    let (code, payload) = run(&harness, &["push", "--no-apply"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["steps"][0]["applied"], false, "{payload}");
    let lines = commands(&harness);
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("config load-config-from-files")),
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("config update-db-cfg")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line == "common disconnect-ib"),
        "{lines:?}"
    );
    let before = lines.len();

    let (code, payload) = run(&harness, &["apply"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert_eq!(
        payload["data"]["steps"][0]["outcome"], "applied",
        "{payload}"
    );
    assert_eq!(
        payload["data"]["steps"][0]["generation"], "recorded",
        "{payload}"
    );
    let lines = commands(&harness);
    assert!(
        lines[before..]
            .iter()
            .any(|line| line == "config update-db-cfg --dynamic-disable"),
        "{lines:?}"
    );
}

/// Сборка без изменений не поднимает агента и не открывает сессию.
#[test]
fn a_build_without_changes_opens_no_session() {
    let harness = harness();
    let (first, payload) = run(&harness, &["build"]);
    assert_eq!(first, 0, "{payload}");
    let commands_after_first = commands(&harness).len();

    let (second, payload) = run(&harness, &["build"]);

    assert_eq!(second, 0, "{payload}");
    assert_eq!(payload["data"]["steps"][0]["mode"], "skipped", "{payload}");
    assert_eq!(commands(&harness).len(), commands_after_first);
    assert_eq!(read_or_empty(&harness.designer_args_log).lines().count(), 1);
}

/// Отправка, которой грузить нечего, может поднять живого агента заранее и подключить его к базе,
/// пока идёт разбор. Подключение живёт с агентом, а не с работой: оно остаётся, а работы агент не
/// получает — кроме подключения, ему ничего не приходит (#644,
/// `INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`,
/// `INV.PLATFORM.A-LIVE-AGENT-STARTS-WHILE-THE-COMMAND-PREPARES`).
#[test]
fn a_push_with_nothing_to_load_leaves_the_early_agent_connected_without_work() {
    let harness = harness();
    let (first, payload) = run(&harness, &["build"]);
    assert_eq!(first, 0, "{payload}");
    let (stopped, payload) = run(&harness, &["agent", "stop"]);
    assert_eq!(stopped, 0, "{payload}");
    let before = commands(&harness).len();
    // Поднимет ли вторая отправка агента, зависит от того, кончится ли её разбор раньше подъёма:
    // проверяется обещание, верное в обоих случаях, — работы агент не получает.

    let (second, payload) = run(&harness, &["build"]);

    assert_eq!(second, 0, "{payload}");
    assert_eq!(payload["data"]["steps"][0]["mode"], "skipped", "{payload}");
    let after = commands(&harness);
    assert!(
        after[before..]
            .iter()
            .all(|line| line.starts_with("options set") || line == "common connect-ib"),
        "{after:?}"
    );
}

/// После полной загрузки вторая, частичная, отправка берёт оставшееся подключение (#644,
/// `INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`).
#[test]
fn a_second_push_does_not_connect_the_live_agent_again() {
    let harness = harness();
    let (first, payload) = run(&harness, &["build"]);
    assert_eq!(first, 0, "{payload}");
    let before = commands(&harness).len();
    fs::write(
        harness.sources.join("Catalogs").join("Items.xml"),
        "<Catalog changed='1'/>",
    )
    .expect("change");

    let (second, payload) = run(&harness, &["build"]);

    assert_eq!(second, 0, "{payload}");
    let lines = commands(&harness);
    let count = |prefix: &str| lines.iter().filter(|line| line.starts_with(prefix)).count();
    assert_eq!(count("config load-config-from-files"), 2, "{lines:?}");
    assert_eq!(count("common connect-ib"), 2, "{lines:?}");
    assert_eq!(count("common disconnect-ib"), 1, "{lines:?}");
    assert!(
        !lines[before..]
            .iter()
            .any(|line| line == "common connect-ib" || line == "common disconnect-ib"),
        "{lines:?}"
    );
}

#[test]
fn a_support_change_uses_a_protected_full_push() {
    let harness = harness();
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(&harness.config_path, config.replace("  build: agent\n", "")).expect("default push");
    let (code, payload) = run(&harness, &["push", "--force"]);
    assert_eq!(code, 0, "{payload}");

    let ext = harness.sources.join("Ext");
    fs::create_dir_all(ext.join("ParentConfigurations")).expect("vendor directory");
    let settings = ext.join("ParentConfigurations.bin");
    fs::write(&settings, "support").expect("settings");
    fs::write(ext.join("ParentConfigurations/Vendor.cf"), "vendor").expect("vendor");
    let before = commands(&harness);
    for args in [&["push", "--dry-run"][..], &["push"][..]] {
        let (code, payload) = run(&harness, args);
        assert_eq!(code, 0, "{payload}");
        let data = &payload["data"];
        assert_eq!(data["provider"]["selected"], "agent", "{payload}");
        assert_eq!(data["provider"]["reason"], "whole", "{payload}");
        assert_eq!(data["steps"][0]["mode"], "full", "{payload}");
        if args.contains(&"--dry-run") {
            assert_eq!(commands(&harness), before);
        } else {
            assert_eq!(data["steps"][0]["applied"], true, "{payload}");
        }
    }
    let lines = commands(&harness);
    let load = lines[before.len()..]
        .iter()
        .find(|line| line.starts_with("config load-config-from-files"))
        .expect("agent load");
    assert!(!load.contains("--partial"), "{load}");

    fs::write(settings, "updated support").expect("change settings");
    assert_generation_conflict_before_load(&harness);
}

/// Изменённый файл грузится частично, со списком путей относительно каталога загрузки.
#[test]
fn a_changed_file_loads_partially_with_a_list_file() {
    let harness = harness();
    let (first, payload) = run(&harness, &["build"]);
    assert_eq!(first, 0, "{payload}");
    fs::write(
        harness.sources.join("Catalogs").join("Items.xml"),
        "<Catalog changed='1'/>",
    )
    .expect("change");

    let (second, payload) = run(&harness, &["build"]);

    assert_eq!(second, 0, "{payload}");
    assert_eq!(
        payload["data"]["steps"][0]["mode"]["partial"]["file_count"], 1,
        "{payload}"
    );
    let lines = commands(&harness);
    assert!(
        lines.iter().any(
            |line| line.starts_with("config load-config-from-files --dir=build/")
                && line.contains(" --partial --list-file=build/")
        ),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|line| line == "list: Catalogs/Items.xml"),
        "{lines:?}"
    );
}

/// Инкрементальная выгрузка после сборки видит то же поколение и ничего не выгружает.
#[test]
fn an_incremental_dump_after_a_build_with_an_unchanged_generation_dumps_nothing() {
    let harness = harness();
    let (build, payload) = run(&harness, &["build"]);
    assert_eq!(build, 0, "{payload}");
    // Копия описи — как после прежнего `pull`, что бы ни оставило освежение после сборки (#646).
    support::memory::remember_version_file(
        harness.dir.path(),
        "origin",
        support::memory::Base::File(&harness.dir.path().join("ib")),
        &support::memory::Set::configuration("main", &harness.sources),
        "<ConfigDumpInfo version=\"2.20\"/>",
    );
    // Проверяем выгрузку в проект с зафиксированными исходниками.
    let project = harness.sources.parent().expect("project dir");
    support::commit_sources(project);

    // Полная сборка сама освежает опись (`--config-dump-info-only`, #646): смотрим только команды выгрузки.
    let before_dump = commands(&harness).len();
    assert!(
        commands(&harness)
            .iter()
            .any(|line| line.contains("--config-dump-info-only")),
        "a full build refreshes the version file"
    );

    let (dump, payload) = run(&harness, &["dump"]);

    assert_eq!(dump, 0, "{payload}");
    assert_eq!(payload["data"]["up_to_date"], true, "{payload}");
    assert!(
        payload["data"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("since the last build")),
        "{payload}"
    );
    assert!(
        !commands(&harness)[before_dump..]
            .iter()
            .any(|line| line.starts_with("config dump-config-to-files")),
        "nothing may be dumped for an unchanged generation"
    );
    assert!(
        harness.sources.join("Catalogs").join("Items.xml").is_file(),
        "a skipped dump leaves the sources alone"
    );
}

/// Квитанции живого агента в ответе: поле `live` везде, где оно есть.
fn lives(payload: &Value) -> Vec<Value> {
    let mut found = Vec::new();
    let mut stack = vec![payload];
    while let Some(value) = stack.pop() {
        match value {
            Value::Object(map) => {
                for (key, inner) in map {
                    if key == "live" && inner.is_object() {
                        found.push(inner.clone());
                    } else {
                        stack.push(inner);
                    }
                }
            }
            Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    found
}

/// Команды одной рабочей копии идут через одного живого агента: `push` его поднимает, а
/// `status`, полный и инкрементальный `pull` берут его, не поднимая `1cv8` снова
/// (`INV.PLATFORM.A-MANAGED-AGENT-OUTLIVES-THE-COMMAND`); квитанция каждой команды говорит, что
/// агент взят и остался жить (`INV.WIRE.A-RECEIPT-SAYS-WHETHER-THE-AGENT-WAS-LIVE`).
#[test]
fn push_status_and_pull_share_one_live_agent() {
    let harness = harness();
    let (code, payload) = run(&harness, &["push"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        lives(&payload),
        [serde_json::json!({"reused": false, "holders": [], "kept": true})],
        "{payload}"
    );
    let project = harness.sources.parent().expect("project dir");
    fs::write(project.join(".gitignore"), "ConfigDumpInfo.xml\n").expect("gitignore");
    support::commit_sources(project);

    for (arguments, opens) in [
        (&["status"][..], true),
        (&["pull", "--force"][..], true),
        (&["pull"][..], false),
    ] {
        let (code, payload) = run(&harness, arguments);
        assert_eq!(code, 0, "{arguments:?}: {payload}");
        // Выгрузка в исходники — правка рабочей копии: следующий `pull` без `--force`
        // переписывает только то, что есть в истории.
        support::commit_sources(project);
        let lives = lives(&payload);
        assert!(!opens || !lives.is_empty(), "{arguments:?}: {payload}");
        assert!(
            lives
                .iter()
                .all(|live| live["reused"] == true && live["kept"] == true),
            "{arguments:?}: {payload}"
        );
    }
    assert_eq!(
        read_or_empty(&harness.designer_args_log).lines().count(),
        1,
        "one 1cv8 for every command of the working copy"
    );
}

/// Прогон сборки, который прерывают, пока двойник держит `command`: отвечает он `reply`.
fn build_interrupted_at(command: &str, reply: HoldReply) -> (i32, Value, Vec<String>) {
    let marks = temp_workspace();
    let (started, release) = (marks.path().join("started"), marks.path().join("release"));
    let harness = harness_holding(Some(Hold {
        command: command.to_owned(),
        started: started.clone(),
        release: release.clone(),
        reply,
    }));
    let mut runner = v8_runner_command();
    runner.args([
        "--config",
        &harness.config_path.display().to_string(),
        "--json-message",
        "build",
    ]);
    let (code, payload) = interrupt_at_hold(
        runner,
        &marks.path().join("actions.log"),
        &started,
        &release,
        CRITICAL_INTERRUPTION_DEFERRED,
    );
    let lines = commands(&harness);
    (code, payload, lines)
}

/// Сообщение шага, который не удался: за ним в ответе идут пропущенные наборы.
fn step_message(payload: &Value) -> String {
    payload["data"]["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|step| step["ok"] == false)
        .and_then(|step| step["message"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// Загрузка, отложившая отмену и потом отказавшая или оборвавшая сессию, остаётся отказом,
/// но отложенную отмену называет первой в тексте шага (#317).
#[test]
fn a_load_that_fails_after_a_deferred_cancellation_names_it() {
    for (reply, failure) in [
        (HoldReply::Error, "agent command failed"),
        (HoldReply::Close, "ended before a reply"),
    ] {
        let (code, payload, _) = build_interrupted_at("config load-config-from-files", reply);

        assert_ne!(code, 0, "{payload}");
        assert_ne!(
            payload["error"]["code"], "cancelled",
            "the failure is the agent's: {payload}"
        );
        let message = step_message(&payload);
        let deferral = message
            .find("load ended after cancellation request")
            .unwrap_or_else(|| panic!("{payload}"));
        let failure = message.find(failure).unwrap_or_else(|| panic!("{payload}"));
        assert!(deferral < failure, "{payload}");
    }
}

/// Обновление базы доведено, хоть отмену и просили; следующая команда — поколение — уже не
/// уходит агенту, и шаг останавливается отменой. Отложенную отмену обновления ответ всё равно
/// называет (#317).
#[test]
fn an_update_that_deferred_the_cancellation_is_named_when_the_generation_is_refused() {
    let (code, payload, lines) = build_interrupted_at("config update-db-cfg", HoldReply::Normal);

    assert_eq!(code, 4, "{payload}");
    assert_eq!(payload["error"]["code"], "cancelled", "{payload}");
    assert!(
        step_message(&payload)
            .contains("update_db_cfg completed successfully after cancellation request"),
        "{payload}"
    );
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("config generation-id")),
        "no request goes to the agent after the interrupt: {lines:?}"
    );
}

/// Агент спрашивает поколение до загрузки: база ушла вперёд записанного им — отказ
/// `non_fast_forward` до загрузки, агенту загрузка не уходит.
#[test]
fn an_agent_push_into_a_base_that_moved_ahead_is_refused_before_the_load() {
    let harness = harness();
    let (code, payload) = run(&harness, &["push", "--force"]);
    assert_eq!(code, 0, "{payload}");
    fs::write(
        harness.sources.join("Catalogs").join("Items.xml"),
        "<Catalog edited=\"1\"/>",
    )
    .expect("edit");
    assert_generation_conflict_before_load(&harness);
}

fn assert_generation_conflict_before_load(harness: &Harness) {
    let ledger_path = harness
        .dir
        .path()
        .join(".local")
        .join("infobases")
        .join("origin")
        .join("generation.json");
    let mut ledger: Value =
        serde_json::from_str(&fs::read_to_string(&ledger_path).expect("ledger")).expect("json");
    assert_eq!(ledger["main"]["tool"], "agent", "{ledger}");
    let base = ledger["main"]["token"].as_str().expect("token").to_owned();
    // Память помнит другое поколение — как если бы базу правили после прошлой отправки.
    ledger["main"]["token"] = Value::String("f".repeat(40));
    fs::write(&ledger_path, ledger.to_string()).expect("ledger");
    let loads_before = commands(harness)
        .iter()
        .filter(|line| line.starts_with("config load-config-from-files"))
        .count();

    let (code, payload) = run(harness, &["push"]);

    assert_eq!(code, 3, "{payload}");
    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(
        payload["error"]["base_generation"],
        base.as_str(),
        "{payload}"
    );
    assert_eq!(
        commands(harness)
            .iter()
            .filter(|line| line.starts_with("config load-config-from-files"))
            .count(),
        loads_before,
        "nothing is loaded"
    );
}

#[test]
fn failed_agent_load_keeps_the_nearest_filename_and_typed_cause_after_long_logs() {
    let reply = format!(
        "{}\n",
        serde_json::json!([
            {"type":"log", "message":"noise".repeat(1400)},
            {"type":"log", "message":"Reports/Sales/Forms/Main/Ext/Form.xml"},
            {"type":"loading-issue", "message":"Invalid data path: Rows.Reference"},
            {"type":"error", "error-type":"ConfigFilesError", "message":""}
        ])
    );
    let reply = Box::leak(reply.into_boxed_str());
    let signals = temp_workspace();
    let release = signals.path().join("release");
    fs::write(&release, "").expect("release");
    let harness = harness_holding(Some(Hold {
        command: "config load-config-from-files".into(),
        started: signals.path().join("started"),
        release,
        reply: HoldReply::JsonMessages(reply),
    }));
    let (code, payload) = run(&harness, &["push"]);
    assert_ne!(code, 0);
    assert_eq!(payload["error"]["code"], "platform_failure", "{payload}");
    let message = payload["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("agent load") && message.contains("ConfigFilesError"),
        "{message}"
    );
    let file = message
        .find("Reports/Sales/Forms/Main/Ext/Form.xml")
        .expect("filename");
    let cause = message
        .find("Invalid data path: Rows.Reference")
        .expect("typed cause");
    assert!(file < cause);
    assert!(message.contains("[truncated]"));
    assert!(!commands(&harness)
        .iter()
        .any(|line| line.starts_with("config update-db-cfg")));
}

/// Набор расширения с записанным загруженным поколением. Даже совпадающий ответ
/// ibcmd не разрешает защищённую загрузку расширения другим исполнителем.
fn harness_with_an_extension_recorded_by_ibcmd() -> Harness {
    let harness = harness();
    let root = harness.dir.path().to_path_buf();
    let ext = root.join("project").join("ext");
    fs::create_dir_all(&ext).expect("extension sources");
    fs::write(
        ext.join("Configuration.xml"),
        "<Configuration><Properties><Name>ext</Name></Properties></Configuration>",
    )
    .expect("extension root");
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(
        &harness.config_path,
        config.replace(
            "    path: project/configuration\n",
            "    path: project/configuration\n  - name: ext\n    type: EXTENSION\n    path: project/ext\n",
        ),
    )
    .expect("config");
    support::memory::remember_base(
        &root,
        "origin",
        support::memory::Base::File(&root.join("ib")),
        &[
            support::memory::Set::configuration("main", &harness.sources),
            support::memory::Set::extension("ext", &ext),
        ],
    );
    let ledger_path = root.join(".local/infobases/origin/generation.json");
    let mut ledger: Value =
        serde_json::from_str(&fs::read_to_string(&ledger_path).expect("ledger")).expect("json");
    ledger["ext"]["tool"] = Value::from("ibcmd");
    ledger["ext"]["token"] = Value::from("1".repeat(40));
    fs::write(&ledger_path, ledger.to_string()).expect("ledger");
    let answer = "1".repeat(40);
    support::write_shell_script(
        &root.join("platform/8.3.27.2074/bin/ibcmd"),
        &format!(
            "printf '%s\n' \"$*\" >> '{}'\ncase \"$*\" in *generation-id*) printf '{answer}\n' ;; esac\nexit 0",
            root.join("ibcmd-calls.log").display()
        ),
    );
    harness
}

/// Старый путь мог открыть агента после чтения `ibcmd` и допустить загрузку.
#[test]
fn an_ibcmd_baseline_does_not_allow_an_unforced_agent_extension_load() {
    let harness = harness_with_an_extension_recorded_by_ibcmd();
    let (code, payload) = run(&harness, &["push"]);

    assert_eq!(code, 3, "{payload}");
    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["next"]["source_set"], "ext", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .unwrap()
            .contains("push ext --force"),
        "{payload}"
    );
    let agent_commands = commands(&harness);
    assert!(
        agent_commands
            .iter()
            .all(|line| line == "options set --show-prompt=no --output-format=json"),
        "no agent connected or loaded before the refusal: {agent_commands:?}"
    );
    assert!(
        read_or_empty(&harness.dir.path().join("ibcmd-calls.log")).is_empty(),
        "the wrong write provider is refused before a generation probe"
    );
}

#[test]
fn a_forced_extension_push_connects_and_loads_through_the_agent() {
    let harness = harness_with_an_extension_recorded_by_ibcmd();
    let (code, payload) = run(&harness, &["push", "ext", "--force"]);

    assert_eq!(code, 0, "{payload}");
    let agent_commands = commands(&harness);
    let connect = agent_commands
        .iter()
        .position(|line| line == "common connect-ib")
        .unwrap_or_else(|| panic!("the session connects the agent: {agent_commands:?}"));
    let load = agent_commands
        .iter()
        .position(|line| {
            line.starts_with("config load-config-from-files") && line.contains("--extension=ext")
        })
        .unwrap_or_else(|| panic!("the extension is loaded: {agent_commands:?}"));
    assert!(connect < load, "{agent_commands:?}");
    assert!(
        agent_commands[load + 1].starts_with("config update-db-cfg"),
        "{agent_commands:?}"
    );
}
