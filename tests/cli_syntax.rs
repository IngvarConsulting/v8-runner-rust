#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{
    temp_workspace, v8_runner_binary, v8_runner_command, write_shell_script as write_script,
};

const V8_CONFIGURATION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ConfigurationNature";
const EDT_RUNTIME_VERSION: &str = "8.3.27";

fn write_edt_configuration_source(path: &Path, project_name: &str) {
    fs::create_dir_all(path.join("metadata")).expect("metadata");
    fs::create_dir_all(path.join("DT-INF")).expect("dt-inf");
    fs::create_dir_all(path.join("src").join("Configuration")).expect("src");
    fs::write(
        path.join(".project"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>{project_name}</name>\n  <natures>\n    <nature>{V8_CONFIGURATION_NATURE}</nature>\n  </natures>\n</projectDescription>\n"
        ),
    )
    .expect("project");
    fs::write(
        path.join("DT-INF").join("PROJECT.PMF"),
        format!("Manifest-Version: 1.0\nRuntime-Version: {EDT_RUNTIME_VERSION}\n"),
    )
    .expect("manifest");
    fs::write(
        path.join("metadata").join("Configuration.xml"),
        "<Configuration />",
    )
    .expect("descriptor");
    fs::write(
        path.join("src")
            .join("Configuration")
            .join("Configuration.mdo"),
        "<Configuration />\n",
    )
    .expect("configuration marker");
    fs::write(
        path.join("src").join("Configuration").join("Module.bsl"),
        "Procedure Test()\nEndProcedure\n",
    )
    .expect("module marker");
}

fn write_config(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    platform_path: &Path,
    format: &str,
    edt_cli_path: Option<&Path>,
) {
    let edt_section = edt_cli_path
        .map(|path| format!("  edt_cli:\n    path: '{}'\n", path.display()))
        .unwrap_or_default();
    let config = format!(
        "workPath: '{}'\nformat: {}\ninfobase:\n  connection: 'File=ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\ntools:\n  platform:\n    path: '{}'\n{}",
        work_path.display(),
        format,
        platform_path.display(),
        edt_section
    );
    fs::write(path, config).expect("config");
}

fn setup_project(script_body: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = base_path.join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"), script_body);
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &install_dir,
        "DESIGNER",
        None,
    );

    (dir, config_path)
}

fn setup_edt_project(script_body: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let edt_cli = dir.path().join("edt").join("1cedtcli");
    let config_path = base_path.join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    write_edt_configuration_source(&base_path, "main");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"), "exit 0");
    write_script(&edt_cli, script_body);
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &install_dir,
        "EDT",
        Some(&edt_cli),
    );

    (dir, config_path)
}

/// Превью доходит до поиска утилиты и возвращается до первой записи: каталога журналов
/// платформы не появляется, а Конфигуратор не запускается — его подставной сценарий
/// отвечает ненулевым кодом, и боевой прогон на нём отказал бы.
#[test]
fn a_preview_of_the_configuration_check_plans_without_running_the_designer() {
    let (dir, config_path) = setup_project("exit 3");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["data"]["status"], "planned");
    assert_eq!(payload["data"]["provider_dispatched"], false);
    assert_eq!(payload["data"]["check_name"], "designer-config");
    // Кода выхода не наблюдалось: платформа не запускалась.
    assert_eq!(payload["data"]["exit_code"], -1);
    // Журнала не будет, поэтому и путь к нему не называется.
    assert!(payload["data"]["platform_log_path"].is_null(), "{payload}");
    // Предмет назван: и режимы, и найденная утилита.
    let message = payload["data"]["message"].as_str().expect("message");
    assert!(message.contains("/CheckConfig -ThinClient"), "{message}");
    assert!(message.contains("1cv8"), "{message}");
    // Квитанция о выборе исполнителя остаётся — поиск утилиты превью проходит.
    assert!(!payload["data"]["provider"].is_null(), "{payload}");

    assert!(
        !dir.path().join("work/logs/platform").exists(),
        "превью создало каталог журналов платформы"
    );
}

/// Отказ превью — тоже превью: платформа не запускалась, и признак обязан это сказать.
/// Иначе отказ поиска утилиты сообщал бы о запуске, которого не было.
#[test]
fn a_preview_that_cannot_find_the_platform_still_reports_no_dispatch() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = base_path.join("v8project.yaml");
    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::create_dir_all(install_dir.join("bin")).expect("platform dir");
    // Строгий режим с версией не даёт локатору уйти в PATH или в корни по умолчанию:
    // отказать обязан поиск, а не запуск чужой утилиты.
    fs::write(
        &config_path,
        format!(
            "workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\ntools:\n  platform:\n    path: '{}'\n    strict: true\n    version: '8.3.27'\n",
            work_path.display(),
            install_dir.display()
        ),
    )
    .expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "превью одобрило план без платформы"
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false, "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], false, "{payload}");
}

/// Ветка EDT останавливается там же. Квитанции о выборе исполнителя у неё нет — её не
/// имеет и боевой прогон: EDT CLI ищется напрямую.
#[test]
fn a_preview_of_the_edt_check_plans_without_running_the_edt_cli() {
    let (dir, config_path) = setup_edt_project("exit 3");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["data"]["status"], "planned");
    assert_eq!(payload["data"]["provider_dispatched"], false);
    assert_eq!(payload["data"]["check_name"], "edt");
    assert_eq!(payload["data"]["exit_code"], -1);
    assert!(payload["data"]["provider"].is_null(), "{payload}");
    let message = payload["data"]["message"].as_str().expect("message");
    assert!(message.contains("main"), "{message}");

    assert!(
        !dir.path().join("work/logs/platform").exists(),
        "превью создало каталог журналов платформы"
    );
}

#[test]
fn syntax_designer_config_json_returns_clean_envelope() {
    let (_dir, config_path) = setup_project(
        "out=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$out\" ]; then printf '' > \"$out\"; fi\nprintf 'RAW_STDOUT\\n'\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "syntax",
            "designer-config",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["command"], "check");
    assert_eq!(payload["data"]["check_name"], "designer-config");
    assert_eq!(payload["data"]["status"], "clean");
    assert_eq!(payload["data"]["exit_code"], 0);
}

#[test]
fn syntax_text_clean_success_stays_compact() {
    let (_dir, config_path) = setup_project(
        "out=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$out\" ]; then printf '' > \"$out\"; fi\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "syntax",
            "designer-config",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("● Syntax check designer-config completed successfully"));
    assert!(stdout.contains("│   status: clean (exit 0, errors 0, warnings 0, info 0"));
    assert!(!stdout.contains("platform log"));
}

/// Инструмент вышел нулём, а журнал с его замечаниями прочитать не удалось. До
/// 2026-09-17 это давало «завершено с предупреждениями» и код возврата 0, то есть CI
/// зеленел на проверке, чьих замечаний никто не видел. Теперь вердикт неизвестен, и
/// неизвестность названа отдельно, а не сведена к чистоте.
#[test]
fn syntax_with_an_unreadable_log_refuses_instead_of_reporting_clean() {
    let (_dir, config_path) = setup_project(
        "args=\"$*\"\nprintf 'RAW_STDOUT\\n'\nif printf '%s' \"$args\" | grep -F -q -- '/Out'; then\n  exit 0\nfi\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "syntax",
            "designer-config",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "an unread verdict must not be reported as a pass"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("[warning] log"), "{stdout}");
    assert!(stdout.contains("[diagnostic] platform log -> "), "{stdout}");
    assert!(!stdout.contains("status: clean"), "{stdout}");
}

#[test]
fn syntax_designer_modules_json_returns_structured_validation_failure() {
    let (_dir, config_path) = setup_project(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif printf '%s' \"$args\" | grep -F -q -- '/CheckConfig'; then\n  cat <<'LOG' > \"$out\"\n{CommonModules.TestModule(4,2)}: Ошибка компиляции\n{1}: context\nLOG\n  exit 101\nfi\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "syntax",
            "designer-modules",
            "--server",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));

    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["error"]["code"], "runtime_failure");
    assert_eq!(payload["error"]["kind"], "runtime");
    assert_eq!(payload["data"]["status"], "issues_found");
    assert_eq!(payload["data"]["exit_code"], 101);
    assert_eq!(payload["data"]["summary"]["errors"], 1);
    assert_eq!(payload["data"]["issues"][0]["kind"], "module");
    assert_eq!(
        payload["data"]["issues"][0]["path"],
        "CommonModules.TestModule"
    );
}

/// Раннер, которого запустил родитель с игнорируемым `SIGCHLD` (так бывает у демонов и хостов:
/// игнорирование переживает exec), начинает с `SIGCHLD` по умолчанию. Иначе ядро само
/// подбирало бы Конфигуратор, и вышедший сам процесс отвечал бы отказом наблюдения вместо
/// своего кода выхода.
#[test]
fn a_designer_exit_code_survives_a_parent_that_ignores_sigchld() {
    use std::os::unix::process::CommandExt;

    let (_dir, config_path) = setup_project(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif printf '%s' \"$args\" | grep -F -q -- '/CheckConfig'; then\n  cat <<'LOG' > \"$out\"\n{CommonModules.TestModule(4,2)}: Ошибка компиляции\n{1}: context\nLOG\n  exit 101\nfi\nexit 0",
    );

    let mut runner = std::process::Command::new(v8_runner_binary());
    runner.args([
        "--config",
        &config_path.display().to_string(),
        "--json-message",
        "syntax",
        "designer-modules",
        "--server",
    ]);
    // SAFETY: `signal` is async-signal-safe; the ignored disposition survives exec exactly
    // as it does from a parent that ignores `SIGCHLD`.
    unsafe {
        runner.pre_exec(|| {
            if libc::signal(libc::SIGCHLD, libc::SIG_IGN) == libc::SIG_ERR {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = runner
        .output()
        .expect("run the runner with SIGCHLD ignored");

    let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "json: {error}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.code(), Some(3), "{payload}");
    assert_eq!(payload["error"]["code"], "runtime_failure", "{payload}");
    assert_eq!(payload["data"]["status"], "issues_found", "{payload}");
    assert_eq!(payload["data"]["exit_code"], 101, "{payload}");
}

/// Прежнее имя без режимов больше не отвергается: требование «хотя бы один режим»
/// принадлежало `/CheckModules`, а её путь исчез. Пустой запрос выполняет профиль по
/// умолчанию, и проверка действительно идёт.
#[test]
fn a_check_without_modes_runs_the_default_profile() {
    let (_dir, config_path) = setup_project(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf '%s\\n' \"$args\" >> \"$(dirname \"$0\")/calls.log\"\n: > \"$out\"\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success(), "{output:?}");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["command"], "check");
    assert_eq!(payload["data"]["check_name"], "designer-config");
    let root = config_path
        .parent()
        .and_then(Path::parent)
        .expect("project root");
    let calls = fs::read_to_string(root.join("platform").join("bin").join("calls.log"))
        .expect("designer calls");
    for flag in [
        "/CheckConfig",
        "-ThinClient",
        "-Server",
        "-UnreferenceProcedures",
        "-HandlersExistence",
        "-EmptyHandlers",
        "-ExtendedModulesCheck",
    ] {
        assert!(calls.contains(flag), "{flag}: {calls}");
    }
}

#[test]
fn syntax_text_output_hides_raw_stdout_and_prints_structured_issue() {
    let (_dir, config_path) = setup_project(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf 'RAW_STDOUT\\n'\nif printf '%s' \"$args\" | grep -F -q -- '/CheckConfig'; then\n  cat <<'LOG' > \"$out\"\nCommonModules.TestModule Warning: потенциальная проблема\nLOG\n  exit 101\nfi\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "syntax",
            "designer-modules",
            "--server",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Syntax check designer-config found issues"));
    assert!(stdout.contains("CommonModules.TestModule"));
    assert!(stdout.contains("[issue] WARNING"));
    assert!(!stdout.contains("RAW_STDOUT"));
}

#[test]
fn syntax_edt_json_returns_structured_edt_issues() {
    let (_dir, config_path) = setup_edt_project(
        "out=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--file\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$out\" ]; then cat <<'LOG' > \"$out\"\nERROR\tCommonModules.Test\t7\t2\tRule\tbad call\nLOG\nfi\nexit 1",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "syntax",
            "edt",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));

    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["data"]["check_name"], "edt");
    assert_eq!(payload["data"]["status"], "issues_found");
    assert_eq!(payload["data"]["summary"]["errors"], 1);
    assert_eq!(payload["data"]["issues"][0]["kind"], "edt");
    assert_eq!(payload["data"]["issues"][0]["path"], "CommonModules.Test");
}

/// Команда одна: режимы `/CheckConfig` живут на ней самой, подкоманда не нужна.
#[test]
fn check_takes_its_modes_without_a_subcommand() {
    let (_dir, config_path) = setup_project(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf '%s\\n' \"$args\" >> \"$(dirname \"$0\")/calls.log\"\n: > \"$out\"\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "--server",
            "--incorrect-references",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success(), "{output:?}");
    let root = config_path
        .parent()
        .and_then(Path::parent)
        .expect("project root");
    let calls =
        fs::read_to_string(root.join("platform").join("bin").join("calls.log")).expect("calls");
    assert!(calls.contains("/CheckConfig"), "{calls}");
    assert!(calls.contains("-IncorrectReferences"), "{calls}");
    assert!(calls.contains("-Server"), "{calls}");
    // Назван режим — профиль по умолчанию не подмешивается.
    assert!(!calls.contains("-EmptyHandlers"), "{calls}");
}

/// Ключ, который ветка не исполняет, отвергается, а не игнорируется.
#[test]
fn check_refuses_a_key_the_branch_does_not_execute() {
    let (_dir, config_path) = setup_project("exit 0");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "--project",
            "main",
        ])
        .output()
        .expect("run command");

    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    let message = payload["data"]["message"].as_str().expect("message");
    assert!(message.contains("--project"), "{payload}");
    assert!(message.contains("/CheckConfig"), "{payload}");
}

/// Ключи самой команды рядом с прежним именем не исполняются, поэтому отвергаются.
#[test]
fn check_refuses_its_keys_next_to_a_previous_name() {
    let (_dir, config_path) = setup_project("exit 0");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "--server",
            "designer-config",
        ])
        .output()
        .expect("run command");

    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert!(
        payload["data"]["message"]
            .as_str()
            .expect("message")
            .contains("cannot be combined with a subcommand"),
        "{payload}"
    );
}

/// Проверка внешних обработок платформой не описана: проект, где других наборов нет,
/// получил бы «чисто», не проверив предмета. Отказ — по предмету, и он не изменится.
#[test]
fn check_refuses_a_project_of_external_subjects_only() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let (dir, config_path) = setup_project("exit 0");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    // Раскладка внешнего набора проверяется раньше: отказ по предмету должен приходить
    // на верном проекте, а не на пустом каталоге.
    let sources = config_path.parent().expect("project dir").join("reports");
    fs::create_dir_all(&sources).expect("sources");
    fs::write(sources.join("Report.xml"), "<ExternalReport/>").expect("descriptor");
    fs::write(
        &config_path,
        format!(
            "workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set:\n  - name: reports\n    type: EXTERNAL_REPORTS\n    path: reports\ntools:\n  platform:\n    path: '{}'\n",
            work_path.display(),
            install_dir.display()
        ),
    )
    .expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
        ])
        .output()
        .expect("run command");

    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["error"]["kind"], "capability", "{payload}");
    assert_eq!(payload["error"]["code"], "subject", "{payload}");
}

/// Синоним держится один цикл ровно тем, чем был: у проверки модулей режим обязателен, и
/// профиль по умолчанию сюда не подмешивается.
#[test]
fn a_previous_name_keeps_its_own_rule_about_modes() {
    let (_dir, config_path) = setup_project("exit 0");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "designer-modules",
        ])
        .output()
        .expect("run command");

    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["command"], "check", "{payload}");
    assert!(
        payload["data"]["message"]
            .as_str()
            .expect("message")
            .contains("requires at least one mode flag"),
        "{payload}"
    );
}

/// Прежнее имя без режимов не получает профиль по умолчанию и тогда, когда режимы названы:
/// проверки конфигурации остаются пустыми.
#[test]
fn a_previous_name_runs_only_the_modes_it_was_given() {
    let (_dir, config_path) = setup_project(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf '%s\\n' \"$args\" >> \"$(dirname \"$0\")/calls.log\"\n: > \"$out\"\nexit 0",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "check",
            "designer-modules",
            "--server",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success(), "{output:?}");
    let root = config_path
        .parent()
        .and_then(Path::parent)
        .expect("project root");
    let calls =
        fs::read_to_string(root.join("platform").join("bin").join("calls.log")).expect("calls");
    assert!(calls.contains("/CheckConfig"), "{calls}");
    assert!(calls.contains("-Server"), "{calls}");
    assert!(!calls.contains("-EmptyHandlers"), "{calls}");
    assert!(!calls.contains("-ThinClient"), "{calls}");
}

/// Сценарий EDT CLI в режиме общей сессии: подсказка, `cd` и `validate`, на который отвечает
/// `validate_handler` — путь журнала ему виден в `$out`.
fn interactive_edt_script(validate_handler: &str) -> String {
    format!(
        "prompt() {{ printf '1C:EDT>'; }}\n\
         cwd=\"\"\n\
         prompt\n\
         while IFS= read -r line; do\n\
           eval \"set -- $line\"\n\
           cmd=\"${{1:-}}\"\n\
           if [ \"$#\" -gt 0 ]; then shift; fi\n\
           case \"$cmd\" in\n\
             cd)\n\
               if [ \"$#\" -eq 0 ]; then printf '%s\\n' \"$cwd\"; else cwd=\"$1\"; fi\n\
               prompt\n\
               ;;\n\
             validate)\n\
               out=\"\"\n\
               prev=\"\"\n\
               for arg in \"$@\"; do\n\
                 if [ \"$prev\" = \"--file\" ]; then out=\"$arg\"; fi\n\
                 prev=\"$arg\"\n\
               done\n\
               {validate_handler}\n\
               prompt\n\
               ;;\n\
             *)\n\
               prompt\n\
               ;;\n\
           esac\n\
         done\n"
    )
}

/// В общей сессии EDT кода выхода нет. Поток ошибок означает сбой даже при замечаниях,
/// вывод без замечаний тоже означает сбой. `exit_code`
/// равен `101` при замечаниях и `-1` при сбое.
#[test]
fn the_shared_edt_session_verdict_is_read_from_its_output() {
    let issue_line =
        "printf 'ERROR\\tCatalogs.Items\\t1\\t2\\tUnusedVariables\\tunused variable\\n' > \"$out\"";
    let cases = [
        (
            "printf 'unexpected stdout\\n'\n: > \"$out\"".to_owned(),
            "tool_failed",
            -1,
        ),
        (
            format!("printf 'boom\\n' >&2\n{issue_line}"),
            "tool_failed",
            -1,
        ),
        (
            format!("printf 'informational stdout\\n'\n{issue_line}"),
            "issues_found",
            101,
        ),
    ];
    for (handler, status, exit_code) in cases {
        let (_dir, config_path) = setup_edt_project(&interactive_edt_script(&handler));
        let mut config = fs::read_to_string(&config_path).expect("config");
        config.push_str("    interactive-mode: true\n    command_timeout_ms: 30000\n");
        fs::write(&config_path, config).expect("config");

        let output = v8_runner_command()
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "check",
            ])
            .output()
            .expect("run command");

        assert!(!output.status.success(), "{handler}: {output:?}");
        let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
        assert_eq!(payload["error"]["code"], "runtime_failure", "{payload}");
        assert_eq!(payload["data"]["check_name"], "edt", "{payload}");
        assert_eq!(payload["data"]["status"], status, "{handler}: {payload}");
        assert_eq!(
            payload["data"]["exit_code"], exit_code,
            "{handler}: {payload}"
        );
    }
}

#[test]
fn check_sarif_matches_json_in_one_run() {
    let (dir, config) = setup_project(
        r#"
prev=""
for arg in "$@"; do
  if [ "$prev" = "/Out" ]; then out="$arg"; fi
  prev="$arg"
done
cat > "$out" <<'LOG'
{ОбщийМодуль.Test.Модуль(11,9)}: Ошибка
    А = <<?>>ОшибкаТеста; (Проверка: Сервер)
{ОбщийМодуль.Test.Модуль(12,9)}: Ошибка
{ОбщийМодуль.Test.Модуль(11,9)}: Ошибка
    А = <<?>>ОшибкаТеста; (Проверка: Тонкий клиент)
{ОбщийМодуль.Test.Модуль(11,9)}: Ошибка
    А = <<?>>ОшибкаТеста; (Проверка: Сервер)
LOG
exit 101"#,
    );
    let module = config
        .parent()
        .unwrap()
        .join("CommonModules/Test/Ext/Module.bsl");
    fs::create_dir_all(module.parent().unwrap()).unwrap();
    fs::write(&module, "").unwrap();
    let file = dir.path().join("check.sarif");
    let output = v8_runner_command()
        .arg("--config")
        .arg(config)
        .args([
            "--json-message",
            "check",
            "--server",
            "--thin-client",
            "--sarif",
        ])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    let data = &payload["data"];
    let report: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(report["version"], "2.1.0");
    let run = &report["runs"][0];
    assert_eq!(run["invocations"][0]["executionSuccessful"], true);
    let results = run["results"].as_array().unwrap();
    assert_eq!(data["summary"]["unique_issues"], results.len());
    assert_eq!(results.len(), 2);
    let mut raw = 0;
    for (result, issue) in results.iter().zip(data["issues"].as_array().unwrap()) {
        assert_eq!(result["message"]["text"], issue["message"]);
        assert_eq!(result["ruleId"], "designer-config");
        assert_eq!(result["level"], "error");
        let physical = &result["locations"][0]["physicalLocation"];
        assert_eq!(
            physical["artifactLocation"]["uri"],
            "CommonModules/Test/Ext/Module.bsl"
        );
        assert_eq!(physical["region"]["startLine"], issue["line"]);
        assert_eq!(physical["region"]["startColumn"], 9);
        let occurrences = &result["properties"]["occurrences"];
        assert_eq!(*occurrences, issue["occurrences"]);
        for occurrence in occurrences.as_array().unwrap() {
            raw += occurrence["count"].as_u64().unwrap();
        }
    }
    assert_eq!(raw, 4);
    assert_eq!(data["summary"]["raw_messages"], raw);
    assert_eq!(results[0]["properties"]["occurrences"][0]["count"], 2);
    assert_eq!(
        results[1]["properties"]["occurrences"],
        serde_json::json!([{"context":null,"count":1}])
    );
}

#[test]
fn check_sarif_separates_clean_failure_and_preview() {
    for (script, status, success) in [
        (
            r#"prev=""
for arg in "$@"; do
  if [ "$prev" = "/Out" ]; then : > "$arg"; fi
  prev="$arg"
done
exit 0"#,
            "clean",
            true,
        ),
        ("exit 0", "tool_failed", false),
    ] {
        let (dir, config) = setup_project(script);
        let file = dir.path().join("check.sarif");
        fs::write(&file, "previous").unwrap();
        let command = || {
            let mut cmd = v8_runner_command();
            cmd.arg("--config")
                .arg(&config)
                .args(["--json-message", "check", "--sarif"])
                .arg(&file);
            cmd
        };
        assert!(command()
            .arg("--dry-run")
            .output()
            .unwrap()
            .status
            .success());
        assert_eq!(fs::read_to_string(&file).unwrap(), "previous");
        let output = command().output().unwrap();
        assert_eq!(output.status.success(), success);
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(payload["data"]["status"], status);
        let report: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        let run = &report["runs"][0];
        assert_eq!(run["results"], serde_json::json!([]));
        let invocation = &run["invocations"][0];
        assert_eq!(invocation["executionSuccessful"], success);
        assert_eq!(
            invocation["toolExecutionNotifications"]
                .as_array()
                .unwrap()
                .is_empty(),
            success
        );
    }
}
