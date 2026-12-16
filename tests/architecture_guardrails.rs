mod guardrail_support;

use regex::Regex;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use guardrail_support::{
    collect_rust_files, free_function_tokens, has_cfg_test, item_has_cfg_test, normalize_tokens,
    parse_rust_file, production_source, production_tokens, production_tokens_of,
};

const EXPECTED_MCP_TOOLS: &[&str] = &[
    "run_all_tests",
    "run_module_tests",
    "build_project",
    "dump_config",
    "check_infobase",
    "launch_app",
    "check_syntax_edt",
    "check_syntax_designer_config",
    "check_syntax_designer_modules",
];

const FORBIDDEN_PROCESS_PATTERNS: &[&str] = &[
    "std::process::Command",
    "tokio::process::Command",
    "usestd::process::Command",
    "usestd::process::{Command",
    "usestd::process::Stdio",
    "usestd::process::{Stdio",
    "usestd::process::Child",
    "usestd::process::{Child",
    "usestd::process::ExitStatus",
    "usestd::process::{ExitStatus",
    "Command::new(",
    "Stdio::",
];

fn repo_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn read(relative: &str) -> String {
    fs::read_to_string(repo_path(relative)).expect("read repository file")
}

fn extract_between<'a>(contents: &'a str, start_marker: &str, end_marker: &str) -> &'a str {
    let start = contents
        .find(start_marker)
        .unwrap_or_else(|| panic!("missing marker: {start_marker}"));
    let tail = &contents[start..];
    let end = tail
        .find(end_marker)
        .unwrap_or_else(|| panic!("missing marker: {end_marker}"));
    &tail[..end]
}

fn extract_backticked_items(section: &str) -> Vec<String> {
    let regex = Regex::new(r"`([^`]+)`").expect("regex");
    regex
        .captures_iter(section)
        .map(|capture| capture[1].to_owned())
        .collect()
}

#[test]
fn raw_process_spawn_apis_stay_inside_platform_layer() {
    let root = repo_path("src");
    let files = collect_rust_files(&root);
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_main = Path::new("src").join("main.rs");
    let src_platform = Path::new("src").join("platform");

    for file in files {
        let relative = file.strip_prefix(repo_root).expect("relative path");
        if relative == src_main || relative.starts_with(&src_platform) {
            continue;
        }

        let production = production_tokens(&file);
        for forbidden in FORBIDDEN_PROCESS_PATTERNS {
            assert!(
                !production.contains(forbidden),
                "{} must keep raw process API '{}' inside src/platform",
                relative.display(),
                forbidden
            );
        }
    }
}

/// Каждый запуск процесса в слое платформы на Windows уводит потомка из группы процессов
/// раннера (`INV.PLATFORM.A-CONSOLE-CHILD-IS-OUTSIDE-THE-RUNNER-PROCESS-GROUP`, #717): флаг
/// ставит один владелец, `process::outside_the_runner_process_group`. Новый `Command::new` в
/// продуктовом коде платформы валит проверку, пока его не учтут здесь — с вызовом владельца в том
/// же файле или с причиной, по которой группа ему не нужна.
#[test]
fn a_platform_spawn_leaves_the_runner_process_group() {
    const OWNER_CALL: &str = "outside_the_runner_process_group(";
    // Файл, число запусков в нём и причина, если группу файл не ставит.
    const SPAWNS: &[(&str, usize, Option<&str>)] = &[
        // `build_command` и `taskkill`.
        ("src/platform/process.rs", 2, None),
        // Единый `git()`.
        ("src/platform/git.rs", 1, None),
        // Интерактивные сеансы EDT.
        ("src/platform/interactive.rs", 1, None),
        // Опрос процессов через `powershell` и мягкий `taskkill`; служба на Unix — в своём
        // сеансе (`setsid`), а на Windows — `CreateProcessW` со своей консолью (`CREATE_NEW_CONSOLE`).
        ("src/platform/service.rs", 3, None),
        (
            "src/platform/browser.rs",
            1,
            Some("отделённый запуск браузера, а не потомок, которого раннер снимает"),
        ),
        (
            "src/platform/test_git.rs",
            1,
            Some("модуль только для тестов (`#[cfg(test)]` в `platform/mod.rs`)"),
        ),
    ];
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut seen = Vec::new();
    for file in collect_rust_files(&repo_path("src/platform")) {
        let relative = file
            .strip_prefix(repo_root)
            .expect("relative path")
            .to_string_lossy()
            .replace('\\', "/");
        let production: String = production_tokens(&file)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        let spawns = production.matches("Command::new(").count();
        if spawns == 0 {
            continue;
        }
        let Some((_, expected, exemption)) = SPAWNS.iter().find(|(path, ..)| *path == relative)
        else {
            panic!(
                "{relative} starts {spawns} process(es) and is not listed here: on Windows its \
                 children must leave the runner's process group through `{OWNER_CALL}..)`"
            );
        };
        assert_eq!(
            spawns, *expected,
            "{relative}: the number of process starts changed; check each against the runner's \
             process group and update this list"
        );
        if exemption.is_none() {
            assert!(
                production.contains(OWNER_CALL),
                "{relative} starts processes without `{OWNER_CALL}..)`"
            );
        }
        seen.push(relative);
    }
    for (path, ..) in SPAWNS {
        assert!(
            seen.iter().any(|relative| relative == path),
            "{path} no longer starts a process: remove it from this list"
        );
    }
}

/// Вывод процесса читает один владелец в пределе, а `ibcmd` запускается одной точкой, которая
/// снимает повторённый вопрос (`INV.PLATFORM.PROCESS-OUTPUT-IS-HELD-WITHIN-A-BOUND`,
/// `INV.PLATFORM.A-REPEATED-IBCMD-QUESTION-IS-AN-INFOBASE-USER-REFUSAL`). Корень #742 —
/// `read_to_end` без предела и запуск `ibcmd` без признака: второй читатель вывода или второй
/// запуск `ibcmd` под другим именем валит эту проверку.
#[test]
fn process_output_has_one_bounded_reader_and_ibcmd_one_guarded_launch() {
    let process = production_tokens(&repo_path("src/platform/process.rs"));
    assert!(
        !process.contains("read_to_end") && !process.contains("read_to_string"),
        "process.rs reads a child stream past capture::read_stream"
    );
    assert_eq!(
        process.matches("capture::read_stream(").count(),
        2,
        "stdout and stderr are read by capture::read_stream"
    );
    let ibcmd = production_tokens(&repo_path("src/platform/ibcmd.rs"));
    assert_eq!(
        ibcmd.matches(".run_with_policy(").count(),
        1,
        "ibcmd has one launch point"
    );
    assert!(
        ibcmd.contains("stopping_a_repeated_question()"),
        "the ibcmd launch stops a repeated question"
    );
}

/// Служба стенда запускается одним путём: второй способ поднять долгоживущий процесс не появится
/// незаметно (`INV.PLATFORM.A-SERVICE-OUTLIVES-THE-RUNNER`, #536).
#[test]
fn a_service_starts_only_through_the_process_executor_mode() {
    const CREATE_PROCESS_OWNER: &str = "src/platform/service.rs";
    const SPAWN_SERVICE_OWNERS: &[&str] = &[
        "src/platform/process.rs",
        "src/use_cases/managed_stand/mod.rs",
        // Сторож живого агента — тоже служба, переживающая команду (#577).
        "src/platform/agent_keeper/client.rs",
        // Фоновое удаление прежнего каталога переживает ответ команды (#616).
        "src/platform/backup_removal.rs",
    ];
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in collect_rust_files(&repo_path("src")) {
        let relative = file
            .strip_prefix(repo_root)
            .expect("relative path")
            .to_string_lossy()
            .replace('\\', "/");
        let text = fs::read_to_string(&file)
            .expect("source")
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        if relative != CREATE_PROCESS_OWNER {
            for forbidden in [
                "CreateProcessW",
                "CreateProcessAsUser",
                "ShellExecute",
                "DETACHED_PROCESS",
                "CREATE_BREAKAWAY_FROM_JOB",
                "setsid(",
            ] {
                assert!(
                    !text.contains(forbidden),
                    "{relative} starts a process past the service mode: {forbidden}"
                );
            }
        }
        if relative != CREATE_PROCESS_OWNER && !SPAWN_SERVICE_OWNERS.contains(&relative.as_str()) {
            assert!(
                !text.contains("spawn_service") && !text.contains("spawn_hidden"),
                "{relative} starts a service past the managed stand"
            );
        }
    }
}

/// Приставку `\\?\` у пути для процесса снимает один запуск, а не адаптер
/// (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`).
#[test]
fn a_process_argument_loses_the_verbatim_prefix_only_at_the_launch() {
    // Reintroduction guard (#580): приставку `\\?\` у пути для процесса платформы снимал каждый
    // адаптер сам, и путь, который адаптер забыл, доходил до Конфигуратора с приставкой («Файл не
    // обнаружен»). Владелец один — `support::path::child_line`, его зовут все три запуска; в
    // рабочем коде `src/platform/` нет ни снятия приставки, ни её самой — под каким угодно именем.
    const LAUNCHES: &[&str] = &[
        "src/platform/process.rs",
        "src/platform/interactive.rs",
        "src/platform/service.rs",
    ];
    // Поиск утилит хранит найденный путь исполняемого файла без приставки — это место и путь
    // программы, а не аргумент.
    const LOCATIONS: &[&str] = &["src/platform/locator.rs", "src/platform/utilities.rs"];
    let verbatim = ["\\\\?\\", "\\\\\\\\?\\\\"];
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in collect_rust_files(&repo_path("src/platform")) {
        let relative = file
            .strip_prefix(repo_root)
            .expect("relative path")
            .to_string_lossy()
            .replace('\\', "/");
        let source = fs::read_to_string(&file).expect("source");
        // Только рабочий код: тесты адаптеров передают пути с приставкой нарочно.
        let production = without_test_modules(&source);
        let text = production
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        if LOCATIONS.contains(&relative.as_str()) {
            continue;
        }
        for forbidden in [
            "normalize_windows_verbatim_path",
            "strip_windows_verbatim_prefix",
        ]
        .into_iter()
        .chain(verbatim)
        {
            assert!(
                !text.contains(forbidden),
                "{relative} handles the verbatim prefix past the launch: {forbidden}"
            );
        }
        if LAUNCHES.contains(&relative.as_str()) {
            assert!(
                text.contains("child_line("),
                "{relative} launches a process without the verbatim owner"
            );
        }
    }
}

/// Приставку `\\?\` снимает один проход на выходе: новый писатель в stdout обошёл бы его.
/// Журнал действий ответом не считается.
#[test]
fn a_response_reaches_stdout_only_through_its_owners() {
    const OWNERS: &[&str] = &[
        "src/output/text.rs",
        // Поток `--events -`: события хода и конверт под одним замком (#579).
        "src/output/events.rs",
        "src/cli/external_pull.rs",
        "src/support/logging.rs",
    ];
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let terminal_probe = Regex::new(r"stdout\s*\(\s*\)\s*\.\s*is_terminal").expect("regex");
    let writer =
        Regex::new(r"\b(?:println|print)\s*!|(?:^|[^.\s])\s*\bstdout\s*\(\s*\)").expect("regex");
    // Токены разделены пробелами. `eprintln` и чужой `child.stdout()` не пишут в stdout раннера.
    for (sample, writes) in [
        ("println ! (\"x\")", true),
        ("print ! (\"x\")", true),
        ("std :: io :: stdout ()", true),
        ("let out = stdout ()", true),
        ("eprintln ! (\"x\")", false),
        ("child . stdout ()", false),
    ] {
        assert_eq!(writer.is_match(sample), writes, "{sample}");
    }
    for file in collect_rust_files(&repo_path("src")) {
        let relative = file.strip_prefix(repo_root).expect("relative path");
        let relative = relative.to_string_lossy().replace('\\', "/");
        if OWNERS.contains(&relative.as_str()) {
            continue;
        }
        let source = production_source(&file);
        let without_terminal_probe = terminal_probe.replace_all(&source, "");
        assert!(
            !writer.is_match(&without_terminal_probe),
            "{relative} writes to stdout past the response gate in src/support/path.rs"
        );
    }
    for (owner, gate) in [
        ("src/output/text.rs", "response_text ("),
        ("src/output/text.rs", "response_json ("),
        ("src/output/events.rs", "response_json ("),
        ("src/cli/external_pull.rs", "response_json ("),
        ("src/mcp/server.rs", "response_value ("),
    ] {
        assert!(
            production_source(&repo_path(owner)).contains(gate),
            "{owner} must pass its response through {gate}"
        );
    }
}

#[test]
fn mcp_surface_snapshot_stays_explicit_and_documented() {
    let source = read("src/mcp/server.rs");
    let source_section = extract_between(
        &source,
        "const fn as_str(self) -> &'static str {",
        "fn admission_timeout",
    );
    let source_tools = Regex::new(r#""([a-z_]+)""#)
        .expect("regex")
        .captures_iter(source_section)
        .map(|capture| capture[1].to_owned())
        .collect::<Vec<_>>();

    let contract = read("spec/rules/mcp/published-tool-surface.md");
    // Числительное прозы сверяется со счётом, а не служит якорем: прежде девятый
    // инструмент с обновлённым перечнем и прежней прозой проходил молча.
    let published = contract
        .lines()
        .find(|line| line.starts_with("Опубликованы ") && line.ends_with(" инструментов:"))
        .expect("contract announces the published tools");
    let counted = published
        .trim_start_matches("Опубликованы ")
        .trim_end_matches(" инструментов:");
    let contract_section = extract_between(
        &contract,
        published,
        "Состав меняется только вместе с версией этой формы.",
    );
    let contract_tools = extract_backticked_items(contract_section);
    assert_eq!(
        counted,
        russian_numeral(contract_tools.len()),
        "проза называет другое число инструментов, чем перечисляет"
    );

    let expected = EXPECTED_MCP_TOOLS
        .iter()
        .map(|tool| (*tool).to_owned())
        .collect::<Vec<_>>();

    assert_eq!(source_tools, expected);
    assert_eq!(contract_tools, expected);
}

/// Сценарий уходит в работу только под замком `workPath`, и держит это сам код, а не
/// перечень адаптеров, записанный руками.
///
/// Как читается код:
/// - сценарий — свободная функция модуля `use_cases`; ссылка на него — любой путь
///   в выражении: вызов или указатель на функцию, после разрешения через `use` модуля и
///   функции, `crate`, `self` и `super`. Типы и их методы (`ExecutionContext::cli`) —
///   не сценарии;
/// - помощник замка узнаётся по устройству, а не по имени: он берёт замок
///   (`acquire_workspace_lock` или функцию, которая зовёт его сама) и зовёт переданное ему
///   замыкание либо отдаёт его другому помощнику; область под замком — замыкания в
///   аргументах вызова помощника;
/// - ссылка вне слоя сценариев лежит в области под замком либо внутри свободной функции,
///   на которую ссылаются только из областей под замком (одна ступень);
/// - сценарии, которые по правилу идут без замка, названы ниже поимённо — с причиной.
///
/// Не видит: пути внутри макросов, реэкспорт модуля (реэкспорт функции прослежен),
/// сценарий, вызванный через трейт или метод, и помощника, который отпускает замок до
/// вызова замыкания. Замыкание, вызванное раньше захвата, помощника не делает. Точный счёт ссылок ловит ссылку, ушедшую в макрос;
/// как проверка читает код, держит `the_lock_guard_tells_locked_dispatches_from_unlocked_ones`.
#[test]
fn every_scenario_is_dispatched_under_the_workspace_lock() {
    let mut report = LockBoundaryReport::of(&SourceIndex::of_src(), UNLOCKED_SCENARIOS);
    assert!(report.accepted_in.contains("crate::cli::sessions"));
    // The dedicated sessions adapter dispatches the four leaves through one locked call.
    report.accepted -= 1;

    assert!(
        report.violations.is_empty(),
        "a scenario is dispatched outside the workspace lock:\n{}",
        report.violations.join("\n")
    );
    let unused = UNLOCKED_SCENARIOS
        .iter()
        .map(|(path, _)| *path)
        .filter(|path| !report.exempted.contains(*path))
        .collect::<Vec<_>>();
    assert!(
        unused.is_empty(),
        "an exemption names a scenario no adapter reaches any more: {unused:?}"
    );
    // Проверка и принятие baseline делят один вызов. Для связанной пары под
    // замком есть два отдельных входа, execute_for_launch и execute_linked.
    assert_eq!(
        report.accepted, 43,
        "the number of locked dispatches changed: update it when a command is added or removed, \
         or find the dispatch that moved out of the guard's sight"
    );
    for module in [
        "crate::app",
        "crate::cli::execute",
        "crate::mcp::port",
        "crate::mcp::server",
    ] {
        assert!(
            report.accepted_in.contains(module),
            "no locked dispatch seen in {module}: {:?}",
            report.accepted_in
        );
    }
}

/// Как проверка замка читает код — на исходниках, где ответ известен заранее: вызов в
/// замыкании помощника принят, прямой вызов, вызов через `use … as` и указатель на функцию
/// — нет; функция, которую зовут только под замком, принята, а зовут ещё и без него — нет;
/// «помощник», который замка не берёт, никого не прикрывает.
#[test]
fn the_lock_guard_tells_locked_dispatches_from_unlocked_ones() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::use_cases::workspace_lock",
            "pub(crate) fn acquire_workspace_lock() -> Guard { Guard }",
        ),
        (
            "crate::use_cases::transport",
            "use crate::use_cases::workspace_lock::acquire_workspace_lock;\n\
             fn acquire() -> Guard { acquire_workspace_lock() }\n\
             pub fn with_lock<T>(run: impl FnOnce() -> T) -> T { let _guard = acquire(); run() }\n\
             pub fn with_lock_too<T>(run: impl FnOnce() -> T) -> T { with_lock(run) }\n\
             pub fn pretends<T>(run: impl FnOnce() -> T) -> T { run() }\n\
             pub fn runs_first<T>(run: impl FnOnce() -> T) -> T { let value = run(); let _guard = acquire(); value }",
        ),
        ("crate::use_cases::dump", "pub fn execute() {}"),
        (
            "crate::cli::adapter",
            "use crate::use_cases::dump;\n\
             use crate::use_cases::transport::{pretends, runs_first, with_lock, with_lock_too};\n\
             fn locked() { with_lock(|| dump::execute()); }\n\
             fn locked_too() { with_lock_too(|| crate::use_cases::dump::execute()); }\n\
             fn only_under_the_lock() { dump::execute(); }\n\
             fn caller() { with_lock(|| only_under_the_lock()); }\n\
             fn also_unlocked() { dump::execute(); }\n\
             fn first() { with_lock(|| also_unlocked()); }\n\
             fn second() { also_unlocked(); }\n\
             fn direct() { dump::execute(); }\n\
             fn renamed() { use crate::use_cases::dump::execute as run_now; run_now(); }\n\
             fn pointer() { let run: fn() = dump::execute; with_lock(run); }\n\
             fn fake() { pretends(|| dump::execute()); }\n\
             fn early() { runs_first(|| dump::execute()); }\n\
             fn globbed() { use crate::use_cases::dump::*; execute(); }",
        ),
    ]);

    let report = LockBoundaryReport::of(&index, &[]);

    let mut unlocked = report
        .violations
        .iter()
        .map(|violation| {
            let context = violation.split(['(', ')']).nth(1).unwrap_or_default();
            let target = violation.split('`').nth(1).unwrap_or_default();
            format!("{context} {target}")
        })
        .collect::<Vec<_>>();
    unlocked.sort();
    assert_eq!(
        unlocked,
        [
            "also_unlocked crate::use_cases::dump::execute",
            "direct crate::use_cases::dump::execute",
            "early crate::use_cases::dump::execute",
            "early crate::use_cases::transport::runs_first",
            "fake crate::use_cases::dump::execute",
            "fake crate::use_cases::transport::pretends",
            "globbed crate::use_cases::dump",
            "pointer crate::use_cases::dump::execute",
            "renamed crate::use_cases::dump::execute",
        ]
    );
    assert_eq!(report.accepted, 3, "{:?}", report.violations);
}

/// Сценарии, которые по правилу идут без замка `workPath`, с причиной. Запись, которой
/// больше никто не пользуется, валит проверку.
const UNLOCKED_SCENARIOS: &[(&str, &str)] = &[
    (
        "crate::use_cases::tools_download::pinned::execute",
        "кэш принадлежит вызову без загруженного проекта, проверка и публикация идут под замком пина (INV.USE-CASES.DOWNLOADED-TOOLS-LIVE-IN-THE-WORK-PATH)",
    ),
    (
        "crate::use_cases::infobase_check::check",
        "проверка входа работает только в приватном временном каталоге, общего состояния под workPath не меняет (CTR.WIRE.INFOBASE-CHECK-DATA)",
    ),
    (
        "crate::use_cases::managed_stand::dbms_status",
        "читает запись без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "crate::use_cases::managed_stand::standalone_status",
        "читает запись без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "crate::use_cases::managed_stand::cluster_status",
        "читает записи и спрашивает rac без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "crate::use_cases::managed_stand::web::web_status",
        "читает запись Apache без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "crate::use_cases::managed_stand::debug_server_start",
        "сервер отладки не трогает базу и стенд; гонку команд сеанса решает его запись (INV.USE-CASES.DEBUG-SERVER-COMMANDS-TAKE-NO-LOCK)",
    ),
    (
        "crate::use_cases::managed_stand::debug_server_status",
        "читает запись и проверяет слушателя без замка (INV.USE-CASES.DEBUG-SERVER-COMMANDS-TAKE-NO-LOCK)",
    ),
    (
        "crate::use_cases::managed_stand::debug_server_stop",
        "отладчик гасит сервер при отсоединении, даже пока идёт другая команда (INV.USE-CASES.DEBUG-SERVER-COMMANDS-TAKE-NO-LOCK)",
    ),
    (
        "crate::use_cases::live_agent::status",
        "область — учётная запись ОС: спрашивает сторожей без замка, чтобы отвечать и пока идёт другая команда",
    ),
    (
        "crate::use_cases::live_agent::stop",
        "область — учётная запись ОС: снимает живых агентов через их сторожей, `workPath` не трогает",
    ),
    (
        "crate::use_cases::transport::preview_boundary",
        "превью замков не берёт: метку владельца оно читает без замка и ничего в неё не пишет",
    ),
    (
        "crate::use_cases::config_init::execute",
        "`init` пишет описание проекта, в `workPath` ничего",
    ),
    (
        "crate::use_cases::platforms::execute",
        "`platforms` только смотрит установки и формат исходников; ни платформы, ни `workPath`",
    ),
    (
        "crate::use_cases::bootstrap_project::plan",
        "план клона ничего не пишет; замок берётся по нему",
    ),
    (
        "crate::use_cases::dump_config::preview_snapshot",
        "превью внешнего снимка читает описание набора, не открывает ИБ и не пишет workPath",
    ),
    (
        "crate::use_cases::dump_config::snapshot_source_path",
        "проверка пути внешней стадии до замка; сама выгрузка проходит под обычной границей команды",
    ),
    (
        "crate::use_cases::configure_extensions::resolve_targets",
        "проверка запроса до замка",
    ),
    (
        "crate::use_cases::convert_sources::preflight_validate",
        "проверка запроса до замка",
    ),
    (
        "crate::use_cases::infobase_export::validate_configuration_request",
        "проверка запроса до замка",
    ),
    (
        "crate::use_cases::infobase_export::validate_snapshot_output",
        "проверка запроса до замка",
    ),
    (
        "crate::use_cases::infobase_export::validate_restore_request",
        "проверка запроса до замка",
    ),
    (
        "crate::use_cases::infobase_export::prepare_configuration_export",
        "выбор исполнителя до замка: превью возвращается раньше него",
    ),
    (
        "crate::use_cases::infobase_export::prepare_infobase_snapshot",
        "выбор исполнителя до замка: превью возвращается раньше него",
    ),
    (
        "crate::use_cases::infobase_export::prepare_infobase_restore",
        "выбор исполнителя до замка: превью возвращается раньше него",
    ),
    (
        "crate::use_cases::infobase_export::preview_configuration_export",
        "превью замка не берёт",
    ),
    (
        "crate::use_cases::infobase_export::preview_infobase_snapshot",
        "превью замка не берёт",
    ),
    (
        "crate::use_cases::infobase_export::preview_infobase_restore",
        "превью замка не берёт",
    ),
    (
        "crate::use_cases::request::effective_test_timeouts",
        "чистая функция над запросом",
    ),
    (
        "crate::use_cases::interruption::record_cancellation",
        "чистая запись отмены в итог отказа до исполнителя; в `workPath` ничего",
    ),
];

/// Подключение `ibcmd` — а с ним требование секции `infobase.dbms` — строится только
/// там, где сценарий зовёт `ibcmd`: исполнителем после выбора или для пробы. Перечень
/// мест закрыт: новое место валит проверку, пока ревью не решит, что оно после выбора
/// исполнителя, а не до него.
#[test]
fn an_ibcmd_connection_is_built_only_where_ibcmd_runs() {
    const BUILT_FOR_IBCMD: &[(&str, &str)] = &[
        (
            "crate::use_cases::extension_inventory::Executor::of",
            "исполнитель `extensions`: ветка `ibcmd` после выбора",
        ),
        (
            "crate::use_cases::infobase_export::readiness",
            "готовность кандидата `ibcmd` в его же переборе",
        ),
        (
            "crate::use_cases::managed_stand::standalone::create_base",
            "создание базы автономного сервера в СУБД: другого исполнителя у него нет, каталог данных его службы",
        ),
        (
            "crate::use_cases::dump_config::helpers::build_ibcmd_dsl",
            "единственный построитель `ibcmd` к базе проекта: его зовёт шаг, выбравший `ibcmd`",
        ),
    ];
    let expected = BUILT_FOR_IBCMD
        .iter()
        .map(|(site, _)| (*site).to_owned())
        .collect::<std::collections::BTreeSet<_>>();

    assert_eq!(
        ibcmd_connection_sites(&SourceIndex::of_src()),
        expected,
        "the places that build an ibcmd connection changed; each must run after ibcmd was selected or be its probe"
    );
}

/// Reintroduction guard каталога данных. Корень: каждый сценарий строил `ibcmd` сам и мог
/// забыть `--data`, а умолчательный каталог один на пользователя, поэтому запуски в разных
/// проектах отказывали друг другу (`rc=254`). Владелец теперь один —
/// `dump_config::helpers::build_ibcmd_dsl`; свой каталог есть только у временной базы. Новый
/// `IbcmdDsl::new` под любым местным именем роняет проверку.
#[test]
fn an_ibcmd_process_is_built_only_by_those_who_give_it_a_data_directory() {
    assert_eq!(
        path_sites(
            &SourceIndex::of_src(),
            "crate::platform::ibcmd::IbcmdDsl::new"
        ),
        [
            "crate::use_cases::dump_config::helpers::build_ibcmd_dsl",
            "crate::use_cases::managed_stand::standalone::create_base",
            "crate::use_cases::throwaway_infobase::FileInfobase::ibcmd",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect(),
        "build ibcmd to the project base through dump_config::helpers::build_ibcmd_dsl"
    );
}

/// Место постройки называет модуль, тип и метод: одноимённые методы разных типов не
/// сливаются в одно место, модуль внутри файла прочитан вместе с ним, а обёртка через
/// `Self::` в самом `ibcmd.rs` — тоже место.
#[test]
fn the_ibcmd_site_finder_names_the_type_and_reads_nested_modules() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::platform::ibcmd",
            "pub struct IbcmdConnection;\n\
             impl IbcmdConnection {\n\
                 pub fn from_infobase() -> Self { Self }\n\
                 pub fn wrapped() -> Self { Self::from_infobase() }\n\
             }",
        ),
        (
            "crate::use_cases::family",
            "use crate::platform::ibcmd::IbcmdConnection;\n\
             struct Executor;\n\
             impl Executor { fn of() { IbcmdConnection::from_infobase(); } }\n\
             struct Probe;\n\
             impl Probe { fn of() {} }\n\
             mod inner { fn eager() { crate::platform::ibcmd::IbcmdConnection::from_infobase(); } }",
        ),
    ]);

    assert_eq!(
        ibcmd_connection_sites(&index),
        [
            "crate::platform::ibcmd::IbcmdConnection::wrapped",
            "crate::use_cases::family::Executor::of",
            "crate::use_cases::family::inner::eager",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect()
    );
}

/// Корень #249: проверку проекта EDT выполняли два исполнителя — сценарий командной строки
/// и свой путь MCP над общей сессией, — и копии их помощников расходились молча. Владелец
/// теперь один, `use_cases::check_syntax`; транспорт выбирает только сессию и способ её
/// ждать. Второй исполнитель под любым именем узнаётся по тому, без чего проверки нет: он
/// запускает `validate` EDT — через DSL или командой общей сессии — либо читает её журнал.
#[test]
fn the_edt_project_check_has_one_executor() {
    assert_eq!(
        edt_check_modules(&SourceIndex::of_src()),
        ["crate::use_cases::check_syntax"]
            .map(str::to_owned)
            .into_iter()
            .collect(),
        "the EDT project check runs in one executor; a transport picks only its session"
    );
}

/// Исполнитель узнаётся по любому признаку — вызову `validate_project`, команде `validate`
/// общей сессии, чтению журнала проверки — в любом модуле, в том числе вложенном, и через
/// `use` с переименованием. Соседние команды EDT исполнителем не считаются.
#[test]
fn the_edt_check_finder_sees_a_second_executor_under_another_name() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::use_cases::check_syntax",
            "use crate::parsers::edt_validation;\n\
             fn run() { let _ = Some(\"\").map(edt_validation::parse); }",
        ),
        (
            "crate::mcp::live_check",
            "use crate::platform::edt::render_interactive_validate_command as command;\n\
             fn submit() { command(); }",
        ),
        (
            "crate::mcp::other",
            "mod inner { fn read() { crate::parsers::edt_validation::parse(\"\"); } }",
        ),
        (
            "crate::use_cases::export",
            "struct Step;\n\
             impl Step { fn run(dsl: Dsl) { dsl.validate_project(); } }",
        ),
        (
            "crate::use_cases::unrelated",
            "fn run(dsl: Dsl) { dsl.export_project(); validate(); }",
        ),
    ]);

    assert_eq!(
        edt_check_modules(&index),
        [
            "crate::mcp::live_check",
            "crate::mcp::other::inner",
            "crate::use_cases::check_syntax",
            "crate::use_cases::export",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect()
    );
}

/// Модули, чей производственный код выполняет проверку проекта EDT.
fn edt_check_modules(index: &SourceIndex) -> std::collections::BTreeSet<String> {
    struct ValidateCall(bool);
    impl<'ast> syn::visit::Visit<'ast> for ValidateCall {
        fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
            self.0 |= node.method == "validate_project";
            syn::visit::visit_expr_method_call(self, node);
        }
    }

    let markers = [
        path_of("crate::parsers::edt_validation::parse"),
        path_of("crate::platform::edt::render_interactive_validate_command"),
    ];
    production_bodies(index)
        .into_iter()
        .filter(|body| {
            let mut call = ValidateCall(false);
            syn::visit::visit_block(&mut call, body.block);
            call.0
                || markers.iter().any(|marker| {
                    let mut finder = body.path_finder(index, marker);
                    syn::visit::visit_block(&mut finder, body.block);
                    finder.found
                })
        })
        .map(|body| body.module.join("::"))
        .collect()
}

fn ibcmd_connection_sites(index: &SourceIndex) -> std::collections::BTreeSet<String> {
    path_sites(
        index,
        "crate::platform::ibcmd::IbcmdConnection::from_infobase",
    )
}

/// Функции продукта, тело которых называет путь `target` — вызовом или ссылкой, под любым
/// местным именем.
fn path_sites(index: &SourceIndex, target: &str) -> std::collections::BTreeSet<String> {
    let constructor = path_of(target);
    production_bodies(index)
        .into_iter()
        .filter(|body| {
            let mut finder = body.path_finder(index, &constructor);
            syn::visit::visit_block(&mut finder, body.block);
            finder.found
        })
        .map(|body| format!("{}::{}", body.module.join("::"), body.context))
        .collect()
}

/// Reintroduction guard перевода EDT→XML (#204, #236). Корень: перевод исходников EDT в XML
/// каждый сценарий собирал сам вокруг шага сборки `push`, и рядом с одним владельцем вырос бы
/// второй — со своим пределом, своей рабочей областью и своей сессией. Шаг
/// `execute_edt_export_step` зовут только сборка `push` (`build_project::coordinator`) и
/// единственный перевод `throwaway_infobase::edt_sources_to_xml`, через который идут `make`,
/// `convert` и `infobase create`. Новый вызывающий под любым местным именем или за звёздочным
/// `use` — так шаг берёт сама сборка, `use super::*`, — роняет проверку.
#[test]
fn the_edt_export_step_has_one_converter_besides_push() {
    const CONVERTER: &str = "crate::use_cases::throwaway_infobase::edt_sources_to_xml";
    const PUSH: &str = "crate::use_cases::build_project::coordinator::";
    let found = path_sites(
        &SourceIndex::of_src(),
        "crate::use_cases::build_project::execute_edt_export_step",
    );
    let outside: Vec<&String> = found
        .iter()
        .filter(|site| site.as_str() != CONVERTER && !site.starts_with(PUSH))
        .collect();
    assert!(
        outside.is_empty(),
        "execute_edt_export_step is called outside push and edt_sources_to_xml: {outside:?}; convert EDT sources through throwaway_infobase::edt_sources_to_xml"
    );
    assert!(
        found.contains(CONVERTER) && found.iter().any(|site| site.starts_with(PUSH)),
        "the guard no longer sees the single converter: {found:?}"
    );
}

/// Самопроверка поиска пути: вызов находится под полным путём, под местным именем и за
/// звёздочным `use` модуля и тела, а одноимённая функция другого модуля — нет.
#[test]
fn path_sites_see_a_call_behind_a_glob_import() {
    let index = SourceIndex::from_sources(&[
        ("crate::use_cases::build", "pub(crate) fn export_step() {}"),
        ("crate::use_cases::other", "pub(crate) fn export_step() {}"),
        (
            "crate::use_cases::build::coordinator",
            "use super::*;\n\
             fn module_glob() { export_step(); }",
        ),
        (
            "crate::use_cases::caller",
            "use crate::use_cases::build::export_step as step;\n\
             fn full() { crate::use_cases::build::export_step(); }\n\
             fn renamed() { step(); }\n\
             fn body_glob() { use crate::use_cases::build::*; export_step(); }\n\
             fn foreign() { use crate::use_cases::other::*; export_step(); }",
        ),
    ]);

    assert_eq!(
        path_sites(&index, "crate::use_cases::build::export_step"),
        [
            "crate::use_cases::build::coordinator::module_glob",
            "crate::use_cases::caller::body_glob",
            "crate::use_cases::caller::full",
            "crate::use_cases::caller::renamed",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
}

/// Корень #285: сценарии сами сравнивали код выхода утилиты с нулём, и знание о том, что
/// код значит, расползлось по ним. Код читает слой `platform` — `ProcessResult::outcome`
/// и вердикты адаптеров, — а сценарий получает исход. Проверка узнаёт чтение кода в
/// сценарии по имени кода: сравнения, числовые шаблоны и методы, `.success()`,
/// `NonZero*::new` над кодом — в том числе внутри поддерживаемых форм макросов.
#[test]
fn scenarios_receive_an_outcome_not_an_exit_code() {
    assert_eq!(
        exit_code_readings(&SourceIndex::of_src()),
        std::collections::BTreeSet::new(),
        "a scenario reads an exit code itself; let the platform layer turn it into an outcome"
    );
}

/// Страж узнаёт каждую форму чтения кода в сценарии — в методе, во вложенном модуле, в
/// макросе — и не трогает ни слой `platform`, ни тесты, ни код в тексте ответа.
#[test]
fn the_exit_code_finder_sees_every_reading_in_a_scenario() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::use_cases::family",
            "fn field(result: R) -> bool { result.process.exit_code == 0 }\n\
             fn reversed(result: R) -> bool { 0 != result.exit_code }\n\
             fn local(exit_code: i32) -> bool { exit_code > 0 }\n\
             fn status(status: S) -> bool { status.success() }\n\
             fn method(status: S) -> bool { status.code() == 101 }\n\
             fn matched(result: R) -> u8 { match result.process.exit_code { 0 => 1, _ => 2 } }\n\
             fn let_pattern(exit_code: i32) -> bool { if let 0 = exit_code { true } else { false } }\n\
             fn method_eq(exit_code: i32) -> bool { exit_code.eq(&0) }\n\
             fn method_positive(exit_code: i32) -> bool { exit_code.is_positive() }\n\
             fn method_signum(exit_code: i32) -> i32 { exit_code.signum() }\n\
             const SUCCESS: i32 = 0;\n\
             fn named_constant(exit_code: i32) -> bool { SUCCESS == exit_code }\n\
             fn wrapped(result: R) -> Option<std::num::NonZeroI32> { std::num::NonZeroI32::new(result.process.exit_code) }\n\
             fn in_macro(result: R) -> bool { matches!(result.process.exit_code, 0) }\n\
             fn macro_named_constant(exit_code: i32) -> bool { matches!(exit_code, SUCCESS) }\n\
             fn macro_guard(x: Option<i32>, exit_code: i32) -> bool { matches!(x, Some(_) if exit_code == 0,) }\n\
             fn macro_scrutinee(status: S, ready: bool) -> bool { matches!(status.code(), Some(0) if ready) }\n\
             fn macro_outcome(x: Option<i32>, result: R) -> bool { matches!(x, Some(_) if result.process.outcome().is_ok()) }\n\
             fn asserted(result: R) { debug_assert!(result.process.exit_code != 0); }\n\
             fn macro_assertion_message(x: Option<i32>, exit_code: i32) { assert_matches!(x, Some(0), \"{}\", exit_code == 0); }\n\
             fn message(result: R) -> String { format!(\"exit code {}\", result.process.exit_code) }\n\
             fn outcome(result: R) -> bool { result.process.outcome().is_ok() }\n\
             struct Step;\n\
             impl Step { fn ok(&self, result: R) -> bool { (result.exit_code) == 0 } }\n\
             mod inner { fn eager(result: R) -> bool { result.exit_code == 0 } }\n\
             #[cfg(test)]\n\
             mod tests { fn asserts(result: R) -> bool { result.exit_code == 0 } }",
        ),
        (
            "crate::platform::process",
            "fn outcome(result: R) -> bool { result.exit_code == 0 }",
        ),
    ]);

    assert_eq!(
        exit_code_readings(&index),
        [
            "crate::use_cases::family::Step::ok",
            "crate::use_cases::family::asserted",
            "crate::use_cases::family::field",
            "crate::use_cases::family::in_macro",
            "crate::use_cases::family::inner::eager",
            "crate::use_cases::family::let_pattern",
            "crate::use_cases::family::local",
            "crate::use_cases::family::macro_assertion_message",
            "crate::use_cases::family::macro_guard",
            "crate::use_cases::family::macro_named_constant",
            "crate::use_cases::family::macro_scrutinee",
            "crate::use_cases::family::matched",
            "crate::use_cases::family::method",
            "crate::use_cases::family::method_eq",
            "crate::use_cases::family::method_positive",
            "crate::use_cases::family::method_signum",
            "crate::use_cases::family::named_constant",
            "crate::use_cases::family::reversed",
            "crate::use_cases::family::status",
            "crate::use_cases::family::wrapped",
        ]
        .map(str::to_owned)
        .into_iter()
        .collect()
    );
}

/// Места сценариев, где производственный код читает код выхода сам.
fn exit_code_readings(index: &SourceIndex) -> std::collections::BTreeSet<String> {
    production_bodies(index)
        .into_iter()
        .filter(|body| is_scenario_module(&body.module))
        .filter(|body| {
            let mut finder = ExitCodeReading(false);
            syn::visit::visit_block(&mut finder, body.block);
            finder.0
        })
        .map(|body| format!("{}::{}", body.module.join("::"), body.context))
        .collect()
}

/// Нашлось ли в теле чтение кода выхода.
struct ExitCodeReading(bool);

impl<'ast> syn::visit::Visit<'ast> for ExitCodeReading {
    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        let comparison = matches!(
            node.op,
            syn::BinOp::Eq(_)
                | syn::BinOp::Ne(_)
                | syn::BinOp::Lt(_)
                | syn::BinOp::Le(_)
                | syn::BinOp::Gt(_)
                | syn::BinOp::Ge(_)
        );
        self.0 |= comparison && (names_exit_code(&node.left) || names_exit_code(&node.right));
        syn::visit::visit_expr_binary(self, node);
    }

    fn visit_expr_let(&mut self, node: &'ast syn::ExprLet) {
        self.0 |= names_exit_code(&node.expr) && has_int_literal_pattern(&node.pat);
        syn::visit::visit_expr_let(self, node);
    }

    fn visit_expr_match(&mut self, node: &'ast syn::ExprMatch) {
        self.0 |= names_exit_code(&node.expr)
            && node
                .arms
                .iter()
                .any(|arm| has_int_literal_pattern(&arm.pat));
        syn::visit::visit_expr_match(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        let numeric_tests = [
            "eq",
            "ne",
            "lt",
            "le",
            "gt",
            "ge",
            "cmp",
            "partial_cmp",
            "is_positive",
            "is_negative",
            "signum",
        ];
        self.0 |= (node.method == "success" && node.args.is_empty())
            || (names_exit_code(&node.receiver)
                && numeric_tests.iter().any(|method| node.method == *method));
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(function) = node.func.as_ref() {
            let names = function
                .path
                .segments
                .iter()
                .rev()
                .take(2)
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>();
            let non_zero_new = matches!(
                names.as_slice(),
                [new, carrier] if new == "new" && carrier.starts_with("NonZero")
            );
            self.0 |= non_zero_new && node.args.iter().any(names_exit_code);
        }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        let parts = node
            .path
            .segments
            .last()
            .filter(|segment| segment.ident == "matches")
            .and_then(|_| match_macro_expressions(node));
        if let Some((scrutinee, guard)) = parts {
            self.0 |= names_exit_code(&scrutinee);
            syn::visit::visit_expr(self, &scrutinee);
            if let Some(guard) = &guard {
                syn::visit::visit_expr(self, guard);
            }
            return;
        }
        if let Ok(arguments) = node.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            for argument in &arguments {
                syn::visit::visit_expr(self, argument);
            }
        }
    }
}

/// Выражение называет код выхода: поле или имя `exit_code`, метод `exit_code()` или
/// `code()`.
fn names_exit_code(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Paren(inner) => names_exit_code(&inner.expr),
        syn::Expr::Group(inner) => names_exit_code(&inner.expr),
        syn::Expr::Reference(inner) => names_exit_code(&inner.expr),
        syn::Expr::Unary(inner) => names_exit_code(&inner.expr),
        syn::Expr::Field(field) => {
            matches!(&field.member, syn::Member::Named(name) if name == "exit_code")
        }
        syn::Expr::Path(path) => path.path.is_ident("exit_code"),
        syn::Expr::MethodCall(call) => call.method == "exit_code" || call.method == "code",
        _ => false,
    }
}

/// У макросов сопоставления между проверяемым выражением и условием стоит шаблон.
fn match_macro_expressions(node: &syn::Macro) -> Option<(syn::Expr, Option<syn::Expr>)> {
    let name = &node.path.segments.last()?.ident;
    if name != "matches" && name != "assert_matches" && name != "debug_assert_matches" {
        return None;
    }

    node.parse_body_with(|input: syn::parse::ParseStream| {
        let scrutinee = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        syn::Pat::parse_multi_with_leading_vert(input)?;
        let guard = if input.peek(syn::Token![if]) {
            input.parse::<syn::Token![if]>()?;
            Some(input.parse()?)
        } else {
            None
        };
        // Остаток — завершающая запятая или сообщение макроса-утверждения.
        input.step(|cursor| {
            let mut rest = *cursor;
            while let Some((_, next)) = rest.token_tree() {
                rest = next;
            }
            Ok(((), rest))
        })?;
        Ok((scrutinee, guard))
    })
    .ok()
}

fn has_int_literal_pattern(pat: &syn::Pat) -> bool {
    match pat {
        syn::Pat::Lit(literal) => matches!(literal.lit, syn::Lit::Int(_)),
        syn::Pat::Or(or) => or.cases.iter().any(has_int_literal_pattern),
        syn::Pat::Range(_) => true,
        syn::Pat::Paren(inner) => has_int_literal_pattern(&inner.pat),
        syn::Pat::Ident(ident) => ident
            .subpat
            .as_ref()
            .is_some_and(|(_, sub)| has_int_literal_pattern(sub)),
        _ => false,
    }
}

fn path_of(path: &str) -> Vec<String> {
    path.split("::").map(str::to_owned).collect()
}

/// Итог проверки замка: что нарушено, что принято и где, какие исключения пригодились.
#[derive(Default)]
struct LockBoundaryReport {
    violations: Vec<String>,
    accepted: usize,
    accepted_in: std::collections::BTreeSet<String>,
    exempted: std::collections::BTreeSet<String>,
}

impl LockBoundaryReport {
    fn of(index: &SourceIndex, exemptions: &[(&str, &str)]) -> Self {
        let lock = index.lock_api();
        let mut scan = DispatchScan::default();
        for body in production_bodies(index) {
            if body.unit.in_scenario_layer() {
                continue;
            }
            for glob in body
                .globs
                .iter()
                .chain(&block_uses(index, &body.module, body.block).globs)
            {
                if is_scenario_module(glob) {
                    scan.violations.push(format!(
                        "{} ({}): a glob import from `{}` hides what it dispatches",
                        body.unit.file.display(),
                        body.context,
                        glob.join("::")
                    ));
                }
            }
            let mut walker = DispatchWalker {
                index,
                helpers: &lock.helpers,
                body: &body,
                local_uses: body.local_uses(index),
                locked: 0,
                scan: &mut scan,
            };
            syn::visit::visit_block(&mut walker, body.block);
        }

        // Ссылки на каждую функцию: все ли под замком.
        let mut callers: std::collections::HashMap<&[String], bool> =
            std::collections::HashMap::new();
        for (target, locked) in &scan.function_references {
            *callers.entry(target.as_slice()).or_insert(true) &= *locked;
        }

        let mut report = Self {
            violations: std::mem::take(&mut scan.violations),
            ..Self::default()
        };
        for reference in &scan.scenario_references {
            let target = reference.target.join("::");
            if exemptions.iter().any(|(path, _)| *path == target) {
                report.exempted.insert(target);
                continue;
            }
            let covered = reference.locked
                || reference
                    .enclosing
                    .as_deref()
                    .and_then(|enclosing| callers.get(enclosing))
                    .copied()
                    .unwrap_or(false);
            if covered {
                report.accepted += 1;
                report.accepted_in.insert(reference.module.join("::"));
            } else {
                report.violations.push(format!(
                    "{} ({}): `{target}` runs without the workspace lock",
                    reference.file.display(),
                    reference.context
                ));
            }
        }
        report
    }
}

/// Один исходный файл программы: его модуль и разобранное дерево.
struct SourceUnit {
    file: PathBuf,
    module: Vec<String>,
    syntax: syn::File,
}

impl SourceUnit {
    fn in_scenario_layer(&self) -> bool {
        is_scenario_module(&self.module)
    }
}

/// Производственный код: модули, их `use` и свободные функции.
struct SourceIndex {
    units: Vec<SourceUnit>,
    /// Импорты модуля: имя → полный путь.
    uses: std::collections::HashMap<Vec<String>, std::collections::HashMap<String, Vec<String>>>,
    /// Имена, объявленные в модуле: функции, модули, типы.
    items: std::collections::HashMap<Vec<String>, std::collections::HashSet<String>>,
    /// Определения `type A = B` в области объявления. `uses` остаётся таблицей импортов.
    type_aliases: std::collections::BTreeMap<Vec<String>, syn::Type>,
    /// Свободные функции по полному пути.
    functions: std::collections::HashMap<Vec<String>, IndexedFunction>,
}

struct IndexedFunction {
    module: Vec<String>,
    item: syn::ItemFn,
}

impl SourceIndex {
    fn of_src() -> Self {
        let root = repo_path("src");
        let units = collect_rust_files(&root)
            .into_iter()
            .map(|file| {
                let relative = file.strip_prefix(&root).expect("under src");
                let mut parts = relative
                    .iter()
                    .map(|part| part.to_string_lossy().into_owned())
                    .collect::<Vec<_>>();
                let last = parts.pop().expect("file name");
                let mut module = vec!["crate".to_owned()];
                module.extend(parts);
                match last.as_str() {
                    "main.rs" | "mod.rs" => {}
                    name => module.push(name.trim_end_matches(".rs").to_owned()),
                }
                let syntax = parse_rust_file(&file);
                SourceUnit {
                    file,
                    module,
                    syntax,
                }
            })
            .collect();
        Self::build(units)
    }

    /// Индекс исходников, заданных строками: модуль и текст.
    fn from_sources(sources: &[(&str, &str)]) -> Self {
        let units = sources
            .iter()
            .map(|(module, source)| SourceUnit {
                file: PathBuf::from(format!("{}.rs", module.replace("::", "/"))),
                module: path_of(module),
                syntax: syn::parse_file(source).expect("parse source"),
            })
            .collect();
        Self::build(units)
    }

    /// Сначала имена всех модулей, затем `use`: относительный `use` разрешается по именам
    /// своего модуля, где бы они ни стояли.
    fn build(units: Vec<SourceUnit>) -> Self {
        let mut index = Self {
            units: Vec::new(),
            uses: Default::default(),
            items: Default::default(),
            type_aliases: Default::default(),
            functions: Default::default(),
        };
        for unit in &units {
            index.index_names(&unit.module, &unit.syntax.items);
        }
        for unit in &units {
            index.index_uses(&unit.module, &unit.syntax.items);
        }
        index.units = units;
        index
    }

    fn index_names(&mut self, module: &[String], items: &[syn::Item]) {
        for item in items {
            if item_has_cfg_test(item) {
                continue;
            }
            let name = match item {
                syn::Item::Fn(item_fn) => {
                    let name = item_fn.sig.ident.to_string();
                    self.functions.insert(
                        [module, std::slice::from_ref(&name)].concat(),
                        IndexedFunction {
                            module: module.to_vec(),
                            item: item_fn.clone(),
                        },
                    );
                    Some(name)
                }
                syn::Item::Mod(item_mod) => {
                    let name = item_mod.ident.to_string();
                    if let Some((_, nested)) = &item_mod.content {
                        self.index_names(&[module, std::slice::from_ref(&name)].concat(), nested);
                    }
                    Some(name)
                }
                syn::Item::Struct(item) => Some(item.ident.to_string()),
                syn::Item::Enum(item) => Some(item.ident.to_string()),
                syn::Item::Const(item) => Some(item.ident.to_string()),
                syn::Item::Static(item) => Some(item.ident.to_string()),
                syn::Item::Trait(item) => Some(item.ident.to_string()),
                syn::Item::Type(item) => {
                    let name = item.ident.to_string();
                    self.type_aliases.insert(
                        [module, std::slice::from_ref(&name)].concat(),
                        item.ty.as_ref().clone(),
                    );
                    Some(name)
                }
                _ => None,
            };
            if let Some(name) = name {
                self.items.entry(module.to_vec()).or_default().insert(name);
            }
        }
    }

    fn index_uses(&mut self, module: &[String], items: &[syn::Item]) {
        for item in items {
            if item_has_cfg_test(item) {
                continue;
            }
            match item {
                syn::Item::Use(item_use) => {
                    for (alias, path) in flatten_use(&item_use.tree).names {
                        let full = self.absolute(module, &path);
                        self.uses
                            .entry(module.to_vec())
                            .or_default()
                            .insert(alias, full);
                    }
                }
                syn::Item::Mod(item_mod) => {
                    if let Some((_, nested)) = &item_mod.content {
                        let inner = [module, &[item_mod.ident.to_string()]].concat();
                        self.index_uses(&inner, nested);
                    }
                }
                _ => {}
            }
        }
    }

    /// Путь из `use` как полный: `crate`, `self`, `super` или имя, объявленное в модуле.
    fn absolute(&self, module: &[String], path: &[String]) -> Vec<String> {
        match path.first().map(String::as_str) {
            Some("crate") => path.to_vec(),
            Some("self") => [module, &path[1..]].concat(),
            Some("super") => {
                let mut base = module.to_vec();
                let mut rest = path;
                while rest.first().map(String::as_str) == Some("super") {
                    base.pop();
                    rest = &rest[1..];
                }
                [base.as_slice(), rest].concat()
            }
            Some(first)
                if self
                    .items
                    .get(module)
                    .is_some_and(|items| items.contains(first)) =>
            {
                [module, path].concat()
            }
            _ => path.to_vec(),
        }
    }

    /// Полный путь выражения: через `use` функции, затем модуля, затем имена модуля. Одно
    /// слово `self`, `super` или `crate` — значение, а не путь к функции.
    fn resolve(
        &self,
        module: &[String],
        local_uses: &std::collections::HashMap<String, Vec<String>>,
        path: &syn::Path,
    ) -> Option<Vec<String>> {
        let segments = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        let first = segments.first()?.as_str();
        match first {
            "crate" | "self" | "super" if segments.len() == 1 => None,
            "crate" | "self" | "super" => Some(self.absolute(module, &segments)),
            _ => {
                if let Some(prefix) = local_uses
                    .get(first)
                    .or_else(|| self.uses.get(module).and_then(|uses| uses.get(first)))
                {
                    return Some([prefix.as_slice(), &segments[1..]].concat());
                }
                self.items
                    .get(module)
                    .is_some_and(|items| items.contains(first))
                    .then(|| [module, segments.as_slice()].concat())
            }
        }
    }

    /// Путь выражения после реэкспорта функции: помощник или захват под чужим именем —
    /// всё тот же помощник. Путь не к свободной функции — к методу типа — остаётся как есть.
    fn resolve_target(
        &self,
        module: &[String],
        local_uses: &std::collections::HashMap<String, Vec<String>>,
        path: &syn::Path,
    ) -> Option<Vec<String>> {
        self.resolve(module, local_uses, path)
            .map(|path| self.function_at(path.clone()).unwrap_or(path))
    }

    /// Свободная функция, куда ведёт путь, — через `use` модуля-владельца, если имя в нём
    /// лишь реэкспорт. Путь к модулю, типу или переменной функцией не считается.
    fn function_at(&self, path: Vec<String>) -> Option<Vec<String>> {
        let mut path = path;
        for _ in 0..4 {
            if self.functions.contains_key(&path) {
                return Some(path);
            }
            let (name, owner) = path.split_last()?;
            path = self.uses.get(owner)?.get(name)?.clone();
        }
        None
    }

    /// Замок по устройству кода. Берёт его `acquire_workspace_lock` или функция без
    /// замыканий, которая зовёт его сама; помощник с замыканием берёт замок и зовёт своё
    /// замыкание либо отдаёт его другому помощнику. Точка неподвижная: помощники зовут
    /// друг друга.
    fn lock_api(&self) -> LockApi {
        // Замок `workPath` и замок файловой базы берёт одна граница; повторный захват
        // любого из них — или общего замка команды под ними — внутри сценария та же ошибка.
        let seeds = [
            path_of("crate::use_cases::workspace_lock::acquire_workspace_lock"),
            path_of("crate::use_cases::infobase_lock::acquire_infobase_lock"),
            path_of("crate::use_cases::command_lock::take_command_lock"),
        ];
        let mut acquirers: std::collections::HashSet<_> = seeds.iter().cloned().collect();
        for (path, function) in &self.functions {
            if closure_parameters(&function.item.sig).is_empty()
                && seeds
                    .iter()
                    .any(|acquire| self.body_references(function, acquire))
            {
                acquirers.insert(path.clone());
            }
        }
        let mut helpers = std::collections::HashSet::new();
        loop {
            let before = helpers.len();
            for (path, function) in &self.functions {
                if helpers.contains(path) {
                    continue;
                }
                let closures = closure_parameters(&function.item.sig);
                if closures.is_empty() {
                    continue;
                }
                let mut probe = HelperProbe {
                    index: self,
                    module: &function.module,
                    local_uses: block_local_uses(self, &function.module, &function.item.block),
                    closures: &closures,
                    helpers: &helpers,
                    acquirers: &acquirers,
                    takes_lock: false,
                    calls_closure: false,
                    hands_closure_on: false,
                    inside_helper_call: 0,
                };
                syn::visit::visit_block(&mut probe, &function.item.block);
                if (probe.takes_lock && probe.calls_closure) || probe.hands_closure_on {
                    helpers.insert(path.clone());
                }
            }
            if helpers.len() == before {
                return LockApi { acquirers, helpers };
            }
        }
    }

    fn body_references(&self, function: &IndexedFunction, target: &[String]) -> bool {
        let mut finder = PathFinder {
            index: self,
            module: &function.module,
            local_uses: block_local_uses(self, &function.module, &function.item.block),
            globs: Vec::new(),
            target,
            found: false,
        };
        syn::visit::visit_block(&mut finder, &function.item.block);
        finder.found
    }
}

/// Кто берёт замок: функции захвата и помощники с замыканием.
struct LockApi {
    acquirers: std::collections::HashSet<Vec<String>>,
    helpers: std::collections::HashSet<Vec<String>>,
}

/// Тело производственного кода: где лежит, как называется в отчёте, какая свободная
/// функция его объемлет и какие звёздочки импортирует его модуль.
struct Body<'a> {
    unit: &'a SourceUnit,
    module: Vec<String>,
    /// Имя функции или `Тип::метод`.
    context: String,
    /// Полный путь свободной функции; у метода его нет.
    enclosing: Option<Vec<String>>,
    /// Тип, чей это метод: `Self::` в теле ведёт к нему.
    owner: Option<String>,
    /// Путь self-типа из заголовка `impl` до раскрытия реэкспортов.
    impl_self: Option<Vec<String>>,
    block: &'a syn::Block,
    globs: Vec<Vec<String>>,
}

impl Body<'_> {
    /// `use` тела и `Self` метода.
    /// Поиск пути `target` в теле: под местными именами и за звёздочными `use` тела и модуля.
    fn path_finder<'f>(&'f self, index: &'f SourceIndex, target: &'f [String]) -> PathFinder<'f> {
        PathFinder {
            index,
            module: &self.module,
            local_uses: self.local_uses(index),
            globs: self
                .globs
                .iter()
                .cloned()
                .chain(block_uses(index, &self.module, self.block).globs)
                .collect(),
            target,
            found: false,
        }
    }

    fn local_uses(&self, index: &SourceIndex) -> std::collections::HashMap<String, Vec<String>> {
        let mut uses = block_local_uses(index, &self.module, self.block);
        if let Some(owner) = &self.owner {
            uses.insert(
                "Self".to_owned(),
                [self.module.as_slice(), std::slice::from_ref(owner)].concat(),
            );
        }
        uses
    }
}

/// Все тела производственного кода: свободные функции, методы типов и методы трейтов по
/// умолчанию, в том числе в модулях внутри файла. Один обход на обе проверки.
fn production_bodies(index: &SourceIndex) -> Vec<Body<'_>> {
    fn walk<'a>(
        index: &SourceIndex,
        unit: &'a SourceUnit,
        module: &[String],
        items: &'a [syn::Item],
        bodies: &mut Vec<Body<'a>>,
    ) {
        let globs = items
            .iter()
            .filter(|item| !item_has_cfg_test(item))
            .filter_map(|item| match item {
                syn::Item::Use(item_use) => Some(flatten_use(&item_use.tree).globs),
                _ => None,
            })
            .flatten()
            .map(|glob| index.absolute(module, &glob))
            .collect::<Vec<_>>();
        let mut push = |context: String,
                        enclosing: Option<Vec<String>>,
                        owner: Option<String>,
                        impl_self: Option<Vec<String>>,
                        block: &'a syn::Block| {
            bodies.push(Body {
                unit,
                module: module.to_vec(),
                context,
                enclosing,
                owner,
                impl_self,
                block,
                globs: globs.clone(),
            });
        };
        let mut nested_modules = Vec::new();
        for item in items {
            if item_has_cfg_test(item) {
                continue;
            }
            match item {
                syn::Item::Fn(item_fn) => {
                    let name = item_fn.sig.ident.to_string();
                    push(
                        name.clone(),
                        Some([module, &[name]].concat()),
                        None,
                        None,
                        &item_fn.block,
                    );
                }
                syn::Item::Impl(item_impl) => {
                    let self_type = match item_impl.self_ty.as_ref() {
                        syn::Type::Path(type_path) => Some(&type_path.path),
                        _ => None,
                    };
                    let owner = self_type
                        .and_then(|path| path.segments.last())
                        .map_or_else(|| "_".to_owned(), |segment| segment.ident.to_string());
                    let impl_self =
                        self_type.and_then(|path| index.resolve(module, &Default::default(), path));
                    for impl_item in &item_impl.items {
                        if let syn::ImplItem::Fn(method) = impl_item {
                            if !has_cfg_test(&method.attrs) {
                                push(
                                    format!("{owner}::{}", method.sig.ident),
                                    None,
                                    Some(owner.clone()),
                                    impl_self.clone(),
                                    &method.block,
                                );
                            }
                        }
                    }
                }
                syn::Item::Trait(item_trait) => {
                    for trait_item in &item_trait.items {
                        if let syn::TraitItem::Fn(method) = trait_item {
                            if let Some(block) = &method.default {
                                if !has_cfg_test(&method.attrs) {
                                    push(
                                        format!("{}::{}", item_trait.ident, method.sig.ident),
                                        None,
                                        None,
                                        None,
                                        block,
                                    );
                                }
                            }
                        }
                    }
                }
                syn::Item::Mod(item_mod) => {
                    if let Some((_, nested)) = &item_mod.content {
                        nested_modules
                            .push(([module, &[item_mod.ident.to_string()]].concat(), nested));
                    }
                }
                _ => {}
            }
        }
        for (inner, nested) in nested_modules {
            walk(index, unit, &inner, nested, bodies);
        }
    }

    let mut bodies = Vec::new();
    for unit in &index.units {
        walk(index, unit, &unit.module, &unit.syntax.items, &mut bodies);
    }
    bodies
}

/// Имена и звёздочки одного `use`: `self` в группе — сам префикс, переименование — своим
/// именем.
#[derive(Default)]
struct FlatUse {
    names: Vec<(String, Vec<String>)>,
    globs: Vec<Vec<String>>,
}

fn flatten_use(tree: &syn::UseTree) -> FlatUse {
    fn walk(tree: &syn::UseTree, prefix: &mut Vec<String>, out: &mut FlatUse) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                walk(&path.tree, prefix, out);
                prefix.pop();
            }
            syn::UseTree::Name(name) if name.ident == "self" => {
                if let Some(last) = prefix.last() {
                    out.names.push((last.clone(), prefix.clone()));
                }
            }
            syn::UseTree::Name(name) => {
                let mut path = prefix.clone();
                path.push(name.ident.to_string());
                out.names.push((name.ident.to_string(), path));
            }
            syn::UseTree::Rename(rename) => {
                let mut path = prefix.clone();
                if rename.ident != "self" {
                    path.push(rename.ident.to_string());
                }
                out.names.push((rename.rename.to_string(), path));
            }
            syn::UseTree::Glob(_) => out.globs.push(prefix.clone()),
            syn::UseTree::Group(group) => {
                for item in &group.items {
                    walk(item, prefix, out);
                }
            }
        }
    }
    let mut out = FlatUse::default();
    walk(tree, &mut Vec::new(), &mut out);
    out
}

/// `use` внутри тела — на всё тело сразу: область видимости блока проверке не нужна.
fn block_local_uses(
    index: &SourceIndex,
    module: &[String],
    block: &syn::Block,
) -> std::collections::HashMap<String, Vec<String>> {
    block_uses(index, module, block).names
}

/// Разрешённые `use` тела: имена и звёздочки.
struct BlockUses {
    names: std::collections::HashMap<String, Vec<String>>,
    globs: Vec<Vec<String>>,
}

fn block_uses(index: &SourceIndex, module: &[String], block: &syn::Block) -> BlockUses {
    struct Uses<'a> {
        index: &'a SourceIndex,
        module: &'a [String],
        found: BlockUses,
    }
    impl<'ast> syn::visit::Visit<'ast> for Uses<'_> {
        fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
            let flat = flatten_use(&node.tree);
            for (alias, path) in flat.names {
                let full = self.index.absolute(self.module, &path);
                self.found.names.insert(alias, full);
            }
            for glob in flat.globs {
                let full = self.index.absolute(self.module, &glob);
                self.found.globs.push(full);
            }
        }
    }
    let mut uses = Uses {
        index,
        module,
        found: BlockUses {
            names: Default::default(),
            globs: Vec::new(),
        },
    };
    syn::visit::visit_block(&mut uses, block);
    uses.found
}

/// Имена параметров-замыканий: `impl Fn*` или параметр типа, ограниченный `Fn*`.
fn closure_parameters(sig: &syn::Signature) -> Vec<String> {
    fn is_fn_bound(bound: &syn::TypeParamBound) -> bool {
        matches!(bound, syn::TypeParamBound::Trait(trait_bound)
        if trait_bound.path.segments.last().is_some_and(|segment| {
            matches!(segment.ident.to_string().as_str(), "Fn" | "FnMut" | "FnOnce")
        }))
    }
    let mut closure_types = std::collections::HashSet::new();
    for param in &sig.generics.params {
        if let syn::GenericParam::Type(type_param) = param {
            if type_param.bounds.iter().any(is_fn_bound) {
                closure_types.insert(type_param.ident.to_string());
            }
        }
    }
    if let Some(where_clause) = &sig.generics.where_clause {
        for predicate in &where_clause.predicates {
            if let syn::WherePredicate::Type(predicate) = predicate {
                if predicate.bounds.iter().any(is_fn_bound) {
                    if let syn::Type::Path(bounded) = &predicate.bounded_ty {
                        if let Some(ident) = bounded.path.get_ident() {
                            closure_types.insert(ident.to_string());
                        }
                    }
                }
            }
        }
    }
    sig.inputs
        .iter()
        .filter_map(|input| match input {
            syn::FnArg::Typed(typed) => Some(typed),
            syn::FnArg::Receiver(_) => None,
        })
        .filter_map(|typed| {
            let syn::Pat::Ident(name) = typed.pat.as_ref() else {
                return None;
            };
            let is_closure = match typed.ty.as_ref() {
                syn::Type::ImplTrait(impl_trait) => impl_trait.bounds.iter().any(is_fn_bound),
                syn::Type::Path(type_path) => type_path
                    .path
                    .get_ident()
                    .is_some_and(|ident| closure_types.contains(&ident.to_string())),
                _ => false,
            };
            is_closure.then(|| name.ident.to_string())
        })
        .collect()
}

/// Что делает функция с замком и своими замыканиями.
struct HelperProbe<'a> {
    index: &'a SourceIndex,
    module: &'a [String],
    local_uses: std::collections::HashMap<String, Vec<String>>,
    closures: &'a [String],
    helpers: &'a std::collections::HashSet<Vec<String>>,
    acquirers: &'a std::collections::HashSet<Vec<String>>,
    takes_lock: bool,
    calls_closure: bool,
    hands_closure_on: bool,
    inside_helper_call: usize,
}

impl HelperProbe<'_> {
    fn is_closure_parameter(&self, expr: &syn::Expr) -> bool {
        matches!(expr, syn::Expr::Path(path)
            if path.path.get_ident().is_some_and(|ident| self.closures.contains(&ident.to_string())))
    }
}

impl<'ast> syn::visit::Visit<'ast> for HelperProbe<'_> {
    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if self
            .index
            .resolve_target(self.module, &self.local_uses, &node.path)
            .is_some_and(|target| self.acquirers.contains(&target))
        {
            self.takes_lock = true;
        }
        syn::visit::visit_expr_path(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        // Замыкание засчитано, только если зовётся после захвата: код читается в порядке
        // текста, и вызов до захвата замка ничем не прикрыт.
        if self.is_closure_parameter(&node.func) {
            self.calls_closure |= self.takes_lock;
            if self.inside_helper_call > 0 {
                self.hands_closure_on = true;
            }
        }
        let calls_helper = matches!(node.func.as_ref(), syn::Expr::Path(path)
            if self.index.resolve_target(self.module, &self.local_uses, &path.path)
                .is_some_and(|target| self.helpers.contains(&target)));
        if calls_helper {
            if node.args.iter().any(|arg| self.is_closure_parameter(arg)) {
                self.hands_closure_on = true;
            }
            self.inside_helper_call += 1;
            syn::visit::visit_expr_call(self, node);
            self.inside_helper_call -= 1;
        } else {
            syn::visit::visit_expr_call(self, node);
        }
    }
}

/// Есть ли в теле путь, ведущий к `target`.
struct PathFinder<'a> {
    index: &'a SourceIndex,
    module: &'a [String],
    local_uses: std::collections::HashMap<String, Vec<String>>,
    /// Звёздочные `use` тела и его модуля: одно имя пути ищется и за ними.
    globs: Vec<Vec<String>>,
    target: &'a [String],
    found: bool,
}

impl<'ast> syn::visit::Visit<'ast> for PathFinder<'_> {
    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        let hit = match self
            .index
            .resolve_target(self.module, &self.local_uses, &node.path)
        {
            Some(path) => path == self.target,
            None if node.path.segments.len() == 1 => {
                let name = node.path.segments[0].ident.to_string();
                self.globs.iter().any(|glob| {
                    self.index
                        .function_at([glob.as_slice(), std::slice::from_ref(&name)].concat())
                        .is_some_and(|path| path == self.target)
                })
            }
            None => false,
        };
        self.found |= hit;
        syn::visit::visit_expr_path(self, node);
    }
}

/// Ссылка на сценарий: куда ведёт, откуда и под замком ли.
struct ScenarioReference {
    target: Vec<String>,
    file: PathBuf,
    module: Vec<String>,
    context: String,
    enclosing: Option<Vec<String>>,
    locked: bool,
}

#[derive(Default)]
struct DispatchScan {
    scenario_references: Vec<ScenarioReference>,
    /// Ссылки на свободные функции программы: куда и под замком ли.
    function_references: Vec<(Vec<String>, bool)>,
    violations: Vec<String>,
}

fn is_scenario_module(path: &[String]) -> bool {
    path.starts_with(&path_of("crate::use_cases"))
}

/// Свободная функция сценария: модульный путь и имя в `snake_case`, без типов.
fn is_scenario_function(path: &[String]) -> bool {
    is_scenario_module(path)
        && path.len() > 2
        && path[1..].iter().all(|segment| {
            segment
                .chars()
                .next()
                .is_some_and(|first| first.is_ascii_lowercase())
                && segment
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

struct DispatchWalker<'a, 'b> {
    index: &'a SourceIndex,
    helpers: &'a std::collections::HashSet<Vec<String>>,
    body: &'a Body<'b>,
    local_uses: std::collections::HashMap<String, Vec<String>>,
    locked: usize,
    scan: &'a mut DispatchScan,
}

impl<'ast> syn::visit::Visit<'ast> for DispatchWalker<'_, '_> {
    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if let Some(target) = self
            .index
            .resolve(&self.body.module, &self.local_uses, &node.path)
            .and_then(|path| self.index.function_at(path))
        {
            let locked = self.locked > 0;
            self.scan.function_references.push((target.clone(), locked));
            if is_scenario_function(&target) && !self.helpers.contains(&target) {
                self.scan.scenario_references.push(ScenarioReference {
                    target,
                    file: self.body.unit.file.clone(),
                    module: self.body.module.clone(),
                    context: self.body.context.clone(),
                    enclosing: self.body.enclosing.clone(),
                    locked,
                });
            }
        }
        syn::visit::visit_expr_path(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        let calls_helper = matches!(node.func.as_ref(), syn::Expr::Path(path)
            if self.index.resolve_target(&self.body.module, &self.local_uses, &path.path)
                .is_some_and(|target| self.helpers.contains(&target)));
        if !calls_helper {
            syn::visit::visit_expr_call(self, node);
            return;
        }
        self.visit_expr(&node.func);
        for arg in &node.args {
            if matches!(arg, syn::Expr::Closure(_)) {
                self.locked += 1;
                self.visit_expr(arg);
                self.locked -= 1;
            } else {
                self.visit_expr(arg);
            }
        }
    }
}

/// Числительное для счёта, который эта проверка сверяет с прозой. Перечень короткий
/// намеренно: он покрывает правдоподобный размер поверхности, а не русский язык.
fn russian_numeral(count: usize) -> &'static str {
    match count {
        5 => "пять",
        6 => "шесть",
        7 => "семь",
        8 => "восемь",
        9 => "девять",
        10 => "десять",
        11 => "одиннадцать",
        12 => "двенадцать",
        other => panic!("числительного для {other} в проверке нет — допишите"),
    }
}

/// Вложенные шаги не берут блокировку повторно: замок рабочего каталога живёт на
/// границе адаптера, а сценарии зовут друг друга через входы без замка. Второй захват
/// изнутри дал бы «занято» самому себе.
///
/// Захват узнаётся по устройству, как у проверки границы: и `acquire_workspace_lock`, и
/// любой помощник замка, под каким бы именем он ни был.
#[test]
fn nested_orchestration_never_acquires_the_workspace_lock_inside_use_cases() {
    let relocks = relocks_in_the_scenario_layer(&SourceIndex::of_src());
    assert!(
        relocks.is_empty(),
        "a use case takes the workspace lock; nested steps run under the caller's lock:\n{}",
        relocks.join("\n")
    );

    // `test` строит перед прогоном тем же сценарием сборки, не выходя на границу адаптера.
    let run_tests = read("src/use_cases/run_tests/coordinator.rs");
    assert!(
        run_tests.contains("build_project::execute("),
        "run_tests must reuse the build use case directly, under the lock already held by the caller"
    );
}

/// Ссылки слоя сценариев на захват замка или его помощников. `command_lock`,
/// `workspace_lock` и `infobase_lock` замки реализуют, `transport` — граница адаптера, где они берутся один
/// раз за команду.
fn relocks_in_the_scenario_layer(index: &SourceIndex) -> Vec<String> {
    let lock = index.lock_api();
    let boundary = [
        path_of("crate::use_cases::command_lock"),
        path_of("crate::use_cases::workspace_lock"),
        path_of("crate::use_cases::infobase_lock"),
        path_of("crate::use_cases::transport"),
    ];
    let mut relocks = Vec::new();
    for body in production_bodies(index) {
        if !body.unit.in_scenario_layer() || boundary.contains(&body.module) {
            continue;
        }
        for target in lock.acquirers.iter().chain(&lock.helpers) {
            let mut finder = body.path_finder(index, target);
            syn::visit::visit_block(&mut finder, body.block);
            if finder.found {
                relocks.push(format!(
                    "{} ({}): `{}`",
                    body.unit.file.display(),
                    body.context,
                    target.join("::")
                ));
            }
        }
    }
    relocks.sort();
    relocks
}

/// Проверка повторного захвата видит его и через помощника под любым именем.
#[test]
fn the_relock_guard_sees_a_lock_taken_through_a_helper() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::use_cases::workspace_lock",
            "pub(crate) fn acquire_workspace_lock() -> Guard { Guard }",
        ),
        (
            "crate::use_cases::transport",
            "use crate::use_cases::workspace_lock::acquire_workspace_lock;\n\
             pub fn hold<T>(run: impl FnOnce() -> T) -> T { let _guard = acquire_workspace_lock(); run() }",
        ),
        (
            "crate::use_cases",
            "pub(crate) use self::transport::hold as relock;",
        ),
        (
            "crate::use_cases::nested",
            "use crate::use_cases::transport::hold;\n\
             pub fn execute() { hold(|| ()); }\n\
             pub fn renamed() { crate::use_cases::relock(|| ()); }\n\
             pub fn plain() {}",
        ),
    ]);

    assert_eq!(
        relocks_in_the_scenario_layer(&index),
        [
            "crate/use_cases/nested.rs (execute): `crate::use_cases::transport::hold`",
            "crate/use_cases/nested.rs (renamed): `crate::use_cases::transport::hold`",
        ]
    );
}

/// Лимит одновременных вызовов общий для обоих транспортов: семафор допуска создаётся
/// в одном месте, и оба конструктора — stdio и http — приходят к нему одной дорогой.
/// Второй `Semaphore::new` означал бы второй лимит, о котором конфиг не знает.
#[test]
fn mcp_admission_is_built_once_and_shared_by_both_transports() {
    let source = read("src/mcp/server.rs");
    let production = production_tokens(repo_path("src/mcp/server.rs").as_path());
    assert_eq!(
        production.matches("Semaphore::new(").count(),
        1,
        "admission must be built in exactly one place"
    );

    for constructor in ["fn stdio(", "fn http("] {
        let start = source
            .find(constructor)
            .unwrap_or_else(|| panic!("{constructor} constructor is missing"));
        let body = &source[start..];
        let end = body[constructor.len()..]
            .find("\n    pub fn ")
            .map(|offset| offset + constructor.len())
            .unwrap_or(body.len());
        let window = &body[..end];
        assert!(
            window.contains("with_port(") || window.contains("Self::new("),
            "{constructor} must build the server through the shared constructor"
        );
        assert!(
            !window.contains("Semaphore::new("),
            "{constructor} builds its own admission limit"
        );
    }
}

/// Слово исхода в подписи узла пишет presenter, а не рендерер.
///
/// Пока его писал каждый рендерер сам, подпись расходилась со знаком: `syntax` называл
/// проверку успешной, имея предупреждение среди подробностей, `test` обещал
/// предупреждения, не имея их. Оба расхождения нашли тесты, а не правило. Теперь слово
/// и знак берутся из одного значения (`NodeMark`), и рендереру незачем их произносить.
#[test]
fn a_renderer_never_spells_the_outcome_word_itself() {
    const OUTCOME_WORDS: &[&str] = &["completed successfully", "completed with warnings"];
    let renderers = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/cli/execute.rs");
    let text = fs::read_to_string(&renderers).expect("renderers are readable");
    for word in OUTCOME_WORDS {
        assert!(
            !text.contains(word),
            "{}: the outcome word `{word}` belongs to the presenter; name the subject and let it pick the word and the sign together",
            renderers.display()
        );
    }
}

/// Показ команды маскирует один владелец — `platform::secrets`. Пока его писала каждая
/// поверхность сама, превью запуска печатало `Pwd=***`, а отказ настоящего запуска той
/// же базы — `Pwd=s3cret`, и в stderr, и в журнал действий: правило, у которого четыре
/// исполнителя, — это четыре разных правила. Признак повтора — модуль, который строит
/// показ запрошенного процесса сам, не позвав владельца.
#[test]
fn a_process_command_is_shown_only_through_the_secrets_owner() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let owner = repo_path("src/platform/secrets.rs");

    for file in collect_rust_files(&repo_path("src")) {
        if file == owner {
            continue;
        }
        let production = production_tokens(&file);
        // `cmd:` — это поле показа у `ProcessError`; вместе с типом запроса оно и
        // означает, что модуль показывает argv запрошенного процесса. Поле `command`
        // журнала само по себе не признак: им называют и имя команды CLI.
        let requests_a_process = production.contains("ProcessRequest")
            || production.contains("InteractiveProcessRequest");
        if !(requests_a_process && production.contains("cmd:")) {
            continue;
        }

        assert!(
            production.contains("render_masked_command"),
            "{} shows a process command and must take the string from platform::secrets",
            file.strip_prefix(repo_root)
                .expect("relative path")
                .display()
        );
    }
}

/// Ключ `builder` снят решением `DEC.2026-09-14.BUILDER-KEY-IS-REMOVED`: конфиг с ним
/// не проходит валидацию. `tests/provider_matrix.rs` держит отказ со стороны рантайма,
/// а здесь — со стороны поставляемого навыка: `SKILL/` читают в чужих проектах, и
/// вернувшееся туда упоминание снова научило бы агентов писать конфиг, который раннер
/// отвергает. Единственный владелец выбора исполнителя — `providers.<операция>`.
#[test]
fn the_shipped_skill_never_names_the_removed_builder_key() {
    let skill_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("SKILL");
    let mut offenders = Vec::new();
    let mut stack = vec![skill_root.clone()];

    while let Some(path) = stack.pop() {
        for entry in fs::read_dir(&path).expect("read SKILL directory") {
            let entry = entry.expect("SKILL directory entry");
            let entry_path = entry.path();
            if entry_path.is_dir() {
                stack.push(entry_path);
                continue;
            }
            // Расширение не фильтруется: ключ может вернуться и в yaml рядом с навыком,
            // а «то же самое под другим именем» — это ровно то, что ловит эта проверка.
            if entry_path.extension().is_none() {
                continue;
            }
            let text = fs::read_to_string(&entry_path).expect("read SKILL file");
            for (index, line) in text.lines().enumerate() {
                if line.contains("builder") {
                    offenders.push(format!(
                        "{}:{}: {}",
                        entry_path
                            .strip_prefix(&skill_root)
                            .unwrap_or(&entry_path)
                            .display(),
                        index + 1,
                        line.trim()
                    ));
                }
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "SKILL/ must not name the removed `builder` key; use `providers.<operation>` instead:\n{}",
        offenders.join("\n")
    );
}

/// Маскирование секретов имеет одного владельца, и второй набор правил рядом с ним —
/// то, как эта дыра появилась в прошлый раз.
///
/// `run_tests` вёл собственный словарь флагов: знал `/P` и `/N` и не знал `/WSP`, `/UC`,
/// `/AccessToken`. Предыдущий guard его не видел, потому что смотрел только на модули,
/// показывающие argv процесса, а этот чистил чужую прозу. Здесь признак другой: файл,
/// который сам пишет регулярное выражение по секретному ключу, обязан звать владельца.
#[test]
fn secret_masking_rules_live_with_their_owner() {
    let owner = repo_path("src/platform/secrets.rs");
    // Ключи взяты из словаря владельца: их появление в регулярном выражении и означает
    // «здесь маскируют секрет».
    const SECRET_KEY_MARKERS: &[&str] = &["/P", "pwd=", "password=", "/WSP", "/UC"];
    let mut offenders = Vec::new();

    for file in collect_rust_files(&repo_path("src")) {
        if file == owner {
            continue;
        }
        // `production_tokens` убирает пробелы целиком, поэтому `Regex :: new` из текста
        // токенов снова читается как `Regex::new`. Искомые ключи пробелов не содержат.
        let production = production_tokens(&file);
        let writes_a_secret_regex = production.contains("Regex::new")
            && SECRET_KEY_MARKERS
                .iter()
                .any(|marker| production.contains(marker));
        if !writes_a_secret_regex {
            continue;
        }
        // Нужен вызов, а не упоминание: `platform::secrets` встречается и в прозе
        // комментария, поэтому признаком делегирования служит путь к элементу.
        if !production.contains("platform::secrets::") {
            offenders.push(file.display().to_string());
        }
    }

    assert!(
        offenders.is_empty(),
        "these modules mask secrets with their own rules instead of calling \
         platform::secrets, which is the single owner:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_loopback_question_is_answered_in_one_place() {
    // Корень проблемы: «петлевой ли адрес» решали сравнением подстрок, и `127.evil.com`
    // с `127.0.0.1@evil.com` проходили проверку. Владелец ответа один — `support::authority`,
    // потому что только разбор адреса знает про userinfo, скобки IPv6 и запись байтов.
    let owner = repo_path("src/support/authority.rs");
    // Первыми идут формы, которыми ошибка и была написана: сравнение по подстроке
    // и по префиксу. Без них защита стерегла бы только аккуратные написания — те,
    // которые и так безобидны, — и молчала бы ровно про тот дефект, чьё имя носит.
    const LOOPBACK_DECISION_MARKERS: &[&str] = &[
        "starts_with(\"127",
        "starts_with(\"::1",
        "contains(\"127",
        "contains(\"localhost",
        "ends_with(\"localhost",
        // Целиком закрытые литералы: `"127.0.0.1:3000"` из значения по умолчанию
        // ни под один из них не подходит, а плечо `match` и `Some("127")` — да.
        "\"127.\"",
        "\"127\"",
        "\"localhost\"",
        "\"::1\"",
        ".is_loopback()",
    ];
    let mut offenders = Vec::new();

    for file in collect_rust_files(&repo_path("src")) {
        if file == owner {
            continue;
        }
        let production = production_tokens(&file);
        let decides_about_loopback = LOOPBACK_DECISION_MARKERS
            .iter()
            .any(|marker| production.contains(marker));
        if !decides_about_loopback {
            continue;
        }
        if !production.contains("support::authority::") {
            offenders.push(file.display().to_string());
        }
    }

    assert!(
        offenders.is_empty(),
        "these modules decide what a loopback address is on their own instead of calling \
         support::authority, which is the single owner:\n{}",
        offenders.join("\n")
    );
}

/// Значение реализованности или улики, названное в токенах кода: так выглядит строка
/// матрицы, записанная мимо её владельца, — и сравнение с ней, с которого такая строка
/// начинается. Glob-импорт вариантов (`Implementation::*`) ловится сам по себе: после него
/// варианты в `match` называются голыми именами. Известный предел поиска по тексту:
/// импорт под другим именем (`Implementation as I`) он не видит, а то же имя в
/// doc-комментарии или строке даёт ложное срабатывание.
const CAPABILITY_ROW_MARKERS: &[&str] = &[
    "Implementation::Implemented",
    "Implementation::Experimental",
    "Implementation::{",
    "Implementation::*",
    "Evidence::Documented",
    "Evidence::ArgvTested",
    "Evidence::LiveVerified",
    "Evidence::{",
    "Evidence::*",
];

fn names_a_capability_row(production: &str) -> bool {
    CAPABILITY_ROW_MARKERS
        .iter()
        .any(|marker| production.contains(marker))
}

#[test]
fn capability_rows_are_written_in_one_place() {
    // Корень проблемы: экспортное семейство выросло мимо общей проверки настроек и
    // завело свою таблицу `match (намерение, исполнитель)`, отдававшую реализованность
    // и улику, — вторую матрицу, расходившуюся с доменом. Владелец строк один —
    // `domain::capability`; остальные читают его ответ (`capabilities`, `default_chain`,
    // `capability_of`) и значений реализованности или улики сами не называют.
    let owner = repo_path("src/domain/capability.rs");
    let mut offenders = Vec::new();
    for file in collect_rust_files(&repo_path("src")) {
        if file == owner {
            continue;
        }
        if names_a_capability_row(&production_tokens(&file)) {
            offenders.push(file.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "these modules write capability rows on their own instead of reading \
         domain::capability, which is the single owner of the matrix:\n{}",
        offenders.join("\n")
    );

    // Страж проверяет себя на той форме, которой дефект и был написан.
    let second_matrix = production_tokens_of(
        r#"
        fn capability(intent: Intent, provider: Provider) -> (Implementation, &'static str) {
            match (intent, provider) {
                (Intent::Snapshot, Provider::Ibcmd) => (Implementation::Experimental, "why"),
                (_, _) => (Implementation::Experimental, "no adapter"),
            }
        }
        "#,
    );
    assert!(names_a_capability_row(&second_matrix));

    // Та же таблица на glob-импорте: в `match` варианты уже без имени типа.
    let glob_matrix = production_tokens_of(
        r#"
        use crate::domain::capability::Implementation::*;

        fn capability(intent: Intent) -> Implementation {
            match intent {
                Intent::Snapshot => Experimental,
                _ => Implemented,
            }
        }
        "#,
    );
    assert!(names_a_capability_row(&glob_matrix));
    let glob_evidence = production_tokens_of(
        r#"
        use crate::domain::capability::Evidence::*;

        fn proof(intent: Intent) -> Evidence {
            match intent {
                Intent::Snapshot => LiveVerified,
                _ => Documented,
            }
        }
        "#,
    );
    assert!(names_a_capability_row(&glob_evidence));

    // Чтение ответа владельца — законный путь: страж его не задевает.
    let reader = production_tokens_of(
        r#"
        use crate::domain::capability::{capabilities, capability_of, has_a_choice};

        fn implements(operation: Operation, target: TargetKind, provider: Provider) -> bool {
            has_a_choice(operation, target)
                && capability_of(operation, target, provider).is_some()
                && !capabilities(operation, target).is_empty()
        }
        "#,
    );
    assert!(!names_a_capability_row(&reader));
}

#[test]
fn a_host_port_record_is_read_in_one_place() {
    // Корень проблемы: запись `host:port` резали по последнему двоеточию в двух местах —
    // у SSH-шлюза автономного сервера и у `attach` агента, — и скобки IPv6 оставались в
    // хосте, который затем не разрешался. Владелец чтения один — `support::authority`:
    // только разбор адреса знает про скобки, порт, IDNA и запрещённые символы. Свои
    // правила поверх (порт обязателен) модули добавляют к его ответу, а не к строке.
    let owner = repo_path("src/support/authority.rs");
    // Маркеры порождаются разбором сниппетов: так они совпадают с тем, как `syn` печатает
    // токены, и не зависят от пробелов. Первые — формы, которыми дефект был написан.
    // Известная дыра: `parse::<SocketAddr>()` — тоже читатель адреса, но у него есть
    // законные места (`mcp.http.bind_address` — числовой адрес привязки), и маркером он
    // станет вместе со своим allowlist.
    let markers: Vec<(String, &str)> = [
        "rsplit_once(':')",
        "rsplit_once(\":\")",
        "rsplitn(2, ':')",
        "rsplitn(2, \":\")",
        "rfind(':')",
        "rfind(\":\")",
        "split_once(':')",
        "split_once(\":\")",
    ]
    .into_iter()
    .map(|call| (cut_marker(call), call))
    .collect();
    // Строки `ключ: значение` режут по первому двоеточию законно: это не адреса. Список
    // может только сокращаться.
    const KEY_VALUE_LINE_READERS: &[&str] = &[
        "src/platform/extension_inventory.rs",
        "src/support/edt_project.rs",
    ];
    let mut offenders = Vec::new();

    for file in collect_rust_files(&repo_path("src")) {
        if file == owner {
            continue;
        }
        let relative = file
            .strip_prefix(repo_path(""))
            .expect("inside the repository")
            .to_string_lossy()
            .replace('\\', "/");
        let source = without_doc_comments(&production_source(&file));
        for (marker, call) in &markers {
            if !source.contains(marker.as_str()) {
                continue;
            }
            if call.starts_with("split_once") && KEY_VALUE_LINE_READERS.contains(&relative.as_str())
            {
                continue;
            }
            offenders.push(format!("{relative}: {call}"));
        }
    }

    assert!(
        offenders.is_empty(),
        "these modules cut a host:port record by a colon on their own instead of calling \
         support::authority::host_and_port_of_authority, which is the single owner:\n{}",
        offenders.join("\n")
    );

    // Запись allowlist, за которой больше нет `split_once` по двоеточию, устарела: список
    // может только сокращаться, и стареть молча ему нельзя.
    let split_once_markers: Vec<&String> = markers
        .iter()
        .filter(|(_, call)| call.starts_with("split_once"))
        .map(|(marker, _)| marker)
        .collect();
    let stale: Vec<&str> = KEY_VALUE_LINE_READERS
        .iter()
        .copied()
        .filter(|relative| {
            let source = without_doc_comments(&production_source(&repo_path(relative)));
            !split_once_markers
                .iter()
                .any(|marker| source.contains(marker.as_str()))
        })
        .collect();
    assert!(
        stale.is_empty(),
        "stale KEY_VALUE_LINE_READERS entries — the files no longer split a line by a colon, \
         remove them from the allowlist:\n{}",
        stale.join("\n")
    );
}

/// Чья файловая база, проверяет одна точка — граница команды, сразу за замком базы.
///
/// Корень проблемы, от которого страж бережёт: команда, открывающая файловую базу мимо
/// границы или с проверкой владельца, написанной заново в сценарии, на базе другой рабочей
/// копии работала бы без отказа, а второй читатель метки разошёлся бы с её формой. Владелец
/// метки один — `use_cases::infobase_owner`; зовёт его только `use_cases::transport`, в
/// функции `acquire` — после замков `workPath` и базы, и в границе превью. Что каждый
/// сценарий уходит в работу через эту границу, держит
/// `every_scenario_is_dispatched_under_the_workspace_lock`.
///
/// Под другим именем дефект узнаётся по тому, что ему нужно: замок базы, форма метки или
/// имя её файла вне своих владельцев.
#[test]
fn the_owner_of_a_file_base_is_checked_in_one_place() {
    let boundary = repo_path("src/use_cases/transport.rs");
    let owner = repo_path("src/use_cases/infobase_owner.rs");
    let lock = repo_path("src/use_cases/infobase_lock.rs");
    let mut offenders = Vec::new();
    for file in collect_rust_files(&repo_path("src")) {
        let relative = file
            .strip_prefix(repo_path(""))
            .expect("inside the repository")
            .to_string_lossy()
            .replace('\\', "/");
        let source = without_doc_comments(&production_source(&file));
        if file != boundary && file != owner && source.contains("check_infobase_owner") {
            offenders.push(format!("{relative}: checks the owner outside the boundary"));
        }
        if file != boundary && file != lock && source.contains("acquire_infobase_lock") {
            offenders.push(format!(
                "{relative}: takes the base lock outside the boundary"
            ));
        }
        if file != owner
            && ["OwnerMarker", "OwnerRecord", "owners.json"]
                .iter()
                .any(|marker| source.contains(marker))
        {
            offenders.push(format!("{relative}: reads or writes the owner marker"));
        }
    }
    assert!(
        offenders.is_empty(),
        "the owner of a file infobase is checked only at the command boundary, by \
         use_cases::infobase_owner:\n{}",
        offenders.join("\n")
    );

    let acquire = free_function_tokens(&boundary, "acquire");
    let order = [
        "acquire_workspace_lock(",
        "acquire_infobase_lock(",
        "check_infobase_owner(",
    ]
    .map(|call| {
        acquire
            .find(call)
            .unwrap_or_else(|| panic!("the boundary's acquire calls {call}"))
    });
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "the owner is checked after the workspace lock and the base lock: {acquire}"
    );
    assert!(
        acquire.contains("OwnerCheck::Run"),
        "the boundary's run records the copy"
    );
    assert!(
        free_function_tokens(&boundary, "preview_boundary").contains("OwnerCheck::Preview"),
        "a preview reads the marker without recording"
    );
}

/// Выходы рабочей копии к своей базе строит один формирователь
/// (`domain::next_step::ways_to_an_own_infobase`): отказ без объявленной базы и предупреждение о
/// базе другой копии разошлись, когда каждый держал свой текст (#437). Текст выхода из
/// эталонного образа вне формирователя ловится здесь под любым именем вызывающего.
#[test]
fn the_ways_to_an_own_infobase_have_one_builder() {
    const WAY_FROM_A_REFERENCE: &str = "restore --input <reference>.dt --create";
    let owner = repo_path("src/domain/next_step.rs");
    assert!(
        production_source(&owner).contains(WAY_FROM_A_REFERENCE),
        "the builder no longer names the way from a reference image: update this guard"
    );
    let offenders: Vec<String> = collect_rust_files(&repo_path("src"))
        .into_iter()
        .filter(|file| file != &owner)
        .filter(|file| {
            without_doc_comments(&production_source(file)).contains(WAY_FROM_A_REFERENCE)
        })
        .map(|file| file.display().to_string())
        .collect();
    assert!(
        offenders.is_empty(),
        "the ways to an own infobase are built only by domain::next_step::ways_to_an_own_infobase:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn an_agent_deferral_is_read_in_one_place() {
    // Корень проблемы (#317): `with_session` жил в двух копиях, и каждая брала отмену,
    // которую агентская сессия отложила, только у удачи, — отказ после отложенной отмены
    // терял её. Владелец один — `use_cases::agent_session`: его `with_session` и
    // `run_critical` отдают этот факт и удаче, и отказу. Копия, которая читает сессию сама,
    // ловится здесь под любым именем; копия, которая её не читает, — ниже, по критической
    // команде.
    const SESSION_DEFERRAL_READERS: &[&str] =
        &[".deferred_interruption()", ".last_command_deferral()"];
    let owner = repo_path("src/use_cases/agent_session.rs");
    // Сессия сама объявляет эти чтения; её модуль — не читатель.
    let session = repo_path("src/platform/agent.rs");
    let owner_tokens = production_tokens(&owner);
    for reader in SESSION_DEFERRAL_READERS {
        assert!(
            owner_tokens.contains(reader),
            "use_cases::agent_session no longer reads `{reader}`: the guard must name the \
             reader that replaced it"
        );
    }
    let mut offenders = Vec::new();

    for file in collect_rust_files(&repo_path("src")) {
        if file == owner || file == session {
            continue;
        }
        let production = production_tokens(&file);
        for reader in SESSION_DEFERRAL_READERS {
            if production.contains(reader) {
                offenders.push(format!("{}: {reader}", file.display()));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "these modules read the agent session's deferred cancellation on their own instead \
         of going through use_cases::agent_session, which is the single owner:\n{}",
        offenders.join("\n")
    );

    // Та же потеря без второго читателя: критическую команду отправили там, где отсрочку не
    // читает никто. Отсрочку называют `run_critical` и сессия `with_session`, поэтому
    // политику критической сценарии делают только в них; `restore-ib` идёт внутри
    // `with_session`. Список может только сокращаться.
    const CRITICAL_AGENT_COMMAND_SITES: &[&str] = &[
        "src/use_cases/agent_session.rs",
        "src/use_cases/infobase_export/agent.rs",
    ];
    let mut critical_sites = Vec::new();
    for file in collect_rust_files(&repo_path("src/use_cases")) {
        let relative = file
            .strip_prefix(repo_path(""))
            .expect("inside the repository")
            .to_string_lossy()
            .replace('\\', "/");
        if production_tokens(&file).contains(".critical()") {
            critical_sites.push(relative);
        }
    }
    let unexpected: Vec<&String> = critical_sites
        .iter()
        .filter(|site| !CRITICAL_AGENT_COMMAND_SITES.contains(&site.as_str()))
        .collect();
    assert!(
        unexpected.is_empty(),
        "these modules send a critical agent command where nobody reads its deferral; use \
         agent_session::run_critical:\n{unexpected:?}"
    );
    let stale: Vec<&&str> = CRITICAL_AGENT_COMMAND_SITES
        .iter()
        .filter(|site| !critical_sites.iter().any(|found| found == *site))
        .collect();
    assert!(
        stale.is_empty(),
        "stale CRITICAL_AGENT_COMMAND_SITES entries, remove them: {stale:?}"
    );

    // Одну отсрочку помнят две защёлки: сессия целиком (её читает `with_session`) и
    // последняя команда (её читает `run_critical`). Встретившись в одном сценарии, они
    // назвали бы одну отмену дважды.
    let doubled: Vec<String> = collect_rust_files(&repo_path("src/use_cases"))
        .into_iter()
        .filter(|file| *file != owner)
        .filter(|file| {
            let production = production_tokens(file);
            production.contains("with_session(") && production.contains("run_critical(")
        })
        .map(|file| file.display().to_string())
        .collect();
    assert!(
        doubled.is_empty(),
        "these modules run `run_critical` and `with_session` together and would name one \
         deferral twice:\n{}",
        doubled.join("\n")
    );
}

#[test]
fn a_critical_phase_names_its_deferral_through_the_owner() {
    // Корень проблемы (#317 и следом `infobase create`): критическая команда откладывает
    // отмену до своего исхода, а сценарий читал её результат только ради статуса, и ранний
    // выход — отказ, `?`, безопасная точка — уносил отсрочку. Владелец называния — учёт
    // `use_cases::interruption` (`Deferrals`, `collecting_deferrals`, `record_deferral`,
    // `deferred_process_interruption`) и агентские `run_critical` и `with_session`. Функция,
    // которая объявляет критическую фазу процесса, сама называет её отсрочку через них.
    //
    // Строитель критического DSL отсрочку не видит: её называет хозяин из `DELEGATED` —
    // функция того же модуля, которой достаются команда или её итог. Строитель принят, когда
    // хозяин ниже него или когда каждая цепочка вызовов над ним доходит до самого хозяина;
    // прямой вызывающий может и сам отдать итог хозяину. Вызов в обход хозяина назван как
    // обход. Строка устарела, когда нет строителя или хозяина, когда строитель больше не
    // объявляет фазу или называет её сам или когда хозяин отсрочки не называет.
    //
    // Не видит: вторую фазу внутри функции, которая учёт уже вызывает, — её ловят проверки
    // правила INV.USE-CASES.A-DEFERRED-CANCELLATION-OUTLIVES-A-LATER-FAILURE; второго
    // потребителя DSL ниже строителя, когда хозяин тоже ниже; фазу, объявленную вне тела
    // функции — в константе или внутри макроса; вызов строителя из другого модуля. Вызов и
    // ссылка на функцию узнаются по имени: метод — по имени метода, без типа приёмника.
    const DELEGATED: &[(&str, &str)] = &[
        (
            "crate::use_cases::configure_extensions::run_configure",
            "crate::use_cases::configure_extensions::SafetySetter::disable",
        ),
        (
            "crate::use_cases::infobase_export::run_restore_provider",
            "crate::use_cases::infobase_export::run_infobase_restore",
        ),
        (
            "crate::use_cases::tool_extension::prepare_designer_source_extension",
            "crate::use_cases::tool_extension::ensure_written",
        ),
        (
            "crate::use_cases::tool_extension::build_designer_dsl",
            "crate::use_cases::tool_extension::ensure_written",
        ),
    ];

    let report = deferral_report(&SourceIndex::of_src(), DELEGATED);

    assert!(
        report.any_critical,
        "no scenario declares a critical phase any more: the guard must name what replaced it"
    );
    assert!(
        report.stale.is_empty(),
        "stale DELEGATED entries, remove or fix them:\n{}",
        report.stale.join("\n")
    );
    assert!(
        report.unnamed.is_empty(),
        "these functions declare a critical phase but never name its deferral through \
         use_cases::interruption or the agent session helpers:\n{}",
        report.unnamed.join("\n")
    );
}

/// Как страж связывает фазу с учётом — на исходнике, где ответ известен заранее:
/// - фаза, чья функция называет отсрочку, принята; фаза рядом, чью отсрочку не называет
///   никто, — нет, хотя учёт в модуле есть; одноимённые методы разных типов не сливаются;
/// - `.critical()` объявляет фазу; `.critical(флаг)`, образец в `match` и метод под
///   `#[cfg(test)]` — нет;
/// - строитель принят, когда каждая цепочка над ним доходит до хозяина, — и тогда, когда
///   звено цепочки зовёт одноимённый метод; вызов в обход хозяина снимает принятие, даже
///   если выше этот обход зовёт функция, которая зовёт и хозяина;
/// - строитель принят, когда хозяин ниже него, и не принят, когда вниз до хозяина не дойти;
/// - строка без строителя, строка, чей строитель называет отсрочку сам, и строка, чей
///   хозяин отсрочки не называет, — устаревшие.
#[test]
fn the_deferral_guard_checks_each_critical_phase() {
    let index = SourceIndex::from_sources(&[(
        "crate::use_cases::family",
        "fn named(context: &Context, deferrals: &mut Deferrals) {\n\
             let result = run(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None));\n\
             deferrals.note_result(\"load\", &result);\n\
         }\n\
         fn forgotten(context: &Context) {\n\
             let _ = run(context.process_policy(InterruptionSafetyClass::NoExternalProcess, None));\n\
         }\n\
         fn build_dsl(context: &Context) -> Dsl {\n\
             Dsl::new(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None))\n\
         }\n\
         fn create(context: &Context) -> Output { build_dsl(context).create() }\n\
         fn step(context: &Context) {\n\
             let _ = collecting_deferrals(|deferrals| {\n\
                 let result = create(context);\n\
                 deferrals.note_result(\"step\", &result);\n\
                 Ok(())\n\
             });\n\
         }\n\
         fn build_other(context: &Context) -> Dsl {\n\
             Dsl::new(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None))\n\
         }\n\
         fn ensure(deferrals: &mut Deferrals, result: &Output) { deferrals.note_result(\"other\", result); }\n\
         fn with_owner(context: &Context, deferrals: &mut Deferrals) { ensure(deferrals, &build_other(context).run()); }\n\
         fn bypass(context: &Context) -> bool { build_other(context).run().ok }\n\
         fn build_third(context: &Context) -> Dsl {\n\
             Dsl::new(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None))\n\
         }\n\
         fn probe_third(context: &Context) -> bool { build_third(context).run().ok }\n\
         fn with_probe(context: &Context, deferrals: &mut Deferrals) {\n\
             if probe_third(context) { ensure(deferrals, &build_third(context).run()); }\n\
         }\n\
         struct Setter { dsl: Dsl }\n\
         impl Setter {\n\
             fn disable(&mut self, deferrals: &mut Deferrals) { deferrals.note_result(\"safety\", &self.dsl.update()); }\n\
         }\n\
         fn configure(context: &Context, deferrals: &mut Deferrals) {\n\
             let mut setter = Setter { dsl: Dsl::new(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None)) };\n\
             apply(&mut setter, deferrals);\n\
         }\n\
         fn apply(setter: &mut Setter, deferrals: &mut Deferrals) { setter.disable(deferrals); }\n\
         fn configure_alone(context: &Context) {\n\
             let setter = Setter { dsl: Dsl::new(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None)) };\n\
             let _ = setter.dsl.update();\n\
         }\n\
         fn self_named(context: &Context, deferrals: &mut Deferrals) {\n\
             let result = run(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None));\n\
             deferrals.note_result(\"self\", &result);\n\
         }\n\
         fn agent(wait: &WaitPolicy) { let _ = run_command(&wait.critical()); }\n\
         fn flagged(wait: &WaitPolicy) { let _ = wait.critical(true); }\n\
         fn classify(class: InterruptionSafetyClass) -> bool {\n\
             match class { InterruptionSafetyClass::CriticalNonAbortable => true, _ => false }\n\
         }\n\
         struct Writer;\n\
         impl Writer {\n\
             fn run(&self, context: &Context) {\n\
                 let _ = go(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None));\n\
             }\n\
         }\n\
         struct Reader;\n\
         impl Reader {\n\
             fn run(&self, deferrals: &mut Deferrals, result: &Output) { deferrals.note_result(\"read\", result); }\n\
             #[cfg(test)]\n\
             fn only_in_tests(context: &Context) {\n\
                 let _ = go(context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None));\n\
             }\n\
         }",
    )]);

    let report = deferral_report(
        &index,
        &[
            (
                "crate::use_cases::family::build_dsl",
                "crate::use_cases::family::step",
            ),
            (
                "crate::use_cases::family::build_other",
                "crate::use_cases::family::ensure",
            ),
            (
                "crate::use_cases::family::build_third",
                "crate::use_cases::family::ensure",
            ),
            (
                "crate::use_cases::family::configure",
                "crate::use_cases::family::Setter::disable",
            ),
            (
                "crate::use_cases::family::configure_alone",
                "crate::use_cases::family::Setter::disable",
            ),
            (
                "crate::use_cases::family::gone",
                "crate::use_cases::family::step",
            ),
            (
                "crate::use_cases::family::self_named",
                "crate::use_cases::family::step",
            ),
            (
                "crate::use_cases::family::forgotten",
                "crate::use_cases::family::create",
            ),
        ],
    );

    assert!(report.any_critical);
    assert_eq!(
        report.unnamed,
        [
            "crate::use_cases::family::Writer::run",
            "crate::use_cases::family::agent",
            "crate::use_cases::family::build_other (not every call reaches crate::use_cases::family::ensure)",
            "crate::use_cases::family::build_third (not every call reaches crate::use_cases::family::ensure)",
            "crate::use_cases::family::configure_alone (not every call reaches crate::use_cases::family::Setter::disable)",
            "crate::use_cases::family::forgotten",
        ]
    );
    assert_eq!(
        report.stale,
        [
            "crate::use_cases::family::gone → crate::use_cases::family::step",
            "crate::use_cases::family::self_named → crate::use_cases::family::step",
            "crate::use_cases::family::forgotten → crate::use_cases::family::create",
        ]
    );
}

#[test]
fn a_cancel_test_operator_lives_in_the_process_module() {
    // Корень проблемы: тесты отмены сами собирали оператора — поток, который ждёт, пока
    // подставная программа отметит своё начало файлом, и отменяет команду. Семь повторяли
    // обвязку вокруг прежнего `HeldCommand::interrupt`, четыре писали поток оператора сами.
    // Владелец один — `src/platform/process.rs`: `HeldCommand::interrupt_during` для
    // критической команды и `cancel_when_started` для некритической. `DeferralWatch` вне
    // модуля не видно, так что оператора, который ждёт отметку отложенной отмены, в другом
    // модуле не собрать. Здесь ловится цикл `while` или `loop` в тестовом коде, который
    // спрашивает, есть ли файл, — в условии или в теле, как бы ни звались файл и срок. Не
    // видит: цикл `for` с выходом по отметке, ожидание, которое файла не спрашивает, и
    // тестовый модуль в отдельном файле (`#[cfg(test)] mod x;`).
    let owner = repo_path("src/platform/process.rs");
    let owner_file = parse_rust_file(&owner);
    let free_helper = owner_file.items.iter().any(|item| {
        matches!(item, syn::Item::Fn(function) if function.sig.ident == "cancel_when_started")
    });
    let held_helper = owner_file.items.iter().any(|item| match item {
        syn::Item::Impl(block) => {
            matches!(&*block.self_ty, syn::Type::Path(path) if path.path.is_ident("HeldCommand"))
                && block.items.iter().any(|inner| {
                    matches!(inner, syn::ImplItem::Fn(method) if method.sig.ident == "interrupt_during")
                })
        }
        _ => false,
    });
    assert!(
        free_helper && held_helper,
        "src/platform/process.rs no longer has the free `cancel_when_started` or \
         `HeldCommand::interrupt_during`: the guard must name what replaced them"
    );

    let offenders: Vec<String> = collect_rust_files(&repo_path("src"))
        .into_iter()
        .filter(|file| *file != owner)
        .filter(|file| test_code_polls_a_file(&parse_rust_file(file)))
        .map(|file| repo_relative(&file))
        .collect();

    assert!(
        offenders.is_empty(),
        "these files wait for a file in a `while` loop of their own in test code; use \
         HeldCommand::interrupt_during or platform::process::cancel_when_started:\n{}",
        offenders.join("\n")
    );
}

/// Как страж читает циклы ожидания — на исходниках, где ответ известен заранее: файл
/// спрашивают методом или функцией, в условии или в теле, в `while` или в `loop`, в тестовом
/// модуле или в тестовом методе рабочего `impl`; цикл рабочего кода и цикл, который файла не
/// спрашивает, стражу не интересны.
#[test]
fn the_file_polling_guard_reads_every_shape() {
    let polls = |source: &str| test_code_polls_a_file(&syn::parse_str(source).expect("fixture"));

    for caught in [
        "#[cfg(test)] mod tests { fn wait(p: &Path) { while !p.exists() {} } }",
        "#[cfg(test)] mod tests { fn wait(p: &Path) { while !p.try_exists().unwrap() {} } }",
        "#[cfg(test)] mod tests { fn wait(p: &Path) { while !std::fs::exists(p).unwrap() {} } }",
        "#[cfg(test)] mod tests { fn wait(p: &Path) { loop { if Path::exists(p) { break; } } } }",
        "#[cfg(test)] mod tests { fn wait(p: &Path, d: Instant) { while Instant::now() < d { if p.exists() { break; } } } }",
        "struct Probe; impl Probe { #[cfg(test)] fn wait(p: &Path) { while !p.exists() {} } }",
    ] {
        assert!(polls(caught), "the guard missed: {caught}");
    }
    for passed in [
        "fn wait(p: &Path) { while !p.exists() {} }",
        "#[cfg(test)] mod tests { fn count() { let mut n = 0; while n < 3 { n += 1; } } }",
        "#[cfg(test)] mod tests { fn check(p: &Path) { assert!(p.exists()); } }",
    ] {
        assert!(!polls(passed), "the guard flagged: {passed}");
    }
}

/// Есть ли в тестовом коде файла — под `#[cfg(test)]`, в том числе внутри модулей и `impl`
/// — цикл `while` или `loop`, который спрашивает `exists` или `try_exists`: методом, как
/// `path.exists()`, или функцией, как `std::fs::exists(&path)` и `Path::exists(&path)`.
fn test_code_polls_a_file(file: &syn::File) -> bool {
    const ASKS: &[&str] = &["exists", "try_exists"];
    #[derive(Default)]
    struct AsksForAFile(bool);
    impl<'ast> syn::visit::Visit<'ast> for AsksForAFile {
        fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
            self.0 |= ASKS.iter().any(|name| node.method == name);
            syn::visit::visit_expr_method_call(self, node);
        }

        fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
            if let syn::Expr::Path(path) = &*node.func {
                self.0 |= path
                    .path
                    .segments
                    .last()
                    .is_some_and(|segment| ASKS.iter().any(|name| segment.ident == name));
            }
            syn::visit::visit_expr_call(self, node);
        }
    }
    #[derive(Default)]
    struct Loops {
        in_test: bool,
        found: bool,
    }
    impl<'ast> syn::visit::Visit<'ast> for Loops {
        fn visit_item(&mut self, node: &'ast syn::Item) {
            let outer = self.in_test;
            self.in_test |= item_has_cfg_test(node);
            syn::visit::visit_item(self, node);
            self.in_test = outer;
        }

        fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
            let outer = self.in_test;
            self.in_test |= has_cfg_test(&node.attrs);
            syn::visit::visit_impl_item_fn(self, node);
            self.in_test = outer;
        }

        fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
            if self.in_test {
                let mut asks = AsksForAFile::default();
                syn::visit::Visit::visit_expr_while(&mut asks, node);
                self.found |= asks.0;
            }
            syn::visit::visit_expr_while(self, node);
        }

        fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
            if self.in_test {
                let mut asks = AsksForAFile::default();
                syn::visit::Visit::visit_expr_loop(&mut asks, node);
                self.found |= asks.0;
            }
            syn::visit::visit_expr_loop(self, node);
        }
    }
    let mut loops = Loops::default();
    syn::visit::Visit::visit_file(&mut loops, file);
    loops.found
}

/// Вызовы учёта, которые называют отложенную отмену.
const DEFERRAL_OWNER_CALLS: &[&str] = &[
    "note_result",
    "note_outcome",
    "record_deferral",
    "deferred_process_interruption",
    "run_critical",
    "with_session",
];

/// Что страж знает о теле функции: объявляет ли оно критическую фазу, называет ли
/// отсрочку и кого зовёт — свободные функции и методы по имени.
#[derive(Default)]
struct PhaseFacts {
    module: Vec<String>,
    /// Имя функции или `Тип::метод`.
    context: String,
    critical: bool,
    names_deferral: bool,
    function_calls: std::collections::BTreeSet<String>,
    method_calls: std::collections::BTreeSet<String>,
}

impl PhaseFacts {
    /// Тело объявляет критическую фазу, а её отсрочку само не называет.
    fn unnamed(&self) -> bool {
        self.critical && !self.names_deferral
    }

    /// Зовёт ли это тело функцию или метод `callee` из своего модуля. Свободную функцию
    /// зовут по пути, метод — и по пути, и через приёмник.
    fn calls(&self, callee: &PhaseFacts) -> bool {
        self.module == callee.module
            && match callee.context.rsplit_once("::") {
                Some((_, method)) => {
                    self.method_calls.contains(method) || self.function_calls.contains(method)
                }
                None => self.function_calls.contains(&callee.context),
            }
    }
}

impl<'ast> syn::visit::Visit<'ast> for PhaseFacts {
    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !item_has_cfg_test(node) {
            syn::visit::visit_item(self, node);
        }
    }

    /// Образец в `match` фазы не объявляет.
    fn visit_pat(&mut self, node: &'ast syn::Pat) {
        if !matches!(node, syn::Pat::Path(_)) {
            syn::visit::visit_pat(self, node);
        }
    }

    /// Путь к функции — вызов или ссылка на неё, как `let make = build_dsl;`, — ребро.
    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if let Some(last) = node.path.segments.last() {
            self.function_calls.insert(last.ident.to_string());
        }
        let mut segments = node.path.segments.iter().rev();
        if let (Some(variant), Some(class)) = (segments.next(), segments.next()) {
            self.critical |= class.ident == "InterruptionSafetyClass"
                && (variant.ident == "CriticalNonAbortable"
                    || variant.ident == "NoExternalProcess");
        }
        syn::visit::visit_expr_path(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = &*node.func {
            self.names_deferral |= path.path.segments.last().is_some_and(|segment| {
                DEFERRAL_OWNER_CALLS.contains(&segment.ident.to_string().as_str())
            });
        }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        self.critical |= node.method == "critical" && node.args.is_empty();
        let name = node.method.to_string();
        self.names_deferral |= DEFERRAL_OWNER_CALLS.contains(&name.as_str());
        self.method_calls.insert(name);
        syn::visit::visit_expr_method_call(self, node);
    }
}

/// Итог стража: есть ли критические фазы, какие из них без названной отсрочки и какие
/// строки `DELEGATED` устарели.
struct PhaseReport {
    any_critical: bool,
    unnamed: Vec<String>,
    stale: Vec<String>,
}

/// Тела сценариев, кроме самого учёта, по полному пути — модуль и функция или
/// `Тип::метод` — и что о каждом знает страж; дальше — фазы без названной отсрочки.
fn deferral_report(index: &SourceIndex, delegated: &[(&str, &str)]) -> PhaseReport {
    let scenarios = path_of("crate::use_cases");
    let ledger = path_of("crate::use_cases::interruption");
    let mut facts: std::collections::BTreeMap<String, PhaseFacts> = Default::default();
    for body in production_bodies(index) {
        if !body.module.starts_with(&scenarios) || body.module == ledger {
            continue;
        }
        let entry = facts
            .entry(format!("{}::{}", body.module.join("::"), body.context))
            .or_default();
        syn::visit::Visit::visit_block(entry, body.block);
        entry.module = body.module;
        entry.context = body.context;
    }

    let valid = |(builder, owner): &(&str, &str)| match (facts.get(*builder), facts.get(*owner)) {
        (Some(built), Some(named)) => {
            built.unnamed() && named.names_deferral && built.module == named.module
        }
        _ => false,
    };
    let unnamed = facts
        .iter()
        .filter(|(_, body)| body.unnamed())
        .filter_map(|(path, _)| {
            let owners: Vec<&str> = delegated
                .iter()
                .filter(|row| valid(row) && row.0 == path)
                .map(|(_, owner)| *owner)
                .collect();
            if owners.is_empty() {
                Some(path.clone())
            } else if owners
                .iter()
                .any(|owner| reaches_owner(&facts, path, owner))
            {
                None
            } else {
                Some(format!(
                    "{path} (not every call reaches {})",
                    owners.join(", ")
                ))
            }
        })
        .collect();
    let stale = delegated
        .iter()
        .filter(|row| !valid(row))
        .map(|(builder, owner)| format!("{builder} → {owner}"))
        .collect();
    PhaseReport {
        any_critical: facts.values().any(|body| body.critical),
        unnamed,
        stale,
    }
}

/// Хозяин ниже строителя, или каждая цепочка вызовов над строителем доходит до хозяина.
fn reaches_owner(
    facts: &std::collections::BTreeMap<String, PhaseFacts>,
    builder: &str,
    owner: &str,
) -> bool {
    let Some(named) = facts.get(owner) else {
        return false;
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut below = vec![builder];
    while let Some(path) = below.pop() {
        if !seen.insert(path) {
            continue;
        }
        let Some(caller) = facts.get(path) else {
            continue;
        };
        if caller.calls(named) {
            return true;
        }
        below.extend(
            facts
                .iter()
                .filter(|(_, callee)| caller.calls(callee))
                .map(|(callee, _)| callee.as_str()),
        );
    }
    covered_above(facts, builder, owner, true, &mut Default::default())
}

/// Каждая цепочка вызовов над `path` в его модуле доходит до хозяина `owner`; прямой
/// вызывающий строителя (`direct`) может и сам отдать итог хозяину. Выше хозяина отдача
/// ничего не значит: там итог строителя уже не в руках. Функция без вызывающих и цикл не
/// покрыты; вызов самой себя по совпавшему имени не считается.
fn covered_above(
    facts: &std::collections::BTreeMap<String, PhaseFacts>,
    path: &str,
    owner: &str,
    direct: bool,
    visiting: &mut std::collections::BTreeSet<String>,
) -> bool {
    let (Some(callee), Some(named)) = (facts.get(path), facts.get(owner)) else {
        return false;
    };
    if !visiting.insert(path.to_owned()) {
        return false;
    }
    let callers: Vec<(&String, &PhaseFacts)> = facts
        .iter()
        .filter(|(caller_path, caller)| caller_path.as_str() != path && caller.calls(callee))
        .collect();
    let covered = !callers.is_empty()
        && callers.iter().all(|(caller_path, caller)| {
            caller_path.as_str() == owner
                || (direct && caller.calls(named))
                || covered_above(facts, caller_path, owner, false, visiting)
        });
    visiting.remove(path);
    covered
}

/// Токены вызова `.<call>` в том виде, в каком их печатает `syn`, без приёмника.
fn cut_marker(call: &str) -> String {
    let expression: syn::Expr =
        syn::parse_str(&format!("v.{call}")).unwrap_or_else(|_| panic!("parse {call}"));
    let rendered = quote::ToTokens::to_token_stream(&expression).to_string();
    rendered
        .strip_prefix("v . ")
        .unwrap_or_else(|| panic!("receiver in {rendered}"))
        .to_owned()
}

/// Убирает `# [doc = "..."]` из исходного вида токенов, оставляя сам код. Литерал
/// документации читается до неэкранированной закрывающей кавычки: `]` внутри прозы
/// (`[v6]:port`) — не конец атрибута.
fn without_doc_comments(source: &str) -> String {
    const OPENING: &str = "# [doc = ";
    let mut kept = String::with_capacity(source.len());
    let mut rest = source;

    while let Some(at) = rest.find(OPENING) {
        kept.push_str(&rest[..at]);
        let after = &rest[at + OPENING.len()..];
        let Some(literal) = string_literal_len(after) else {
            return kept;
        };
        match after[literal..].find(']') {
            Some(close) => rest = &after[literal + close + 1..],
            None => return kept,
        }
    }
    kept.push_str(rest);
    kept
}

/// Длина строкового литерала в начале `text`, с кавычками, если он там стоит.
fn string_literal_len(text: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    let Some((_, '"')) = chars.next() else {
        return None;
    };
    let mut escaped = false;
    for (index, ch) in chars {
        match ch {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => return Some(index + 1),
            _ => escaped = false,
        }
    }
    None
}

#[test]
fn the_http_listener_never_hands_out_a_cross_origin_permission() {
    // Проверка `Origin` у слушателя MCP мягкая нарочно: она пускает любой петлевой
    // порт и все имена из `mcp.http.allowed_hosts`. Держится это на том, что
    // межисточниковый запрос браузер гасит сам, не получив разрешения. Стоит выдать
    // его — и мягкость превратится в дыру: каждое имя из списка станет читаемым из
    // чужого источника. Поэтому разрешения нет нигде.
    //
    // Приметы сравниваются в нижнем регистре: `HeaderName` приводит имя к нему сам,
    // поэтому написание в исходнике роли не играет, а точное совпадение по регистру
    // пропустило бы рабочую выдачу.
    const CROSS_ORIGIN_GRANTS: &[&str] = &[
        "access-control-allow-origin",
        "access_control_allow_origin",
        "corslayer",
        "tower_http::cors",
    ];
    let mut offenders = Vec::new();

    for file in collect_rust_files(&repo_path("src")) {
        // Документация про правило — не нарушение правила: `///` попадает в токены
        // как `#[doc="..."]`, и без этого описать запрет рядом с кодом было бы нельзя.
        let production = without_doc_attributes(&production_tokens(&file)).to_ascii_lowercase();
        if CROSS_ORIGIN_GRANTS
            .iter()
            .any(|grant| production.contains(grant))
        {
            offenders.push(file.display().to_string());
        }
    }

    let manifest = read("Cargo.toml").to_ascii_lowercase();
    assert!(
        !manifest.contains("\"cors\"") && !manifest.contains("'cors'"),
        "Cargo.toml enables a CORS layer; the MCP Origin rule assumes none is ever built"
    );
    assert!(
        offenders.is_empty(),
        "these modules hand out a cross-origin permission, which turns the deliberately \
         lenient MCP Origin rule into a readable cross-origin surface:\n{}",
        offenders.join("\n")
    );
}

/// Убирает из токенов содержимое `#[doc="..."]`, оставляя сам код.
fn without_doc_attributes(tokens: &str) -> String {
    const OPENING: &str = "#[doc=";
    let mut kept = String::with_capacity(tokens.len());
    let mut rest = tokens;

    while let Some(at) = rest.find(OPENING) {
        kept.push_str(&rest[..at]);
        let after = &rest[at + OPENING.len()..];
        match after.find(']') {
            Some(close) => rest = &after[close + 1..],
            None => return kept,
        }
    }
    kept.push_str(rest);
    kept
}

#[test]
fn the_http_listener_is_never_served_without_its_host_check() {
    // Проверка имени хоста — слой поверх маршрутизатора, и снять её можно одной
    // строкой: сборка останется зелёной везде, кроме `tests/mcp_http.rs`, а тот
    // объявлен `#![cfg(unix)]` и до Windows не доезжает. Поэтому саму проводку
    // держит примета: тот, кто поднимает слушатель, обязан навесить слой.
    let window = free_function_tokens(repo_path("src/mcp/server.rs").as_path(), "serve_http");

    assert!(
        !window.is_empty(),
        "serve_http is gone from src/mcp/server.rs; this guard names the wrong function"
    );
    for required in [
        "axum::serve",
        "from_fn_with_state",
        "refuse_a_request_that_names_another_host",
    ] {
        assert!(
            window.contains(required),
            "serve_http no longer wires the host check ({required} is missing): a listener \
             built without it answers any name, which is the DNS-rebinding hole itself"
        );
    }
}

#[test]
fn a_command_carries_no_deadline_anywhere_it_could_be_put_back() {
    // Корень проблемы: общий срок на команду не защищал базу, а ломал её — истёкший срок
    // означал, что загрузка одного набора исходников уже зафиксирована, а следующий отказан
    // на безопасной точке, то есть конфигурация обновлена наполовину
    // (DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE).
    //
    // Владелец ответа один — `ExecutionContext`: у него нет поля срока и нет способа его
    // поставить, поэтому вернуть срок можно только заведя это поле заново. Страж стоит на
    // самих именах, а не на поведении: тест поведения проходит и без срока, и со сроком,
    // который никто не выставил, и потому регресс пропустит.
    const BANNED_IN_CONTEXT: &[&str] = &["deadline", "remaining_budget", "TimedOut"];

    let context =
        without_doc_attributes(&production_tokens(&repo_path("src/use_cases/context.rs")));
    let offenders: Vec<&str> = BANNED_IN_CONTEXT
        .iter()
        .copied()
        .filter(|marker| context.contains(marker))
        .collect();
    assert!(
        offenders.is_empty(),
        "src/use_cases/context.rs names {offenders:?}: a command budget is back on the execution \
         context. A bound belongs to the step that declares it, not above it."
    );

    // Срок уже однажды воскресал под другим именем: остаток допускного бюджета укорачивал
    // предел шага EDT в MCP. Допускной срок обязан кончаться вместе с допуском.
    let server = without_doc_attributes(&production_tokens(&repo_path("src/mcp/server.rs")));
    assert!(
        !server.contains("remaining_timeout"),
        "src/mcp/server.rs computes a remainder of the admission budget: an admitted call must \
         run to its terminal outcome, and a step cap must not be shortened by the queue wait."
    );
}

#[test]
fn a_reply_is_checked_against_its_form_through_one_reader() {
    // Корень проблемы: тесты сверяли `data` с формами своими копиями чтения схемы, и копии
    // расходились с общей — одна брала первую из общих форм, другая жёстко записанный путь,
    // и ни одна не знала, что общая форма отказа проходит за любую. Владелец один —
    // `tests/support/command_data.rs`; схему конверта и примеры правил сверяют свои
    // проверки. Страж стоит на имени крейта: без него схему не прочитать.
    const SCHEMA_READERS: &[&str] = &[
        "tests/support/command_data.rs",
        "tests/contract_envelope.rs",
        "tests/arch_rules.rs",
        // Сам страж называет искомое имя.
        "tests/architecture_guardrails.rs",
    ];

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut offenders = Vec::new();
    for file in collect_rust_files(&repo_path("tests")) {
        let relative = file.strip_prefix(repo_root).expect("relative path");
        if SCHEMA_READERS
            .iter()
            .any(|reader| relative == Path::new(reader))
        {
            continue;
        }
        if fs::read_to_string(&file)
            .expect("read test source")
            .contains("jsonschema")
        {
            offenders.push(relative.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "these tests read a data form themselves; check a reply through \
         tests/support/command_data.rs instead:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn every_staged_publication_rechecks_its_target_first() {
    // Корень проблемы: цель сверялась при разрешении, а публикация шла после работы
    // исполнителя; у `make` путь, который за это время стал указывать в другое место,
    // публиковался молча. Перепроверку ставит каждое место публикации само — единого
    // владельца у неё пока нет (#300), — поэтому страж смотрит на каждое место: в теле
    // сценария вызов публикации через промежуточную копию идёт после перепроверки цели, а
    // перепроверка — после подготовки копии и после проверки исхода исполнителя, если та
    // стоит между ними. Страж держится на именах перепроверок, а их тела держат
    // поведенческие тесты правила `INV.USE-CASES.A-TARGET-IS-RECHECKED-BEFORE-PUBLICATION`.
    const RECHECKS: &[&str] = &[
        "refusal_before_publication(",
        "validate_platform_target(",
        "validate_publish_target(",
        "revalidate_before_publish(",
    ];
    // Проверки исхода исполнителя: перепроверка, поставленная раньше них, сверяла бы цель до
    // работы исполнителя.
    const EXECUTOR_OUTCOME: &[&str] = &[
        "ensure_platform_success(",
        "ensure_import_success(",
        "validate_platform_success(",
    ];
    // Места публикации названы: вызов, ушедший туда, где страж его не видит, не пройдёт
    // молча, а новое место попадёт в перечень осознанно.
    const SITES: &[&str] = &[
        "crate::use_cases::artifacts::build_external_in",
        "crate::use_cases::artifacts::build_package_in",
        "crate::use_cases::convert_sources::package::build_package",
        "crate::use_cases::convert_sources::package::export_package",
        "crate::use_cases::dump_config::finalize_edt_dump",
        "crate::use_cases::dump_config::publish_full_dump",
        "crate::use_cases::infobase_export::run_configuration_export",
        "crate::use_cases::infobase_export::run_infobase_snapshot",
    ];

    let index = SourceIndex::of_src();
    let owner = path_of("crate::use_cases::staged_publication");
    let (publish, prepare) = staged_publication_methods(&index, &owner);
    let scenarios = path_of("crate::use_cases");
    let mut sites = Vec::new();
    let mut offenders = Vec::new();
    for body in production_bodies(&index) {
        if !body.module.starts_with(&scenarios) || body.module == owner {
            continue;
        }
        let tokens = normalize_tokens(body.block);
        let site = format!("{}::{}", body.module.join("::"), body.context);
        for at in publish
            .iter()
            .flat_map(|needle| tokens.match_indices(needle.as_str()).map(|(at, _)| at))
        {
            sites.push(site.clone());
            let prepared = prepare
                .iter()
                .filter_map(|needle| tokens[..at].rfind(needle.as_str()))
                .max()
                .unwrap_or(0);
            let executed = EXECUTOR_OUTCOME
                .iter()
                .filter_map(|needle| tokens[prepared..at].rfind(needle).map(|i| prepared + i))
                .max()
                .unwrap_or(prepared);
            if !RECHECKS
                .iter()
                .any(|needle| tokens[executed..at].contains(needle))
            {
                offenders.push(site.clone());
            }
        }
    }
    sites.sort();
    assert!(
        offenders.is_empty(),
        "these scenarios publish without re-checking the target after the executor ran:\n{}",
        offenders.join("\n")
    );
    assert_eq!(
        sites, SITES,
        "the staged publications changed; name each one here after it re-checks its target"
    );
}

#[test]
fn a_full_pull_records_the_staged_tree_it_publishes() {
    // Корень #53: полная выгрузка заменяла дерево, не обновляя хеши, и следующая отправка
    // грузила то же дерево обратно. Владелец записи памяти после полной выгрузки один —
    // `publish_full_dump`: хеши считаются по запечатанной копии до публикации и
    // записываются после неё, опубликованное дерево заново не обходится (правка,
    // сделанная после публикации, должна остаться изменением). Выгрузка в каталог
    // исходников в обход этого владельца снова оставила бы память старой.
    const OWNER: &str = "crate::use_cases::dump_config::publish_full_dump";
    const EDT: &str = "crate::use_cases::dump_config::finalize_edt_dump";

    let index = SourceIndex::of_src();
    let scenarios = path_of("crate::use_cases");
    let mut publishers = Vec::new();
    let mut owner_tokens = None;
    for body in production_bodies(&index) {
        if !body.module.starts_with(&scenarios) {
            continue;
        }
        let tokens = normalize_tokens(body.block);
        let site = format!("{}::{}", body.module.join("::"), body.context);
        if tokens.contains("DUMP_BACKUP_PREFIX") && tokens.contains(".publish_dir(") {
            publishers.push(site.clone());
        }
        if site == OWNER {
            owner_tokens = Some(tokens);
        }
    }
    publishers.sort();
    assert_eq!(
        publishers,
        [EDT, OWNER],
        "a source dump is published outside `publish_full_dump`, which records its memory"
    );
    let tokens = owner_tokens.expect("publish_full_dump is indexed");
    assert!(
        full_dump_memory_follows_each_publication(&tokens),
        "publish_full_dump must prepare staging, then acknowledge external or finish native publication, then record that branch's memory"
    );
    let native_memory = tokens
        .rfind("commit_full_snapshot(")
        .expect("native memory");
    let native_publication = tokens.find(".publish_dir(").expect("native publication");
    assert!(
        tokens[native_publication..native_memory]
            .contains("BackupRemoval::AfterMemory(&mutprevious_tree)"),
        "native publication must defer the replaced tree's removal"
    );
    let backup_cleanup = tokens
        .find("finish_background_removal(previous_tree)")
        .expect("full pull finishes deferred cleanup");
    assert!(
        native_memory < backup_cleanup,
        "the replaced tree must not be removed while git refreshes the published tree"
    );
    for rescan in ["rescan_and_commit_full(", "scanner::", "analyze_context("] {
        assert!(
            !tokens.contains(rescan),
            "publish_full_dump must not scan the published tree again: `{rescan}`"
        );
    }
}

fn full_dump_memory_follows_each_publication(tokens: &str) -> bool {
    let Some(prepared) = tokens.find("prepare_full_snapshot(") else {
        return false;
    };
    let Some(external) = tokens.find("external.publish(") else {
        return false;
    };
    let Some(native) = tokens.find(".publish_dir(") else {
        return false;
    };
    let commits: Vec<_> = tokens
        .match_indices("commit_full_snapshot(")
        .map(|(offset, _)| offset)
        .collect();
    matches!(commits.as_slice(), [external_commit, native_commit]
        if prepared < external && external < *external_commit
            && *external_commit < native && native < *native_commit)
}

#[test]
fn the_full_dump_memory_guard_rejects_writes_before_either_publication() {
    let valid = "prepare_full_snapshot( external.publish( commit_full_snapshot( .publish_dir( commit_full_snapshot(";
    assert!(full_dump_memory_follows_each_publication(valid));
    for invalid in [
        "prepare_full_snapshot( commit_full_snapshot( external.publish( .publish_dir( commit_full_snapshot(",
        "prepare_full_snapshot( external.publish( commit_full_snapshot( commit_full_snapshot( .publish_dir(",
        "external.publish( prepare_full_snapshot( commit_full_snapshot( .publish_dir( commit_full_snapshot(",
        "prepare_full_snapshot( external.publish( commit_full_snapshot( commit_full_snapshot(",
    ] {
        assert!(!full_dump_memory_follows_each_publication(invalid), "{invalid}");
    }
}

/// Вызовы публикации и подготовки у владельца промежуточной копии — в виде, в котором их
/// ищут в теле сценария: методом (`.publish_dir(`) и путём (`::publish_dir(`). Имена берутся
/// из самого `impl StagedPublication`, поэтому новый метод попадёт под страж сам.
fn staged_publication_methods(index: &SourceIndex, owner: &[String]) -> (Vec<String>, Vec<String>) {
    let unit = index
        .units
        .iter()
        .find(|unit| unit.module == owner)
        .expect("the staged publication owner is indexed");
    let mut publish = Vec::new();
    let mut prepare = Vec::new();
    for item in &unit.syntax.items {
        let syn::Item::Impl(item_impl) = item else {
            continue;
        };
        let is_owner = matches!(
            item_impl.self_ty.as_ref(),
            syn::Type::Path(type_path)
                if type_path.path.segments.last().is_some_and(|segment| segment.ident == "StagedPublication")
        );
        if !is_owner || item_impl.trait_.is_some() {
            continue;
        }
        for impl_item in &item_impl.items {
            let syn::ImplItem::Fn(method) = impl_item else {
                continue;
            };
            if matches!(method.vis, syn::Visibility::Inherited) {
                continue;
            }
            let name = method.sig.ident.to_string();
            let needles = [format!(".{name}("), format!("::{name}(")];
            if name.starts_with("publish") {
                publish.extend(needles);
            } else if name.starts_with("prepare") {
                prepare.extend(needles);
            }
        }
    }
    assert!(
        !publish.is_empty() && !prepare.is_empty(),
        "StagedPublication no longer names its publish and prepare methods"
    );
    (publish, prepare)
}

#[test]
fn change_detection_has_no_background_watcher() {
    // Изменения ищет та команда, которой нужен ответ; фонового наблюдателя нет. Наблюдатель —
    // это поток рядом с командой или крейт слежения за файловой системой: слой анализа
    // потоков вне команды не заводит, а раннер такого крейта не тянет. Чтение файлов набора в
    // потоках `std::thread::scope` (#556) фоном не является: все они заканчиваются раньше, чем
    // анализ отвечает, — поэтому разрешены только эти потоки и вопросы о числе ядер и панике.
    const WATCHER_CRATES: &[&str] = &["notify", "notify-debouncer-mini", "hotwatch"];
    const BACKGROUND_WORK: &[&str] = &["spawn", "thread::"];
    const SCOPED_WORK: &[&str] = &[
        "std::thread::scope(",
        "std::thread::Scope<",
        "std::thread::Builder::new().spawn_scoped(",
        "std::thread::available_parallelism(",
        "std::thread::panicking(",
    ];

    let manifest = read("Cargo.toml");
    let watchers: Vec<&str> = manifest
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, _)| name.trim())
        .filter(|name| WATCHER_CRATES.contains(name))
        .collect();
    assert!(
        watchers.is_empty(),
        "Cargo.toml depends on a file-system watcher {watchers:?}: change detection runs when \
         a command needs the answer, not in the background"
    );

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut offenders = Vec::new();
    for file in collect_rust_files(&repo_path("src/change_detection")) {
        let relative = file.strip_prefix(repo_root).expect("relative path");
        let production = SCOPED_WORK.iter().fold(
            without_doc_attributes(&production_tokens(&file)),
            |tokens, scoped| tokens.replace(scoped, ""),
        );
        for marker in BACKGROUND_WORK {
            if production.contains(marker) {
                offenders.push(format!("{} names `{marker}`", relative.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "change detection starts background work; it must run only when a command asks:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn change_detection_never_reads_the_executor_choice() {
    // Анализ изменений отвечает, нужен ли шаг; чем его выполнить, решает выбор исполнителя.
    // Прочитай слой анализа этот выбор — и ответ «что делать» начал бы зависеть от того,
    // кто делает: смена исполнителя меняла бы решение о загрузке. Страж стоит на именах:
    // слой не называет ни ключей выбора, ни матрицы исполнителей, ни адаптеров платформы.
    // Конфигурацию слой читать вправе — наборы, формат и `workPath` берутся из неё.
    const EXECUTOR_CHOICE: &[&str] = &["provider", "Provider", "capability", "platform::"];

    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = collect_rust_files(&repo_path("src/change_detection"));
    assert!(
        !files.is_empty(),
        "the change-detection layer is not where it was"
    );
    let mut offenders = Vec::new();
    for file in files {
        let relative = file.strip_prefix(repo_root).expect("relative path");
        let production = without_doc_attributes(&production_tokens(&file));
        for name in EXECUTOR_CHOICE {
            if production.contains(name) {
                offenders.push(format!("{} names `{name}`", relative.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "change detection reads the executor choice; whether a step is needed must not depend \
         on who performs it:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn every_top_level_module_is_a_block_of_the_module_map() {
    // Корень проблемы: карта модулей жила в двух файлах, на маршруте агента лежал один, и ни
    // один не был привязан к изменениям кода — три модуля так и не попали ни в один. Владелец
    // карты один — таблица 5.1 раздела 5 arc42. Модуль без строки в ней валит этот страж, где
    // бы вторую карту ни завели; ссылка в прозе рядом строки не заменяет.
    let main = parse_rust_file(&repo_path("src/main.rs"));
    let modules: Vec<String> = main
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Mod(module) if !has_cfg_test(&module.attrs) => {
                Some(module.ident.to_string())
            }
            _ => None,
        })
        .collect();
    assert!(
        !modules.is_empty(),
        "src/main.rs declares no modules: the module list was not read"
    );
    let map = read(".specify/memory/arc42/05-building-block-view.md");
    // Строку модуля называет её первая ячейка: ссылка в чужой строке таблицы или в прозе
    // строку не заменяет.
    let first_cells: Vec<&str> = extract_between(&map, "### 5.1", "### 5.2")
        .lines()
        .filter_map(|line| line.trim().strip_prefix('|'))
        .filter_map(|row| row.split('|').next())
        .collect();
    let missing: Vec<&str> = modules
        .iter()
        .map(String::as_str)
        .filter(|name| {
            let as_dir = format!("](../../../src/{name}/)");
            let as_file = format!("](../../../src/{name}.rs)");
            !first_cells
                .iter()
                .any(|cell| cell.contains(&as_dir) || cell.contains(&as_file))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "table 5.1 of .specify/memory/arc42/05-building-block-view.md has no row linking {missing:?}: the \
         module map names every top-level module of src/main.rs"
    );
}

/// Документы маршрута агента, чьи ссылки сторожит `every_link_on_the_agent_route_resolves`;
/// к ним — каждый файл `.specify/memory/arc42/`.
const AGENT_ROUTE_DOCUMENTS: &[&str] = &[
    "AGENTS.md",
    "AI_DEV.md",
    ".specify/memory/constitution.md",
    ".specify/memory/development.md",
    "README.md",
    "docs/README.md",
    "spec/README.md",
    "spec/rules/README.md",
];

#[test]
fn every_link_on_the_agent_route_resolves() {
    // Описание устройства называет модули и файлы ссылками, маршрут агента — документы.
    // Переименованный файл делает адрес ложным молча, и агент, пришедший по нему, остаётся
    // без ответа. Страж привязывает эти тексты к изменениям дерева. Регистр сверяется точно:
    // macOS и Windows его прощают, Linux и GitHub — нет.
    let root = repo_path("");
    let arc42 = repo_path(".specify/memory/arc42");
    let mut documents: Vec<PathBuf> = AGENT_ROUTE_DOCUMENTS
        .iter()
        .map(|relative| repo_path(relative))
        .collect();
    documents.extend(
        fs::read_dir(&arc42)
            .unwrap_or_else(|error| panic!("{}: {error}", arc42.display()))
            .map(|entry| entry.expect("directory entry").path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "md")),
    );
    documents.sort();

    let mut seen = 0usize;
    let mut broken = Vec::new();
    for document in &documents {
        let text = fs::read_to_string(document)
            .unwrap_or_else(|error| panic!("{}: {error}", document.display()));
        let base = document
            .parent()
            .expect("a document has a parent directory");
        for target in relative_link_targets(&text) {
            seen += 1;
            if !resolves_with_exact_case(&root, base, &target) {
                broken.push(format!("{}: {target}", repo_relative(document)));
            }
        }
    }
    // Разбор, который не нашёл ни одной ссылки, прошёл бы зелёным и ничего не сторожил.
    assert!(
        seen >= 50,
        "only {seen} relative links found on the agent route: the link reader is broken"
    );
    assert!(
        broken.is_empty(),
        "links on the agent route point at nothing (case is compared exactly):\n{}",
        broken.join("\n")
    );
}

/// Путь от корня репозитория, всегда через косую черту: `Path::display()` на Windows дал бы
/// обратную.
fn repo_relative(path: &Path) -> String {
    path.strip_prefix(repo_path(""))
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Встроенная ссылка `[текст](адрес)` или `[текст](<адрес>)`, с заголовком или без. Голый
/// адрес может нести парные скобки: `guide(v2).md`.
static INLINE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\]\((?:<([^>]*)>|((?:[^()\s]|\([^()\s]*\))+))(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\)"#,
    )
    .expect("regex")
});
/// Сноска `[метка]: адрес` или `[метка]: <адрес>`; `[^метка]:` — примечание, а не ссылка.
static REFERENCE_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^ {0,3}\[[^\]^][^\]]*\]:\s*(?:<([^>]*)>|(\S+))").expect("regex")
});
/// Строка, с которой начинается новый блок: пункт списка или строка таблицы. Код в строке
/// через границу блока не переходит.
static BLOCK_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:[-*+]\s|\d+[.)]\s|\|)").expect("regex"));

/// Относительные адреса ссылок — встроенных и сносок — вне огороженных блоков и вне кода в
/// строке. Внешние адреса и якоря своей страницы сторожа не касаются.
fn relative_link_targets(text: &str) -> Vec<String> {
    // Огороженный блок выпадает целиком, а его строки остаются пустыми, чтобы соседние абзацы
    // не склеились.
    let mut prose = String::with_capacity(text.len());
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        match (fence, fence_marker(line)) {
            (None, Some(opened)) => fence = Some(opened),
            // Ограду закрывает тот же знак, серия не короче открывшей и ничего после неё.
            (Some((open, length)), Some((close, run)))
                if close == open && run >= length && closes_alone(line, run) =>
            {
                fence = None;
            }
            // Строка внутри ограды, в том числе с чужим или коротким знаком.
            (Some(_), _) => {}
            (None, None) => prose.push_str(line),
        }
        prose.push('\n');
    }
    let mut targets = Vec::new();
    for block in blocks(&prose) {
        let paragraph = without_code_spans(&block);
        let inline = INLINE_LINK
            .captures_iter(&paragraph)
            .filter_map(|capture| capture.get(1).or_else(|| capture.get(2)));
        let reference = REFERENCE_LINK
            .captures_iter(&paragraph)
            .filter_map(|capture| capture.get(1).or_else(|| capture.get(2)));
        for found in inline.chain(reference) {
            let path = found.as_str().split('#').next().unwrap_or_default();
            if !path.is_empty() && !path.contains(':') {
                targets.push(path.to_owned());
            }
        }
    }
    targets
}

/// Знак ограды CommonMark: не больше трёх пробелов отступа, затем серия не короче трёх
/// одинаковых знаков — обратных кавычек или тильд. Четыре пробела отступа делают строку
/// кодом с отступом, а не оградой.
fn fence_marker(line: &str) -> Option<(char, usize)> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let mark = rest.chars().next().filter(|ch| *ch == '`' || *ch == '~')?;
    let run = rest.chars().take_while(|ch| *ch == mark).count();
    (run >= 3).then_some((mark, run))
}

/// Строка закрытия ограды: после серии знаков — только пробелы.
fn closes_alone(line: &str, run: usize) -> bool {
    line.trim_start_matches(' ')[run..].trim().is_empty()
}

/// Блоки текста, в пределах которых живёт код в строке: абзацы между пустыми строками, а
/// внутри них — пункты списка и строки таблицы.
fn blocks(prose: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    for line in prose.lines() {
        let starts_block = line.trim().is_empty() || BLOCK_START.is_match(line);
        if starts_block && !current.is_empty() {
            blocks.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// Блок без кода в строке — так, как его читает CommonMark: код открывает серия обратных
/// кавычек и закрывает серия той же длины в том же блоке, а серия без пары и кавычка после
/// обратной косой черты — просто знаки. Поэтому лишняя кавычка не прячет ни одной ссылки, а
/// текст ссылки в кавычках пустеет, но её адрес остаётся. Переводы строк из кода
/// сохраняются: сноска должна остаться в начале своей строки.
fn without_code_spans(paragraph: &str) -> String {
    let mut kept = String::with_capacity(paragraph.len());
    let mut rest = paragraph;
    while let Some(open) = rest.find('`') {
        let slashes = rest[..open]
            .bytes()
            .rev()
            .take_while(|&byte| byte == b'\\')
            .count();
        if slashes % 2 == 1 {
            kept.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
            continue;
        }
        kept.push_str(&rest[..open]);
        let run = backtick_run(&rest[open..]);
        let body = &rest[open + run..];
        match closing_run(body, run) {
            Some(close) => {
                kept.extend(body[..close].chars().filter(|&ch| ch == '\n'));
                rest = &body[close + run..];
            }
            None => {
                kept.push_str(&rest[open..open + run]);
                rest = body;
            }
        }
    }
    kept.push_str(rest);
    kept
}

/// Длина серии обратных кавычек в начале строки, в байтах: знак однобайтовый.
fn backtick_run(text: &str) -> usize {
    text.bytes().take_while(|&byte| byte == b'`').count()
}

/// Начало первой серии ровно из `run` обратных кавычек.
fn closing_run(text: &str, run: usize) -> Option<usize> {
    let mut offset = 0;
    while let Some(found) = text[offset..].find('`') {
        let start = offset + found;
        let length = backtick_run(&text[start..]);
        if length == run {
            return Some(start);
        }
        offset = start + length;
    }
    None
}

#[test]
fn the_link_reader_sees_what_markdown_renders() {
    // Страж ссылок стоит на этом разборе: пропущенная им ссылка не проверяется вовсе, и
    // страж остаётся зелёным. Здесь — случаи, на которых разбор уже ошибался.
    let text = "\
[a](one.md) и [`b`](two.md \"заголовок\") и [c](<three four.md>)

```
[x](fenced.md)
```

~~~
[y](tilde.md)
~~~

Нажмите клавишу ` — [d](five.md)

``код с ` внутри [z](code.md)`` и затем [e](six.md)

- пункт с лишней ` кавычкой
- следующий пункт: [g](nine.md 'заголовок')

| ` | ячейка |
| --- | [h](ten.md (заголовок)) |

Экранированная \\` кавычка и [i](eleven.md)

[j](guide(v2).md)

[angle ref]: <twelve thirteen.md>

    ```
[k](fourteen.md)

````
```
[w](inside-long-fence.md)
````

[ref]: seven.md
[^note]: примечание, а не ссылка

[ext](https://example.com) [якорь](#here) [f](eight.md#part)
";
    let mut found = relative_link_targets(text);
    found.sort();
    assert_eq!(
        found,
        [
            "eight.md",
            "eleven.md",
            "five.md",
            "fourteen.md",
            "guide(v2).md",
            "nine.md",
            "one.md",
            "seven.md",
            "six.md",
            "ten.md",
            "three four.md",
            "twelve thirteen.md",
            "two.md"
        ]
    );
}

/// Путь существует с точностью до регистра: `..` сворачивается по тексту, а каждый
/// компонент сверяется с перечнем своего каталога, а не с ответом файловой системы.
fn resolves_with_exact_case(root: &Path, base: &Path, target: &str) -> bool {
    let Ok(relative_base) = base.strip_prefix(root) else {
        return false;
    };
    let mut parts: Vec<OsString> = Vec::new();
    for component in relative_base.join(target).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_os_string()),
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return false;
                }
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    let mut current = root.to_path_buf();
    for part in parts {
        let Ok(entries) = fs::read_dir(&current) else {
            return false;
        };
        if !entries.flatten().any(|entry| entry.file_name() == part) {
            return false;
        }
        current.push(part);
    }
    true
}

/// Что тело кода делает с признаком `provider_dispatched` и с отметкой работы исполнителя.
#[derive(Default)]
struct DispatchUse {
    /// Значения признака в литералах структур и в присваиваниях, которыми он мог бы сказать
    /// о работе: не `false`, не `None`, не `Some(false)` и не копия чужого признака.
    decided: Vec<String>,
    /// Копии чужого признака: `provider_dispatched: other.provider_dispatched`.
    copies: usize,
    /// Изменяемые заимствования признака и составные присваивания (`|=`, `&=`, …).
    writes: usize,
    /// Макросы с признаком, чьё тело не разбирается как список выражений: заглянуть в него
    /// страж не может.
    opaque_macros: usize,
    marks: usize,
    stamp_work: usize,
    for_command: usize,
    /// Запуск `spawn_managed` без отметки: последним аргументом не `Some(..)`. Прочие шаги
    /// «не работы» вне платформы не выразить вовсе — поля отметки и конструкторы без неё
    /// видны только платформе.
    without_work: usize,
    policies: usize,
    contexts: usize,
    stamps: usize,
    returns: usize,
    tries: usize,
}

impl DispatchUse {
    fn of(block: &syn::Block) -> Self {
        let mut found = Self::default();
        syn::visit::Visit::visit_block(&mut found, block);
        found
    }

    fn note_value(&mut self, value: &syn::Expr) {
        if is_dispatch_field(value) {
            self.copies += 1;
        } else if !is_honest_dispatch(value) {
            self.decided.push(normalize_tokens(value));
        }
    }
}

fn is_dispatch_field(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Field(field)
        if matches!(&field.member, syn::Member::Named(name) if name == "provider_dispatched"))
}

fn is_literal_false(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Bool(value), .. }) if !value.value)
}

fn is_none(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Path(path) if path.path.is_ident("None"))
}

fn is_dispatch_key(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(key), .. })
        if key.value() == "provider_dispatched")
}

fn is_some_call(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Call(call) if matches!(call.func.as_ref(), syn::Expr::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == "Some")))
}

/// Значение, которым признак о работе сказать не может: `false`, `None`, `Some(false)`.
fn is_honest_dispatch(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Call(call) => {
            matches!(call.func.as_ref(), syn::Expr::Path(path) if path.path.is_ident("Some"))
                && call.args.len() == 1
                && call.args.first().is_some_and(is_literal_false)
        }
        other => is_literal_false(other) || is_none(other),
    }
}

fn is_stamp_call(call: &syn::ExprCall) -> bool {
    matches!(call.func.as_ref(), syn::Expr::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == "stamp_dispatch"))
}

/// Хвост, на котором штамп стоит на всяком исходе: сам вызов штампа или `.map(|x| штамп)`
/// над исходом, чья ошибка — транспортная — формы не несёт.
fn is_stamped_tail(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Call(call) => is_stamp_call(call),
        syn::Expr::MethodCall(method) if method.method == "map" && method.args.len() == 1 => {
            matches!(method.args.first(), Some(syn::Expr::Closure(closure))
                if matches!(closure.body.as_ref(), syn::Expr::Call(call) if is_stamp_call(call)))
        }
        _ => false,
    }
}

impl<'ast> syn::visit::Visit<'ast> for DispatchUse {
    fn visit_field_value(&mut self, node: &'ast syn::FieldValue) {
        if let syn::Member::Named(name) = &node.member {
            if name == "provider_dispatched" {
                if node.colon_token.is_none() {
                    // `R { provider_dispatched }`: значение пришло из переменной.
                    self.decided.push(name.to_string());
                } else {
                    self.note_value(&node.expr);
                }
            }
        }
        syn::visit::visit_field_value(self, node);
    }

    fn visit_expr_assign(&mut self, node: &'ast syn::ExprAssign) {
        if is_dispatch_field(&node.left) {
            self.note_value(&node.right);
        }
        // `data["provider_dispatched"] = …` — поле ответа, записанное руками мимо формы.
        if matches!(node.left.as_ref(), syn::Expr::Index(index) if is_dispatch_key(&index.index)) {
            self.decided.push(normalize_tokens(node));
        }
        syn::visit::visit_expr_assign(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        let compound = matches!(
            node.op,
            syn::BinOp::AddAssign(_)
                | syn::BinOp::SubAssign(_)
                | syn::BinOp::MulAssign(_)
                | syn::BinOp::DivAssign(_)
                | syn::BinOp::RemAssign(_)
                | syn::BinOp::BitXorAssign(_)
                | syn::BinOp::BitAndAssign(_)
                | syn::BinOp::BitOrAssign(_)
                | syn::BinOp::ShlAssign(_)
                | syn::BinOp::ShrAssign(_)
        );
        if compound && is_dispatch_field(&node.left) {
            self.writes += 1;
        }
        syn::visit::visit_expr_binary(self, node);
    }

    fn visit_expr_reference(&mut self, node: &'ast syn::ExprReference) {
        if node.mutability.is_some() && is_dispatch_field(&node.expr) {
            self.writes += 1;
        }
        syn::visit::visit_expr_reference(self, node);
    }

    /// Тело макроса проверяется как код, если оно — список выражений (`vec![…]`,
    /// `format!(…)`, `dbg!(…)`). У событий журнала пара `ключ = значение` — имя поля и его
    /// значение, и проверяется только значение; у `matches!` — проверяемое выражение и условие
    /// после `if`. В остальное страж не заглядывает, и упоминание в нём признака или отметки
    /// работы — уже нарушение.
    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        let name = node
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string())
            .unwrap_or_default();
        if let Some((scrutinee, guard)) = match_macro_expressions(node) {
            syn::visit::Visit::visit_expr(self, &scrutinee);
            if let Some(guard) = &guard {
                syn::visit::Visit::visit_expr(self, guard);
            }
            return;
        }
        let logging = matches!(
            name.as_str(),
            "trace"
                | "debug"
                | "info"
                | "warn"
                | "error"
                | "event"
                | "span"
                | "trace_span"
                | "debug_span"
                | "info_span"
                | "warn_span"
                | "error_span"
        );
        match node.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            Ok(arguments) => {
                for argument in &arguments {
                    match argument {
                        syn::Expr::Assign(pair) if logging => {
                            syn::visit::Visit::visit_expr(self, &pair.right)
                        }
                        other => syn::visit::Visit::visit_expr(self, other),
                    }
                }
            }
            Err(_) if mentions_watched(&node.tokens) => self.opaque_macros += 1,
            Err(_) => {}
        }
    }

    /// `data["provider_dispatched"]` — чтение поля ответа: ключ здесь не решение.
    fn visit_expr_index(&mut self, node: &'ast syn::ExprIndex) {
        if is_dispatch_key(&node.index) {
            syn::visit::Visit::visit_expr(self, &node.expr);
            return;
        }
        syn::visit::visit_expr_index(self, node);
    }

    /// Путь как значение или как вызов в полной форме: `WorkGiven::for_command`,
    /// `WorkGiven::mark_work_given(&w)`, `CarriesDispatch::stamp_work(r, w)`.
    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        let segments = node
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        match segments.as_slice() {
            [.., owner, name] if owner == "WorkGiven" && name == "for_command" => {
                self.for_command += 1
            }
            [.., name] if name == "mark_work_given" => self.marks += 1,
            [.., name] if name == "stamp_work" => self.stamp_work += 1,
            _ => {}
        }
        syn::visit::visit_expr_path(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == "mark_work_given" {
            self.marks += 1;
        }
        if node.method == "stamp_work" {
            self.stamp_work += 1;
        }
        if node.method == "spawn_managed" && !node.args.last().is_some_and(is_some_call) {
            self.without_work += 1;
        }
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = node.func.as_ref() {
            let segments = path
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>();
            match segments.as_slice() {
                [.., owner, name] if owner == "ProcessExecutionPolicy" && name == "new" => {
                    self.policies += 1
                }
                [.., owner, _] if owner == "ExecutionContext" => self.contexts += 1,
                [.., name] if name == "stamp_dispatch" => self.stamps += 1,
                [.., name]
                    if name == "spawn_managed" && !node.args.last().is_some_and(is_some_call) =>
                {
                    self.without_work += 1
                }
                _ => {}
            }
        }
        syn::visit::visit_expr_call(self, node);
    }

    /// Ключ `"provider_dispatched"`, собранный руками, — поле ответа мимо формы и штампа.
    fn visit_lit_str(&mut self, node: &'ast syn::LitStr) {
        if node.value() == "provider_dispatched" {
            self.decided.push(normalize_tokens(node));
        }
    }

    fn visit_expr_return(&mut self, node: &'ast syn::ExprReturn) {
        self.returns += 1;
        syn::visit::visit_expr_return(self, node);
    }

    fn visit_expr_try(&mut self, node: &'ast syn::ExprTry) {
        self.tries += 1;
        syn::visit::visit_expr_try(self, node);
    }
}

/// Имена, которые страж ищет в телах макросов, куда сам не заглядывает: признак, отметка
/// работы и те, кто её заводит, ставит и переносит.
const WATCHED: &[&str] = &[
    "provider_dispatched",
    "mark_work_given",
    "stamp_work",
    "stamp_dispatch",
    "for_command",
    "spawn_managed",
    "ProcessExecutionPolicy",
    "ExecutionContext",
];

/// Упоминает ли поток токенов наблюдаемое имя. Обходятся идентификаторы, а не текст:
/// литерал — не идентификатор, и `format!("{provider_dispatched}")` только печатает. Строка,
/// равная ровно имени признака, — ключ ответа, собранного руками (`json!`), и она в счёт.
fn mentions_watched(tokens: &impl quote::ToTokens) -> bool {
    let buffer = syn::buffer::TokenBuffer::new2(tokens.to_token_stream());
    let mut pending = vec![buffer.begin()];
    while let Some(mut cursor) = pending.pop() {
        while !cursor.eof() {
            if let Some((ident, next)) = cursor.ident() {
                if WATCHED.iter().any(|name| ident == *name) {
                    return true;
                }
                cursor = next;
            } else if let Some((literal, next)) = cursor.literal() {
                if literal.to_string() == "\"provider_dispatched\"" {
                    return true;
                }
                cursor = next;
            } else if let Some((inside, _, _, next)) = cursor.any_group() {
                pending.push(inside);
                cursor = next;
            } else if let Some((_, next)) = cursor.token_tree() {
                cursor = next;
            } else {
                break;
            }
        }
    }
    false
}

/// Макросы уровня элементов, чьи токены упоминают признак или отметку работы:
/// `модуль::имя!`. Макросы внутри тел смотрит `DispatchUse`.
struct DispatchMacros {
    module: Vec<String>,
    found: Vec<String>,
}

impl<'ast> syn::visit::Visit<'ast> for DispatchMacros {
    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !item_has_cfg_test(node) {
            syn::visit::visit_item(self, node);
        }
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if !has_cfg_test(&node.attrs) {
            syn::visit::visit_impl_item_fn(self, node);
        }
    }

    fn visit_item_mod(&mut self, node: &'ast syn::ItemMod) {
        self.module.push(node.ident.to_string());
        syn::visit::visit_item_mod(self, node);
        self.module.pop();
    }

    fn visit_block(&mut self, _node: &'ast syn::Block) {}

    fn visit_item_macro(&mut self, node: &'ast syn::ItemMacro) {
        if mentions_watched(&node.mac.tokens) {
            let name = node
                .ident
                .as_ref()
                .map_or_else(|| normalize_tokens(&node.mac.path), ToString::to_string);
            self.found
                .push(format!("{}::{name}!", self.module.join("::")));
        }
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        if mentions_watched(&node.tokens) {
            self.found.push(format!(
                "{}::{}!",
                self.module.join("::"),
                normalize_tokens(&node.path)
            ));
        }
    }
}

fn dispatch_macros(index: &SourceIndex) -> Vec<String> {
    let mut finder = DispatchMacros {
        module: Vec::new(),
        found: Vec::new(),
    };
    for unit in &index.units {
        finder.module = unit.module.clone();
        for item in &unit.syntax.items {
            syn::visit::Visit::visit_item(&mut finder, item);
        }
    }
    finder.found.sort();
    finder.found
}

/// Формы, несущие признак: типы, перечисленные в единственном `carries_dispatch!`, по
/// последнему сегменту пути.
fn dispatch_forms(index: &SourceIndex) -> Vec<String> {
    carried_forms(index, &carrier_types(index, "carries_dispatch"))
}

/// Единственный список форм каждого признака берём из макроса, который их реализует.
fn carrier_types(index: &SourceIndex, macro_name: &str) -> Vec<syn::Path> {
    let invocations = index
        .units
        .iter()
        .flat_map(|unit| &unit.syntax.items)
        .filter(|item| !item_has_cfg_test(item))
        .filter_map(|item| match item {
            syn::Item::Macro(item_macro) if item_macro.mac.path.is_ident(macro_name) => {
                Some(&item_macro.mac)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        invocations.len(),
        1,
        "the forms are listed once, in {macro_name}!"
    );
    invocations[0]
        .parse_body_with(syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated)
        .expect("the carrier macro lists type paths")
        .into_iter()
        .collect()
}

fn carried_forms(index: &SourceIndex, types: &[syn::Path]) -> Vec<String> {
    let mut forms = types
        .iter()
        .filter_map(|path| path.segments.last())
        .map(|segment| segment.ident.to_string())
        .collect::<Vec<_>>();
    // Псевдоним, чьё определение называет форму, — тоже форма: вход, отвечающий
    // `Result<_, SyntaxExecutionFailure>`, несёт признак так же.
    let file_modules = index
        .units
        .iter()
        .map(|unit| unit.module.as_slice())
        .collect::<std::collections::BTreeSet<_>>();
    let aliases = index
        .type_aliases
        .iter()
        .filter_map(|(path, definition)| {
            let (name, module) = path.split_last()?;
            // Как и прежний обход файлов, здесь учитываем их верхний уровень.
            file_modules
                .contains(module)
                .then(|| (name.clone(), normalize_tokens(definition)))
        })
        .collect::<Vec<_>>();
    loop {
        let found = aliases
            .iter()
            .filter(|(name, _)| !forms.contains(name))
            .filter(|(_, definition)| names_a_form(definition, &forms))
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        if found.is_empty() {
            return forms;
        }
        forms.extend(found);
    }
}

/// Называет ли текст типа одну из форм — целым словом.
fn names_a_form(text: &str, forms: &[String]) -> bool {
    text.split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .any(|word| forms.iter().any(|form| form == word))
}

/// Входы сценариев, чей ответ несёт признак: функции сценариев и MCP, видимые снаружи
/// сценария — `pub`, или `pub(crate)` в самом модуле сценария, а не в его подмодулях, — которые
/// возвращают такую форму и могут дать работу: берут контекст команды или заводят свою
/// отметку. Выводятся из типов, а не перечнем: вход, забывший штамп, не ускользнёт.
fn dispatch_entries(index: &SourceIndex, forms: &[String]) -> Vec<String> {
    scenario_entries(index, |function| {
        names_a_form(&normalize_tokens(&function.item.sig.output), forms)
    })
}

fn scenario_entries(
    index: &SourceIndex,
    carries_form: impl Fn(&IndexedFunction) -> bool,
) -> Vec<String> {
    let scenarios = path_of("crate::use_cases");
    let mcp = path_of("crate::mcp");
    let mut entries = index
        .functions
        .iter()
        .filter(|(_, function)| {
            function.module.starts_with(&scenarios) || function.module.starts_with(&mcp)
        })
        .filter(|(_, function)| match &function.item.vis {
            syn::Visibility::Public(_) => true,
            syn::Visibility::Restricted(restricted) => {
                restricted.path.is_ident("crate") && function.module.len() == 3
            }
            syn::Visibility::Inherited => false,
        })
        .filter(|(_, function)| carries_form(function))
        .filter(|(_, function)| {
            let inputs = normalize_tokens(&function.item.sig.inputs);
            inputs.contains("ExecutionContext")
                || DispatchUse::of(&function.item.block).for_command > 0
        })
        .map(|(path, _)| path.join("::"))
        .collect::<Vec<_>>();
    entries.sort();
    entries
}

/// Корень #312: сценарии решали признак сами, чаще всего постоянной `true` на всяком
/// отказе. Владелец теперь один — отметка работы команды: её ставит только платформа, а
/// значение признаку — только `stamp_dispatch` в хвосте входа сценария. Объявить шаг «не
/// работой» вне платформы не даёт компилятор: поля отметки и конструкторы без неё видны только
/// ей. Остальное держит страж и узнаёт ту же ошибку под другим именем: решённое по месту
/// значение в сценарии, MCP, домене или CLI, ключ ответа, собранный руками, составное
/// присваивание, признак или отметку в непрочитанном макросе, `stamp_work` мимо штампа,
/// отметку вне платформы, свою отметку, политику или контекст в сценарии, `spawn_managed` без
/// отметки и вход, возвращающий форму с признаком без штампа в хвосте.
#[test]
fn provider_dispatched_takes_its_value_only_from_the_work_mark() {
    let index = SourceIndex::of_src();
    let scenarios = path_of("crate::use_cases");
    let mcp = path_of("crate::mcp");
    let cli = path_of("crate::cli");
    let domain = path_of("crate::domain");
    let platform = path_of("crate::platform");
    let result = path_of("crate::use_cases::result");
    let context = path_of("crate::use_cases::context");
    let owners_of_command_work = [context.clone()];

    let mut violations = Vec::new();
    let mut stamping = Vec::new();
    for body in production_bodies(&index) {
        let site = format!("{}::{}", body.module.join("::"), body.context);
        let found = DispatchUse::of(body.block);
        let in_scenarios = body.module.starts_with(&scenarios) || body.module.starts_with(&mcp);
        let mut violation = |what: String| violations.push(format!("{site}: {what}"));
        if !found.decided.is_empty() {
            violation(format!("decides the flag: {:?}", found.decided));
        }
        if found.copies > 0 && in_scenarios {
            violation("copies another answer's flag".to_owned());
        }
        if found.copies > 0
            && !in_scenarios
            && !body.module.starts_with(&cli)
            && !body.module.starts_with(&domain)
        {
            violation("copies the flag outside the wire forms".to_owned());
        }
        if found.writes > 0 {
            violation("writes the flag through &mut or a compound assignment".to_owned());
        }
        if found.opaque_macros > 0 {
            violation("names the flag inside a macro the guard cannot read".to_owned());
        }
        if found.marks > 0 && !body.module.starts_with(&platform) {
            violation("marks the command's work outside the platform".to_owned());
        }
        if found.stamp_work > 0 && body.module != result {
            violation("stamps a form past stamp_dispatch".to_owned());
        }
        if found.for_command > 0 && !owners_of_command_work.contains(&body.module) {
            violation("creates its own work mark".to_owned());
        }
        if found.without_work > 0 && !body.module.starts_with(&platform) {
            violation("declares a step not to be the command's work".to_owned());
        }
        if found.policies > 0 && !body.module.starts_with(&platform) && body.module != context {
            violation("builds a process policy past the command's context".to_owned());
        }
        if found.contexts > 0 && body.module.starts_with(&scenarios) && body.module != context {
            violation("opens a second command context inside a scenario".to_owned());
        }
        if found.stamps > 0 {
            stamping.push(match &body.enclosing {
                Some(path) if body.owner.is_none() => path.join("::"),
                _ => site,
            });
        }
    }
    assert!(
        violations.is_empty(),
        "provider_dispatched must take its value only from the work mark:\n{}",
        violations.join("\n")
    );
    assert_eq!(
        dispatch_macros(&index),
        ["crate::use_cases::result::carries_dispatch!"],
        "only carries_dispatch! may name the flag in an item-level macro"
    );

    let entries = dispatch_entries(&index, &dispatch_forms(&index));
    stamping.sort();
    assert_eq!(
        stamping, entries,
        "the flag is stamped exactly at the entries whose answer carries it"
    );
    for entry in &entries {
        let function = &index.functions[&path_of(entry)].item;
        let found = DispatchUse::of(&function.block);
        let tail = match function.block.stmts.last() {
            Some(syn::Stmt::Expr(expr, None)) => Some(expr),
            _ => None,
        };
        assert!(
            (found.stamps, found.returns, found.tries) == (1, 0, 0)
                && tail.is_some_and(is_stamped_tail),
            "{entry} must leave through one exit, its tail, and stamp the work there"
        );
    }
}

/// Страж выше смотрит глазами этих поисков, поэтому они проверены на образце.
#[test]
fn the_dispatch_finder_sees_decisions_marks_and_exits() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::use_cases::result",
            "macro_rules! carries_dispatch { ($t:ty) => { impl C for $t { fn stamp_work(&mut self, w: &W) { self.provider_dispatched = w.given(); } } }; }\n\
             carries_dispatch!(crate::domain::sample::R, crate::domain::sample::Q);",
        ),
        (
            "crate::use_cases::sample",
            "type QFailure = UseCaseFailure<Q>;\n\
             pub fn decides(ok: bool) -> R { R { provider_dispatched: ok } }\n\
             pub fn shorthand(provider_dispatched: bool) -> R { R { provider_dispatched } }\n\
             pub fn copies(r: R) -> R { R { provider_dispatched: r.provider_dispatched } }\n\
             pub fn assigns(mut r: R) -> R { r.provider_dispatched = true; r }\n\
             pub fn honest(mut r: R) -> Q { r.provider_dispatched = Some(false); Q { provider_dispatched: false, other: None } }\n\
             pub fn compounds(mut r: R, ok: bool) { r.provider_dispatched |= ok; }\n\
             pub fn borrows(mut r: R) { let flag = &mut r.provider_dispatched; *flag = true; }\n\
             pub fn marks(work: &WorkGiven) { work.mark_work_given(); WorkGiven::mark_work_given(work); }\n\
             pub fn stamps_by_hand(r: &mut R, w: &WorkGiven) { r.stamp_work(w); CarriesDispatch::stamp_work(r, w); }\n\
             pub fn mints(w: Option<WorkGiven>) -> WorkGiven { w.unwrap_or_else(WorkGiven::for_command) }\n\
             pub fn builds(w: WorkGiven) -> P { ProcessExecutionPolicy::new(a, b, c, w) }\n\
             pub fn launches(r: &Runner, w: Option<&WorkGiven>) { r.spawn_managed(&q, Mode::Wait, None); ProcessRunner::spawn_managed(r, &q, Mode::Wait, w); }\n\
             pub fn launches_work(r: &Runner, c: &C) { r.spawn_managed(&q, Mode::Wait, Some(c.work())); }\n\
             pub fn opens() -> ExecutionContext { ExecutionContext::cli(C::X) }\n\
             pub fn logs(r: &R, x: bool) { debug!(\"{}\", r.provider_dispatched); format!(\"{provider_dispatched}\"); info!(r.provider_dispatched = x); assert!(matches!(r, R { provider_dispatched: true, .. })); }\n\
             pub fn hides(ok: bool) -> Vec<R> { vec![R { provider_dispatched: ok }] }\n\
             pub fn inserts(m: &mut Map) { m.insert(\"provider_dispatched\".into(), true.into()); }\n\
             pub fn reads_key(v: &Value) -> bool { v[\"provider_dispatched\"] == true }\n\
             pub fn writes_key(v: &mut Value) { v[\"provider_dispatched\"] = json!(true); }\n\
             pub fn debugs(mut r: R, ok: bool) { dbg!(r.provider_dispatched = ok); }\n\
             pub fn guards(mut r: R) -> bool { matches!(r, _ if { r.provider_dispatched = true; true }) }\n\
             pub fn keys() -> Value { json!({\"provider_dispatched\": true}) }\n\
             pub fn obscures(r: &R, w: &WorkGiven) { weird!(provider_dispatched => true); debug!(f = ?r.provider_dispatched); select! { x = w.mark_work_given() => {} } }\n\
             pub fn exits(c: &ExecutionContext) -> UseCaseResult<R> { stamp_dispatch(run(c), c.work()) }\n\
             pub fn maps(c: &M) -> Result<UseCaseResult<Q>, T> { let w = WorkGiven::for_command(); run(c).map(|o| stamp_dispatch(o, &w)) }\n\
             pub fn branches(c: &ExecutionContext, d: bool) -> UseCaseResult<R> { if d { stamp_dispatch(run(c), c.work()) } else { run(c) } }\n\
             pub fn forgets(c: &ExecutionContext) -> UseCaseResult<R> { run(c) }\n\
             pub(crate) fn aliased(c: &ExecutionContext) -> Result<X, QFailure> { run(c) }\n\
             pub fn plans(p: &Plan) -> Result<X, UseCaseFailure<R>> { plan(p) }",
        ),
        (
            "crate::use_cases::sample::helpers",
            "pub(crate) fn inner(c: &ExecutionContext) -> UseCaseResult<R> { run(c) }",
        ),
    ]);
    let found = |name: &str| {
        let function = &index.functions[&path_of(&format!("crate::use_cases::sample::{name}"))];
        DispatchUse::of(&function.item.block)
    };
    assert_eq!(found("decides").decided, ["ok"]);
    assert_eq!(found("shorthand").decided, ["provider_dispatched"]);
    assert_eq!(found("copies").copies, 1);
    assert_eq!(found("assigns").decided, ["true"]);
    let honest = found("honest");
    assert!(honest.decided.is_empty() && honest.copies == 0);
    assert_eq!(found("compounds").writes, 1);
    assert_eq!(found("borrows").writes, 1);
    assert_eq!(found("marks").marks, 2, "a method call and a full path");
    assert_eq!(
        found("stamps_by_hand").stamp_work,
        2,
        "a method call and a full path"
    );
    assert_eq!(found("mints").for_command, 1, "a path used as a value");
    assert_eq!(found("builds").policies, 1);
    assert_eq!(
        found("launches").without_work,
        2,
        "a None and a ledger that may be None"
    );
    assert_eq!(found("launches_work").without_work, 0);
    assert_eq!(found("opens").contexts, 1);
    let logs = found("logs");
    assert!(
        logs.decided.is_empty() && logs.copies == 0 && logs.opaque_macros == 0,
        "reads, log fields and patterns are not decisions"
    );
    assert_eq!(found("hides").decided, ["ok"]);
    assert_eq!(found("inserts").decided, ["\"provider_dispatched\""]);
    assert!(
        found("reads_key").decided.is_empty(),
        "a read by key is not a decision"
    );
    assert_eq!(found("writes_key").decided.len(), 1, "a write by key is");
    assert_eq!(found("debugs").decided, ["ok"], "dbg! is not a log field");
    assert_eq!(
        found("guards").decided,
        ["true"],
        "a matches! guard is code"
    );
    assert_eq!(found("keys").opaque_macros, 1, "a wire key built by hand");
    assert_eq!(
        found("obscures").opaque_macros,
        3,
        "an unreadable body may not name the flag or the work mark"
    );
    assert_eq!(
        dispatch_macros(&index),
        ["crate::use_cases::result::carries_dispatch!"]
    );

    let forms = dispatch_forms(&index);
    assert_eq!(forms, ["R", "Q", "QFailure"]);
    assert_eq!(
        dispatch_entries(&index, &forms),
        [
            "crate::use_cases::sample::aliased",
            "crate::use_cases::sample::branches",
            "crate::use_cases::sample::exits",
            "crate::use_cases::sample::forgets",
            "crate::use_cases::sample::maps",
        ],
        "an entry is found by its answer, even through an alias, and by its context; \
         the plan without a context and a submodule helper are not entries"
    );
    let tail = |name: &str| {
        let function = &index.functions[&path_of(&format!("crate::use_cases::sample::{name}"))];
        match function.item.block.stmts.last() {
            Some(syn::Stmt::Expr(expr, None)) => is_stamped_tail(expr),
            _ => false,
        }
    };
    assert!(tail("exits") && tail("maps"));
    assert!(!tail("branches") && !tail("forgets") && !tail("aliased"));
}

/// Где код может объявить шаг «не работой»: поле с отметкой, которой может не быть,
/// функция, которая такую отметку берёт или собирает `work: None`, и метод трейта с такой
/// отметкой. Для каждого — место и видимость.
fn work_opt_outs(index: &SourceIndex) -> Vec<(String, String)> {
    fn may_skip(tokens: &str) -> bool {
        tokens.contains("Option<WorkGiven>") || tokens.contains("Option<&WorkGiven>")
    }
    fn scope(visibility: &syn::Visibility) -> String {
        match visibility {
            syn::Visibility::Public(_) => "pub".to_owned(),
            syn::Visibility::Inherited => "private".to_owned(),
            syn::Visibility::Restricted(restricted) => normalize_tokens(&restricted.path),
        }
    }
    /// `work: None` в литерале структуры.
    struct BuildsWithoutWork(bool);
    impl<'ast> syn::visit::Visit<'ast> for BuildsWithoutWork {
        fn visit_field_value(&mut self, node: &'ast syn::FieldValue) {
            if matches!(&node.member, syn::Member::Named(name) if name == "work")
                && is_none(&node.expr)
            {
                self.0 = true;
            }
            syn::visit::visit_field_value(self, node);
        }
    }
    fn builds_without_work(block: &syn::Block) -> bool {
        let mut finder = BuildsWithoutWork(false);
        syn::visit::Visit::visit_block(&mut finder, block);
        finder.0
    }
    fn walk(module: &[String], items: &[syn::Item], found: &mut Vec<(String, String)>) {
        let at = |name: &str| format!("{}::{name}", module.join("::"));
        for item in items.iter().filter(|item| !item_has_cfg_test(item)) {
            match item {
                syn::Item::Struct(item) => {
                    for field in &item.fields {
                        let named = field.ident.as_ref().is_some_and(|name| name == "work");
                        if named && may_skip(&normalize_tokens(&field.ty)) {
                            found.push((at(&format!("{}.work", item.ident)), scope(&field.vis)));
                        }
                    }
                }
                syn::Item::Fn(item)
                    if may_skip(&normalize_tokens(&item.sig.inputs))
                        || builds_without_work(&item.block) =>
                {
                    found.push((at(&item.sig.ident.to_string()), scope(&item.vis)));
                }
                syn::Item::Impl(item) if item.trait_.is_none() => {
                    let owner = normalize_tokens(item.self_ty.as_ref());
                    for member in &item.items {
                        if let syn::ImplItem::Fn(method) = member {
                            if has_cfg_test(&method.attrs) {
                                continue;
                            }
                            if may_skip(&normalize_tokens(&method.sig.inputs))
                                || builds_without_work(&method.block)
                            {
                                found.push((
                                    at(&format!("{owner}::{}", method.sig.ident)),
                                    scope(&method.vis),
                                ));
                            }
                        }
                    }
                }
                syn::Item::Trait(item) => {
                    for member in &item.items {
                        if let syn::TraitItem::Fn(method) = member {
                            if may_skip(&normalize_tokens(&method.sig.inputs)) {
                                found.push((
                                    at(&format!("{}::{}", item.ident, method.sig.ident)),
                                    scope(&item.vis),
                                ));
                            }
                        }
                    }
                }
                syn::Item::Mod(item) => {
                    if let Some((_, nested)) = &item.content {
                        let inner = [module, &[item.ident.to_string()]].concat();
                        walk(&inner, nested, found);
                    }
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    for unit in &index.units {
        walk(&unit.module, &unit.syntax.items, &mut found);
    }
    found.sort();
    found
}

/// Шаг, который не работа команды, объявляет только платформа: поле отметки, конструктор
/// без неё и доставка без неё видны лишь внутри `crate::platform`. Это держит компилятор —
/// а этот страж держит саму видимость: расширь её ради удобства двойника, и `p.work = None`
/// в сценарии снова скомпилируется. Единственное открытое место — `spawn_managed`, чьи вызовы
/// вне платформы страж признака требует с `Some(..)`.
#[test]
fn a_step_may_skip_the_work_mark_only_inside_the_platform() {
    let index = SourceIndex::of_src();
    let found = work_opt_outs(&index);
    let known = [
        "crate::platform::agent::WaitPolicy.work",
        "crate::platform::edt_session::EdtSessionRequest.work",
        "crate::platform::process::ProcessExecutionPolicy.work",
    ];
    for site in known {
        assert!(
            found.iter().any(|(at, _)| at == site),
            "the finder no longer sees {site}: {found:?}"
        );
    }
    let open = found
        .iter()
        .filter(|(at, scope)| {
            let inside = at.starts_with("crate::platform::");
            let hidden = matches!(
                scope.as_str(),
                "private" | "crate::platform" | "super" | "self"
            );
            let held_by_the_dispatch_guard =
                at == "crate::platform::process::ProcessRunner::spawn_managed";
            let allowed = (inside && hidden) || held_by_the_dispatch_guard;
            !allowed
        })
        .collect::<Vec<_>>();
    assert!(
        open.is_empty(),
        "a step may be declared not to be the command's work only inside the platform: {open:?}"
    );
}

/// Варианты отмены. Назвать их вне платформы и владельца значило бы решить «отменено» в
/// обход классификатора — и потерять, получил ли исполнитель работу.
const CANCEL_VARIANTS: &[&str] = &[
    "crate::platform::process::ProcessError::Cancelled",
    "crate::platform::agent::AgentError::Cancelled",
    "crate::platform::download::DownloadError::Cancelled",
    "crate::platform::interactive::InteractiveProcessError::CommandCancelled",
    "crate::platform::edt_session::EdtSessionError::QueuedCancelled",
    "crate::platform::edt_session::EdtSessionError::RunningCancelled",
    "crate::support::error::AppError::Cancelled",
];

/// Чтение сигнала отмены в обход безопасной точки.
const SIGNAL_READS: &[&str] = &["is_cancelled", "cancelled", "interruption"];

/// Кто называет варианты отмены: платформа их строит, владельцы классифицируют —
/// `support::error` узнаёт отмену в любой обёртке, `use_cases::result` отдаёт её роду
/// отказа, `use_cases::interruption` строит отмену безопасной точки.
fn may_name_cancel_variants(module: &[String]) -> bool {
    module.starts_with(&path_of("crate::platform"))
        || module == path_of("crate::support::error").as_slice()
        || module == path_of("crate::use_cases::result").as_slice()
        || module == path_of("crate::use_cases::interruption").as_slice()
}

/// Кто читает сигнал сам: платформа, контекст команды, безопасные точки и допуск вызова MCP.
fn may_read_the_signal(module: &[String]) -> bool {
    module.starts_with(&path_of("crate::platform"))
        || module == path_of("crate::use_cases::context").as_slice()
        || module == path_of("crate::use_cases::interruption").as_slice()
        || module == path_of("crate::mcp::server").as_slice()
}

/// Места производственного кода, где отмену решают в обход владельца.
fn cancellation_bypasses(index: &SourceIndex) -> Vec<String> {
    struct Scan<'a, 'b> {
        index: &'a SourceIndex,
        body: &'a Body<'b>,
        local_uses: std::collections::HashMap<String, Vec<String>>,
        found: Vec<String>,
    }

    impl Scan<'_, '_> {
        fn note(&mut self, what: impl std::fmt::Display) {
            self.found.push(format!(
                "{} ({}): {what}",
                self.body.unit.file.display(),
                self.body.context
            ));
        }

        /// Тело макроса проверяется по словам: `Тип::Вариант` и `.метод(`, как бы его ни
        /// разбирал сам макрос.
        fn scan_tokens(&mut self, tokens: &impl quote::ToTokens) {
            let flat = flat_tokens(tokens);
            for window in flat.windows(4) {
                if let [Tok::Ident(owner), Tok::Punct(':'), Tok::Punct(':'), Tok::Ident(variant)] =
                    window
                {
                    let named = format!("{owner}::{variant}");
                    if !may_name_cancel_variants(&self.body.module)
                        && CANCEL_VARIANTS
                            .iter()
                            .any(|full| full.ends_with(&format!("::{named}")))
                    {
                        self.note(format!("names {named} in a macro"));
                    }
                }
            }
            for window in flat.windows(3) {
                if let [Tok::Punct('.'), Tok::Ident(method), Tok::Group { empty: true }] = window {
                    if !may_read_the_signal(&self.body.module)
                        && SIGNAL_READS.contains(&method.as_str())
                    {
                        self.note(format!("reads the signal with .{method}() in a macro"));
                    }
                }
            }
        }
    }

    /// Слова тела макроса подряд: группа отмечена и раскрыта сразу за отметкой.
    enum Tok {
        Ident(String),
        Punct(char),
        Group { empty: bool },
        Other,
    }

    fn flat_tokens(tokens: &impl quote::ToTokens) -> Vec<Tok> {
        fn walk(mut cursor: syn::buffer::Cursor<'_>, out: &mut Vec<Tok>) {
            while !cursor.eof() {
                if let Some((ident, next)) = cursor.ident() {
                    out.push(Tok::Ident(ident.to_string()));
                    cursor = next;
                } else if let Some((punct, next)) = cursor.punct() {
                    out.push(Tok::Punct(punct.as_char()));
                    cursor = next;
                } else if let Some((inside, _, _, next)) = cursor.any_group() {
                    out.push(Tok::Group {
                        empty: inside.eof(),
                    });
                    walk(inside, out);
                    cursor = next;
                } else if let Some((_, next)) = cursor.token_tree() {
                    out.push(Tok::Other);
                    cursor = next;
                } else {
                    break;
                }
            }
        }
        let buffer = syn::buffer::TokenBuffer::new2(tokens.to_token_stream());
        let mut out = Vec::new();
        walk(buffer.begin(), &mut out);
        out
    }

    impl<'ast> syn::visit::Visit<'ast> for Scan<'_, '_> {
        fn visit_path(&mut self, node: &'ast syn::Path) {
            if !may_name_cancel_variants(&self.body.module) {
                let resolved = self
                    .index
                    .resolve(&self.body.module, &self.local_uses, node)
                    .into_iter();
                // Одно имя из звёздочного `use` — `use ProcessError::*` и затем `Cancelled`.
                let through_globs = if node.segments.len() == 1 {
                    let name = node.segments[0].ident.to_string();
                    self.body
                        .globs
                        .iter()
                        .map(|glob| [glob.as_slice(), std::slice::from_ref(&name)].concat())
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                for path in resolved.chain(through_globs) {
                    let joined = path.join("::");
                    if CANCEL_VARIANTS.contains(&joined.as_str()) {
                        self.note(format!("names {joined}"));
                    }
                }
            }
            syn::visit::visit_path(self, node);
        }

        /// Чтение сигнала вызовом по пути — `CancellationToken::is_cancelled(&token)` — и род
        /// отмены, собранный в обход классификатора: `UseCaseErrorKind::Cancelled(..)`.
        fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
            if let syn::Expr::Path(function) = node.func.as_ref() {
                let builds_the_kind = self
                    .index
                    .resolve(&self.body.module, &self.local_uses, &function.path)
                    .is_some_and(|path| {
                        path.join("::") == "crate::use_cases::result::UseCaseErrorKind::Cancelled"
                    });
                if builds_the_kind && !may_name_cancel_variants(&self.body.module) {
                    self.note("builds UseCaseErrorKind::Cancelled around the classifier");
                }
                let last = function
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                if function.path.segments.len() > 1
                    && node.args.len() == 1
                    && SIGNAL_READS.contains(&last.as_str())
                    && !may_read_the_signal(&self.body.module)
                {
                    self.note(format!("reads the signal with ::{last}(..)"));
                }
            }
            syn::visit::visit_expr_call(self, node);
        }

        fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
            let method = node.method.to_string();
            if node.args.is_empty()
                && SIGNAL_READS.contains(&method.as_str())
                && !may_read_the_signal(&self.body.module)
            {
                self.note(format!("reads the signal with .{method}()"));
            }
            syn::visit::visit_expr_method_call(self, node);
        }

        fn visit_macro(&mut self, node: &'ast syn::Macro) {
            self.scan_tokens(&node.tokens);
        }
    }

    let mut found = Vec::new();
    for body in production_bodies(index) {
        let mut scan = Scan {
            index,
            body: &body,
            local_uses: body.local_uses(index),
            found: Vec::new(),
        };
        syn::visit::Visit::visit_block(&mut scan, body.block);
        found.extend(scan.found);
    }
    found.sort();
    found.dedup();
    found
}

/// Отмену и её место решает один владелец — `AppError::cancellation()`, а безопасные
/// точки — `src/use_cases/interruption.rs` (#308). Корень прежней ошибки: команды решали
/// «отменено» по сигналу или тексту, а не по ошибке, и отмена становилась отказом
/// выполнения, а снятый процесс — отказом платформы. Страж ловит возвращение под любым
/// именем: вне платформы и владельцев производственный код не называет вариантов отмены —
/// ни в выражении, ни в образце, ни в макросе — и не читает сигнал сам.
///
/// Чего страж не видит: ошибку платформы, превращённую в текст, —
/// `AppError::Runtime(format!("…{error}"))` теряет отмену так же, как её теряли
/// `tools download` и ожидание `launch` до #308, — а ещё переименованный тип внутри макроса
/// и код вне тел функций. Это ловит разбор: ошибку, которая может нести отмену, в текст не
/// превращают, а оборачивают `with_context`.
#[test]
fn a_cancellation_is_classified_only_by_its_owner() {
    let bypasses = cancellation_bypasses(&SourceIndex::of_src());
    assert!(
        bypasses.is_empty(),
        "a cancellation is decided around its owner; classify it with `AppError::cancellation()` \
         and notice a safe point through `crate::use_cases::interruption`:\n{}",
        bypasses.join("\n")
    );
}

/// Страж видит обход в каждом виде, в каком он уже бывал, и не видит законных мест.
#[test]
fn the_cancellation_guard_sees_every_bypass() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::use_cases::sample",
            "use crate::platform::process::ProcessError;\n\
             use crate::platform::ibcmd::IbcmdError;\n\
             use crate::support::error::AppError;\n\
             use crate::use_cases::result::UseCaseErrorKind;\n\
             fn by_pattern(error: ProcessError) -> bool {\n\
                 match error { ProcessError::Cancelled { .. } => true, _ => false }\n\
             }\n\
             fn by_macro(error: &IbcmdError) -> bool {\n\
                 matches!(error, IbcmdError::Spawn(ProcessError::Cancelled { .. }))\n\
             }\n\
             fn by_signal(context: &ExecutionContext) -> bool {\n\
                 context.cancellation().is_cancelled()\n\
             }\n\
             fn by_interruption(context: &ExecutionContext) -> bool {\n\
                 context.interruption().is_some()\n\
             }\n\
             fn by_hand() -> AppError {\n\
                 AppError::Cancelled { message: String::new(), at: todo!() }\n\
             }\n\
             fn by_classifier(error: &AppError) -> bool {\n\
                 error.cancellation().is_some()\n\
             }\n\
             fn by_path_call(token: &CancellationToken) -> bool {\n\
                 CancellationToken::is_cancelled(token)\n\
             }\n\
             fn by_kind(at: CancelledAt) -> UseCaseError {\n\
                 UseCaseError::new(UseCaseErrorKind::Cancelled(at), String::new())\n\
             }\n\
             fn by_reading_the_kind(error: &UseCaseError) -> bool {\n\
                 matches!(error.kind(), UseCaseErrorKind::Cancelled(_))\n\
             }",
        ),
        (
            "crate::use_cases::globbed",
            "use crate::platform::process::ProcessError::*;\n\
             fn by_glob(error: crate::platform::process::ProcessError) -> bool {\n\
                 match error { Cancelled { .. } => true, _ => false }\n\
             }",
        ),
        (
            "crate::platform::process",
            "pub enum ProcessError { Cancelled { cmd: String, delivered: bool } }\n\
             fn refuse(policy: &Policy) -> Result<(), ProcessError> {\n\
                 if policy.cancellation.is_cancelled() {\n\
                     return Err(ProcessError::Cancelled { cmd: String::new(), delivered: false });\n\
                 }\n\
                 Ok(())\n\
             }",
        ),
        (
            "crate::support::error",
            "pub enum AppError { Cancelled { message: String, at: CancelledAt } }\n\
             impl AppError {\n\
                 fn cancellation(&self) -> Option<CancelledAt> {\n\
                     match self { Self::Cancelled { at, .. } => Some(*at) }\n\
                 }\n\
             }",
        ),
    ]);

    let found = cancellation_bypasses(&index);

    for (context, what) in [
        (
            "by_pattern",
            "crate::platform::process::ProcessError::Cancelled",
        ),
        ("by_macro", "ProcessError::Cancelled in a macro"),
        ("by_signal", ".is_cancelled()"),
        ("by_interruption", ".interruption()"),
        ("by_hand", "crate::support::error::AppError::Cancelled"),
        ("by_path_call", "::is_cancelled(..)"),
        ("by_kind", "builds UseCaseErrorKind::Cancelled"),
        (
            "by_glob",
            "crate::platform::process::ProcessError::Cancelled",
        ),
    ] {
        assert!(
            found
                .iter()
                .any(|line| line.contains(&format!("({context})")) && line.contains(what)),
            "the guard misses {context}: {found:?}"
        );
    }
    assert!(
        !found.iter().any(|line| line.contains("by_classifier")
            || line.contains("by_reading_the_kind")
            || line.contains("refuse")
            || line.contains("AppError::cancellation")),
        "the guard flags a legitimate place: {found:?}"
    );
}

/// Хвосты путей, по которым страж узнаёт остановку отменой: запись `cancelled` и ошибку.
const CANCELLED_RECORD: &[&str] = &["ExecutionInterruptionKind", "Cancelled"];
const EXECUTION_ERROR_NEW: &[&str] = &["ExecutionError", "new"];
const CANCELLED_ERROR_CODE: &str = "CANCELLED_ERROR_CODE";

fn path_ends_with(path: &[String], tail: &[&str]) -> bool {
    path.len() >= tail.len()
        && path[path.len() - tail.len()..]
            .iter()
            .zip(tail)
            .all(|(segment, expected)| segment == expected)
}

/// Код ошибки — `"cancelled"` или константа владельца, как бы его ни превращали в строку:
/// `.to_owned()`, `.into()`, `String::from(..)`, ссылка, скобки.
fn is_cancelled_code(expr: &syn::Expr) -> bool {
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(literal),
            ..
        }) => literal.value() == "cancelled",
        syn::Expr::Path(path) => path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == CANCELLED_ERROR_CODE),
        syn::Expr::MethodCall(call) => is_cancelled_code(&call.receiver),
        syn::Expr::Call(call) => call.args.first().is_some_and(is_cancelled_code),
        syn::Expr::Reference(reference) => is_cancelled_code(&reference.expr),
        syn::Expr::Paren(paren) => is_cancelled_code(&paren.expr),
        syn::Expr::Group(group) => is_cancelled_code(&group.expr),
        _ => false,
    }
}

/// Места производственного кода вне `use_cases::interruption`, где остановку отменой
/// записывают в итог исполнения в обход владельца: строят запись
/// `ExecutionInterruptionKind::Cancelled` или ошибку с кодом `cancelled`. Образец — чтение
/// записи в `match` или `matches!` — не построение и не считается.
fn cancellation_stop_bypasses(index: &SourceIndex) -> Vec<String> {
    struct Scan<'a, 'b> {
        index: &'a SourceIndex,
        body: &'a Body<'b>,
        local_uses: std::collections::HashMap<String, Vec<String>>,
        found: Vec<String>,
    }

    impl Scan<'_, '_> {
        fn note(&mut self, what: impl std::fmt::Display) {
            self.found.push(format!(
                "{} ({}): {what}",
                self.body.unit.file.display(),
                self.body.context
            ));
        }

        /// Полные пути выражения: через `use`, `Self` и звёздочки модуля; неразрешённый —
        /// как написан.
        fn paths(&self, path: &syn::Path) -> Vec<Vec<String>> {
            let written = path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>();
            let mut paths = vec![self
                .index
                .resolve(&self.body.module, &self.local_uses, path)
                .unwrap_or_else(|| written.clone())];
            if let [name] = written.as_slice() {
                paths.extend(
                    self.body
                        .globs
                        .iter()
                        .map(|glob| [glob.as_slice(), std::slice::from_ref(name)].concat()),
                );
            }
            paths
        }

        fn names(&self, path: &syn::Path, tail: &[&str]) -> bool {
            self.paths(path)
                .iter()
                .any(|full| path_ends_with(full, tail))
        }

        /// Тело макроса, которое не разбирается как выражения, проверяется по словам.
        fn scan_tokens(&mut self, tokens: &impl std::fmt::Display) {
            let text = tokens.to_string().replace(' ', "");
            if text.contains("ExecutionInterruptionKind::Cancelled") {
                self.note("builds ExecutionInterruptionKind::Cancelled in a macro");
            }
            if text.contains(CANCELLED_ERROR_CODE) {
                self.note("names CANCELLED_ERROR_CODE in a macro");
            }
        }
    }

    impl<'ast> syn::visit::Visit<'ast> for Scan<'_, '_> {
        /// Образец читает запись, а не строит её.
        fn visit_pat(&mut self, _node: &'ast syn::Pat) {}

        fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
            if self.names(&node.path, CANCELLED_RECORD) {
                self.note("builds ExecutionInterruptionKind::Cancelled");
            }
            syn::visit::visit_expr_path(self, node);
        }

        fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
            if let syn::Expr::Path(function) = node.func.as_ref() {
                if self.names(&function.path, EXECUTION_ERROR_NEW)
                    && node.args.first().is_some_and(is_cancelled_code)
                {
                    self.note("builds an ExecutionError with the cancelled code");
                }
            }
            syn::visit::visit_expr_call(self, node);
        }

        fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
            let builds_the_error = self.names(&node.path, &EXECUTION_ERROR_NEW[..1])
                && node.fields.iter().any(|field| {
                    matches!(&field.member, syn::Member::Named(name) if name == "code")
                        && is_cancelled_code(&field.expr)
                });
            if builds_the_error {
                self.note("builds an ExecutionError with the cancelled code");
            }
            syn::visit::visit_expr_struct(self, node);
        }

        /// `matches!` — образец; тело прочих макросов — выражения через запятую, а что так
        /// не разбирается, проверяется по словам.
        fn visit_macro(&mut self, node: &'ast syn::Macro) {
            if node
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "matches")
            {
                return;
            }
            let parsed = node.parse_body_with(
                syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
            );
            match parsed {
                Ok(exprs) => {
                    for expr in &exprs {
                        syn::visit::Visit::visit_expr(self, expr);
                    }
                }
                Err(_) => self.scan_tokens(&node.tokens),
            }
        }
    }

    let owner = path_of("crate::use_cases::interruption");
    let mut found = Vec::new();
    for body in production_bodies(index) {
        if body.module == owner {
            continue;
        }
        let mut scan = Scan {
            index,
            body: &body,
            local_uses: body.local_uses(index),
            found: Vec::new(),
        };
        syn::visit::Visit::visit_block(&mut scan, body.block);
        found.extend(scan.found);
    }
    found.sort();
    found.dedup();
    found
}

/// Остановку отменой в итоге исполнения ставит один владелец —
/// `use_cases::interruption::record_cancellation` (#319). Корень прежней ошибки: формы
/// собирали статус `cancelled` и запись о прерывании каждая сама, и одни забывали ошибку
/// `cancelled`, а другие писали свой код. Страж ловит возвращение под любым именем: вне
/// владельца производственный код не строит запись `ExecutionInterruptionKind::Cancelled` и
/// ошибку с кодом `cancelled` — ни литералом, ни константой, ни в макросе. Отложенную отмену
/// пишет тот же модуль, истёкший срок — `timed_out_record`.
///
/// Чего страж не видит: код, пришедший в `ExecutionError::new` через переменную или
/// функцию, — как `UseCaseErrorKind::execution_step_code`, — поэтому такой разбор сначала отдаёт
/// отмену владельцу.
#[test]
fn a_cancellation_stop_is_recorded_only_by_its_owner() {
    let bypasses = cancellation_stop_bypasses(&SourceIndex::of_src());
    assert!(
        bypasses.is_empty(),
        "a cancellation stop is recorded around its owner; call \
         `crate::use_cases::interruption::record_cancellation` (or `cancelled_outcome`, \
         `SafePointCancel::record_into`):\n{}",
        bypasses.join("\n")
    );
}

/// Страж видит построение в каждом виде и не видит чтения, чужого кода, владельца и тестов.
#[test]
fn the_cancellation_stop_guard_sees_every_bypass() {
    let index = SourceIndex::from_sources(&[
        (
            "crate::use_cases::sample",
            "use crate::domain::execution::{\n\
                 ExecutionError, ExecutionInterruptionDetails, ExecutionInterruptionKind,\n\
             };\n\
             use crate::use_cases::interruption::CANCELLED_ERROR_CODE;\n\
             fn by_record() -> ExecutionInterruptionDetails {\n\
                 ExecutionInterruptionDetails::new(ExecutionInterruptionKind::Cancelled, false)\n\
             }\n\
             fn by_qualified() -> ExecutionInterruptionKind {\n\
                 crate::domain::execution::ExecutionInterruptionKind::Cancelled\n\
             }\n\
             fn by_literal(message: String) -> ExecutionError {\n\
                 ExecutionError::new(\"cancelled\", message)\n\
             }\n\
             fn by_constant(message: String) -> ExecutionError {\n\
                 ExecutionError::new(CANCELLED_ERROR_CODE, message)\n\
             }\n\
             fn by_owned(message: String) -> ExecutionError {\n\
                 ExecutionError::new(\"cancelled\".to_owned(), message)\n\
             }\n\
             fn by_struct(message: String) -> ExecutionError {\n\
                 ExecutionError { code: \"cancelled\".into(), message, details: Vec::new(), \
                     artifact: None, retryable: false }\n\
             }\n\
             fn in_macro() -> Vec<ExecutionInterruptionDetails> {\n\
                 vec![ExecutionInterruptionDetails::new(ExecutionInterruptionKind::Cancelled, false)]\n\
             }\n\
             fn in_macro_error(message: String) -> Vec<ExecutionError> {\n\
                 vec![ExecutionError::new(CANCELLED_ERROR_CODE, message)]\n\
             }\n\
             fn by_reading(kind: ExecutionInterruptionKind) -> &'static str {\n\
                 match kind { ExecutionInterruptionKind::Cancelled => \"cancelled\", _ => \"other\" }\n\
             }\n\
             fn by_matching(kind: ExecutionInterruptionKind) -> bool {\n\
                 matches!(kind, ExecutionInterruptionKind::Cancelled)\n\
             }\n\
             fn by_other_code(message: String) -> ExecutionError {\n\
                 ExecutionError::new(\"timed_out\", message)\n\
             }\n\
             fn by_timeout() -> ExecutionInterruptionKind {\n\
                 ExecutionInterruptionKind::TimedOut\n\
             }\n\
             fn by_code_name() -> &'static str {\n\
                 CANCELLED_ERROR_CODE\n\
             }\n\
             #[cfg(test)]\n\
             mod tests {\n\
                 fn in_a_test(message: String) -> ExecutionError {\n\
                     ExecutionError::new(\"cancelled\", message)\n\
                 }\n\
             }",
        ),
        (
            "crate::use_cases::globbed",
            "use crate::domain::execution::ExecutionInterruptionKind::*;\n\
             fn by_glob() -> crate::domain::execution::ExecutionInterruptionKind {\n\
                 Cancelled\n\
             }",
        ),
        (
            "crate::use_cases::interruption",
            "use crate::domain::execution::{ExecutionError, ExecutionInterruptionKind};\n\
             pub(crate) const CANCELLED_ERROR_CODE: &str = \"cancelled\";\n\
             fn the_owner(message: String) -> (ExecutionError, ExecutionInterruptionKind) {\n\
                 (ExecutionError::new(CANCELLED_ERROR_CODE, message), \
                  ExecutionInterruptionKind::Cancelled)\n\
             }",
        ),
    ]);

    let found = cancellation_stop_bypasses(&index);

    for (context, what) in [
        ("by_record", "builds ExecutionInterruptionKind::Cancelled"),
        (
            "by_qualified",
            "builds ExecutionInterruptionKind::Cancelled",
        ),
        ("by_literal", "the cancelled code"),
        ("by_constant", "the cancelled code"),
        ("by_owned", "the cancelled code"),
        ("by_struct", "the cancelled code"),
        ("in_macro", "builds ExecutionInterruptionKind::Cancelled"),
        ("in_macro_error", "the cancelled code"),
        ("by_glob", "builds ExecutionInterruptionKind::Cancelled"),
    ] {
        assert!(
            found
                .iter()
                .any(|line| line.contains(&format!("({context})")) && line.contains(what)),
            "the guard misses {context}: {found:?}"
        );
    }
    for legitimate in [
        "by_reading",
        "by_matching",
        "by_other_code",
        "by_timeout",
        "by_code_name",
        "in_a_test",
        "the_owner",
    ] {
        assert!(
            !found
                .iter()
                .any(|line| line.contains(&format!("({legitimate})"))),
            "the guard flags a legitimate place {legitimate}: {found:?}"
        );
    }
}

/// Функции production-кода, где путь разрешён вручную: проверка `is_absolute()` или
/// `is_relative()` и следом `.join(` в той же функции. Пары — файл и имя функции (у метода
/// — его имя); на вход — файлы и их production-токены.
fn hand_resolved_paths<'a>(
    sources: impl IntoIterator<Item = (String, &'a str)>,
) -> Vec<(String, String)> {
    static HAND_RESOLUTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\.is_(?:absolute|relative)\(\)[^\n]*?\.join\(").expect("regex")
    });
    static ITEM_NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"fn([A-Za-z_]\w*)[<(]").expect("regex"));
    sources
        .into_iter()
        .flat_map(|(file, tokens)| {
            tokens
                .lines()
                .filter(|item| HAND_RESOLUTION.is_match(item))
                .map(move |item| {
                    let name = ITEM_NAME
                        .captures(item)
                        .map(|captures| captures[1].to_owned())
                        .unwrap_or_default();
                    (file.clone(), name)
                })
        })
        .collect()
}

/// Путь из настроек разрешается одним правилом — `support::path::resolve_from` (#4).
///
/// Корень проблемы: «абсолютный оставить, относительный присоединить к базе» было написано
/// заново в каждом модуле, который брал путь, и голое `join` оставляло в argv `ibcmd` путь
/// вида `E:\proj\./src/cf`. Признак повтора — сама форма, а не имена: проверка
/// `is_absolute()` или `is_relative()` и следом `.join(` в той же функции production-кода.
/// Найденное место переводится на `resolve_from` или попадает в список ниже с причиной;
/// запись списка, чья функция формы больше не содержит, — ошибка: список не копит
/// разрешений впрок.
#[test]
fn config_paths_are_resolved_only_by_their_owner() {
    /// Файл и функция (у метода — его имя), где форма оставлена намеренно, и почему.
    const ALLOWED: &[(&str, &str, &str)] = &[];
    let owner = repo_path("src/support/path.rs");
    let sources = collect_rust_files(&repo_path("src"))
        .into_iter()
        .filter(|file| *file != owner)
        .map(|file| {
            let relative = file
                .strip_prefix(repo_path(""))
                .expect("source under the repository")
                .to_string_lossy()
                .replace('\\', "/");
            (relative, production_tokens(&file))
        })
        .collect::<Vec<_>>();
    let found = hand_resolved_paths(
        sources
            .iter()
            .map(|(file, tokens)| (file.clone(), tokens.as_str())),
    );

    let offenders = found
        .iter()
        .filter(|(file, name)| {
            !ALLOWED
                .iter()
                .any(|(path, item_name, _)| path == file && item_name == name)
        })
        .map(|(file, name)| format!("{file}: {name}"))
        .collect::<Vec<_>>();
    assert!(
        offenders.is_empty(),
        "these items keep an absolute path and join a relative one by hand instead of calling \
         support::path::resolve_from (or SourceSetConfig::root_in):\n{}",
        offenders.join("\n")
    );
    let stale = ALLOWED
        .iter()
        .filter(|(path, item_name, _)| {
            !found
                .iter()
                .any(|(file, name)| file == path && name == item_name)
        })
        .map(|(path, item_name, _)| format!("{path}: {item_name}"))
        .collect::<Vec<_>>();
    assert!(
        stale.is_empty(),
        "these allowlist entries name no hand resolution any more; remove them:\n{}",
        stale.join("\n")
    );
}

/// Страж ручного разрешения видит форму в каждом виде и не видит законных мест.
#[test]
fn the_config_path_guard_sees_every_hand_resolution() {
    let sample = production_tokens_of(
        "fn by_absolute(base: &Path, path: &Path) -> PathBuf {\n\
             if path.is_absolute() { path.to_path_buf() } else { base.join(path) }\n\
         }\n\
         fn by_relative(base: &Path, path: &Path) -> PathBuf {\n\
             if path.is_relative() { base.join(path) } else { path.to_path_buf() }\n\
         }\n\
         struct Paths;\n\
         impl Paths {\n\
             fn by_method(base: &Path, path: &Path) -> PathBuf {\n\
                 let joined = base.join(path);\n\
                 if path.is_absolute() { path.into() } else { base.join(path) }\n\
             }\n\
         }\n\
         fn by_owner(base: &Path, path: &Path) -> PathBuf {\n\
             crate::support::path::resolve_from(base, path)\n\
         }\n\
         fn only_checks(path: &Path) -> bool { path.is_absolute() }\n\
         fn only_joins(base: &Path) -> PathBuf { base.join(\"x\") }\n\
         #[cfg(test)]\n\
         mod tests {\n\
             fn in_tests(base: &Path, path: &Path) -> PathBuf {\n\
                 if path.is_absolute() { path.into() } else { base.join(path) }\n\
             }\n\
         }",
    );
    let found = hand_resolved_paths([("src/sample.rs".to_owned(), sample.as_str())])
        .into_iter()
        .map(|(_, name)| name)
        .collect::<Vec<_>>();
    assert_eq!(found, ["by_absolute", "by_relative", "by_method"]);
}

/// Раскладка выгрузки платформе не называется: она одна, и это платформенное умолчание.
///
/// `INV.PLATFORM.THE-RUNNER-NEVER-NAMES-A-DUMP-FORMAT`. Появившийся аргумент раскладки
/// означает либо вторую поддержанную раскладку, либо зависимость от того, что умолчание не
/// изменится, — оба случая решает владелец, а не правка аргументов.
#[test]
fn the_runner_never_names_a_dump_format() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let named: Vec<String> = collect_rust_files(&root)
        .into_iter()
        .flat_map(|file| {
            dump_format_arguments(&parse_rust_file(&file))
                .into_iter()
                .map(move |literal| format!("{}: {literal}", file.display()))
        })
        .collect();

    assert!(
        named.is_empty(),
        "the dump layout is not named to the platform; one layout is supported and it is the platform default:\n{}",
        named.join("\n")
    );
}

/// Страж видит ключ раскладки в любом написании и в строке команды агента, а прозу,
/// тесты и `--output-format` не трогает.
#[test]
fn the_dump_format_guard_sees_every_spelling() {
    let caught = |source: &str| {
        !dump_format_arguments(&syn::parse_file(source).expect("sample parses")).is_empty()
    };
    for bypass in [
        r#"fn f(a: &mut Vec<String>) { a.push("-Format".to_owned()); }"#,
        r#"fn f(a: &mut Vec<String>) { a.push("-format".to_owned()); }"#,
        r#"fn f(a: &mut Vec<String>) { a.push("--format".to_owned()); }"#,
        r#"fn f(d: &str) -> String { format!("config dump-config-to-files --dir={d} --format=plain") }"#,
        r#"fn f(a: &mut Vec<String>) { a.push("-FORMAT".into()); }"#,
        r##"fn f(d: &str) -> String { format!(r#"config "--format=plain" --dir={d}"#) }"##,
        r##"fn f() -> String { format!("{}", vec![r#"-Format"#]) }"##,
    ] {
        assert!(caught(bypass), "the guard must catch: {bypass}");
    }
    for allowed in [
        r#"/// We never pass `--format` or `-Format`.
fn f(a: &mut Vec<String>) { a.push("/DumpConfigToFiles".to_owned()); }"#,
        r#"fn f() -> &'static str { "agent --output-format=json" }"#,
        r#"fn f() -> &'static str { "Source-format and Designer-format differ" }"#,
        r#"fn f() -> &'static str { "check supports only format=DESIGNER" }"#,
        r#"#[cfg(test)] mod tests { fn f(a: &mut Vec<String>) { a.push("-Format".to_owned()); } }"#,
    ] {
        assert!(!caught(allowed), "the guard must allow: {allowed}");
    }
}

/// Строковые литералы рабочего кода, которые называют ключ раскладки (`-Format`,
/// `--format` в любом регистре) отдельным словом. Doc-комментарии и тесты не в счёт;
/// строки внутри макросов (`format!`) — в счёт: так собираются команды агента.
fn dump_format_arguments(file: &syn::File) -> Vec<String> {
    static KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(^|[\s\x22'=])--?format\b").expect("dump format key regex")
    });

    production_string_literals(file)
        .into_iter()
        .filter(|literal| {
            let cleaned = literal.to_lowercase().replace("--output-format", "");
            KEY.is_match(&cleaned)
        })
        .collect()
}

/// Строковые литералы рабочего кода: в выражениях, в аргументах макросов (`format!`) и
/// атрибутов (`#[error(…)]`, справка `clap`). Doc-комментарии и тесты не в счёт.
fn production_string_literals(file: &syn::File) -> Vec<String> {
    use quote::ToTokens;

    struct Literals(Vec<String>);
    impl<'ast> syn::visit::Visit<'ast> for Literals {
        fn visit_attribute(&mut self, attribute: &'ast syn::Attribute) {
            if !attribute.path().is_ident("doc") {
                let buffer = syn::buffer::TokenBuffer::new2(attribute.meta.to_token_stream());
                collect_cursor_strings(buffer.begin(), &mut self.0);
            }
        }
        fn visit_item(&mut self, item: &'ast syn::Item) {
            if !item_has_cfg_test(item) {
                syn::visit::visit_item(self, item);
            }
        }
        fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
            if !has_cfg_test(&function.attrs) {
                syn::visit::visit_impl_item_fn(self, function);
            }
        }
        fn visit_lit_str(&mut self, literal: &'ast syn::LitStr) {
            self.0.push(literal.value());
        }
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            // Аргументы макроса для syn — сырые токены: строковые литералы, сырые тоже,
            // достаются из них разбором, а не по тексту.
            let buffer = syn::buffer::TokenBuffer::new2(mac.tokens.clone());
            collect_cursor_strings(buffer.begin(), &mut self.0);
        }
    }

    fn collect_cursor_strings(mut cursor: syn::buffer::Cursor<'_>, out: &mut Vec<String>) {
        while !cursor.eof() {
            if let Some((literal, next)) = cursor.literal() {
                if let Ok(text) = syn::parse_str::<syn::LitStr>(&literal.to_string()) {
                    out.push(text.value());
                }
                cursor = next;
            } else if let Some((inside, _, _, next)) = cursor.any_group() {
                collect_cursor_strings(inside, out);
                cursor = next;
            } else if let Some((_, next)) = cursor.token_tree() {
                cursor = next;
            } else {
                break;
            }
        }
    }

    let mut literals = Literals(Vec::new());
    syn::visit::visit_file(&mut literals, file);
    literals.0
}

/// Совет без набора: `pull --force` или `push --full` сразу за именем команды. Выполненный
/// буквально, он бьёт в набор по умолчанию или во все наборы, а не в тот, о котором отказ.
fn bare_set_advice(file: &syn::File) -> Vec<String> {
    static BARE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bpull\s+--force\b|\bpush\s+--full\b").expect("bare advice regex")
    });
    production_string_literals(file)
        .into_iter()
        .filter(|literal| BARE.is_match(literal))
        .collect()
}

/// Тексты отказов и справки в `src/` не советуют голый `pull --force` или `push --full`.
///
/// `INV.USE-CASES.A-REFUSAL-ADVICE-REPEATS-THE-TARGET`. Корень: совет собирали из имени
/// команды, и набор пропадал. Владелец набора в совете — тот, кто его разрешил (отказ
/// сторожа берёт его из разрешённой цели, отказ чужой памяти — из контекста набора).
#[test]
fn no_production_text_advises_a_bare_pull_force_or_push_full() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let found: Vec<String> = collect_rust_files(&root)
        .into_iter()
        .flat_map(|file| {
            bare_set_advice(&parse_rust_file(&file))
                .into_iter()
                .map(move |literal| format!("{}: {literal}", file.display()))
        })
        .collect();

    assert!(
        found.is_empty(),
        "advice must name the source set (`pull <SET> --force`, `push <SET> --full`):\n{}",
        found.join("\n")
    );
}

/// Страж видит голый совет в выражении, в `format!`, в `#[error]` и в справке `clap`, а
/// совет с набором, doc-комментарии и тесты не трогает.
#[test]
fn the_bare_advice_guard_sees_every_place_a_message_is_written() {
    let caught = |source: &str| {
        !bare_set_advice(&syn::parse_file(source).expect("sample parses")).is_empty()
    };
    for bypass in [
        r#"fn f() -> &'static str { "run `pull --force` to record it" }"#,
        r#"fn f(s: &str) -> String { format!("{s}: run `push --full`") }"#,
        r#"fn f() -> String { format!("{}", "v8-runner pull --force") }"#,
        r#"#[derive(Error)] enum E { #[error("memory of '{set}' is foreign; run `pull --force`")] Foreign { set: String } }"#,
        r#"#[derive(Args)] #[command(after_help = "or run `push --full`")] struct A;"#,
        r##"fn f() -> String { format!(r#"run "pull --force""#) }"##,
    ] {
        assert!(caught(bypass), "the guard must catch: {bypass}");
    }
    for allowed in [
        r#"/// A bare `pull --force` loses the set.
fn f(set: &str) -> String { format!("run `pull {set} --force`") }"#,
        r#"fn f() -> &'static str { "`pull [SET] --force` replaces the set" }"#,
        r#"fn f() -> &'static str { "run `push main --full`" }"#,
        r#"#[cfg(test)] mod tests { fn f() -> &'static str { "`pull --force`" } }"#,
    ] {
        assert!(!caught(allowed), "the guard must allow: {allowed}");
    }
}

/// Корзины наборов по назначению — то, из чего собирают свой порядок обхода: арм `match`
/// по `SourceSetPurpose`, кладущий набор в отдельный список. Так был написан второй порядок
/// в `init_project`, рядом с `SourceSetInventory::ordered_source_sets`.
static PURPOSE_BUCKET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"SourceSetPurpose::[A-Za-z]+=>[A-Za-z_][A-Za-z0-9_]*\.push\(")
        .expect("purpose bucket pattern")
});

fn sorts_source_sets_into_purpose_buckets(production: &str) -> bool {
    PURPOSE_BUCKET.is_match(production)
}

/// Порядок наборов по назначению — основная конфигурация, расширения, внешние файлы —
/// решает `source_inventory::ordered_by_purpose`, и обходы без набора идут им: `pull --all`
/// и `download` — через `SourceSetInventory::configuration_packages`, `make` — через
/// `SourceSetInventory::ordered_source_sets`. Корень прежней проблемы — второй
/// порядок, собранный корзинами в другом сценарии; страж ловит такие корзины под любым
/// именем функции.
#[test]
fn the_order_of_source_sets_is_decided_in_one_place() {
    let owner = repo_path("src/use_cases/source_inventory.rs");
    let owner_tokens = production_tokens(&owner);
    assert!(
        owner_tokens.contains("fnconfiguration_packages(")
            && owner_tokens.contains("ordered_by_purpose(&self.config.source_sets)"),
        "the walk of configuration packages must go through ordered_by_purpose"
    );
    // Обходы без набора идут порядком инвентаря: `pull --all` и `download` — по пакетам
    // конфигурации, `make` — по всем наборам тем же порядком.
    for walk in [
        "src/use_cases/dump_config/all.rs",
        "src/use_cases/infobase_export/all.rs",
    ] {
        let tokens = production_tokens(&repo_path(walk));
        assert!(
            tokens.contains(".configuration_packages()")
                && !tokens.contains("ordered_source_sets("),
            "{walk} must walk the packages through SourceSetInventory::configuration_packages"
        );
    }
    let make = production_tokens(&repo_path("src/use_cases/artifacts/all.rs"));
    assert!(
        make.contains(".ordered_source_sets()") && !make.contains("source_sets_with_purpose("),
        "make without a set must walk the sets through SourceSetInventory::ordered_source_sets"
    );

    let offenders = collect_rust_files(&repo_path("src"))
        .into_iter()
        .filter(|file| *file != owner)
        .filter(|file| sorts_source_sets_into_purpose_buckets(&production_tokens(file)))
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>();
    assert!(
        offenders.is_empty(),
        "these modules order source-sets by purpose on their own instead of calling \
         source_inventory::ordered_by_purpose:\n{}",
        offenders.join("\n")
    );
}

/// Наборы с составом базы сопоставляет одно место —
/// `SourceSetInventory::installed_packages`, со сторожем #218 (`source_extension_name`), и
/// состав базы читает один читатель — `installed_extensions::read_installed_extensions`.
/// Корень прежней проблемы — второй сопоставитель в `download` без набора, который потерял
/// сторож и разошёлся с `pull --all`; страж ловит сверку имён из исходников и чтение состава
/// в обходе под любым именем функции.
#[test]
fn installed_extensions_are_matched_in_one_place() {
    let owner = repo_path("src/use_cases/source_inventory.rs");
    let reader = repo_path("src/use_cases/installed_extensions.rs");
    let definition = repo_path("src/use_cases/extension_identity.rs");
    for walk in [
        "src/use_cases/dump_config/all.rs",
        "src/use_cases/infobase_export/all.rs",
        "src/use_cases/apply.rs",
        "src/use_cases/reset.rs",
    ] {
        let tokens = production_tokens(&repo_path(walk));
        assert!(
            tokens.contains(".installed_packages(")
                && tokens.contains("installed_extensions::read_installed_extensions("),
            "{walk} must match through installed_packages and read through the shared reader"
        );
    }
    let offenders = collect_rust_files(&repo_path("src"))
        .into_iter()
        .filter(|file| *file != owner && *file != definition)
        .filter(|file| production_tokens(file).contains("source_extension_name("))
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>();
    assert!(
        offenders.is_empty(),
        "these modules match source-sets with the installed extensions on their own:\n{}",
        offenders.join("\n")
    );
    let readers = collect_rust_files(&repo_path("src/use_cases"))
        .into_iter()
        .filter(|file| *file != reader)
        .filter(|file| production_tokens(file).contains("dump_db_cfg_list_all_extensions("))
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>();
    assert!(
        readers.is_empty(),
        "these modules read the installed extensions on their own:\n{}",
        readers.join("\n")
    );
}

/// Откат непринятого делает один владелец — `reset::act`: точка безопасности, критическая
/// фаза и учёт отложенной отмены (#235). Корень, от которого он стережёт, — тот же, что у
/// применения (#210): копия записи в базу у каждого исполнителя расходится в защите от
/// отмены. Страж ловит вызов `/RollbackCfg` и `config reset` вне владельца под любым
/// именем функции в любом слое; сами команды строят `designer.rs` и `ibcmd.rs`.
#[test]
fn the_rollback_act_has_one_owner() {
    let allowed = [
        repo_path("src/use_cases/reset/act.rs"),
        repo_path("src/platform/designer.rs"),
        repo_path("src/platform/ibcmd.rs"),
    ];
    let offenders = collect_rust_files(&repo_path("src"))
        .into_iter()
        .filter(|file| !allowed.contains(file))
        .filter(|file| {
            let tokens = production_tokens(file);
            tokens.contains(".rollback_cfg(") || tokens.contains(".config_reset(")
        })
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>();
    assert!(
        offenders.is_empty(),
        "these modules roll the configuration back on their own instead of through reset::act:\n{}",
        offenders.join("\n")
    );
}

/// Страж видит корзины, как бы ни назывались функция и списки.
#[test]
fn the_purpose_bucket_finder_sees_a_second_order_under_another_name() {
    let second_order = production_tokens_of(
        "fn walk(config: &AppConfig) -> Vec<&SourceSetConfig> {\n    let (mut first, mut rest) = (Vec::new(), Vec::new());\n    for set in &config.source_sets {\n        match set.purpose {\n            SourceSetPurpose::Configuration => first.push(set),\n            _ => rest.push(set),\n        }\n    }\n    first.extend(rest);\n    first\n}\n",
    );
    assert!(sorts_source_sets_into_purpose_buckets(&second_order));
    let a_plain_match = production_tokens_of(
        "fn kind(purpose: SourceSetPurpose) -> u8 {\n    match purpose {\n        SourceSetPurpose::Configuration => 0,\n        _ => 1,\n    }\n}\n",
    );
    assert!(!sorts_source_sets_into_purpose_buckets(&a_plain_match));
}

/// Применение к конфигурации базы данных делает один владелец — `apply::act`: точка
/// безопасности, критическая фаза и учёт отложенной отмены у `push`, расширения-инструмента
/// и `apply` одни (#210). Прежняя проблема — по копии применения в каждом исполнителе
/// `push` и в расширении-инструменте; страж ловит новую копию под любым именем функции.
/// Исключения названы в `act.rs`: `upload` применяет в своей грамматике шагов, а
/// `infobase create` собирает ничью ещё базу.
#[test]
fn the_apply_act_has_one_owner() {
    let allowed = [
        repo_path("src/use_cases/apply/act.rs"),
        repo_path("src/use_cases/load_artifact.rs"),
        repo_path("src/use_cases/init_project.rs"),
    ];
    let offenders = collect_rust_files(&repo_path("src/use_cases"))
        .into_iter()
        .filter(|file| !allowed.contains(file))
        .filter(|file| {
            let tokens = production_tokens(file);
            tokens.contains(".update_db_cfg(")
                || tokens.contains(".config_apply(")
                || tokens.contains("configupdate-db-cfg")
        })
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>();
    assert!(
        offenders.is_empty(),
        "these modules apply the configuration on their own instead of through apply::act:\n{}",
        offenders.join("\n")
    );
}

/// Где в токенах [`production_tokens`] называется режим динамического обновления, который
/// его не запрещает. Пробелы выброшены и внутри строк, поэтому `"--dynamic auto"` видно как
/// `--dynamicauto`. Допустимы только запреты: `-Dynamic-`, `--dynamic-disable`,
/// `--dynamic=disable`; всё прочее после `--dynamic` или `-Dynamic` — нарушение, в том числе
/// значение, подставленное в `format!`.
fn dynamic_update_allowances(tokens: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (key, forbidding) in [
        ("--dynamic", &["=disable", "-disable"][..]),
        ("-Dynamic", &["-"][..]),
    ] {
        for (at, _) in tokens.match_indices(key) {
            let rest = &tokens[at + key.len()..];
            if !forbidding.iter().any(|tail| rest.starts_with(tail)) {
                found.push(format!(
                    "{key}{}",
                    rest.chars().take(12).collect::<String>()
                ));
            }
        }
    }
    found
}

/// Страж `INV.USE-CASES.A-DB-UPDATE-NEVER-GOES-DYNAMIC`. Команду обновления конфигурации базы
/// данных строят три владельца — `platform/designer.rs` (`/UpdateDBCfg`), `platform/ibcmd.rs`
/// (`config apply`) и `use_cases/apply/act.rs` (`config update-db-cfg` агента); каждый из них
/// ставит запрет динамического обновления, и ни один производственный модуль не называет
/// режим, который его разрешает. Корень: без ключа платформа динамическое обновление
/// разрешает, поэтому новая командная строка обновления в обход владельцев тихо его вернёт.
#[test]
fn no_db_update_allows_dynamic_update() {
    let owners = [
        (
            repo_path("src/platform/designer.rs"),
            "\"/UpdateDBCfg\"",
            "-Dynamic-",
        ),
        (
            repo_path("src/platform/ibcmd.rs"),
            "\"config\",\"apply\"",
            "--dynamic=disable",
        ),
        (
            repo_path("src/use_cases/apply/act.rs"),
            "\"configupdate-db-cfg",
            "--dynamic-disable",
        ),
    ];
    let mut offenders = Vec::new();
    for file in collect_rust_files(&repo_path("src")) {
        let tokens = production_tokens(&file);
        let allowances = dynamic_update_allowances(&tokens);
        if !allowances.is_empty() {
            offenders.push(format!(
                "{}: allows dynamic update {allowances:?}",
                file.display()
            ));
        }
        for (owner, command, forbidding) in &owners {
            if !tokens.contains(command) {
                continue;
            }
            if &file != owner {
                offenders.push(format!(
                    "{}: builds {command} outside its owner {}",
                    file.display(),
                    owner.display()
                ));
            } else if !tokens.contains(forbidding) {
                offenders.push(format!(
                    "{}: {command} without {forbidding}",
                    file.display()
                ));
            }
        }
    }
    for (owner, command, _) in &owners {
        assert!(
            production_tokens(owner).contains(command),
            "the owner {} no longer builds {command}: update the guard",
            owner.display()
        );
    }
    assert!(
        offenders.is_empty(),
        "database configuration update must forbid dynamic update:
{}",
        offenders.join(
            "
"
        )
    );
}

/// Страж динамического обновления видит разрешение под любой записью: подставленное
/// значение, значение через пробел, ключ отдельным аргументом и `-Dynamic+`; запреты
/// пропускает.
#[test]
fn the_dynamic_update_guard_sees_an_allowance_in_any_spelling() {
    for sample in [
        "fn f(m: &str) -> String { format!(\"--dynamic={}\", m) }
",
        "fn f() -> &'static str { \"--dynamic auto\" }
",
        "fn f(a: &mut Vec<String>) { a.push(\"--dynamic\".into()); a.push(\"auto\".into()); }
",
        "fn f() -> &'static str { \"-Dynamic+\" }
",
        "fn f() -> &'static str { \"--dynamic-enable\" }
",
    ] {
        assert!(
            !dynamic_update_allowances(&production_tokens_of(sample)).is_empty(),
            "{sample}"
        );
    }
    let forbidding = production_tokens_of(
        "fn f(a: &mut Vec<String>) { a.push(\"-Dynamic-\".into()); a.push(\"--dynamic=disable\".into()); a.push(\" --dynamic-disable\".into()); }
",
    );
    assert!(
        dynamic_update_allowances(&forbidding).is_empty(),
        "{forbidding}"
    );
}

/// Корень #383: подключение запоминало адрес, но новый вход мог вернуть квитанцию без
/// штампа. Подключением владеет agent_session::connect, переносом в квитанцию — только
/// provider_selection::stamp_session. Страж выводит входы из carries_receipt!, а пути —
/// из AST, включая ссылки на функции, импорты и типы с методами подключения. Имена
/// сценариев и посредников не перечисляются: переименование не скрывает обход.
/// Граф консервативен по значениям аргументов: например, init копирует только через
/// Designer, но зовёт общий исполнитель снимка. Его штамп без сессии ничего не добавляет.
#[test]
fn every_agent_receipt_passes_through_the_session_stamp() {
    let missing = unstamped_session_entries(&SourceIndex::of_src());
    assert!(
        missing.is_empty(),
        "agent receipts bypass stamp_session:\n{}",
        missing.join("\n")
    );
}

#[test]
fn the_session_stamp_guard_sees_indirection_and_return_bypasses() {
    let check = |body: &str| {
        unstamped_session_entries(&SourceIndex::from_sources(&[
            ("crate::use_cases::agent_session", "pub fn connect() {} pub fn with_session() { connect() }"),
            ("crate::use_cases::provider_selection", "carries_receipt!(Receipt); pub fn stamp_session(x: R, c: &ExecutionContext) -> R { x }"),
            ("crate::use_cases::result", "pub fn stamp_dispatch(x: R, w: W) -> R { x }"),
            ("crate::use_cases::bridge", "pub use crate::use_cases::agent_session::connect as open; pub struct Link; impl Link { pub fn new() -> Self { Self } fn hidden(&self) { open() } } pub trait Dial { fn dial(&self) { open() } } pub struct DefaultLink; impl Dial for DefaultLink {} pub fn renamed() { open() }"),
            ("crate::use_cases::alias", "pub use crate::use_cases::bridge::Link as Loader; pub use crate::use_cases::bridge::DefaultLink as DefaultLoader; pub use crate::use_cases::bridge::renamed as run;"),
            ("crate::use_cases::sample", body),
        ]))
    };
    for body in [
        "crate::use_cases::agent_session::connect(); Ok(Receipt)",
        "use crate::use_cases::agent_session::with_session as go; go(); Ok(Receipt)",
        "use crate::use_cases::alias::run as go; let f = go; f(); Ok(Receipt)",
        "use crate::use_cases::alias::Loader; let _ = Loader::new(); Ok(Receipt)",
        "use crate::use_cases::alias::Loader; let _ = Loader {}; Ok(Receipt)",
        "let _: Option<crate::use_cases::bridge::Link> = None; Ok(Receipt)",
        "use crate::use_cases::bridge::{DefaultLink, Dial}; let link = DefaultLink; link.dial(); Ok(Receipt)",
        "use crate::use_cases::alias::DefaultLoader; use crate::use_cases::bridge::Dial; let link = DefaultLoader; link.dial(); Ok(Receipt)",
        "crate::use_cases::bridge::renamed(); let _ = crate::use_cases::provider_selection::stamp_session(Ok(Receipt), c); Ok(Receipt)",
        "crate::use_cases::bridge::renamed(); if flag { return Ok(Receipt); } crate::use_cases::provider_selection::stamp_session(Ok(Receipt), c)",
        "crate::use_cases::bridge::renamed(); fallible()?; crate::use_cases::provider_selection::stamp_session(Ok(Receipt), c)",
        "crate::use_cases::bridge::renamed(); stamp_session(Ok(Receipt), c)",
        "let _ = inner(c); Ok(Receipt)",
    ] {
        let source = format!("fn stamp_session(x: R, c: &ExecutionContext) -> R {{ x }} fn inner(c: &ExecutionContext) -> UseCaseResult<Receipt> {{ crate::use_cases::provider_selection::stamp_session({{ crate::use_cases::bridge::renamed(); Ok(Receipt) }}, c) }} pub fn renamed_entry(c: &ExecutionContext) -> UseCaseResult<Receipt> {{ {body} }}");
        assert_eq!(check(&source), ["crate::use_cases::sample::renamed_entry"], "missed bypass: {body}");
    }
    for body in [
        "crate::use_cases::provider_selection::stamp_session({ crate::use_cases::bridge::renamed(); Ok(Receipt) }, c)",
        "use crate::use_cases::provider_selection::stamp_session as stamp; crate::use_cases::result::stamp_dispatch(stamp({ crate::use_cases::bridge::renamed(); Ok(Receipt) }, c), c.work())",
        "Ok(Receipt)",
    ] {
        let source = format!("pub fn execute(c: &ExecutionContext) -> UseCaseResult<Receipt> {{ {body} }}");
        assert!(check(&source).is_empty(), "flagged valid entry: {body}");
    }

    let scoped = SourceIndex::from_sources(&[
        ("crate::domain::build", "pub struct BuildResult;"),
        ("crate::use_cases::agent_session", "pub fn connect() {} pub fn with_session() { connect() }"),
        ("crate::use_cases::provider_selection", "carries_receipt!(crate::domain::build::BuildResult);"),
        ("crate::use_cases::bridge", "pub struct Link; pub struct Other; impl Other { pub fn attach() { crate::use_cases::agent_session::connect(); } }"),
        ("crate::use_cases::adapters", "use crate::use_cases::agent_session; impl crate::use_cases::bridge::Link { pub fn attach() { agent_session::connect(); } }"),
        ("crate::use_cases::alias", "pub use crate::domain::build::BuildResult as Receipt; pub type Loader = crate::use_cases::bridge::Other;"),
        ("crate::use_cases::sample", "
            use crate::domain::build::BuildResult;
            use crate::use_cases::alias::{Loader, Receipt as Answer};
            type Wrapped = UseCaseResult<Answer>;
            pub fn impl_elsewhere(c: &ExecutionContext) -> UseCaseResult<BuildResult> { crate::use_cases::bridge::Link::attach(); Ok(BuildResult) }
            pub fn renamed_receipt(c: &ExecutionContext) -> UseCaseResult<Answer> { crate::use_cases::agent_session::connect(); Ok(Answer) }
            pub fn type_alias(c: &ExecutionContext) -> UseCaseResult<BuildResult> { Loader::attach(); Ok(BuildResult) }
            pub fn wrapped_alias(c: &ExecutionContext) -> Wrapped { crate::use_cases::agent_session::connect(); Ok(Answer) }
        "),
        ("crate::use_cases::unrelated", "pub struct Answer; pub fn execute(c: &ExecutionContext) -> UseCaseResult<Answer> { crate::use_cases::agent_session::connect(); Ok(Answer) }"),
    ]);
    assert_eq!(
        unstamped_session_entries(&scoped),
        [
            "crate::use_cases::sample::impl_elsewhere",
            "crate::use_cases::sample::renamed_receipt",
            "crate::use_cases::sample::type_alias",
            "crate::use_cases::sample::wrapped_alias",
        ]
    );
}

/// Импортированное имя формы проверяем в модуле сигнатуры. Реэкспорт ведёт к полному
/// пути из `carries_receipt!` и не добавляет новое имя в общий список форм.
fn receipt_entries(index: &SourceIndex) -> Vec<String> {
    let types = carrier_types(index, "carries_receipt");
    let forms = carried_forms(index, &types);
    let mut paths: std::collections::BTreeSet<Vec<String>> = types
        .iter()
        .map(|path| {
            path.segments
                .iter()
                .map(|part| part.ident.to_string())
                .collect()
        })
        .collect();
    // У `type Reply = UseCaseResult<Renamed>` форма внутри аргумента, а `Renamed`
    // разрешается там, где объявлен Reply. Замыкание множества также покрывает цепочки.
    loop {
        let aliases = index
            .type_aliases
            .iter()
            .filter(|(path, _)| !paths.contains(*path))
            .filter_map(|(path, definition)| {
                let (_, module) = path.split_last()?;
                let mut references = SessionReferences::for_module(index, module, &paths);
                syn::visit::Visit::visit_type(&mut references, definition);
                (!references.found.is_empty()).then(|| path.clone())
            })
            .collect::<Vec<_>>();
        if aliases.is_empty() {
            break;
        }
        paths.extend(aliases);
    }
    scenario_entries(index, |function| {
        let output = &function.item.sig.output;
        if names_a_form(&normalize_tokens(output), &forms) {
            return true;
        }
        let mut references = SessionReferences::for_module(index, &function.module, &paths);
        syn::visit::Visit::visit_return_type(&mut references, output);
        !references.found.is_empty()
    })
}

/// Отбирает входы с квитанцией, которые могут открыть сессию, затем проверяет их выход.
fn unstamped_session_entries(index: &SourceIndex) -> Vec<String> {
    use std::collections::{BTreeMap, BTreeSet};

    let bodies = production_bodies(index);
    // Все методы типа — один консервативный узел: создание загрузчика учитывает и
    // подключение в его trait-методе, без попытки угадать тип приёмника `.load()`.
    let mut nodes = BTreeSet::new();
    let mut edges: BTreeMap<Vec<String>, BTreeSet<Vec<String>>> = BTreeMap::new();
    // Пустой impl наследует тела trait по умолчанию: у него нет собственного Body,
    // но создание его типа всё равно может привести к подключению. Связываем тип с
    // trait, а trait — с прежними узлами его методов, не сопоставляя имена `.method()`.
    let mut items = index
        .units
        .iter()
        .map(|unit| (unit.module.clone(), unit.syntax.items.as_slice()))
        .collect::<Vec<_>>();
    let mut implementations = Vec::new();
    while let Some((module, declarations)) = items.pop() {
        if !is_scenario_module(&module) {
            continue;
        }
        for item in declarations.iter().filter(|item| !item_has_cfg_test(item)) {
            match item {
                syn::Item::Struct(item) => {
                    nodes.insert([module.clone(), vec![item.ident.to_string()]].concat());
                }
                syn::Item::Enum(item) => {
                    nodes.insert([module.clone(), vec![item.ident.to_string()]].concat());
                }
                syn::Item::Trait(item) => {
                    let owner = [module.clone(), vec![item.ident.to_string()]].concat();
                    nodes.insert(owner.clone());
                    for member in &item.items {
                        if let syn::TraitItem::Fn(method) = member {
                            if method.default.is_some() && !has_cfg_test(&method.attrs) {
                                edges.entry(owner.clone()).or_default().insert(
                                    [owner.clone(), vec![method.sig.ident.to_string()]].concat(),
                                );
                            }
                        }
                    }
                }
                syn::Item::Impl(item) => {
                    if let (syn::Type::Path(self_type), Some((_, trait_path, _))) =
                        (item.self_ty.as_ref(), &item.trait_)
                    {
                        implementations.push((module.clone(), &self_type.path, trait_path));
                    }
                }
                syn::Item::Mod(item) => {
                    if let Some((_, nested)) = &item.content {
                        items.push((
                            [module.clone(), vec![item.ident.to_string()]].concat(),
                            nested.as_slice(),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    // Для impl в соседнем модуле узел берём от объявления типа. Если имя не
    // разрешилось, сохраняем прежний узел, построенный от лексического модуля.
    let body_nodes = bodies
        .iter()
        .filter(|body| is_scenario_module(&body.module))
        .map(|body| {
            let node = if let Some(path) = &body.impl_self {
                SessionReferences::node(index, &nodes, path.clone()).unwrap_or_else(|| path.clone())
            } else if let Some(owner) = &body.owner {
                [body.module.as_slice(), std::slice::from_ref(owner)].concat()
            } else {
                body.enclosing
                    .clone()
                    .unwrap_or_else(|| [body.module.clone(), path_of(&body.context)].concat())
            };
            (body, node)
        })
        .collect::<Vec<_>>();
    nodes.extend(body_nodes.iter().map(|(_, node)| node.clone()));
    for (module, self_type, trait_path) in implementations {
        let resolve = |path| {
            index
                .resolve(&module, &Default::default(), path)
                .and_then(|path| SessionReferences::node(index, &nodes, path))
        };
        if let (Some(owner), Some(defaults)) = (resolve(self_type), resolve(trait_path)) {
            edges.entry(owner).or_default().insert(defaults);
        }
    }
    for (body, node) in body_nodes {
        let mut references = SessionReferences::for_body(index, body, &nodes);
        syn::visit::Visit::visit_block(&mut references, body.block);
        if let Some(function) = body.enclosing.as_ref().and_then(|p| index.functions.get(p)) {
            syn::visit::Visit::visit_signature(&mut references, &function.item.sig);
        }
        edges.entry(node).or_default().extend(references.found);
    }
    let mut reaching: BTreeSet<_> = [
        path_of("crate::use_cases::agent_session::connect"),
        path_of("crate::use_cases::agent_session::with_session"),
    ]
    .into_iter()
    .collect();
    for seed in &reaching {
        assert!(
            nodes.contains(seed),
            "session owner disappeared: {}",
            seed.join("::")
        );
    }
    loop {
        let before = reaching.len();
        for (caller, callees) in &edges {
            if callees.iter().any(|callee| reaching.contains(callee)) {
                reaching.insert(caller.clone());
            }
        }
        if reaching.len() == before {
            break;
        }
    }
    receipt_entries(index)
        .into_iter()
        .filter(|entry| is_scenario_module(&path_of(entry)))
        .filter(|entry| reaching.contains(&path_of(entry)))
        .filter(|entry| {
            let body = bodies
                .iter()
                .find(|body| body.enclosing.as_ref() == Some(&path_of(entry)))
                .expect("indexed entry has a body");
            let references = SessionReferences::for_body(index, body, &nodes);
            !session_stamped_exit(&references, body.block)
        })
        .collect()
}

/// Общий SourceIndex разрешает импорты; здесь выбирается узел графа, в том числе тип
/// перед `::new`, и прослеживается его реэкспорт теми же таблицами `use`.
struct SessionReferences<'a> {
    index: &'a SourceIndex,
    module: &'a [String],
    nodes: &'a std::collections::BTreeSet<Vec<String>>,
    local_uses: std::collections::HashMap<String, Vec<String>>,
    globs: Vec<Vec<String>>,
    found: std::collections::BTreeSet<Vec<String>>,
}

impl<'a> SessionReferences<'a> {
    fn for_module(
        index: &'a SourceIndex,
        module: &'a [String],
        nodes: &'a std::collections::BTreeSet<Vec<String>>,
    ) -> Self {
        Self {
            index,
            module,
            nodes,
            local_uses: Default::default(),
            globs: Vec::new(),
            found: Default::default(),
        }
    }

    /// Сохраняет область видимости тела, подставляя в `Self` путь из `impl`.
    fn for_body(
        index: &'a SourceIndex,
        body: &'a Body<'_>,
        nodes: &'a std::collections::BTreeSet<Vec<String>>,
    ) -> Self {
        let mut references = Self::for_module(index, &body.module, nodes);
        references.local_uses = body.local_uses(index);
        if let Some(path) = &body.impl_self {
            references
                .local_uses
                .insert("Self".to_owned(), path.clone());
        }
        references.globs = body
            .globs
            .iter()
            .cloned()
            .chain(block_uses(index, &body.module, body.block).globs)
            .collect();
        references
    }

    fn targets(&self, path: &syn::Path) -> Vec<Vec<String>> {
        let resolved = self.index.resolve(self.module, &self.local_uses, path);
        let written = path
            .segments
            .iter()
            .map(|part| part.ident.to_string())
            .collect::<Vec<_>>();
        resolved
            .into_iter()
            .chain(
                self.globs
                    .iter()
                    .map(|glob| [glob.as_slice(), &written].concat()),
            )
            .filter_map(|candidate| Self::node(self.index, self.nodes, candidate))
            .collect()
    }

    /// Раскрывает реэкспорты и `type` в модуле объявления, сохраняя хвост `::method`.
    /// Узел типа заменяет узел отдельного метода, если тот не индексируется отдельно.
    fn node(
        index: &SourceIndex,
        nodes: &std::collections::BTreeSet<Vec<String>>,
        mut path: Vec<String>,
    ) -> Option<Vec<String>> {
        let mut seen = std::collections::BTreeSet::new();
        while seen.insert(path.clone()) {
            if nodes.contains(&path) {
                return Some(path);
            }
            let mut next = None;
            for end in (1..=path.len()).rev() {
                let (name, module) = path[..end].split_last()?;
                let target = index
                    .uses
                    .get(module)
                    .and_then(|uses| uses.get(name))
                    .cloned()
                    .or_else(|| {
                        let syn::Type::Path(alias) = index.type_aliases.get(&path[..end])? else {
                            return None;
                        };
                        if alias.qself.is_some() {
                            return None;
                        }
                        index.resolve(module, &Default::default(), &alias.path)
                    });
                if let Some(target) = target {
                    next = Some([target.as_slice(), &path[end..]].concat());
                    break;
                }
                if nodes.contains(&path[..end]) {
                    return Some(path[..end].to_vec());
                }
            }
            path = next?;
        }
        None
    }
}

impl<'ast> syn::visit::Visit<'ast> for SessionReferences<'_> {
    fn visit_item_use(&mut self, _node: &'ast syn::ItemUse) {}

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.found.extend(self.targets(path));
        syn::visit::visit_path(self, path);
    }
}

/// Принимает штамп в хвосте функции и отбрасывает выходы, которые могут его обойти.
fn session_stamped_exit(references: &SessionReferences<'_>, block: &syn::Block) -> bool {
    fn stamped(references: &SessionReferences<'_>, expr: &syn::Expr) -> bool {
        let syn::Expr::Call(call) = expr else {
            return false;
        };
        let syn::Expr::Path(path) = call.func.as_ref() else {
            return false;
        };
        references.targets(&path.path).iter().any(|target| {
            target == &path_of("crate::use_cases::provider_selection::stamp_session")
                || (target == &path_of("crate::use_cases::result::stamp_dispatch")
                    && call
                        .args
                        .first()
                        .is_some_and(|arg| stamped(references, arg)))
        })
    }
    #[derive(Default)]
    struct Bypasses(bool);
    impl<'ast> syn::visit::Visit<'ast> for Bypasses {
        fn visit_expr_closure(&mut self, _node: &'ast syn::ExprClosure) {}
        fn visit_item(&mut self, _node: &'ast syn::Item) {}
        fn visit_expr_return(&mut self, _node: &'ast syn::ExprReturn) {
            self.0 = true;
        }
        fn visit_expr_try(&mut self, _node: &'ast syn::ExprTry) {
            self.0 = true;
        }
    }
    let mut bypasses = Bypasses::default();
    syn::visit::Visit::visit_block(&mut bypasses, block);
    !bypasses.0
        && matches!(block.stmts.last(), Some(syn::Stmt::Expr(expr, None)) if stamped(references, expr))
}

/// Удаляем штамп каждого настоящего входа отдельно: граф должен довести до подключения
/// и apply/reset, и обходы all. Мутанты живут только в памяти; дерево проекта не меняется.
#[test]
fn the_session_stamp_guard_rejects_each_real_entry_without_its_stamp() {
    fn remove_stamp(expr: &mut syn::Expr) -> bool {
        let syn::Expr::Call(call) = expr else {
            return false;
        };
        if matches!(call.func.as_ref(), syn::Expr::Path(path) if path.path.is_ident("stamp_session"))
        {
            *expr = call.args.first().expect("stamp has an outcome").clone();
            return true;
        }
        call.args.first_mut().is_some_and(remove_stamp)
    }
    let index = SourceIndex::of_src();
    let mut checked = Vec::new();
    for entry in receipt_entries(&index) {
        let path = path_of(&entry);
        if !is_scenario_module(&path) {
            continue;
        }
        let function = &index.functions[&path];
        let mut units = index
            .units
            .iter()
            .map(|unit| SourceUnit {
                file: unit.file.clone(),
                module: unit.module.clone(),
                syntax: unit.syntax.clone(),
            })
            .collect::<Vec<_>>();
        let unit = units
            .iter_mut()
            .find(|unit| unit.module == function.module)
            .expect("entry source");
        let mut removed = false;
        for item in &mut unit.syntax.items {
            if let syn::Item::Fn(item) = item {
                if item.sig.ident == function.item.sig.ident {
                    if let Some(syn::Stmt::Expr(tail, None)) = item.block.stmts.last_mut() {
                        removed = remove_stamp(tail);
                    }
                }
            }
        }
        if removed {
            assert_eq!(
                unstamped_session_entries(&SourceIndex::build(units)).as_slice(),
                std::slice::from_ref(&entry),
                "missed real entry {entry}"
            );
            checked.push(entry);
        }
    }
    assert!(checked
        .iter()
        .any(|entry| entry == "crate::use_cases::build_project::execute_for_launch"));
    assert_eq!(
        checked.len(),
        16,
        "the stamped entry surface changed: {checked:?}"
    );
}

/// Исходник без тел модулей `mod tests { … }` на любой глубине: тесты нарочно передают пути
/// с приставкой. Скобки внутри тела считаются попарно, этого хватает для тестового кода.
fn without_test_modules(source: &str) -> String {
    let mut kept = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find("mod tests {") {
        kept.push_str(&rest[..at]);
        let body = &rest[at + "mod tests ".len()..];
        let mut depth = 0usize;
        let mut end = body.len();
        for (index, ch) in body.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = index + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = &body[end..];
    }
    kept.push_str(rest);
    kept
}

/// Защита от повторения #735 (`INV.PLATFORM.RUNNER-FILES-STAY-IN-THE-WORKING-COPY`): всё, что
/// создаёт раннер, лежит в рабочей копии — в `workPath` или `localPath`. Причина #735 — живой
/// агент держал `AgentBaseDir` в `%LOCALAPPDATA%`, где Конфигуратор не выгружает файлы за
/// ссылкой; прежде так же уходили во временный каталог ОС опись выгрузки, индекс git и ключ
/// хоста. Продуктовый код не берёт временный каталог ОС (`temp_dir()`, `tempfile()`,
/// `tempdir()`, `NamedTempFile::new()`, `TempDir::new()`, `Builder` без `_in`) и не читает
/// переменные и известные каталоги учётной записи (`LOCALAPPDATA`, `APPDATA`, `ProgramData`,
/// `TEMP`, …, крейты `dirs`/`directories`, `SHGetKnownFolderPath`) нигде, кроме названных
/// исключений правила. Новое место под другим именем валит проверку,
/// пока его не назовут здесь с причиной — и в правиле.
#[test]
fn the_runner_creates_nothing_outside_the_working_copy() {
    const FORBIDDEN: &[&str] = &[
        "temp_dir()",
        "env::temp_dir",
        "tempfile()",
        "spooled_tempfile(",
        "with_prefix(",
        "tempdir()",
        "NamedTempFile::new()",
        "TempDir::new()",
        "\"LOCALAPPDATA\"",
        "\"APPDATA\"",
        "\"ProgramData\"",
        "\"PROGRAMDATA\"",
        "\"TEMP\"",
        "\"TMP\"",
        "\"TMPDIR\"",
        "\"XDG_STATE_HOME\"",
        "\"XDG_CACHE_HOME\"",
        "\"XDG_RUNTIME_DIR\"",
        "\"USERPROFILE\"",
        "\"HOME\"",
        "home_dir",
        "dirs::",
        "directories::",
        "SHGetKnownFolderPath",
        "FOLDERID_",
    ];
    // Файл, образец, сколько раз и почему — исключения правила.
    const ALLOWED: &[(&str, &str, usize, &str)] = &[
        (
            "src/platform/agent.rs",
            "temp_dir()",
            1,
            "ключ хоста агента, когда путь workPath не в ASCII: агент другого пути не прочтёт, и файл уходит после первой сессии",
        ),
        (
            "src/support/machine.rs",
            "\"LOCALAPPDATA\"",
            1,
            "общий читатель называет каталог состояния учётной записи и корни установок 1С, не создавая файлов в профиле",
        ),
        (
            "src/platform/agent.rs",
            "env::temp_dir",
            1,
            "тот же вызов временного каталога ОС для ключа хоста",
        ),
        (
            "src/support/machine.rs",
            "\"HOME\"",
            1,
            "каталог состояния на Unix без XDG_STATE_HOME: ~/.local/state, только где сокеты сторожей",
        ),
        (
            "src/platform/git.rs",
            "\"HOME\"",
            1,
            "git.rs только читает глобальный файл исключений git, ничего не создаёт",
        ),
        (
            "src/platform/git.rs",
            "\"USERPROFILE\"",
            1,
            "git.rs только читает глобальный файл исключений git, ничего не создаёт",
        ),
        (
            "src/support/machine.rs",
            "\"XDG_STATE_HOME\"",
            1,
            "каталог состояния на Unix: сокеты сторожей и замок реестра (путь сокета ограничен)",
        ),
    ];
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found: Vec<(String, &str, usize)> = Vec::new();
    for file in collect_rust_files(&repo_path("src")) {
        let relative = file
            .strip_prefix(repo_root)
            .expect("relative path")
            .to_string_lossy()
            .replace('\\', "/");
        let production: String = production_tokens(&file)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        for pattern in FORBIDDEN {
            // Образец считается с начала имени: `runner_dirs::` — не крейт `dirs`.
            let count = production
                .match_indices(pattern)
                .filter(|(at, _)| {
                    production[..*at]
                        .chars()
                        .next_back()
                        .is_none_or(|before| !(before.is_alphanumeric() || before == '_'))
                })
                .count();
            if count > 0 {
                found.push((relative.clone(), pattern, count));
            }
        }
    }
    for (file, pattern, count) in &found {
        let allowed = ALLOWED
            .iter()
            .find(|(allowed_file, allowed_pattern, _, _)| {
                allowed_file == file && allowed_pattern == pattern
            });
        assert!(
            allowed.is_some_and(|(_, _, allowed_count, _)| allowed_count == count),
            "{file} reaches outside the working copy with `{pattern}` ({count}x): put it in \
             workPath or localPath, or name it as an exception of \
             INV.PLATFORM.RUNNER-FILES-STAY-IN-THE-WORKING-COPY"
        );
    }
    for (file, pattern, _, _) in ALLOWED {
        assert!(
            found
                .iter()
                .any(|(seen, seen_pattern, _)| seen == file && seen_pattern == pattern),
            "{file} no longer uses `{pattern}`: drop the exception here and in the rule"
        );
    }
}

/// Страж выше видит каждое написание: полный путь, импорт имени и строитель без `_in`; путь
/// в каталог и тестовый модуль он не трогает.
#[test]
fn the_working_copy_guard_sees_every_spelling() {
    let compact = |sample: &str| -> String {
        production_tokens_of(sample)
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect()
    };
    for (sample, pattern) in [
        ("fn f() { let _ = std::env::temp_dir(); }", "temp_dir()"),
        (
            "use std::env::temp_dir; fn f() { let _ = temp_dir(); }",
            "temp_dir()",
        ),
        ("fn f() { let _ = tempfile::tempfile(); }", "tempfile()"),
        ("fn f() { let _ = dirs::data_local_dir(); }", "dirs::"),
        ("fn f() { let temp = std::env::temp_dir; }", "env::temp_dir"),
        (
            "fn f() { let _ = tempfile::spooled_tempfile(1); }",
            "spooled_tempfile(",
        ),
        (
            "fn f() { let _ = tempfile::Builder::new().tempfile(); }",
            "tempfile()",
        ),
        (
            "fn f() { let _ = tempfile::TempDir::with_prefix(\"x\"); }",
            "with_prefix(",
        ),
        (
            "fn f() { let _ = std::env::var_os(\"USERPROFILE\"); }",
            "\"USERPROFILE\"",
        ),
        ("fn f() { let _ = std::env::var(\"HOME\"); }", "\"HOME\""),
        ("fn f() { let _ = std::env::home_dir(); }", "home_dir"),
        (
            "fn f() { let _ = tempfile::Builder::new().prefix(\"x\").tempdir(); }",
            "tempdir()",
        ),
        (
            "fn f() { let _ = tempfile::NamedTempFile::new(); }",
            "NamedTempFile::new()",
        ),
        (
            "fn f() { let _ = std::env::var_os(\"LOCALAPPDATA\"); }",
            "\"LOCALAPPDATA\"",
        ),
    ] {
        assert!(
            compact(sample).contains(pattern),
            "{sample} hides `{pattern}`"
        );
    }
    for sample in [
        "fn f(dir: &std::path::Path) { let _ = tempfile::tempdir_in(dir); }",
        "fn f(dir: &std::path::Path) { let _ = tempfile::Builder::new().tempfile_in(dir); }",
        "#[cfg(test)] mod tests { fn f() { let _ = tempfile::tempdir(); } }",
    ] {
        let production = compact(sample);
        assert!(
            !production.contains("tempdir()") && !production.contains("tempfile()"),
            "{sample} is not a reach outside the working copy"
        );
    }
}
