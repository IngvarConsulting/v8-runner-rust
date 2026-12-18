//! Остальные сценарии через агентский shell Конфигуратора: экспортное семейство
//! `infobase …`, расширения. `make` агентом не исполняется: он собирает пакет во временной
//! базе раннера (#364).
//!
//! Двойник агента (`support::fake_agent`) отказывает файловым параметрам через
//! символическую ссылку, как настоящий агент (замер 15.09.2026), и требует синоним в
//! форме `NStr()` с языками конфигурации — так проверяется, что раннер пишет файлы прямо в каталог агента,
//! копирует исходники внешних обработок и заворачивает синоним.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::PathBuf;

use serde_json::Value;
use support::command_data::assert_data_matches_one_of;
use support::fake_agent::{
    process_is_alive, read_or_empty, serve_managed_launches_on_a_reserved_port,
    write_fake_designer, FakeAgent, Hold, HoldReply, AGENT_PASSWORD,
};
use support::{
    interrupt_at_hold, temp_workspace, v8_runner_command, AGENT_COMMAND_ABANDONED,
    CRITICAL_INTERRUPTION_DEFERRED, OPERATOR_INTERRUPT_RECEIVED,
};

struct Harness {
    dir: tempfile::TempDir,
    config_path: PathBuf,
    commands_log: PathBuf,
    designer_args_log: PathBuf,
    base_dir_file: PathBuf,
    port: u16,
}

fn harness_with(providers: &str) -> Harness {
    harness_for(None, providers)
}

/// Стенд с базой по адресу `connection`; без него — файловая база самого стенда.
fn harness_for(connection: Option<&str>, providers: &str) -> Harness {
    harness_holding(connection, providers, None)
}

/// Стенд, двойник которого держит команду `hold`, пока тест её не отпустит.
fn harness_holding(connection: Option<&str>, providers: &str, hold: Option<Hold>) -> Harness {
    harness_speaking(connection, providers, hold, &["ru", "en"], "8.3.27.2074")
}

/// Стенд, в конфигурации которого только эти языки.
fn harness_speaking(
    connection: Option<&str>,
    providers: &str,
    hold: Option<Hold>,
    languages: &[&'static str],
    platform: &str,
) -> Harness {
    let dir = temp_workspace();
    let root = dir.path().to_path_buf();
    let project = root.join("project");
    fs::create_dir_all(project.join("configuration")).expect("configuration");
    fs::write(
        project.join("configuration").join("Configuration.xml"),
        "<Configuration/>",
    )
    .expect("root");
    fs::create_dir_all(project.join("ext")).expect("ext");
    fs::write(
        project.join("ext").join("Configuration.xml"),
        "<Configuration/>",
    )
    .expect("ext root");
    fs::create_dir_all(project.join("tools").join("Alpha")).expect("tools");
    fs::write(
        project.join("tools").join("Alpha.xml"),
        "<ExternalDataProcessor><Properties><Name>Alpha</Name></Properties></ExternalDataProcessor>",
    )
    .expect("alpha descriptor");
    fs::write(
        project.join("tools").join("Alpha").join("Module.bsl"),
        "// module",
    )
    .expect("alpha module");
    let work_path = root.join("work");
    fs::create_dir_all(&work_path).expect("work dir");
    fs::create_dir_all(root.join("ib")).expect("ib");
    fs::write(root.join("ib").join("1Cv8.1CD"), "db").expect("ib file");
    let bin = root.join("platform").join(platform).join("bin");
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
    agent.languages = languages.to_vec();
    // Двойник держит объявленный порт занятым весь прогон и отвечает ключом, который
    // раннер передал агенту.
    let port = serve_managed_launches_on_a_reserved_port(agent, None);
    write_fake_designer(
        &bin.join("1cv8"),
        &designer_args_log,
        &designer_pid_file,
        &base_dir_file,
    );
    let connection = connection.map_or_else(
        || format!("File={}", root.join("ib").display()),
        str::to_owned,
    );
    let config_path = root.join("v8project.yaml");
    let providers = if providers.is_empty() {
        String::new()
    } else {
        format!("providers:\n{providers}")
    };
    fs::write(
        &config_path,
        format!(
            "workPath: {work}\nformat: DESIGNER\n{providers}infobase:\n  connection: '{connection}'\n  password: '{password}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/configuration\n  - name: Зонд\n    type: EXTENSION\n    path: project/ext\n  - name: tools\n    type: EXTERNAL_DATA_PROCESSORS\n    path: project/tools\ntools:\n  platform:\n    path: {platform}\n    strict: true\n    version: '{version}'\n  designer_agent:\n    port: {port}\n",
            work = work_path.display(),
            password = AGENT_PASSWORD,
            platform = root.join("platform").display(),
            version = platform,
        ),
    )
    .expect("write config");
    Harness {
        config_path,
        commands_log,
        designer_args_log,
        base_dir_file,
        port,
        dir,
    }
}

fn harness() -> Harness {
    harness_with(
        "  extensions: agent\n  infobase.configuration.export: agent\n  infobase.dump: agent\n  infobase.restore: agent\n",
    )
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

fn agent_user_dir(harness: &Harness) -> PathBuf {
    PathBuf::from(read_or_empty(&harness.base_dir_file)).join("0")
}

/// Квитанция управляемого агента называет его точку входа: `127.0.0.1` и порт, который
/// раннер ему отдал. Пароль базы в квитанцию не попадает.
#[test]
fn a_managed_agent_session_is_named_in_the_receipt() {
    let harness = harness();
    let output = harness.dir.path().join("dist").join("release.cf");

    let (code, payload) = run(
        &harness,
        &[
            "download",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ],
    );

    assert_eq!(code, 0, "{payload}");
    let receipt = &payload["data"]["provider"];
    assert_eq!(receipt["selected"], "agent", "{payload}");
    assert_eq!(
        receipt["endpoint"],
        serde_json::json!({
            "mode": "managed",
            "address": format!("127.0.0.1:{}", harness.port),
            "live": {"reused": false, "holders": [], "kept": true},
        }),
        "{payload}"
    );
    assert!(
        !receipt.to_string().contains(AGENT_PASSWORD),
        "the receipt carries no credentials: {receipt}"
    );
}

/// Без открытой сессии точки входа в квитанции нет: превью выбрало агента, но к нему не
/// подключалось. Тот же стенд с настоящим прогоном её называет — значит, отсутствие
/// говорит о сессии, а не о стенде.
#[test]
fn a_receipt_without_a_session_has_no_endpoint() {
    let harness = harness();
    let output = harness.dir.path().join("dist").join("release.cf");
    let output = output.display().to_string();

    let download = |dry_run: bool| {
        let mut arguments = vec![
            "download", "main", "--state", "working", "--output", &output,
        ];
        if dry_run {
            arguments.push("--dry-run");
        }
        run(&harness, &arguments)
    };
    let (code, preview) = download(true);
    assert_eq!(code, 0, "{preview}");
    let receipt = &preview["data"]["provider"];
    assert_eq!(receipt["selected"], "agent", "{preview}");
    assert!(
        receipt.get("endpoint").is_none(),
        "a preview opened no session: {receipt}"
    );
    assert!(
        commands(&harness).is_empty(),
        "the preview reached the agent: {:?}",
        commands(&harness)
    );

    let (code, payload) = download(false);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["endpoint"]["mode"], "managed",
        "{payload}"
    );
}

/// Экспорт рабочей конфигурации — `dump-cfg`; конфигурацию базы данных агент
/// экспортировать не умеет, и раннер отказывает при выборе исполнителя, до сессии.
#[test]
fn configuration_export_through_the_agent_handles_working_state_only() {
    let harness = harness();
    let output = harness.dir.path().join("out").join("main.cf");

    let (code, payload) = run(
        &harness,
        &[
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ],
    );

    assert_eq!(code, 0, "{payload}");
    assert_eq!(fs::read_to_string(&output).expect("cf"), "CF:main");
    assert!(
        commands(&harness)
            .iter()
            .any(|line| line.starts_with("config dump-cfg --file=export/")),
        "{:?}",
        commands(&harness)
    );

    let sessions = commands(&harness).len();
    let (code, payload) = run(
        &harness,
        &[
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "database",
            "--output",
            &harness
                .dir
                .path()
                .join("out")
                .join("db.cf")
                .display()
                .to_string(),
        ],
    );

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "capability", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("which only designer or ibcmd exports")),
        "{payload}"
    );
    // Отказ пришёл при выборе: исполнитель не выбран, агент назван пропущенным.
    assert_eq!(
        payload["data"]["provider"]["selected"],
        Value::Null,
        "{payload}"
    );
    assert_eq!(
        payload["data"]["provider"]["skipped"][0]["provider"], "agent",
        "{payload}"
    );
    assert_eq!(
        commands(&harness).len(),
        sessions,
        "no session for a refused state"
    );
}

#[test]
fn working_extension_export_through_the_agent_uses_a_fixed_staging_name() {
    let harness = harness();
    let output = harness.dir.path().join("out").join("addon.cfe");

    let (code, payload) = run(
        &harness,
        &[
            "download",
            "--extension",
            "NUL.Demo",
            "--output",
            &output.display().to_string(),
        ],
    );

    assert_eq!(code, 0, "{payload}");
    assert_eq!(fs::read_to_string(output).expect("CFE"), "CFE:NUL.Demo");
    let commands = commands(&harness);
    assert!(
        commands.iter().any(|line| {
            line.starts_with("config dump-cfg --file=export/")
                && line.ends_with("/extension.cfe --extension=NUL.Demo")
        }),
        "{commands:?}"
    );
}

/// Выгрузка базы — `dump-ib` в каталог агента и перенос в цель.
#[test]
fn infobase_dump_through_the_agent_publishes_the_dt() {
    let harness = harness();
    let output = harness.dir.path().join("out").join("base.dt");

    let (code, payload) = run(
        &harness,
        &[
            "infobase",
            "dump",
            "--output",
            &output.display().to_string(),
        ],
    );

    assert_eq!(code, 0, "{payload}");
    assert_eq!(fs::read_to_string(&output).expect("dt"), "DT");
    assert!(
        commands(&harness)
            .iter()
            .any(|line| line.starts_with("infobase-tools dump-ib --file=export/")),
        "{:?}",
        commands(&harness)
    );
}

/// Загрузка базы — DT подкладывается в каталог агента жёсткой ссылкой или копией;
/// агент после загрузки сам рвёт соединение, и это не ошибка.
#[test]
fn infobase_restore_through_the_agent_survives_the_agent_closing_the_session() {
    let harness = harness();
    let input = harness.dir.path().join("transfer").join("base.dt");
    fs::create_dir_all(input.parent().unwrap()).expect("transfer");
    fs::write(&input, "payload-42").expect("dt");

    let (code, payload) = run(
        &harness,
        &[
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--replace",
        ],
    );

    assert_eq!(code, 0, "{payload}");
    let lines = commands(&harness);
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("infobase-tools restore-ib --file=restore/")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"restored: payload-42".to_owned()),
        "{lines:?}"
    );
    assert!(
        !agent_user_dir(&harness).join("restore").exists()
            || fs::read_dir(agent_user_dir(&harness).join("restore"))
                .map(|entries| entries.count() == 0)
                .unwrap_or(true),
        "the DT copy is withdrawn"
    );
}

/// Загрузка базы снимает простаивающего живого агента этой базы: его ключ больше ничему не
/// отвечает, и `restore` работает с новым агентом
/// (`INV.PLATFORM.ANOTHER-LAUNCH-MODE-WAITS-ONLY-FOR-A-BUSY-AGENT`).
#[test]
fn infobase_restore_removes_the_idle_live_agent_of_its_infobase() {
    let harness = harness();
    let (code, payload) = run(&harness, &["extensions", "list"]);
    assert_eq!(code, 0, "{payload}");
    let before: u32 = read_or_empty(&harness.dir.path().join("designer.pid"))
        .trim()
        .parse()
        .expect("designer pid");
    assert!(
        process_is_alive(before),
        "the live agent outlives the command"
    );
    let input = harness.dir.path().join("transfer").join("base.dt");
    fs::create_dir_all(input.parent().unwrap()).expect("transfer");
    fs::write(&input, "payload-42").expect("dt");

    let (code, payload) = run(
        &harness,
        &[
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--replace",
        ],
    );

    assert_eq!(code, 0, "{payload}");
    assert!(
        !process_is_alive(before),
        "the idle live agent of the restored infobase is removed"
    );
    assert_eq!(
        read_or_empty(&harness.designer_args_log).lines().count(),
        2,
        "the restore launched its own agent"
    );
}

/// Агенту секция `infobase.dbms` не нужна: подключение `ibcmd` строится только для
/// `ibcmd`, и серверная база без секции обслуживается всем семейством `extensions` —
/// свойствами, составом и его изменением. Превью называет базу в кластере, а не в СУБД.
#[test]
fn a_server_base_without_dbms_serves_extensions_through_the_agent() {
    // У кластера агент — единственный исполнитель `extensions`: ключ ему не нужен.
    let harness = harness_for(Some("Srvr=127.0.0.1:1541;Ref=demo"), "");

    let (code, payload) = run(&harness, &["extensions", "list", "--dry-run"]);
    assert_eq!(code, 0, "{payload}");
    let plan = payload["data"]["plan"].as_str().expect("plan");
    assert!(
        plan.contains("server infobase 'demo' on '127.0.0.1:1541'"),
        "{plan}"
    );
    for arguments in [
        &["extensions", "--dry-run"][..],
        &[
            "extensions",
            "create",
            "--name",
            "Проба",
            "--name-prefix",
            "Пр_",
            "--dry-run",
        ][..],
    ] {
        let (code, payload) = run(&harness, arguments);
        assert_eq!(code, 0, "{payload}");
        let message = payload["data"]["steps"][0]["message"]
            .as_str()
            .expect("step message");
        assert!(
            message.contains("server infobase 'demo' on '127.0.0.1:1541'")
                && message.contains("via the designer agent"),
            "{message}"
        );
    }

    let (code, payload) = run(&harness, &["extensions", "list"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    let (code, payload) = run(&harness, &["extensions"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    let (code, payload) = run(
        &harness,
        &[
            "extensions",
            "create",
            "--name",
            "Проба",
            "--name-prefix",
            "Пр_",
        ],
    );
    assert_eq!(code, 0, "{payload}");

    let lines = commands(&harness);
    for expected in [
        "config extensions properties get --all-extensions",
        "config extensions properties set --extension=Зонд --safe-mode=no --unsafe-action-protection=no",
    ] {
        assert!(lines.iter().any(|line| line == expected), "{lines:?}");
    }
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("config extensions create --extension=Проба")),
        "{lines:?}"
    );
}

/// Сессия агента, открытая без команды запроса, работы не даёт. `extensions` без целей
/// подключается к базе служебными командами, ничего не просит и отвечает
/// `provider_dispatched: false`; с целью — просит и отвечает `true` (тест выше).
#[test]
fn an_agent_session_without_a_request_command_gives_no_work() {
    let harness = harness_with("  extensions: agent\n");
    let config = fs::read_to_string(&harness.config_path).expect("config");
    let without_extensions = config.replace(
        "  - name: Зонд\n    type: EXTENSION\n    path: project/ext\n",
        "",
    );
    assert_ne!(
        config, without_extensions,
        "the sample declares an extension set"
    );
    fs::write(&harness.config_path, without_extensions).expect("rewrite config");

    let (code, payload) = run(&harness, &["extensions"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["steps"], serde_json::json!([]), "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], false, "{payload}");
    let lines = commands(&harness);
    assert!(
        lines.iter().any(|line| line == "common connect-ib"),
        "the session was opened, and only service commands went to it: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("config ")),
        "no request command reached the agent: {lines:?}"
    );
}

/// Состав расширений читается из структурного ответа `properties get`.
#[test]
fn extensions_list_and_info_through_the_agent_read_the_structured_reply() {
    let harness = harness();

    let (code, payload) = run(&harness, &["extensions", "list"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["extensions"][0]["name"], "Зонд",
        "{payload}"
    );
    assert_eq!(
        payload["data"]["extensions"][0]["active"], true,
        "{payload}"
    );
    assert_eq!(
        payload["data"]["extensions"][0]["safe_mode"], true,
        "{payload}"
    );
    assert!(payload["data"]["extensions"][0]["name_prefix"].is_null());
    assert_data_matches_one_of(
        &payload["data"],
        "`extensions list`",
        &["extensions-inventory"],
    );
    assert!(
        commands(&harness)
            .contains(&"config extensions properties get --all-extensions".to_owned()),
        "{:?}",
        commands(&harness)
    );

    let (code, payload) = run(&harness, &["extensions", "info", "--name", "Зонд"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["extensions"][0]["name"], "Зонд",
        "{payload}"
    );
    assert!(payload["data"]["extensions"][0]["name_prefix"].is_null());
    assert_data_matches_one_of(
        &payload["data"],
        "`extensions info`",
        &["extensions-inventory"],
    );

    let (code, payload) = run(&harness, &["extensions", "info", "--name", "Нет"]);
    assert_ne!(code, 0, "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("ExtensionNotFound")),
        "{payload}"
    );
    // Агент команду запроса получил и ответил отказом: это отказ после работы, и он
    // отвечает формой чтения, а не общей формой отказа.
    assert_eq!(payload["data"]["ok"], false, "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert_data_matches_one_of(
        &payload["data"],
        "`extensions info` refused by the agent",
        &["extensions-inventory"],
    );
}

/// Отключение безопасного режима — `properties set` на каждое расширение в одной сессии.
#[test]
fn extensions_safety_is_disabled_through_the_agent_in_one_session() {
    let harness = harness();

    let (code, payload) = run(&harness, &["extensions"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["steps"][0]["ok"], true, "{payload}");
    let lines = commands(&harness);
    assert!(
        lines.contains(
            &"config extensions properties set --extension=Зонд --safe-mode=no --unsafe-action-protection=no"
                .to_owned()
        ),
        "{lines:?}"
    );
    assert_eq!(read_or_empty(&harness.designer_args_log).lines().count(), 1);

    let (code, payload) = run(&harness, &["extensions", "info", "--name", "Зонд"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["extensions"][0]["safe_mode"], false,
        "{payload}"
    );
    assert_eq!(
        payload["data"]["extensions"][0]["unsafe_action_protection"], false,
        "{payload}"
    );
}

fn create_commands(harness: &Harness) -> Vec<String> {
    commands(harness)
        .into_iter()
        .filter(|line| line.starts_with("config extensions create"))
        .collect()
}

fn create_with_languages(languages: &[&'static str], synonym: &[&str]) -> (Harness, i32, Value) {
    let harness = harness_speaking(
        None,
        "  extensions: agent\n",
        None,
        languages,
        "8.3.27.2074",
    );
    let mut arguments = vec![
        "extensions",
        "create",
        "--name",
        "Проба",
        "--name-prefix",
        "Пр_",
    ];
    arguments.extend_from_slice(synonym);
    let (code, payload) = run(&harness, &arguments);
    (harness, code, payload)
}

/// В конфигурации нет `en`, как на чистой базе: синоним без языка переживает отказ по языку,
/// и расширение создаётся формой с тем языком, что есть.
#[test]
fn extensions_create_without_a_synonym_fits_a_configuration_without_en() {
    let (harness, code, payload) = create_with_languages(&["ru"], &[]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        create_commands(&harness),
        [
            "config extensions create --extension=Проба --name-prefix=Пр_ --synonym=\"ru='Проба'; en='Проба'\"",
            "config extensions create --extension=Проба --name-prefix=Пр_ --synonym=ru='Проба'",
        ]
    );
}

#[test]
fn extensions_create_without_a_synonym_fits_a_configuration_without_ru() {
    let (harness, code, payload) = create_with_languages(&["en"], &[]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        create_commands(&harness).last().map(String::as_str),
        Some("config extensions create --extension=Проба --name-prefix=Пр_ --synonym=en='Проба'")
    );
}

/// Ни `ru`, ни `en`: отказ называет, что делать.
#[test]
fn extensions_create_without_a_shipped_language_names_the_way_out() {
    let (harness, code, payload) = create_with_languages(&["uk"], &[]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(create_commands(&harness).len(), 3);
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("--synonym"), "{payload}");
    assert!(message.contains("LanguageNotFound"), "{payload}");
}

/// Многоязычная строка пользователя уходит один раз: её языки он назвал сам.
#[test]
fn extensions_create_does_not_rewrite_a_synonym_with_named_languages() {
    let (harness, code, payload) = create_with_languages(&["ru"], &["--synonym", "de='Проба'"]);

    assert_ne!(code, 0, "{payload}");
    let commands = create_commands(&harness);
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(commands[0].contains("--synonym=de='Проба'"), "{commands:?}");

    let (harness, code, payload) = create_with_languages(&["uk"], &["--synonym", "uk='Проба'"]);

    assert_eq!(code, 0, "{payload}");
    let commands = create_commands(&harness);
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(commands[0].contains("--synonym=uk='Проба'"), "{commands:?}");
}

/// Агент принимает синоним в форме NStr() и меняет активность. Удаление требует ibcmd.
#[test]
fn extensions_create_and_activate_reach_the_agent_but_delete_is_refused() {
    let harness = harness();

    let (code, payload) = run(
        &harness,
        &[
            "extensions",
            "create",
            "--name",
            "Проба",
            "--name-prefix",
            "Пр_",
            "--purpose",
            "add-on",
        ],
    );
    assert_eq!(code, 0, "{payload}");
    let lines = commands(&harness);
    assert!(
        lines.contains(
            &"config extensions create --extension=Проба --name-prefix=Пр_ --synonym=\"ru='Проба'; en='Проба'\" --purpose=add-on"
                .to_owned()
        ),
        "{lines:?}"
    );

    let (code, payload) = run(
        &harness,
        &[
            "extensions",
            "activate",
            "--name",
            "Проба",
            "--active",
            "no",
        ],
    );
    assert_eq!(code, 0, "{payload}");
    let (code, payload) = run(&harness, &["extensions", "info", "--name", "Проба"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["extensions"][0]["active"], false,
        "{payload}"
    );
    assert_eq!(
        payload["data"]["extensions"][0]["purpose"], "add-on",
        "{payload}"
    );

    let before_delete = commands(&harness);
    let (code, payload) = run(&harness, &["extensions", "delete", "--name", "Проба"]);
    assert_ne!(code, 0, "{payload}");
    assert_eq!(
        payload["error"]["code"], "capability_unavailable",
        "{payload}"
    );
    assert_eq!(commands(&harness), before_delete, "{payload}");
    let (code, payload) = run(&harness, &["extensions", "list"]);
    assert_eq!(code, 0, "{payload}");
    assert!(
        payload["data"]["extensions"]
            .as_array()
            .expect("inventory")
            .iter()
            .any(|extension| extension["name"] == "Проба"),
        "{payload}"
    );
}

/// `load` через агента не предусмотрен: у агента нет `compare-cfg`, а проба
/// совместимости перед загрузкой обязательна. Строки в матрице нет, и конфиг с
/// `providers.upload: agent` отвергается валидацией — до сессии и до процесса.
#[test]
fn load_through_the_agent_is_refused_without_a_session() {
    let harness = harness_with("  load: agent\n");
    let artifact = harness.dir.path().join("in.cf");
    fs::write(&artifact, "cf").expect("cf");

    let (code, payload) = run(
        &harness,
        &["load", "--path", &artifact.display().to_string()],
    );

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("providers.upload is not allowed")),
        "{payload}"
    );
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
    assert_eq!(read_or_empty(&harness.designer_args_log).lines().count(), 0);
}

/// `providers.make: agent` снят: `make` собирает пакет из исходников во временной базе
/// раннера, а агент работает только с базой проекта. Отказ валидации называет выход —
/// `download`, который выгружает пакет базы, — и до агента не доходит.
#[test]
fn make_through_the_agent_is_refused_with_the_download_step() {
    let harness = harness_with("  make: agent\n");
    let output = harness.dir.path().join("dist").join("release.cf");

    let (code, payload) = run(
        &harness,
        &["make", "main", "--output", &output.display().to_string()],
    );

    assert_eq!(code, 2, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert!(
        payload["error"]["message"].as_str().is_some_and(
            |message| message.contains("providers.make: 'agent' is no longer accepted")
        ),
        "{payload}"
    );
    assert_eq!(payload["error"]["next"]["command"], "download", "{payload}");
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
    assert!(!output.exists());
}

const EVERY_AGENT_PROVIDER: &str = "  extensions: agent\n  infobase.configuration.export: agent\n  infobase.dump: agent\n  infobase.restore: agent\n";

/// Удержание команды `command` двойником: знаки лежат в `marks`.
fn hold(marks: &tempfile::TempDir, command: &str, reply: HoldReply) -> Hold {
    Hold {
        command: command.to_owned(),
        started: marks.path().join("started"),
        release: marks.path().join("release"),
        reply,
    }
}

fn runner(harness: &Harness, arguments: &[&str]) -> std::process::Command {
    let mut command = v8_runner_command();
    command
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
        ])
        .args(arguments);
    command
}

/// Отмена, которую `restore-ib` отложил, названа и тогда, когда агент потом ответил отказом
/// или оборвал сессию: оператор просил остановить, и ответ говорит, почему его не послушали,
/// как на пути Конфигуратора (#317).
#[test]
fn a_failed_restore_through_the_agent_still_names_the_deferred_cancellation() {
    for reply in [HoldReply::Error, HoldReply::Close] {
        let marks = temp_workspace();
        let held = hold(&marks, "infobase-tools restore-ib", reply);
        let (started, release) = (held.started.clone(), held.release.clone());
        let harness = harness_holding(None, EVERY_AGENT_PROVIDER, Some(held));
        let input = harness.dir.path().join("transfer").join("base.dt");
        fs::create_dir_all(input.parent().unwrap()).expect("transfer");
        fs::write(&input, "payload-42").expect("dt");

        let (code, payload) = interrupt_at_hold(
            runner(
                &harness,
                &[
                    "infobase",
                    "restore",
                    "--input",
                    &input.display().to_string(),
                    "--replace",
                ],
            ),
            &marks.path().join("actions.log"),
            &started,
            &release,
            CRITICAL_INTERRUPTION_DEFERRED,
        );

        assert_ne!(code, 0, "{payload}");
        assert_ne!(
            payload["error"]["code"], "cancelled",
            "the failure is the agent's: {payload}"
        );
        let data = &payload["data"];
        assert_eq!(data["execution"]["status"], "failed", "{payload}");
        let deferred = &data["execution"]["interruptions"][0];
        assert_eq!(deferred["deferred"], true, "{payload}");
        assert_eq!(deferred["kind"], "cancelled", "{payload}");
        assert_eq!(deferred["phase"], "provider_command", "{payload}");
        assert!(
            payload["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(|warning| warning
                    .as_str()
                    .unwrap_or_default()
                    .contains("infobase DT restore after cancellation request")),
            "{payload}"
        );
    }
}

/// Отключение безопасного режима через агента — критическая запись. Отмену, которую она
/// отложила, шаг называет и у удачи, и у отказа агента (#317).
#[test]
fn extensions_safety_through_the_agent_names_the_deferred_cancellation() {
    for (reply, ok, wording) in [
        (
            HoldReply::Normal,
            true,
            "extension properties update completed successfully after cancellation request",
        ),
        (
            HoldReply::Error,
            false,
            "extension properties update ended after cancellation request",
        ),
    ] {
        let marks = temp_workspace();
        let held = hold(&marks, "config extensions properties set", reply);
        let (started, release) = (held.started.clone(), held.release.clone());
        let harness = harness_holding(None, EVERY_AGENT_PROVIDER, Some(held));

        let (code, payload) = interrupt_at_hold(
            runner(&harness, &["extensions"]),
            &marks.path().join("actions.log"),
            &started,
            &release,
            CRITICAL_INTERRUPTION_DEFERRED,
        );

        // Удача после отложенной отмены остаётся удачей, отказ — отказом.
        assert_eq!(code == 0, ok, "{payload}");
        assert_eq!(payload["data"]["ok"], ok, "{payload}");
        let step = &payload["data"]["steps"][0];
        assert_eq!(step["ok"], ok, "{payload}");
        assert!(
            step["message"]
                .as_str()
                .unwrap_or_default()
                .contains(wording),
            "{payload}"
        );
    }
}

/// Изменение состава расширений через агента, отложившее отмену и потом отказавшее или
/// оборвавшее сессию, называет её в сообщении шага (#317).
#[test]
fn an_extension_created_through_the_agent_names_the_deferral_of_its_failure() {
    for (reply, failure) in [
        (HoldReply::Error, "agent command failed"),
        (HoldReply::Close, "ended before a reply"),
    ] {
        let marks = temp_workspace();
        let held = hold(&marks, "config extensions create", reply);
        let (started, release) = (held.started.clone(), held.release.clone());
        let harness = harness_holding(None, EVERY_AGENT_PROVIDER, Some(held));

        let (code, payload) = interrupt_at_hold(
            runner(
                &harness,
                &[
                    "extensions",
                    "create",
                    "--name",
                    "Проба",
                    "--name-prefix",
                    "Пр_",
                ],
            ),
            &marks.path().join("actions.log"),
            &started,
            &release,
            CRITICAL_INTERRUPTION_DEFERRED,
        );

        assert_ne!(code, 0, "{payload}");
        let step = &payload["data"]["steps"][0];
        assert_eq!(step["ok"], false, "{payload}");
        // Отложенная отмена открывает текст отказа, раньше слов агента.
        let message = step["message"].as_str().unwrap_or_default();
        let deferral = message
            .find("extension create ended after cancellation request")
            .unwrap_or_else(|| panic!("{payload}"));
        let failure = message.find(failure).unwrap_or_else(|| panic!("{payload}"));
        assert!(deferral < failure, "{payload}");
        // Отказ не по языку перебор форм синонима не продолжает.
        assert_eq!(create_commands(&harness).len(), 1, "{payload}");
    }
}

/// Отмена, пришедшая, пока агент отказывал по языку, останавливает перебор форм синонима.
#[test]
fn a_cancellation_during_a_language_refusal_stops_the_synonym_forms() {
    let marks = temp_workspace();
    let held = hold(&marks, "config extensions create", HoldReply::Normal);
    let (started, release) = (held.started.clone(), held.release.clone());
    let harness = harness_speaking(
        None,
        EVERY_AGENT_PROVIDER,
        Some(held),
        &["ru"],
        "8.3.27.2074",
    );

    let (code, payload) = interrupt_at_hold(
        runner(
            &harness,
            &[
                "extensions",
                "create",
                "--name",
                "Проба",
                "--name-prefix",
                "Пр_",
            ],
        ),
        &marks.path().join("actions.log"),
        &started,
        &release,
        CRITICAL_INTERRUPTION_DEFERRED,
    );

    assert_ne!(code, 0, "{payload}");
    assert_eq!(create_commands(&harness).len(), 1, "{payload}");
}

/// Разовый агент, как до живого: тест проверяет его подъём и снятие на каждую команду.
/// Конфигурация кончается блоком `tools.designer_agent`, и ключ ложится в него.
fn one_shot(harness: &Harness) {
    let config = fs::read_to_string(&harness.config_path).expect("config");
    fs::write(&harness.config_path, format!("{config}    live: false\n")).expect("live off");
}

/// Процесс агента, поднятого раннером, после команды снят.
fn assert_agent_removed(harness: &Harness) {
    let pid = read_or_empty(&harness.dir.path().join("designer.pid"));
    let pid = pid.trim();
    let alive = process_is_alive(pid.parse().expect("designer pid"));
    if alive {
        let _ = std::process::Command::new("kill")
            .args(["-9", pid])
            .status();
    }
    assert!(!alive, "the agent process was left running");
}

/// Агента, которого поднял раннер, после работы отпускают `common disconnect-ib` и снимают,
/// не отдавая `common shutdown` и не дожидаясь выхода, — на любой версии. Даже молчащий
/// `disconnect-ib` держит команду лишь коротким сроком, а не полными сроками закрытия.
#[test]
fn a_managed_agent_is_released_and_removed_whatever_its_version() {
    for platform in ["8.3.24.1819", "8.3.27.2342", "8.5.4.1"] {
        let marks = temp_workspace();
        let held = hold(&marks, "common disconnect-ib", HoldReply::Normal);
        let started = held.started.clone();
        let harness = harness_speaking(
            None,
            EVERY_AGENT_PROVIDER,
            Some(held),
            &["ru", "en"],
            platform,
        );
        one_shot(&harness);

        let began = std::time::Instant::now();
        let (code, payload) = run(&harness, &["extensions", "list"]);

        assert_eq!(code, 0, "{platform}: {payload}");
        assert!(
            started.exists(),
            "{platform}: common disconnect-ib was not sent"
        );
        assert!(
            began.elapsed() < std::time::Duration::from_secs(20),
            "{platform}: {:?}",
            began.elapsed()
        );
        let commands = read_or_empty(&harness.commands_log);
        assert!(
            !commands.lines().any(|line| line == "common shutdown"),
            "{platform}: {commands}"
        );
        assert_agent_removed(&harness);
    }
}

/// Отказ `common disconnect-ib` снятия процесса не отменяет и исхода команды не подменяет:
/// удачная команда остаётся удачной, отказ команды остаётся её собственным отказом.
#[test]
fn a_refused_release_keeps_the_outcome_and_still_removes_the_agent() {
    for (arguments, succeeds) in [
        (&["extensions", "list"][..], true),
        (&["extensions", "info", "--name", "Нет"][..], false),
    ] {
        let marks = temp_workspace();
        let held = hold(&marks, "common disconnect-ib", HoldReply::Error);
        // Отпущен заранее: двойник отвечает отказом сразу.
        fs::write(&held.release, "").expect("release");
        let started = held.started.clone();
        let harness = harness_speaking(
            None,
            EVERY_AGENT_PROVIDER,
            Some(held),
            &["ru", "en"],
            "8.3.27.2342",
        );
        one_shot(&harness);

        let (code, payload) = run(&harness, arguments);

        assert!(
            started.exists(),
            "{arguments:?}: common disconnect-ib was not sent"
        );
        assert_eq!(code == 0, succeeds, "{arguments:?}: {payload}");
        if !succeeds {
            let text = payload.to_string();
            assert!(!text.contains("disconnect"), "{arguments:?}: {payload}");
        }
        assert_agent_removed(&harness);
    }
}

/// Строки журнала, которых ждут тесты, — те же, что пишет раннер: переименование падает
/// здесь, а не полуминутным ожиданием в каждом тесте.
#[test]
fn the_awaited_log_lines_are_the_runners_own() {
    for (file, line) in [
        ("src/platform/process.rs", CRITICAL_INTERRUPTION_DEFERRED),
        ("src/platform/agent.rs", AGENT_COMMAND_ABANDONED),
        ("src/cli/signal.rs", OPERATOR_INTERRUPT_RECEIVED),
    ] {
        let source =
            fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
                .unwrap_or_else(|error| panic!("{file}: {error}"));
        assert!(
            source.contains(&format!("\"{line}\"")),
            "{file} no longer writes `{line}`"
        );
    }
}

/// Ответ агента — только его JSON: проза об успехе, сообщение неизвестного типа, проза,
/// после которой сессия кончилась, и массив, оборванный концом сессии, дают отказ
/// `invalid_output`, а не успех. Двойник при этом
/// выгрузку сделал — файл у него лежит, — но без итогового сообщения раннер его не
/// переносит в цель.
#[test]
fn a_prose_reply_of_the_agent_fails_the_command_instead_of_succeeding() {
    for (text, close) in [
        ("Выгрузка информационной базы успешно завершена [100%]\n", false),
        (
            "[{\"type\":\"done\",\"message\":\"Выгрузка информационной базы успешно завершена\"}]\n",
            false,
        ),
        ("Выгрузка информационной базы успешно завершена\n", true),
        ("[{\"type\":\"progress\",\"message\":\"Выгрузка\"},{\"type\":\"succ", true),
    ] {
        let marks = temp_workspace();
        let held = hold(
            &marks,
            "infobase-tools dump-ib",
            HoldReply::Prose { text, close },
        );
        fs::write(&held.release, "").expect("release before the command");
        let harness = harness_holding(None, EVERY_AGENT_PROVIDER, Some(held));
        let output = harness.dir.path().join("out").join("base.dt");

        let (code, payload) = run(
            &harness,
            &[
                "infobase",
                "dump",
                "--output",
                &output.display().to_string(),
            ],
        );

        assert_eq!(code, 4, "{text:?}: {payload}");
        assert_eq!(payload["ok"], false, "{text:?}: {payload}");
        assert_eq!(
            payload["error"]["code"], "invalid_output",
            "{text:?}: {payload}"
        );
        assert_eq!(
            payload["error"]["kind"], "invalid_output",
            "{text:?}: {payload}"
        );
        assert_eq!(payload["data"]["published"], false, "{text:?}: {payload}");
        assert_eq!(
            payload["data"]["target_state"], "unchanged",
            "{text:?}: {payload}"
        );
        assert!(
            !output.exists(),
            "{text:?}: a prose reply published the dump: {payload}"
        );
        // Двойник действительно получил выгрузку и сделал её: файл лежит у него.
        assert!(
            commands(&harness)
                .iter()
                .any(|line| line.starts_with("infobase-tools dump-ib --file=export/")),
            "{text:?}: {:?}",
            commands(&harness)
        );
    }
}
