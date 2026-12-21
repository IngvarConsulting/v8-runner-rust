//! Занятый `workPath` отвечает одинаково у всякой команды командной строки, которая берёт
//! его замок: код `workspace_busy`, род `workspace`, шаг `workspace lock`, выход 3.
//!
//! Перечень команд выводится из таблицы листьев (`src/cli/global_flags_expected.in`):
//! все листья, кроме тех, что замка не берут, — они названы ниже поимённо, с причиной.
//! Вызов листа с превью берётся из `tests/support/previews.rs`, остальных — отсюда;
//! лист без вызова роняет сверку состава.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::Path;

use serde_json::Value;
use support::previews::{with_preview, write_project};
use support::{hold_workspace_lock, temp_workspace};

// Состав таблицы листьев, общий с `src/cli/global_flags.rs`.
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/cli/global_flags_expected.in"
));

/// Листья, которые замка `workPath` не берут, и почему.
const LEAVES_WITHOUT_THE_LOCK: &[(&str, &str)] = &[
    ("check", "проект DESIGNER, ветка EDT проверяется отдельно"),
    ("check designer-config", "проверка через Конфигуратор"),
    ("check designer-modules", "проверка через Конфигуратор"),
    ("launch", "запускает клиент без замка рабочего каталога, сохраняя замок файловой ИБ"),
    ("status", "при занятом каталоге возвращает память ИБ, проверка канала истории в cli_source_history"),
    ("dbms start", "берёт только замок стенда"),
    ("dbms stop", "берёт только замок стенда"),
    ("dbms restart", "берёт только замок стенда"),
    ("cluster start", "берёт замок стенда"),
    ("cluster stop", "берёт замок стенда"),
    ("cluster restart", "берёт замок стенда"),
    ("standalone start", "берёт замок стенда, на macOS для файловой ИБ также замок базы"),
    ("standalone stop", "берёт замок стенда"),
    ("standalone restart", "берёт замок стенда, на macOS для файловой ИБ также замок базы"),
    ("web start", "берёт только замок стенда"),
    ("web stop", "берёт только замок стенда"),
    ("web restart", "берёт только замок стенда"),
    ("sessions list", "читает список через административный интерфейс"),
    ("sessions terminate", "изменяет сеансы под замком памяти ИБ"),
    ("sessions deny", "меняет окно обслуживания под замком памяти ИБ"),
    ("sessions allow", "меняет окно обслуживания под замком памяти ИБ"),
    ("version", "печатает версию и ничего не запускает"),
    ("init", "пишет файл проекта, рабочего каталога не трогает"),
    ("config init", "синоним `init`"),
    (
        "infobase check",
        "проверяет вход в приватном каталоге, не меняя общее состояние workPath",
    ),
    (
        "dbms status",
        "читает запись без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "standalone status",
        "читает запись без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "cluster status",
        "читает записи и спрашивает rac без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "web status",
        "читает запись Apache без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "agent hold",
        "ставит или продлевает отметку через сторожа агента",
    ),
    (
        "agent release",
        "снимает отметку через сторожа, который сохраняет занятую сессию",
    ),
    (
        "agent status",
        "спрашивает сторожей без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "debug-server start",
        "сервер отладки не трогает базу и стенд; гонку команд сеанса решает его запись",
    ),
    (
        "debug-server status",
        "читает запись и проверяет слушателя без замка",
    ),
    (
        "debug-server stop",
        "отладчик гасит сервер при отсоединении, даже пока идёт другая команда",
    ),
    (
        "agent stop",
        "снимает агентов учётной записи без замка: агента зависшей команды можно снять из её же каталога",
    ),
    (
        "platforms",
        "смотрит установки платформы и ничего не запускает",
    ),
    (
        "agent keeper",
        "сторож живого агента; рабочего каталога у него нет, замок берёт команда",
    ),
    (
        "remove-backup",
        "удаляет прежнее дерево после ответа команды; рабочего каталога у него нет",
    ),
];

/// Вызов листа, у которого превью нет: путь листа, аргументы и имя команды в ответе.
fn without_preview() -> Vec<(&'static str, Vec<&'static str>, &'static str)> {
    vec![
        (
            "tools download yaxunit",
            vec!["tools", "download", "yaxunit"],
            "tools download",
        ),
        (
            "tools download vanessa",
            vec!["tools", "download", "vanessa"],
            "tools download",
        ),
        (
            "tools download client-mcp",
            vec!["tools", "download", "client-mcp"],
            "tools download",
        ),
        ("test yaxunit all", vec!["test", "yaxunit", "all"], "test"),
        (
            "test yaxunit module",
            vec!["test", "yaxunit", "module", "Demo"],
            "test",
        ),
        (
            "test yaxunit procedure",
            vec![
                "--infobase",
                "scoped-tests",
                "test",
                "yaxunit",
                "--source-set",
                "Tests",
                "procedure",
                "Demo",
                "Method",
            ],
            "test",
        ),
        (
            "test yaxunit rerun",
            vec![
                "--infobase",
                "scoped-tests",
                "test",
                "yaxunit",
                "--source-set",
                "Tests",
                "rerun",
                "--test",
                "Demo.Method",
            ],
            "test",
        ),
        ("test va", vec!["test", "va"], "test"),
        ("diff", vec!["diff"], "diff"),
    ]
}

/// Каждый лист, берущий замок: путь, вызов, имя команды в ответе и его `workPath`.
fn locking_leaves(
    dir: &Path,
) -> Vec<(&'static str, Vec<String>, &'static str, std::path::PathBuf)> {
    let work = dir.join("work");
    let mut rows: Vec<_> = with_preview(dir)
        .into_iter()
        // Лист с превью, но без замка (`debug-server`), здесь не проверяется.
        .filter(|row| {
            !LEAVES_WITHOUT_THE_LOCK
                .iter()
                .any(|(unlocked, _)| *unlocked == row.leaf)
        })
        .map(|row| {
            // У `clone` рабочий каталог — `.build/v8-runner` проекта, которого ещё нет.
            let work_path = if row.leaf == "clone" {
                row.trace.join(".build").join("v8-runner")
            } else {
                work.clone()
            };
            (row.leaf, row.arguments, row.command, work_path)
        })
        .collect();
    rows.extend(
        without_preview()
            .into_iter()
            .map(|(leaf, arguments, command)| {
                (
                    leaf,
                    arguments.into_iter().map(str::to_owned).collect(),
                    command,
                    work.clone(),
                )
            }),
    );
    rows
}

#[test]
fn every_leaf_taking_the_lock_is_exercised_here() {
    let mut covered: Vec<&str> = locking_leaves(Path::new("."))
        .into_iter()
        .map(|(leaf, ..)| leaf)
        .collect();
    covered.sort_unstable();
    // Лист с несколькими формами ответа стоит в таблице превью несколькими строками.
    covered.dedup();
    let mut expected: Vec<&str> = LEAVES_WITH_PREVIEW
        .iter()
        .chain(LEAVES_WITHOUT_PREVIEW)
        .copied()
        .filter(|leaf| {
            !LEAVES_WITHOUT_THE_LOCK
                .iter()
                .any(|(unlocked, _)| unlocked == leaf)
        })
        .collect();
    expected.sort_unstable();
    assert_eq!(covered, expected);

    for (unlocked, _) in LEAVES_WITHOUT_THE_LOCK {
        assert!(
            LEAVES_WITH_PREVIEW.contains(unlocked) || LEAVES_WITHOUT_PREVIEW.contains(unlocked),
            "исключение называет лист, которого нет в дереве: {unlocked}"
        );
    }
}

/// Профиль Vanessa и названные им файлы: без них `test va` отказывает проверкой настроек
/// раньше замка. Файл образца кончается разделом `tools`, поэтому строка обработки
/// дописывается в него.
fn declare_vanessa(config_path: &Path) {
    let mut config = fs::read_to_string(config_path).expect("read config");
    config.push_str(
        "  va:\n    epf_path: ./vanessa.epf\ntests:\n  va:\n    params_path: ./va.json\n    profile: smoke\n    profiles:\n      smoke:\n        feature_path: ./features\n",
    );
    fs::write(config_path, config).expect("write config");
    let root = config_path.parent().expect("project root");
    fs::write(root.join("vanessa.epf"), "epf").expect("vanessa processor");
    fs::write(root.join("va.json"), "{}").expect("vanessa params");
    fs::create_dir_all(root.join("features")).expect("features");
}

fn declare_scoped_yaxunit(config_path: &Path) {
    let root = config_path.parent().expect("project root");
    let local = config_path.with_file_name("v8project.local.yaml");
    let mut infobases = fs::read_to_string(&local).expect("read named infobases");
    infobases.push_str("  scoped-tests:\n    connection: 'File=ib'\n");
    fs::write(local, infobases).expect("declare test infobase");

    let config = fs::read_to_string(config_path).expect("read config");
    let config = config.replace(
        "source-set:\n",
        "source-set:\n  - { name: Tests, type: EXTENSION, path: tests-extension, dependsOn: [YaXUnit] }\n  - { name: YaXUnit, type: EXTENSION, path: yaxunit, dependsOn: [main] }\n",
    );
    fs::write(config_path, config).expect("declare test dependencies");
    for (path, name) in [("tests-extension", "Tests"), ("yaxunit", "YaXUnit")] {
        let source = root.join(path);
        fs::create_dir_all(&source).expect("extension source root");
        fs::write(
            source.join("Configuration.xml"),
            format!("<Configuration><Properties><Name>{name}</Name></Properties></Configuration>"),
        )
        .expect("extension descriptor");
    }
}

/// Код выхода и все конверты, напечатанные в stdout, по порядку. Настройки берутся из
/// текущего каталога, как у таблицы превью: `clone` глобальный ключ отвергает.
fn run(dir: &Path, arguments: &[String]) -> (i32, Vec<Value>) {
    let output = support::confirmed_command(dir, arguments)
        .current_dir(dir)
        .env_remove("V8TR_CONFIG")
        .arg("--json-message")
        .args(arguments)
        .output()
        .expect("run command");
    let envelopes = serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|error| {
            panic!(
                "`{}` printed no json: {error}\nstdout: {}\nstderr: {}",
                arguments.join(" "),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
    (output.status.code().unwrap_or(-1), envelopes)
}

/// Отказ занятого каталога одинаков у всякой команды и печатается одним конвертом.
#[test]
fn every_leaf_taking_the_lock_answers_workspace_busy_on_a_busy_work_path() {
    let dir = temp_workspace();
    let config_path = write_project(dir.path(), true);
    declare_vanessa(&config_path);
    declare_scoped_yaxunit(&config_path);
    fs::write(dir.path().join("main.cf"), "cf").expect("artifact");
    fs::write(dir.path().join("main.dt"), "dt").expect("snapshot");
    // Файловая база существует: выбор исполнителя у переноса проверяет её до замка.
    fs::create_dir_all(dir.path().join("ib")).expect("infobase dir");
    fs::write(dir.path().join("ib").join("1Cv8.1CD"), "fixture").expect("infobase file");

    let mut wrong = Vec::new();
    for (leaf, arguments, command, work_path) in locking_leaves(dir.path()) {
        let _workspace_lock = hold_workspace_lock(&work_path);
        let (code, envelopes) = run(dir.path(), &arguments);
        let payload = envelopes.first().cloned().unwrap_or(Value::Null);
        let answer = (
            code,
            envelopes.len(),
            payload["command"].as_str(),
            payload["error"]["code"].as_str(),
            payload["error"]["kind"].as_str(),
            payload["steps"].as_array().map(Vec::len),
            payload["steps"][0]["name"].as_str(),
            payload["steps"][0]["status"].as_str(),
            payload["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("already")),
        );
        let expected = (
            3,
            1,
            Some(command),
            Some("workspace_busy"),
            Some("workspace"),
            Some(1),
            Some("workspace lock"),
            Some("failed"),
            true,
        );
        if answer != expected {
            wrong.push(format!("`{leaf}`: {answer:?}\n{payload}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}
