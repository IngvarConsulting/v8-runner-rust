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
    ("cache clean", "кеши профиля не требуют проекта"),
    ("repo locks", "читает хранилище без проекта"),
    ("extensions list", "чтение со своими файлами"),
    ("extensions info", "чтение со своими файлами"),
    ("test yaxunit", "тесты на готовой базе с выгрузкой отчётов"),
    ("test yaxunit all", "тесты на готовой базе"),
    ("test yaxunit module", "тесты на готовой базе"),
    ("test yaxunit procedure", "тесты на готовой базе"),
    ("test yaxunit rerun", "тесты на готовой базе"),
    ("test va", "тесты на готовой базе"),
    ("check", "проект DESIGNER, ветка EDT проверяется отдельно"),
    ("check designer-config", "проверка через Конфигуратор"),
    ("check designer-modules", "проверка через Конфигуратор"),
    ("launch", "запускает клиент без замка рабочего каталога, сохраняя замок файловой ИБ"),
    ("status", "замок только для истории и опроса через общую точку агента"),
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
    ("quality run", "занимает отдельный каталог прогона, проект загружают дочерние команды"),
    ("quality export", "работает с сохранёнными результатами без загрузки проекта"),
    ("quality verify", "работает с сохранёнными результатами без загрузки проекта"),
    ("quality report", "собирает отчёт из сохранённых результатов без загрузки проекта"),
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
            "tools download project",
            vec!["tools", "download", "project"],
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
    write_project(dir.path(), true);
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
