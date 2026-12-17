#![cfg(unix)]

mod support;

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use insta::assert_debug_snapshot;
use serde_json::Value;
use support::{
    temp_workspace, v8_runner_command, wait_for_file, wait_for_received_line,
    write_shell_script as write_script,
};

const V8_CONFIGURATION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ConfigurationNature";
const V8_EXTENSION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ExtensionNature";
const EDT_RUNTIME_VERSION: &str = "8.3.27";

const JUNIT_SMOKE_REPORT_FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/parsers/junit_smoke_report.xml"
));
const YAXUNIT_LOG_FIXTURE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/parsers/yaxunit.log"
));

fn write_test_script(
    path: &Path,
    calls_log: &Path,
    captured_config: &Path,
    report_xml: &str,
    yax_log: &str,
    exit_code: i32,
    sleep_seconds: Option<u64>,
) {
    let sleep_branch = sleep_seconds
        .map(|value| format!("sleep {value}"))
        .unwrap_or_default();
    let body = format!(
        "printf '%s\\n' \"$*\" >> '{}'\npayload=\"\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/C\" ]; then payload=\"$arg\"; fi\n  case \"$arg\" in /C*) payload=\"${{arg#/C}}\" ;; esac\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\ncfg=$(printf '%s' \"$payload\" | sed 's/^\"//; s/\"$//; s/^RunUnitTests=//')\ncp \"$cfg\" '{}'\nreport=$(awk -F '\"' '/reportPath/ {{print $4; exit}}' \"$cfg\")\nylog=$(awk -F '\"' '/\"file\"/ {{print $4; exit}}' \"$cfg\")\nmkdir -p \"$(dirname \"$report\")\" \"$(dirname \"$ylog\")\" \"$(dirname \"$out\")\"\ncat <<'XML' > \"$report\"\n{}\nXML\ncat <<'LOG' > \"$ylog\"\n{}\nLOG\nprintf 'platform /P secret uri http://user:pass@example\\n' > \"$out\"\n{}\nexit {}",
        calls_log.display(),
        captured_config.display(),
        report_xml,
        yax_log,
        sleep_branch,
        exit_code
    );
    write_script(path, &body);
}

fn write_build_script(path: &Path, calls_log: &Path, fail: bool) {
    let fail_branch = if fail {
        "if printf '%s' \"$args\" | grep -F -q -- '/UpdateDBCfg'; then exit 17; fi"
    } else {
        ""
    };
    let body = format!(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf '%s\\n' \"$args\" >> '{}'\nif [ -n \"$out\" ]; then printf 'build /P secret\\n' > \"$out\"; fi\n{}\nexit 0",
        calls_log.display(),
        fail_branch
    );
    write_script(path, &body);
}

fn write_edt_script(path: &Path, calls_log: &Path) {
    let body = format!(
        "args=\"$*\"\ntarget=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--configuration-files\" ]; then target=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$target\" ]; then mkdir -p \"$target\"; printf '<Configuration />\\n' > \"$target/Configuration.xml\"; fi\nprintf '%s\\n' \"$args\" >> \"{}\"\nexit 0",
        calls_log.display()
    );
    write_script(path, &body);
}

fn remove_file_if_exists(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => panic!("failed to remove '{}': {error}", path.display()),
    }
}

fn write_native_edt_project(
    path: &Path,
    project_name: &str,
    nature: &str,
    base_project: Option<&str>,
) {
    fs::create_dir_all(path.join("DT-INF")).expect("dt-inf");
    fs::create_dir_all(path.join("src").join("Configuration")).expect("src");
    fs::write(
        path.join(".project"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>{project_name}</name>\n  <natures>\n    <nature>{nature}</nature>\n  </natures>\n</projectDescription>\n"
        ),
    )
    .expect("project");
    let base_project_line = base_project
        .map(|value| format!("Base-Project: {value}\n"))
        .unwrap_or_default();
    fs::write(
        path.join("DT-INF").join("PROJECT.PMF"),
        format!(
            "{base_project_line}Manifest-Version: 1.0\nRuntime-Version: {EDT_RUNTIME_VERSION}\n"
        ),
    )
    .expect("manifest");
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

/// Поддельная Vanessa Automation. Каталог JUnit-отчёта она, как нынешняя Vanessa, берёт
/// из вложенного `ОтчетJUnit.КаталогВыгрузкиJUnit`, а без него — из верхнего поля.
fn write_va_test_script(
    path: &Path,
    calls_log: &Path,
    captured_params: &Path,
    report_xml: &str,
    exit_code: i32,
) {
    let body = format!(
        "printf '%s\\n' \"$*\" >> '{}'\npayload=\"\"\nout=\"\"\nexecute=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/C\" ]; then payload=\"$arg\"; fi\n  case \"$arg\" in /C*) payload=\"${{arg#/C}}\" ;; esac\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  if [ \"$prev\" = \"/Execute\" ]; then execute=\"$arg\"; fi\n  prev=\"$arg\"\ndone\ncfg=$(printf '%s' \"$payload\" | sed 's/^\"//; s/\"$//; s/^StartFeaturePlayer;VAParams=//')\ncp \"$cfg\" '{}'\nreport_dir=$(python3 - <<'PY' \"$cfg\"\nimport json, sys\nwith open(sys.argv[1], 'r', encoding='utf-8') as fh:\n    data = json.load(fh)\nnested = data.get('ОтчетJUnit')\nif isinstance(nested, dict) and nested.get('КаталогВыгрузкиJUnit'):\n    print(nested['КаталогВыгрузкиJUnit'])\nelse:\n    print(data['КаталогВыгрузкиJUnit'])\nPY\n)\ntext_log=$(python3 - <<'PY' \"$cfg\"\nimport json, sys\nwith open(sys.argv[1], 'r', encoding='utf-8') as fh:\n    data = json.load(fh)\nprint(data['ИмяФайлаЛогВыполненияСценариев'])\nPY\n)\nmkdir -p \"$report_dir\" \"$(dirname \"$out\")\" \"$(dirname \"$text_log\")\"\ncat <<'XML' > \"$report_dir/result.xml\"\n{}\nXML\nprintf 'va execute=%s\\n' \"$execute\" > \"$out\"\nprintf 'INFO ok\\nОшибка VA из текстового лога\\n' > \"$text_log\"\nexit {}",
        calls_log.display(),
        captured_params.display(),
        report_xml,
        exit_code
    );
    write_script(path, &body);
}

fn write_config(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    install_dir: &Path,
    timeout_seconds: u64,
    additional_launch_keys: &[&str],
) {
    let additional_launch_keys_block = if additional_launch_keys.is_empty() {
        String::new()
    } else {
        format!(
            "  enterprise:\n    additional-launch-keys:\n{}",
            additional_launch_keys
                .iter()
                .map(|key| format!("      - '{}'\n", key))
                .collect::<String>()
        )
    };
    let config = format!(
        "workPath: '{}'\nformat: DESIGNER\n{designer_leads}tests:\n  execution_timeout_seconds: {}\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: main\ntools:\n  platform:\n    path: '{}'\n{}",
        work_path.display(),
        timeout_seconds,
        install_dir.display(),
        additional_launch_keys_block,
 designer_leads = support::DESIGNER_LEADS,
);
    fs::write(path, config).expect("config");
    write_local_origin(path, "File=ib", Some("secret"));
}

/// Память о базе `origin` проекта, как после её создания раннером: сборка перед тестами идёт
/// не с первого знакомства.
fn remember_origin(project: &Path) {
    support::memory::remember_base(
        project,
        "origin",
        support::memory::Base::File(&project.join("ib")),
        &[support::memory::Set::configuration(
            "main",
            &project.join("main"),
        )],
    );
}

/// Адрес базы живёт в местном слое рядом с проектным файлом.
fn write_local_origin(config_path: &Path, connection: &str, password: Option<&str>) {
    let mut local = format!("infobases:\n  origin:\n    connection: '{connection}'\n");
    if let Some(password) = password {
        local.push_str(&format!("    password: '{password}'\n"));
    }
    fs::write(config_path.with_file_name("v8project.local.yaml"), local).expect("local config");
}

fn setup_project(
    work_dir_name: &str,
    report_xml: &str,
    yax_log: &str,
    enterprise_exit: i32,
    build_fail: bool,
    timeout_seconds: u64,
    sleep_seconds: Option<u64>,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    setup_project_with_additional_launch_keys(
        work_dir_name,
        report_xml,
        yax_log,
        enterprise_exit,
        build_fail,
        timeout_seconds,
        sleep_seconds,
        &[],
    )
}

enum FileInfobaseState {
    Prepared,
    MissingMarker,
}

fn configure_file_infobase(config_path: &Path, infobase_path: &Path, state: FileInfobaseState) {
    fs::create_dir_all(infobase_path).expect("infobase directory");
    match state {
        FileInfobaseState::Prepared => {
            fs::write(infobase_path.join("1Cv8.1CD"), "prepared").expect("infobase marker");
        }
        FileInfobaseState::MissingMarker => {}
    }
    replace_origin_connection(config_path, &format!("File={}", infobase_path.display()));
}

fn configure_server_infobase(config_path: &Path) {
    replace_origin_connection(config_path, "Srvr=cluster:1541;Ref=prepared");
}

fn replace_origin_connection(config_path: &Path, connection: &str) {
    let local_path = config_path.with_file_name("v8project.local.yaml");
    let local = fs::read_to_string(&local_path).expect("local config");
    fs::write(&local_path, local.replace("File=ib", connection)).expect("updated local config");
}

fn setup_project_with_additional_launch_keys(
    work_dir_name: &str,
    report_xml: &str,
    yax_log: &str,
    enterprise_exit: i32,
    build_fail: bool,
    timeout_seconds: u64,
    sleep_seconds: Option<u64>,
    additional_launch_keys: &[&str],
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join(work_dir_name);
    let install_dir = dir.path().join("platform");
    let config_path = base_path.join("v8project.yaml");
    let build_calls = dir.path().join("build.calls.log");
    let test_calls = dir.path().join("test.calls.log");
    let captured_config = dir.path().join("captured-config.json");

    fs::create_dir_all(base_path.join("main")).expect("main");
    fs::create_dir_all(&work_path).expect("work");
    fs::write(
        base_path.join("main").join("Module.bsl"),
        "procedure Test() endprocedure",
    )
    .expect("module");

    write_build_script(
        &install_dir.join("bin").join("1cv8"),
        &build_calls,
        build_fail,
    );
    write_test_script(
        &install_dir.join("bin").join("1cv8c"),
        &test_calls,
        &captured_config,
        report_xml,
        yax_log,
        enterprise_exit,
        sleep_seconds,
    );
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &install_dir,
        timeout_seconds,
        additional_launch_keys,
    );
    remember_origin(&base_path);

    (dir, config_path, build_calls, test_calls, captured_config)
}

fn setup_va_project(
    report_xml: &str,
    additional_launch_keys: &[&str],
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    setup_va_project_with_work_name(report_xml, additional_launch_keys, "work")
}

fn setup_va_project_with_work_name(
    report_xml: &str,
    additional_launch_keys: &[&str],
    work_dir_name: &str,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join(work_dir_name);
    let install_dir = dir.path().join("platform");
    let config_path = base_path.join("v8project.yaml");
    let build_calls = dir.path().join("build.calls.log");
    let test_calls = dir.path().join("test.calls.log");
    let captured_params = dir.path().join("captured-va-params.json");
    let va_epf = dir.path().join("va").join("vanessa-automation.epf");
    let va_params = dir.path().join("cfg").join("va-base.json");
    let features_dir = dir.path().join("features").join("smoke");

    fs::create_dir_all(base_path.join("main")).expect("main");
    fs::create_dir_all(&work_path).expect("work");
    fs::create_dir_all(va_epf.parent().expect("va dir")).expect("va dir");
    fs::create_dir_all(va_params.parent().expect("cfg dir")).expect("cfg dir");
    fs::create_dir_all(&features_dir).expect("features");
    fs::write(
        base_path.join("main").join("Module.bsl"),
        "procedure Test() endprocedure",
    )
    .expect("module");
    fs::write(&va_epf, "epf").expect("epf");
    fs::write(&va_params, "{\n  \"existing\": true\n}\n").expect("params");
    fs::write(features_dir.join("login.feature"), "Feature: Login\n").expect("feature");

    write_build_script(&install_dir.join("bin").join("1cv8"), &build_calls, false);
    write_va_test_script(
        &install_dir.join("bin").join("1cv8c"),
        &test_calls,
        &captured_params,
        report_xml,
        0,
    );

    let additional_launch_keys_block = if additional_launch_keys.is_empty() {
        String::new()
    } else {
        format!(
            "  enterprise:\n    additional-launch-keys:\n{}",
            additional_launch_keys
                .iter()
                .map(|key| format!("      - '{}'\n", key))
                .collect::<String>()
        )
    };
    let config = format!(
        "workPath: '{}'\nformat: DESIGNER\n{designer_leads}tests:\n  execution_timeout_seconds: 5\n  va:\n    params_path: '{}'\n    profile: smoke\n    profiles:\n      smoke:\n        feature_path: '{}'\n        features_to_run:\n          - login\n        filter_tags:\n          - '@smoke'\n        ignore_tags:\n          - '@draft'\n        scenario_filter:\n          - Проверка логина\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: main\ntools:\n  va:\n    epf_path: '{}'\n  platform:\n    path: '{}'\n{}",
        work_path.display(),
        va_params.display(),
        features_dir.display(),
        va_epf.display(),
        install_dir.display(),
        additional_launch_keys_block,
 designer_leads = support::DESIGNER_LEADS,
);
    fs::write(&config_path, config).expect("config");
    write_local_origin(&config_path, "File=ib", Some("secret"));
    remember_origin(&base_path);

    (dir, config_path, build_calls, test_calls, captured_params)
}

fn scrub_snapshot(value: &mut Value) {
    value["duration_ms"] = Value::String("<duration>".to_owned());
    value["data"]["retained_paths"]["run_dir"] = Value::String("<run_dir>".to_owned());
    value["data"]["retained_paths"]["config_json"] = Value::String("<config_json>".to_owned());
    if let Some(path) = value["data"]["retained_paths"].get_mut("junit_xml") {
        *path = Value::String("<junit_xml>".to_owned());
    }
    value["data"]["retained_paths"]["yaxunit_log"] = Value::String("<yaxunit_log>".to_owned());
    value["data"]["retained_paths"]["platform_log"] = Value::String("<platform_log>".to_owned());
    value["data"]["retained_paths"]["sentinel"] = Value::String("<sentinel>".to_owned());
    if value["data"]["execution"]["artifacts"]["root_dir"].is_string() {
        value["data"]["execution"]["artifacts"]["root_dir"] = Value::String("<run_dir>".to_owned());
    }
    if let Some(items) = value["data"]["execution"]["artifacts"]["items"].as_array_mut() {
        for item in items {
            let replacement = match item["role"].as_str() {
                Some("run_dir") => "<run_dir>",
                Some("config") => "<config_json>",
                Some("report") => "<junit_xml>",
                Some("runner_log") => "<yaxunit_log>",
                Some("platform_log") => "<platform_log>",
                Some("sentinel") => "<sentinel>",
                _ => continue,
            };
            item["path"] = Value::String(replacement.to_owned());
        }
    }
    if let Some(steps) = value["steps"].as_array_mut() {
        for step in steps {
            step["duration_ms"] = Value::String("<duration>".to_owned());
            if step["target"].is_string() {
                let replacement = match step["name"].as_str() {
                    Some("prepare_artifacts") => "<run_dir>",
                    Some("prepare_runner") => "<config_json>",
                    Some("run") => "<platform_log>",
                    Some("parse_junit") => "<junit_xml>",
                    Some("parse_log") => "<yaxunit_log>",
                    _ => "<target>",
                };
                step["target"] = Value::String(replacement.to_owned());
            }
            if step["name"] == "prepare_artifacts" {
                step["message"] = Value::String("created <run_dir>".to_owned());
            }
        }
    }
}

#[test]
fn test_all_full_json_runs_build_first_and_returns_report() {
    let (_dir, config_path, build_calls, test_calls, _captured_config) = setup_project(
        "work path",
        JUNIT_SMOKE_REPORT_FIXTURE,
        "12:00:00.000 [INF] ok",
        0,
        false,
        5,
        None,
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--full",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fs::read_to_string(build_calls)
        .expect("build calls")
        .contains("/UpdateDBCfg"));
    assert!(fs::read_to_string(test_calls)
        .expect("test calls")
        .contains("RunUnitTests="));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("started_at: "));
    assert!(!stdout.contains("test: enterprise run"));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    // Самая крупная форма раннера — разобранный отчёт, исход и артефакты в одном
    // объекте; без живой сверки её держала только сверка схемы с типом.
    support::command_data::assert_data_matches_its_command_form(&payload, "`test --full`");
    assert_eq!(payload["data"]["report"]["summary"]["total"], 1);
    assert_eq!(
        payload["data"]["report"]["suites"][0]["cases"][0]["name"],
        "ok"
    );
    assert_eq!(payload["data"]["retained_paths"], Value::Null);
}

/// `test` на базе без памяти о ней отказывает так же, как `push`: род `untracked_base`, те же
/// выходы, платформа не запускается, а шаг сборки называет отказ, а не «build failed».
#[test]
fn a_test_on_a_base_without_memory_is_refused_like_a_push() {
    let (dir, config_path, build_calls, test_calls, _captured_config) = setup_project(
        "work",
        JUNIT_SMOKE_REPORT_FIXTURE,
        "12:00:00.000 [INF] ok",
        0,
        false,
        5,
        None,
    );
    fs::remove_dir_all(dir.path().join("project").join(".local").join("infobases"))
        .expect("forget the base");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(output.status.code(), Some(3), "{payload}");
    assert_eq!(payload["error"]["code"], "untracked_base", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "pull", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("push --force`"), "{message}");
    let build_step = payload["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|step| step["name"] == "build")
        .expect("build step");
    let step = build_step["message"].as_str().expect("step message");
    assert!(step.contains("no memory of"), "{payload}");
    assert!(!step.contains("build failed"), "{payload}");
    assert!(!build_calls.exists(), "the platform does not start");
    assert!(!test_calls.exists(), "no test runs");
}

#[test]
fn test_yaxunit_no_build_skips_build_for_prepared_file_infobase() {
    let (dir, config_path, build_calls, test_calls, _captured_config) = setup_project(
        "work",
        JUNIT_SMOKE_REPORT_FIXTURE,
        "12:00:00.000 [INF] ok",
        0,
        false,
        5,
        None,
    );
    let infobase_path = dir.path().join("prepared-ib");
    configure_file_infobase(&config_path, &infobase_path, FileInfobaseState::Prepared);
    let database_path = infobase_path.join("1Cv8.1CD");
    let database_before = fs::read(&database_path).expect("database contents before test");
    let modified_before = fs::metadata(&database_path)
        .and_then(|metadata| metadata.modified())
        .expect("database timestamp before test");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--no-push",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(output.status.success());
    assert!(
        !build_calls.exists(),
        "no-build must not invoke Designer build"
    );
    assert!(test_calls.exists(), "test engine must still run");
    assert_eq!(
        fs::read(&database_path).expect("database contents after test"),
        database_before
    );
    assert_eq!(
        fs::metadata(&database_path)
            .and_then(|metadata| metadata.modified())
            .expect("database timestamp after test"),
        modified_before
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    let build_step = payload["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .find(|step| step["name"] == "build")
        .expect("build step");
    assert_eq!(build_step["status"], "skipped");
}

#[test]
fn test_no_build_does_not_require_edt_source_tree() {
    let (dir, config_path, build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);
    configure_file_infobase(
        &config_path,
        &dir.path().join("prepared-edt-ib"),
        FileInfobaseState::Prepared,
    );
    let config = fs::read_to_string(&config_path).expect("config");
    fs::write(
        &config_path,
        config.replace("format: DESIGNER", "format: EDT"),
    )
    .expect("EDT config");
    fs::remove_dir_all(dir.path().join("project").join("main")).expect("remove sources");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--no-push",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!build_calls.exists());
    assert!(test_calls.exists());
}

#[test]
fn test_yaxunit_no_build_runs_for_server_infobase() {
    let (_dir, config_path, build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);
    configure_server_infobase(&config_path);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--no-push",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(output.status.success());
    assert!(!build_calls.exists());
    assert!(test_calls.exists());
}

/// Автономная цель в местном слое: `body` — поля базы `origin` с отступом в четыре пробела.
fn write_standalone_origin(config_path: &Path, body: &str) {
    fs::write(
        config_path.with_file_name("v8project.local.yaml"),
        format!("infobases:\n  origin:\n{body}"),
    )
    .expect("local config");
}

fn run_prepared_yaxunit(config_path: &Path) -> std::process::Output {
    v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--no-push",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run")
}

/// Клиент тестов идёт к автономной цели по строке прямого шлюза ключом `/S` и получает
/// реквизиты базы — по тому же правилу адреса, что `launch` без `--via`.
#[test]
fn a_test_client_goes_by_the_direct_gate_of_a_standalone_server() {
    let (_dir, config_path, build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);
    write_standalone_origin(
        &config_path,
        "    connection: 'Srvr=127.0.0.1:1541;Ref=demo'\n    user: Admin\n    password: s3cret\n    web:\n      url: 'http://localhost/standalone'\n    standalone: {}\n",
    );

    let output = run_prepared_yaxunit(&config_path);

    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!build_calls.exists());
    let calls = fs::read_to_string(test_calls).expect("test calls");
    assert!(
        calls.contains("/S 127.0.0.1:1541\\demo /N Admin /P s3cret"),
        "{calls}"
    );
    assert!(!calls.contains("/WS"), "{calls}");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("s3cret"),
        "ответ не должен нести пароль"
    );
}

/// Без строки прямого шлюза клиент тестов получает адрес /WS и реквизиты ИБ.
#[test]
fn a_test_client_without_the_direct_gate_goes_by_the_web_address() {
    let (dir, config_path, build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);
    let exchange = dir.path().join("exchange");
    fs::create_dir_all(&exchange).expect("exchange");
    write_standalone_origin(
        &config_path,
        &format!(
            "    user: Admin\n    password: s3cret\n    web:\n      url: 'http://localhost/standalone'\n    standalone:\n      gate: 127.0.0.1:1543\n      exchange:\n        dir: '{}'\n",
            exchange.display()
        ),
    );

    let output = run_prepared_yaxunit(&config_path);

    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!build_calls.exists());
    let calls = fs::read_to_string(test_calls).expect("test calls");
    assert!(calls.contains("/WS http://localhost/standalone"), "{calls}");
    assert!(!calls.contains("/S "), "{calls}");
    assert!(
        calls.contains("/WS http://localhost/standalone /N Admin /P s3cret"),
        "{calls}"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("s3cret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("s3cret"));
}

#[test]
fn test_no_build_rejects_missing_file_infobase_before_platform_launch() {
    let (dir, config_path, build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);
    configure_file_infobase(
        &config_path,
        &dir.path().join("missing-marker-ib"),
        FileInfobaseState::MissingMarker,
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--no-push",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(!output.status.success());
    assert!(!build_calls.exists());
    assert!(!test_calls.exists());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(
        payload["data"]["execution"]["errors"][0]["code"],
        "infobase_unavailable"
    );
}

#[test]
fn test_run_appends_enterprise_additional_launch_keys() {
    let (_dir, config_path, _build_calls, test_calls, _captured_config) =
        setup_project_with_additional_launch_keys(
            "work",
            JUNIT_SMOKE_REPORT_FIXTURE,
            "12:00:00.000 [INF] ok",
            0,
            false,
            5,
            None,
            &["/TESTMANAGER", "/TCUser", "ci-user"],
        );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = fs::read_to_string(test_calls).expect("test calls");
    assert!(calls.contains("RunUnitTests="));
    assert!(calls.contains("/TESTMANAGER"));
    assert!(calls.contains("/TCUser"));
    assert!(calls.contains("ci-user"));
}

#[test]
fn test_text_output_splits_pipeline_into_timeline_stages() {
    let (_dir, config_path, _build_calls, _test_calls, _captured_config) = setup_project(
        "work",
        JUNIT_SMOKE_REPORT_FIXTURE,
        "12:00:00.000 [INF] ok",
        0,
        false,
        5,
        None,
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(stdout.contains("● Tests completed successfully"));
    assert!(stdout.contains("◌ test: build prerequisite"));
    assert!(stdout.contains("◌ test: enterprise run"));
    assert!(!stdout.contains("started_at: "));
    assert!(stdout.contains("│   target: all"));
    assert!(stdout.contains("│   summary: total=1, passed=1, failed=0, skipped=0, errors=0"));
    assert!(!stdout.contains("prepare artifacts"));
    assert!(!stdout.contains("parse JUnit report"));
    assert!(!stdout.contains("parse runner log"));
    assert!(!stdout.contains("secret"));
    assert!(!stdout.contains(" INFO "));
    assert!(!stdout.contains("Test target: all"));
    assert!(!stdout.contains("Summary: total="));
    assert!(!stdout.contains("starting test run"));
    assert!(!stdout.contains("preparing test run artifacts"));
    assert!(!stdout.contains("launching enterprise test run"));
    assert!(!stdout.contains("parsing JUnit report"));
}

#[test]
fn test_command_streams_enterprise_stage_before_runner_finishes() {
    let (dir, config_path, _build_calls, test_calls, captured_config) = setup_project(
        "work",
        JUNIT_SMOKE_REPORT_FIXTURE,
        "12:00:00.000 [INF] ok",
        0,
        false,
        5,
        None,
    );
    let runner_started = dir.path().join("runner-started");
    let release_runner = dir.path().join("release-runner");
    write_script(
        &dir.path().join("platform").join("bin").join("1cv8c"),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\npayload=\"\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/C\" ]; then payload=\"$arg\"; fi\n  case \"$arg\" in /C*) payload=\"${{arg#/C}}\" ;; esac\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\ncfg=$(printf '%s' \"$payload\" | sed 's/^\"//; s/\"$//; s/^RunUnitTests=//')\ncp \"$cfg\" '{}'\ntouch '{}'\nwhile [ ! -f '{}' ]; do sleep 0.05; done\nreport=$(awk -F '\"' '/reportPath/ {{print $4; exit}}' \"$cfg\")\nylog=$(awk -F '\"' '/\"file\"/ {{print $4; exit}}' \"$cfg\")\nmkdir -p \"$(dirname \"$report\")\" \"$(dirname \"$ylog\")\" \"$(dirname \"$out\")\"\ncat <<'XML' > \"$report\"\n{}\nXML\ncat <<'LOG' > \"$ylog\"\n12:00:00.000 [INF] ok\nLOG\nprintf 'platform ok\\n' > \"$out\"\nexit 0",
            test_calls.display(),
            captured_config.display(),
            runner_started.display(),
            release_runner.display(),
            JUNIT_SMOKE_REPORT_FIXTURE
        ),
    );

    let mut command = v8_runner_command();
    command
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "--log-level",
            "warn",
            "test",
            "yaxunit",
            "all",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().expect("spawn command");
    let stdout = child.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let saw_enterprise_stage = wait_for_received_line(
        &rx,
        Duration::from_secs(5),
        Duration::from_millis(100),
        |line| line.contains("◌ test: enterprise run"),
    );

    let runner_started_before_release = wait_for_file(&runner_started, Duration::from_secs(5));
    let early_status = child.try_wait().ok().flatten();
    fs::write(&release_runner, b"release").expect("release runner");

    let status = child.wait().expect("wait");
    assert!(saw_enterprise_stage, "enterprise stage was not streamed");
    assert!(
        runner_started_before_release,
        "enterprise runner did not reach handshake"
    );
    assert!(
        early_status.is_none(),
        "process finished before release handshake"
    );
    assert!(status.success());
}

#[test]
fn test_text_output_surfaces_failure_code_and_retained_artifacts() {
    let (_dir, config_path, _build_calls, _test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 1, Some(2));

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("✖ Tests failed"));
    assert!(stdout.contains("✗ enterprise run: runtime error: enterprise test run timed out"));
    assert!(stdout.contains("[warning] enterprise test run timed out"));
    assert!(stdout.contains("[artifact] run_dir -> "));
    assert!(stdout.contains("[diagnostic] platform_log -> "));
}

#[test]
fn test_text_output_surfaces_success_log_findings_without_full_step_noise() {
    let (_dir, config_path, _build_calls, _test_calls, _captured_config) = setup_project(
        "work",
        JUNIT_SMOKE_REPORT_FIXTURE,
        YAXUNIT_LOG_FIXTURE,
        0,
        false,
        5,
        None,
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("▲ Tests completed with warnings"));
    assert!(stdout.contains("[error:test_report]"));
    assert!(!stdout.contains("prepare artifacts"));
}

#[test]
fn test_accepts_explicit_client_mode_for_vanessa_and_yaxunit() {
    let (dir, config_path, _build_calls, test_calls, _captured_config) = setup_project(
        "work",
        JUNIT_SMOKE_REPORT_FIXTURE,
        "12:00:00.000 [INF] ok",
        0,
        false,
        5,
        None,
    );
    write_script(
        &dir.path().join("platform").join("bin").join("1cv8"),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\npayload=\"\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/C\" ]; then payload=\"$arg\"; fi\n  case \"$arg\" in /C*) payload=\"${{arg#/C}}\" ;; esac\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif printf '%s' \"$payload\" | grep -F -q -- 'RunUnitTests='; then\n  cfg=$(printf '%s' \"$payload\" | sed 's/^\"//; s/\"$//; s/^RunUnitTests=//')\n  report=$(awk -F '\"' '/reportPath/ {{print $4; exit}}' \"$cfg\")\n  ylog=$(awk -F '\"' '/\"file\"/ {{print $4; exit}}' \"$cfg\")\n  mkdir -p \"$(dirname \"$report\")\" \"$(dirname \"$ylog\")\"\n  cat <<'XML' > \"$report\"\n{}\nXML\n  cat <<'LOG' > \"$ylog\"\n12:00:00.000 [INF] ok\nLOG\n  if [ -n \"$out\" ]; then mkdir -p \"$(dirname \"$out\")\" && : > \"$out\"; fi\n  exit 0\nfi\nif [ -n \"$out\" ]; then printf 'build /P secret\\n' > \"$out\"; fi\nexit 0",
            test_calls.display(),
            JUNIT_SMOKE_REPORT_FIXTURE
        ),
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--client-mode",
            "ordinary",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = fs::read_to_string(test_calls).expect("test calls");
    assert!(calls.contains("/RunModeOrdinaryApplication"));
}

#[test]
fn test_rejects_c_and_execute_on_test_surface() {
    let (_dir, config_path, _build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "test",
            "--c",
            "ignored",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(!output.status.success());
    assert_ne!(output.status.code(), Some(0));
    assert!(!test_calls.exists());
}

#[test]
fn test_rejects_reserved_raw_launch_payloads() {
    let (_dir, config_path, _build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);

    for raw_key in ["/C\"RunOther\"", "/C RunOther", "/Execute:tool.epf"] {
        let output = v8_runner_command()
            .args([
                "--config",
                &config_path.display().to_string(),
                "test",
                "--raw-key",
                raw_key,
                "yaxunit",
                "all",
            ])
            .output()
            .expect("run");

        assert!(
            !output.status.success(),
            "raw key should be rejected: {raw_key}"
        );
        assert_ne!(output.status.code(), Some(0));
        assert!(String::from_utf8_lossy(&output.stderr).contains("does not support raw /C"));
    }
    assert!(!test_calls.exists());
}

#[test]
fn test_va_builds_vanessa_command_and_overlay() {
    let (_dir, config_path, build_calls, test_calls, captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &["/VAUSER", "ci-user"]);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "va",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fs::read_to_string(build_calls)
        .expect("build calls")
        .contains("/UpdateDBCfg"));

    let calls = fs::read_to_string(test_calls).expect("test calls");
    assert!(calls.contains("/Execute"));
    assert!(calls.contains("vanessa-automation.epf"));
    assert!(calls.contains("StartFeaturePlayer;VAParams="));
    assert!(calls.contains("/TESTMANAGER"));
    assert!(calls.contains("/VAUSER"));
    assert!(calls.contains("ci-user"));

    let params: Value =
        serde_json::from_slice(&fs::read(captured_params).expect("params")).expect("params json");
    assert_eq!(params["existing"], true);
    assert!(params["WorkspaceRoot"]
        .as_str()
        .expect("WorkspaceRoot")
        .contains("/project"));
    assert_eq!(params["ОстановкаПриВозникновенииОшибки"], false);
    assert_eq!(params["ВыполнитьСценарии"], true);
    assert_eq!(params["ЗавершитьРаботуСистемы"], true);
    assert_eq!(params["ДелатьОтчетВФорматеjUnit"], true);
    assert!(params["КаталогВыгрузкиJUnit"]
        .as_str()
        .expect("КаталогВыгрузкиJUnit")
        .contains("/junit"));
    assert_eq!(params["ДелатьЛогВыполненияСценариевВТекстовыйФайл"], true);
    assert_eq!(params["ВыводитьВЛогВыполнениеШагов"], true);
    assert_eq!(params["ПодробныйЛогВыполненияСценариев"], 1);
    assert_eq!(params["ВыгружатьСтатусВыполненияСценариевВФайл"], true);
    assert!(params["ПутьКФайлуДляВыгрузкиСтатусаВыполненияСценариев"]
        .as_str()
        .expect("status path")
        .ends_with("/va-status.log"));
    assert!(params["ИмяФайлаЛогВыполненияСценариев"]
        .as_str()
        .expect("text log path")
        .ends_with("/runner.log"));
    assert!(params["КаталогФич"]
        .as_str()
        .expect("КаталогФич")
        .contains("/features/smoke"));
    assert_eq!(params["СписокФичДляВыполнения"][0], "login");
    assert_eq!(params["СписокТеговОтбор"][0], "smoke");
    assert_eq!(params["СписокТеговИсключение"][0], "draft");
    assert_eq!(params["СписокСценариевДляВыполнения"][0], "Проверка логина");

    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["data"]["report"]["summary"]["total"], 1);
    assert_eq!(
        payload["data"]["report"]["extracted_errors"][0],
        "Ошибка VA из текстового лога"
    );
}

#[test]
fn test_va_directs_nested_junit_directory_into_the_run() {
    let (dir, config_path, _build_calls, _test_calls, captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &[]);
    let template_junit_dir = dir.path().join("build").join("out").join("junit");
    let template = serde_json::json!({
        "existing": true,
        "КаталогВыгрузкиJUnit": template_junit_dir.display().to_string(),
        "ОтчетJUnit": {
            "КаталогВыгрузкиJUnit": template_junit_dir.display().to_string(),
            "ИмяФайлаОтчета": "keep-me",
        },
    });
    fs::write(
        dir.path().join("cfg").join("va-base.json"),
        serde_json::to_vec_pretty(&template).expect("template json"),
    )
    .expect("params template");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "va",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let params: Value =
        serde_json::from_slice(&fs::read(captured_params).expect("params")).expect("params json");
    let top_level = params["КаталогВыгрузкиJUnit"]
        .as_str()
        .expect("КаталогВыгрузкиJUnit");
    assert!(top_level.ends_with("/junit"), "{top_level}");
    assert_ne!(top_level, template_junit_dir.display().to_string());
    assert_eq!(params["ОтчетJUnit"]["КаталогВыгрузкиJUnit"], top_level);
    assert_eq!(params["ОтчетJUnit"]["ИмяФайлаОтчета"], "keep-me");
    assert!(
        !template_junit_dir.exists(),
        "the report must not land in the template directory"
    );

    // Раннер ищет отчёт только в каталоге своего прогона: разобранный итог значит, что
    // отчёт лёг туда, а не в каталог шаблона.
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["data"]["report"]["summary"]["total"], 1);
}

#[test]
fn test_va_creates_the_nested_junit_directory_when_the_template_lacks_it() {
    let (_dir, config_path, _build_calls, _test_calls, captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &[]);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "va",
        ])
        .output()
        .expect("run");

    assert!(output.status.success());
    let params: Value =
        serde_json::from_slice(&fs::read(captured_params).expect("params")).expect("params json");
    assert_eq!(
        params["ОтчетJUnit"]["КаталогВыгрузкиJUnit"],
        params["КаталогВыгрузкиJUnit"]
    );
}

#[test]
fn test_va_no_build_skips_build_for_prepared_file_infobase() {
    let (dir, config_path, build_calls, test_calls, _captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &[]);
    let infobase_path = dir.path().join("prepared-va-ib");
    configure_file_infobase(&config_path, &infobase_path, FileInfobaseState::Prepared);
    let database_path = infobase_path.join("1Cv8.1CD");
    let database_before = fs::read(&database_path).expect("database contents before test");
    let modified_before = fs::metadata(&database_path)
        .and_then(|metadata| metadata.modified())
        .expect("database timestamp before test");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--no-push",
            "va",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !build_calls.exists(),
        "no-build must not invoke Designer build"
    );
    assert!(test_calls.exists(), "Vanessa test engine must still run");
    assert_eq!(
        fs::read(&database_path).expect("database contents after test"),
        database_before
    );
    assert_eq!(
        fs::metadata(&database_path)
            .and_then(|metadata| metadata.modified())
            .expect("database timestamp after test"),
        modified_before
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert!(payload["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .any(|step| step["name"] == "build" && step["status"] == "skipped"));
}

#[test]
fn test_va_cli_filter_options_override_configured_profile_lists() {
    let (_dir, config_path, _build_calls, _test_calls, captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &[]);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "va",
            "--feature",
            "checkout",
            "--filter-tag",
            "@critical",
            "--ignore-tag",
            "@flaky",
            "--scenario-filter",
            "Проверка оформления",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let params: Value =
        serde_json::from_slice(&fs::read(captured_params).expect("params")).expect("params json");
    assert_eq!(params["СписокФичДляВыполнения"][0], "checkout");
    assert_eq!(params["СписокТеговОтбор"][0], "critical");
    assert_eq!(params["СписокТеговИсключение"][0], "flaky");
    assert_eq!(
        params["СписокСценариевДляВыполнения"][0],
        "Проверка оформления"
    );
}

#[test]
fn test_va_preserves_workspace_root_from_params_template() {
    let (dir, config_path, _build_calls, _test_calls, captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &[]);
    fs::write(
        dir.path().join("cfg").join("va-base.json"),
        "{\n  \"existing\": true,\n  \"WorkspaceRoot\": \"/configured/workspace\"\n}\n",
    )
    .expect("params template");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "va",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let params: Value =
        serde_json::from_slice(&fs::read(captured_params).expect("params")).expect("params json");
    assert_eq!(params["WorkspaceRoot"], "/configured/workspace");
}

#[test]
fn test_va_rejects_semicolon_in_generated_params_path() {
    let (_dir, config_path, _build_calls, test_calls, _captured_params) =
        setup_va_project_with_work_name(JUNIT_SMOKE_REPORT_FIXTURE, &[], "bad;work");

    let output = v8_runner_command()
        .args(["--config", &config_path.display().to_string(), "test", "va"])
        .output()
        .expect("run");

    assert!(!output.status.success());
    assert_ne!(output.status.code(), Some(0));
    assert!(!test_calls.exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("must not contain ';'"));
}

#[test]
fn test_va_does_not_duplicate_explicit_testmanager_raw_key() {
    let (_dir, config_path, _build_calls, test_calls, _captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &["/TESTMANAGER"]);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "test",
            "--raw-key",
            "/TESTMANAGER",
            "va",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let calls = fs::read_to_string(test_calls).expect("test calls");
    let test_manager_count = calls
        .split_whitespace()
        .filter(|arg| arg.eq_ignore_ascii_case("/TESTMANAGER"))
        .count();
    assert_eq!(test_manager_count, 1);
}

#[test]
fn test_va_adds_testmanager_when_raw_value_matches_name() {
    let (_dir, config_path, _build_calls, test_calls, _captured_params) =
        setup_va_project(JUNIT_SMOKE_REPORT_FIXTURE, &[]);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "test",
            "--raw-key",
            "/VAUser",
            "--raw-key",
            "TESTMANAGER",
            "va",
        ])
        .output()
        .expect("run");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let calls = fs::read_to_string(test_calls).expect("test calls");
    assert!(calls.contains("/VAUser"));
    assert!(calls.contains("TESTMANAGER"));
    assert!(calls
        .split_whitespace()
        .any(|arg| arg.eq_ignore_ascii_case("/TESTMANAGER")));
}

#[test]
fn test_module_build_failure_prevents_enterprise_launch() {
    let (_dir, config_path, _build_calls, test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, true, 5, None);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "module",
            "Foo",
        ])
        .output()
        .expect("run");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(4));
    assert!(!test_calls.exists());

    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["data"]["error_kind"], "build_failed");
}

#[test]
fn test_module_refuses_unforced_designer_extension_load_before_enterprise_launch() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let edt_cli_path = dir.path().join("edt").join("1cedtcli");
    let config_path = base_path.join("v8project.yaml");
    let build_calls = dir.path().join("build.calls.log");
    let test_calls = dir.path().join("test.calls.log");
    let edt_calls = dir.path().join("edt.calls.log");
    let captured_config = dir.path().join("captured-config.json");

    fs::create_dir_all(base_path.join("configuration").join("Catalogs.Items"))
        .expect("configuration");
    fs::create_dir_all(base_path.join("exts").join("client-mcp")).expect("extension");
    fs::create_dir_all(&work_path).expect("work");
    write_native_edt_project(
        &base_path.join("configuration"),
        "configuration",
        V8_CONFIGURATION_NATURE,
        None,
    );
    fs::write(
        base_path
            .join("configuration")
            .join("Catalogs.Items")
            .join("ObjectModule.bsl"),
        "procedure Test() endprocedure",
    )
    .expect("configuration bsl");
    fs::write(
        base_path
            .join("configuration")
            .join("Catalogs.Items")
            .join("ObjectModule.xml"),
        "<MetaDataObject />",
    )
    .expect("configuration xml");
    write_native_edt_project(
        &base_path.join("exts").join("client-mcp"),
        "client_mcp",
        V8_EXTENSION_NATURE,
        Some("configuration"),
    );
    fs::write(
        base_path.join("exts").join("client-mcp").join("Module.bsl"),
        "procedure Test() endprocedure",
    )
    .expect("extension bsl");

    write_build_script(&install_dir.join("bin").join("1cv8"), &build_calls, false);
    write_test_script(
        &install_dir.join("bin").join("1cv8c"),
        &test_calls,
        &captured_config,
        JUNIT_SMOKE_REPORT_FIXTURE,
        YAXUNIT_LOG_FIXTURE,
        0,
        None,
    );
    write_edt_script(&edt_cli_path, &edt_calls);

    let config = format!(
        "workPath: '{}'\nformat: EDT\ntests:\n  execution_timeout_seconds: 5\nsource-set:\n  - name: configuration\n    type: CONFIGURATION\n    path: configuration\n  - name: client_mcp\n    type: EXTENSION\n    path: exts/client-mcp\ntools:\n  platform:\n    path: '{}'\n  edt_cli:\n    path: '{}'\n",
        work_path.display(),
        install_dir.display(),
        edt_cli_path.display(),
    );
    fs::write(&config_path, config).expect("config");
    write_local_origin(&config_path, &format!("File={tmp}/ib"), None);

    let first = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "build",
            "--force",
        ])
        .output()
        .expect("prime build");
    assert!(first.status.success());

    fs::write(
        base_path.join("exts").join("client-mcp").join("Module.bsl"),
        "procedure Test()\n  // changed after snapshot\nendprocedure",
    )
    .expect("modify extension");

    fs::remove_file(&build_calls).expect("clear fixture build calls");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "module",
            "ClientMcpSmoke",
        ])
        .output()
        .expect("run");

    assert!(!output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false, "{payload}");
    assert_eq!(payload["data"]["error_kind"], "build_failed", "{payload}");
    assert!(!build_calls.exists(), "no source-set loaded");
    assert!(!test_calls.exists(), "test client was not started");
}

#[test]
fn repeated_test_skips_unchanged_source_backed_tool_extension_build() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let edt_cli_path = dir.path().join("edt").join("1cedtcli");
    let config_path = base_path.join("v8project.yaml");
    let build_calls = dir.path().join("build.calls.log");
    let test_calls = dir.path().join("test.calls.log");
    let edt_calls = dir.path().join("edt.calls.log");
    let captured_config = dir.path().join("captured-config.json");
    let tool_source = base_path.join("tools").join("client-mcp");

    fs::create_dir_all(&work_path).expect("work");
    write_native_edt_project(
        &base_path.join("configuration"),
        "configuration",
        V8_CONFIGURATION_NATURE,
        None,
    );
    write_native_edt_project(
        &tool_source,
        "client-mcp-project",
        V8_EXTENSION_NATURE,
        Some("configuration"),
    );

    write_build_script(&install_dir.join("bin").join("1cv8"), &build_calls, false);
    write_test_script(
        &install_dir.join("bin").join("1cv8c"),
        &test_calls,
        &captured_config,
        JUNIT_SMOKE_REPORT_FIXTURE,
        YAXUNIT_LOG_FIXTURE,
        0,
        None,
    );
    write_edt_script(&edt_cli_path, &edt_calls);

    let config = format!(
        "workPath: '{}'\nformat: EDT\ntests:\n  execution_timeout_seconds: 5\nsource-set:\n  - name: configuration\n    type: CONFIGURATION\n    path: configuration\ntools:\n  platform:\n    path: '{}'\n  edt_cli:\n    path: '{}'\n  client_mcp:\n    extension:\n      name: client_mcp\n      source:\n        path: '{}'\n        format: EDT\n",
        work_path.display(),
        install_dir.display(),
        edt_cli_path.display(),
        tool_source.display(),
    );
    fs::write(&config_path, config).expect("config");
    write_local_origin(&config_path, &format!("File={tmp}/ib"), None);
    support::memory::remember_base(
        &base_path,
        "origin",
        support::memory::Base::File(&bases.path().join("ib")),
        &[support::memory::Set::configuration(
            "configuration",
            &base_path.join("configuration"),
        )],
    );

    let first = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("first test");
    assert!(
        first.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        first.status.code(),
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(fs::read_to_string(&edt_calls)
        .expect("first edt calls")
        .contains("export --project-name client-mcp-project"));
    assert!(fs::read_to_string(&build_calls)
        .expect("first build calls")
        .contains("-Extension client_mcp"));

    remove_file_if_exists(&build_calls);
    remove_file_if_exists(&edt_calls);
    remove_file_if_exists(&test_calls);

    let second = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("second test");

    assert!(
        second.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        second.status.code(),
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        !edt_calls.exists(),
        "unchanged nested test build must not run EDT export"
    );
    assert!(
        !build_calls.exists(),
        "unchanged nested test build must not load/apply tool extension"
    );
    assert!(fs::read_to_string(&test_calls)
        .expect("second test calls")
        .contains("RunUnitTests="));
}

#[test]
fn scoped_yaxunit_never_launches_without_confirmed_dependency_state() {
    let (dir, config, _build_calls, test_calls, _) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 5, None);
    let ib = dir.path().join("test-ib");
    let sibling = dir.path().join("sibling");
    configure_file_infobase(&config, &ib, FileInfobaseState::Prepared);
    fs::create_dir_all(&sibling).expect("second IB");
    let sibling_marker = sibling.join("1Cv8.1CD");
    fs::write(&sibling_marker, "independent database").expect("second IB marker");
    let local = config.with_file_name("v8project.local.yaml");
    let mut local_yaml = fs::read_to_string(&local).expect("local origin YAML");
    local_yaml.push_str(&format!(
        "  sibling:\n    connection: 'File={}'\n",
        sibling.display()
    ));
    fs::write(&local, local_yaml).expect("named targets");
    let target = config.parent().expect("project");
    for name in ["YaXUnit", "Tests", "Other"] {
        let root = target.join(name);
        fs::create_dir_all(&root).expect("extension directory");
        fs::write(root.join("Configuration.xml"), format!(
            "<MetaDataObject><Configuration><Properties><Name>{name}</Name></Properties></Configuration></MetaDataObject>"
        )).expect("extension descriptor");
    }
    let text = fs::read_to_string(&config).expect("config").replace(
        "source-set:\n",
        "source-set:\n  - { name: Tests, type: EXTENSION, path: Tests, dependsOn: [YaXUnit] }\n  - { name: YaXUnit, type: EXTENSION, path: YaXUnit, dependsOn: [main] }\n  - { name: Other, type: EXTENSION, path: Other }\n",
    );
    fs::write(&config, text).expect("declare dependencies");
    let output = v8_runner_command()
        .arg("--config")
        .arg(&config)
        .args([
            "--infobase",
            "origin",
            "--json-message",
            "test",
            "yaxunit",
            "--source-set",
            "Tests",
            "all",
        ])
        .output()
        .expect("run");
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).expect("JSON receipt");
    assert_eq!(receipt["command"], "test", "{receipt}");
    assert_eq!(receipt["ok"], false, "{receipt}");
    assert!(
        matches!(
            receipt["error"]["code"].as_str(),
            Some("untracked_base" | "non_fast_forward")
        ),
        "{receipt}"
    );
    assert!(!test_calls.exists(), "the client was not started");
    assert_eq!(
        fs::read_to_string(&sibling_marker).expect("second IB"),
        "independent database"
    );
}

#[test]
fn yaxunit_full_keeps_cases_and_suite_problems_on_a_red_run() {
    let report = r#"<testsuites>
      <testsuite name="Spec [Server]" package="Tests" classname="Spec" time="0.123">
        <testcase name="pass" classname="Spec" time="0.050"/>
        <testcase name="fail" classname="Spec" time="0.040">
          <failure message="want &amp; got">assertion trace</failure>
        </testcase>
        <testcase name="bad" classname="Spec" time="0.030">
          <error message="threw">exception trace</error>
        </testcase>
        <error message="fixture failed">suite trace /P junit-password</error>
      </testsuite>
    </testsuites>"#;
    let (dir, config, _build, _client, _) = setup_project("work", report, "", 0, false, 5, None);
    configure_file_infobase(
        &config,
        &dir.path().join("prepared"),
        FileInfobaseState::Prepared,
    );
    let output = v8_runner_command()
        .arg("--config")
        .arg(config)
        .args([
            "--json-message",
            "test",
            "--full",
            "--no-push",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");
    assert!(!output.status.success());
    let receipt: Value = serde_json::from_slice(&output.stdout).expect("JSON receipt");
    assert_eq!(receipt["data"]["error_kind"], "test_failures", "{receipt}");
    let report = &receipt["data"]["report"];
    assert_eq!(report["summary"]["total"], 3);
    assert_eq!(report["summary"]["passed"], 1);
    assert_eq!(report["summary"]["failed"], 1);
    assert_eq!(report["summary"]["errors"], 1);
    let suite = &report["suites"][0];
    assert_eq!(suite["package"], "Tests");
    assert_eq!(suite["class_name"], "Spec");
    assert_eq!(suite["name"], "Spec [Server]");
    assert_eq!(suite["duration_ms"], 123);
    assert_eq!(suite["cases"][0]["status"], "PASSED");
    assert_eq!(suite["cases"][1]["status"], "FAILED");
    assert_eq!(suite["cases"][1]["failure_message"], "want & got");
    assert_eq!(suite["cases"][2]["status"], "ERROR");
    assert_eq!(suite["problems"][0]["status"], "ERROR");
    assert_eq!(suite["problems"][0]["message"], "fixture failed");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("junit-password"),
        "JUnit diagnostics must mask a password"
    );
}

#[test]
fn yaxunit_distinguishes_an_empty_selection_from_unusable_junit() {
    for (report, expected, has_report) in [
        ("<testsuites/>", "no_tests_selected", true),
        ("   ", "junit_empty", false),
        ("<testsuites><testsuite", "junit_malformed", false),
    ] {
        let (dir, config, _build, _client, _) =
            setup_project("work", report, "", 0, false, 5, None);
        configure_file_infobase(
            &config,
            &dir.path().join("prepared"),
            FileInfobaseState::Prepared,
        );
        let output = run_prepared_yaxunit(&config);
        assert!(!output.status.success());
        let receipt: Value = serde_json::from_slice(&output.stdout).expect("JSON receipt");
        assert_eq!(receipt["data"]["error_kind"], expected, "{receipt}");
        assert_eq!(
            receipt["data"]["report"].is_object(),
            has_report,
            "{receipt}"
        );
    }
}

#[test]
fn test_module_compact_and_full_json_are_stable() {
    let report = r#"
<testsuites>
  <testsuite name="suite">
    <testcase name="ok" classname="Sample" time="0.1"/>
    <testcase name="bad" classname="Sample" time="0.2">
      <failure message="boom">stack trace line 1
stack trace line 2</failure>
    </testcase>
  </testsuite>
</testsuites>
"#;
    let (_dir, config_path, _build_calls, _test_calls, captured_config) =
        setup_project("work", report, YAXUNIT_LOG_FIXTURE, 0, false, 5, None);

    let compact = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "module",
            "Foo",
        ])
        .output()
        .expect("compact");
    assert!(!compact.status.success());
    assert_eq!(compact.status.code(), Some(3));
    let compact_json: Value = serde_json::from_slice(&compact.stdout).expect("compact json");
    assert_eq!(compact_json["data"]["target"]["module"]["name"], "Foo");
    assert!(compact_json["data"]["retained_paths"]["run_dir"].is_string());
    assert_eq!(
        compact_json["data"]["report"]["suites"][0]["cases"]
            .as_array()
            .expect("cases")
            .len(),
        1
    );

    let retained_config_path = compact_json["data"]["retained_paths"]["config_json"]
        .as_str()
        .expect("config path");
    let retained_sentinel = compact_json["data"]["retained_paths"]["sentinel"]
        .as_str()
        .expect("sentinel");
    let retained_config = fs::read_to_string(retained_config_path).expect("retained config");
    assert!(retained_config.contains("\"modules\": ["));
    assert!(Path::new(retained_sentinel).exists());
    assert!(fs::read_to_string(captured_config)
        .expect("captured config")
        .contains("Foo"));

    let full = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "--full",
            "yaxunit",
            "module",
            "Foo",
        ])
        .output()
        .expect("full");
    assert!(!full.status.success());
    let full_json: Value = serde_json::from_slice(&full.stdout).expect("full json");
    assert_eq!(
        full_json["data"]["report"]["suites"][0]["cases"]
            .as_array()
            .expect("cases")
            .len(),
        2
    );

    let mut compact_snapshot = compact_json.clone();
    let mut full_snapshot = full_json.clone();
    scrub_snapshot(&mut compact_snapshot);
    scrub_snapshot(&mut full_snapshot);
    assert_debug_snapshot!("test_module_compact_json", compact_snapshot);
    assert_debug_snapshot!("test_module_full_json", full_snapshot);
}

#[test]
fn test_timeout_retains_artifacts() {
    let (_dir, config_path, _build_calls, _test_calls, _captured_config) =
        setup_project("work", JUNIT_SMOKE_REPORT_FIXTURE, "", 0, false, 1, Some(2));

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "test",
            "yaxunit",
            "all",
        ])
        .output()
        .expect("run");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));

    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["execution"]["status"], "timed_out");
    let platform_log = payload["data"]["retained_paths"]["platform_log"]
        .as_str()
        .expect("platform log");
    assert!(!platform_log.is_empty());
}

/// #4: конфиг во вложенном каталоге, команда из корня рабочего каталога. Один относительный
/// `tools.va.epf_path` даёт один абсолютный путь в проверке конфигурации, в `/Execute`
/// `test va` и от `WorkspaceRoot` порождённых VAParams, по которому Vanessa разрешает
/// относительные пути своих параметров.
#[test]
fn vanessa_resolves_a_relative_epf_path_from_a_nested_config_directory() {
    let dir = temp_workspace();
    let workspace = dir.path().join("workspace");
    let profile_dir = workspace.join(".local").join("profiles");
    let install_dir = dir.path().join("platform");
    let build_calls = dir.path().join("build.calls.log");
    let test_calls = dir.path().join("test.calls.log");
    let captured_params = dir.path().join("captured-va-params.json");
    let epf_relative = Path::new("build").join("tools").join("vanessa.epf");
    let epf = profile_dir.join(&epf_relative);
    fs::create_dir_all(epf.parent().expect("epf dir")).expect("epf dir");
    fs::create_dir_all(profile_dir.join("main")).expect("main");
    fs::create_dir_all(profile_dir.join("features")).expect("features");
    fs::write(&epf, "epf").expect("epf");
    fs::write(profile_dir.join("va.json"), "{}\n").expect("params");
    fs::write(
        profile_dir.join("features").join("login.feature"),
        "Feature: Login\n",
    )
    .expect("feature");
    fs::write(
        profile_dir.join("main").join("Module.bsl"),
        "procedure Test() endprocedure",
    )
    .expect("module");
    write_build_script(&install_dir.join("bin").join("1cv8"), &build_calls, false);
    write_va_test_script(
        &install_dir.join("bin").join("1cv8c"),
        &test_calls,
        &captured_params,
        JUNIT_SMOKE_REPORT_FIXTURE,
        0,
    );
    let config_path = profile_dir.join("v8project.yaml");
    fs::write(
        &config_path,
        format!(
            "workPath: ./work\nformat: DESIGNER\n{designer_leads}tests:\n  execution_timeout_seconds: 5\n  va:\n    params_path: ./va.json\n    profile: smoke\n    profiles:\n      smoke:\n        feature_path: ./features\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: main\ntools:\n  va:\n    epf_path: ./build/tools/vanessa.epf\n  platform:\n    path: '{}'\n",
            install_dir.display(),
 designer_leads = support::DESIGNER_LEADS,
),
    )
    .expect("config");
    write_local_origin(&config_path, "File=./ib", None);
    support::memory::remember_base(
        &profile_dir,
        "origin",
        support::memory::Base::File(&profile_dir.join("ib")),
        &[support::memory::Set::configuration(
            "main",
            &profile_dir.join("main"),
        )],
    );
    let run_test_va = || {
        v8_runner_command()
            .args([
                "--config",
                ".local/profiles/v8project.yaml",
                "--json-message",
                "test",
                "va",
            ])
            .current_dir(&workspace)
            .output()
            .expect("run")
    };

    let output = run_test_va();
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let config_dir = fs::canonicalize(&profile_dir).expect("canonical config dir");
    let expected_epf = config_dir.join(&epf_relative);
    let calls = fs::read_to_string(&test_calls).expect("test calls");
    assert!(
        calls.contains(&format!("/Execute {} ", expected_epf.display())),
        "{calls}"
    );
    let params = fs::read_to_string(&captured_params).expect("params");
    assert!(!params.contains("/./"), "{params}");
    let params: Value = serde_json::from_str(&params).expect("params json");
    let workspace_root = PathBuf::from(params["WorkspaceRoot"].as_str().expect("WorkspaceRoot"));
    assert_eq!(workspace_root, config_dir);
    assert_eq!(workspace_root.join(&epf_relative), expected_epf);
    assert_eq!(
        params["КаталогФич"].as_str(),
        Some(config_dir.join("features").to_str().expect("utf-8"))
    );

    fs::remove_file(&epf).expect("remove epf");
    let output = run_test_va();
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!(
            "tools.va.epf_path does not exist: {}",
            expected_epf.display()
        )),
        "{stdout}"
    );
}
