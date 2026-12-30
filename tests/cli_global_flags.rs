//! Глобальные ключи: лист дерева команд либо исполняет ключ, либо отвергает его с
//! названной причиной. Молчаливое согласие — ложь вызывающему
//! (`INV.CLI.A-LEAF-WITHOUT-A-PREVIEW-REFUSES-THE-PREVIEW-KEY`).
#![cfg(unix)]

mod support;

/// Перечень прежних имён: отказ называет лист словаря и тогда, когда вызван прежний путь.
#[path = "../src/cli/synonyms.rs"]
mod synonyms;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use support::{temp_workspace, v8_runner_command, write_shell_script};
use tempfile::TempDir;

// Состав таблицы листьев, общий с `src/cli/global_flags.rs`.
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/cli/global_flags_expected.in"
));

/// Ответ называет лист словаря и молчит о прежнем пути. Имя словаря даёт тот же владелец,
/// что и коду: прежний путь (`config init`) отвечает записью словаря.
fn assert_names_the_leaf(arguments: &[&str], leaf: &str, reported: &str) {
    let name = synonyms::dictionary_path(leaf);
    assert!(
        reported.contains(&format!("`{name}`")),
        "{arguments:?}: {reported}"
    );
    if name != leaf {
        assert!(
            !reported.contains(leaf),
            "{arguments:?} names the previous path `{leaf}`: {reported}"
        );
    }
}

/// Листья без превью: минимальный вызов, доходящий до отказа, и путь листа, который
/// отказ обязан назвать.
const WITHOUT_PREVIEW: &[(&[&str], &str)] = &[
    (&["version"], "version"),
    (
        &[
            "quality",
            "export",
            "--report",
            "r",
            "--out",
            "o",
            "--attempt",
            "1",
            "--kind",
            "site",
        ],
        "quality export",
    ),
    (
        &[
            "quality",
            "verify",
            "--package",
            "p",
            "--run-id",
            "r",
            "--revision",
            "abc",
            "--attempt",
            "1",
        ],
        "quality verify",
    ),
    (
        &["quality", "report", "--plan", "plan.json", "--out", "out"],
        "quality report",
    ),
    (&["init"], "init"),
    (&["config", "init"], "config init"),
    (&["tools", "download", "yaxunit"], "tools download yaxunit"),
    (&["tools", "download", "vanessa"], "tools download vanessa"),
    (&["tools", "download", "project"], "tools download project"),
    (
        &["tools", "download", "client-mcp"],
        "tools download client-mcp",
    ),
    (&["test", "yaxunit", "--allure-dir", "out"], "test yaxunit"),
    (&["test", "yaxunit", "all"], "test yaxunit all"),
    (
        &["test", "yaxunit", "module", "ОбщийМодуль"],
        "test yaxunit module",
    ),
    (
        &["test", "yaxunit", "procedure", "ОбщийМодуль", "Метод"],
        "test yaxunit procedure",
    ),
    (
        &["test", "yaxunit", "rerun", "--test", "ОбщийМодуль.Метод"],
        "test yaxunit rerun",
    ),
    (&["test", "va"], "test va"),
    (&["platforms"], "platforms"),
    (&["status"], "status"),
    (&["dbms", "status"], "dbms status"),
    (&["standalone", "status"], "standalone status"),
    (&["cluster", "status"], "cluster status"),
    (&["web", "status"], "web status"),
    (
        &["debug-server", "status", "0123456789abcdef0123456789abcdef"],
        "debug-server status",
    ),
    (&["diff"], "diff"),
    (&["sessions", "list"], "sessions list"),
    (&["sessions", "terminate", "--all"], "sessions terminate"),
    (&["sessions", "deny"], "sessions deny"),
    (&["sessions", "allow"], "sessions allow"),
    (&["infobase", "check"], "infobase check"),
    (&["agent", "hold", "--ttl", "60"], "agent hold"),
    (&["agent", "release", "--ttl"], "agent release"),
    (&["agent", "stop"], "agent stop"),
    (&["agent", "status"], "agent status"),
    (&["agent", "keeper", "--key", "00"], "agent keeper"),
    (&["remove-backup", "--path", "missing"], "remove-backup"),
];

/// Листья, которые базы не выбирают вовсе.
const IGNORING_THE_BASE: &[(&[&str], &str)] = &[
    (&["cache", "clean"], "cache clean"),
    (&["version"], "version"),
    (
        &[
            "quality",
            "export",
            "--report",
            "r",
            "--out",
            "o",
            "--attempt",
            "1",
            "--kind",
            "site",
        ],
        "quality export",
    ),
    (
        &[
            "quality",
            "verify",
            "--package",
            "p",
            "--run-id",
            "r",
            "--revision",
            "abc",
            "--attempt",
            "1",
        ],
        "quality verify",
    ),
    (
        &["quality", "report", "--plan", "plan.json", "--out", "out"],
        "quality report",
    ),
    (
        &["quality", "run", "--plan", "plan.json", "--out", "out"],
        "quality run",
    ),
    (
        &[
            "repo",
            "locks",
            "tcp://localhost/test",
            "--login",
            "reader",
            "--platform-version",
            "8.5.4.2028",
        ],
        "repo locks",
    ),
    (
        &[
            "clone",
            "--connection",
            "File=/tmp/ib",
            "--platform-version",
            "8.3.24",
        ],
        "clone",
    ),
    // `make` собирает во временной базе раннера, базу проекта не выбирает (#364).
    (&["make", "main", "--output", "main.cf"], "make"),
    // `convert` переводит исходники и пакеты без базы проекта (#236).
    (&["convert", "main.cf", "--to", "xml"], "convert"),
    // Сторож живого агента держит агента, которого ему назвали (#577).
    (&["agent", "keeper", "--key", "00"], "agent keeper"),
    // Фоновое удаление прежнего дерева удаляет каталог, который ему назвали (#616).
    (&["remove-backup", "--path", "missing"], "remove-backup"),
];

/// Листья, которые базу объявляют сами.
const DECLARING_THE_BASE: &[(&[&str], &str)] =
    &[(&["init"], "init"), (&["config", "init"], "config init")];

struct Project {
    dir: TempDir,
    config_path: PathBuf,
    /// Журнал поддельного тонкого клиента: превью его не зовёт, и файла не появляется.
    client_calls: PathBuf,
}

/// Проект с поддельной платформой: превью её не зовёт, и журнал вызовов это показывает.
fn project() -> Project {
    let dir = temp_workspace();
    let work_path = dir.path().join("work");
    let platform = dir.path().join("platform");
    fs::create_dir_all(dir.path().join("project")).expect("sources");
    fs::create_dir_all(&work_path).expect("work");
    let client_calls = dir.path().join("1cv8c.calls.log");
    write_shell_script(&platform.join("bin").join("1cv8"), "exit 0");
    write_shell_script(
        &platform.join("bin").join("1cv8c"),
        &format!(
            "printf '%s\\n' \"$*\" >> \"{}\"\nexit 0",
            client_calls.display()
        ),
    );
    let config_path = dir.path().join("v8project.yaml");
    fs::write(&config_path, project_file(&work_path, &platform)).expect("config");
    fs::write(
        dir.path().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: 'File=/tmp/origin-ib'\n",
    )
    .expect("local overlay");
    Project {
        dir,
        config_path,
        client_calls,
    }
}

fn project_file(work_path: &Path, platform: &Path) -> String {
    format!(
        "workPath: '{}'\nformat: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  platform:\n    path: '{}'\n",
        work_path.display(),
        platform.display()
    )
}

impl Project {
    fn run(&self, arguments: &[&str]) -> Output {
        v8_runner_command()
            .current_dir(self.dir.path())
            .arg("--config")
            .arg(&self.config_path)
            .arg("--json-message")
            .args(arguments)
            .output()
            .expect("run v8-runner")
    }
}

fn reported(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_leaf_without_a_preview_refuses_the_key_and_names_itself() {
    for (arguments, leaf) in WITHOUT_PREVIEW {
        let output = v8_runner_command()
            .args(arguments.iter())
            .arg("--dry-run")
            .output()
            .expect("run v8-runner");
        let reported = reported(&output);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{arguments:?} отвергается как отказ проверки: {reported}"
        );
        assert!(
            reported.contains("has no preview"),
            "{arguments:?}: {reported}"
        );
        // Отказ называет сам лист, а не корень: вызывающий видит, о какой команде речь.
        assert_names_the_leaf(arguments, leaf, &reported);
    }
}

#[test]
fn the_preview_key_means_the_same_before_and_after_the_command() {
    let project = project();

    let after = project.run(&["launch", "thin", "--dry-run"]);
    let before = project.run(&["--dry-run", "launch", "thin"]);

    assert!(after.status.success(), "{}", reported(&after));
    assert!(before.status.success(), "{}", reported(&before));
    let plan = |output: &Output| -> Value {
        serde_json::from_slice::<Value>(&output.stdout).expect("json")["data"]["plan"].clone()
    };
    // План есть, и он один и тот же: иначе равенство сошлось бы на двух пустых ответах.
    assert!(plan(&after)["program"].is_string(), "{}", reported(&after));
    assert!(plan(&after)["args"].is_array(), "{}", reported(&after));
    assert_eq!(plan(&after), plan(&before));
    assert!(!project.client_calls.exists(), "превью клиент не запускает");
}

#[test]
fn a_leaf_that_selects_no_base_refuses_the_base_key() {
    for (arguments, leaf) in IGNORING_THE_BASE {
        let output = v8_runner_command()
            .args(arguments.iter())
            .args(["--infobase", "origin"])
            .output()
            .expect("run v8-runner");
        let reported = reported(&output);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {reported}");
        assert!(
            reported.contains("selects no infobase"),
            "{arguments:?}: {reported}"
        );
        assert_names_the_leaf(arguments, leaf, &reported);
    }
}

/// Лист, который базу объявляет сам, принимает по ключу строку подключения, а имя из
/// карты баз отвергает: имени там ещё нет, объявляет его как раз этот вызов.
#[test]
fn a_leaf_that_declares_the_base_refuses_a_name_from_the_map() {
    for (arguments, leaf) in DECLARING_THE_BASE {
        let output = v8_runner_command()
            .args(arguments.iter())
            .args(["--infobase", "origin"])
            .output()
            .expect("run v8-runner");
        let reported = reported(&output);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {reported}");
        assert!(
            reported.contains("takes a connection string here, not the name `origin`"),
            "{arguments:?}: {reported}"
        );
        assert_names_the_leaf(arguments, leaf, &reported);
    }
}

/// Половина сверки, которой здесь не хватало: лист мог объявить поведение в
/// `src/cli/global_flags.rs` и не получить строки ни в одной проверке. Обе половины
/// сверяются с одним включаемым файлом.
#[test]
fn every_leaf_the_shared_list_names_is_exercised_here() {
    fn covered(table: &[(&[&str], &'static str)]) -> Vec<&'static str> {
        let mut leaves: Vec<&'static str> = table.iter().map(|(_, leaf)| *leaf).collect();
        leaves.sort_unstable();
        leaves
    }
    fn named(paths: &[&'static str]) -> Vec<&'static str> {
        let mut paths: Vec<&'static str> = paths.to_vec();
        paths.sort_unstable();
        paths
    }

    assert_eq!(covered(WITHOUT_PREVIEW), named(LEAVES_WITHOUT_PREVIEW));
    assert_eq!(covered(IGNORING_THE_BASE), named(LEAVES_IGNORING_THE_BASE));
    assert_eq!(
        covered(DECLARING_THE_BASE),
        named(LEAVES_DECLARING_THE_BASE)
    );
}

/// Ключ без значения — не отсутствие ключа: вызывающий что-то назвал, и раннер отвечает.
#[test]
fn an_empty_base_key_is_refused_rather_than_read_as_an_absent_key() {
    for arguments in [
        vec!["version", "--infobase", ""],
        vec!["init", "--infobase", "   "],
    ] {
        let output = v8_runner_command()
            .args(&arguments)
            .output()
            .expect("run v8-runner");
        let reported = reported(&output);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {reported}");
        assert!(
            reported.contains("names no infobase"),
            "{arguments:?}: {reported}"
        );
    }
}
