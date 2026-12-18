#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rmcp::{
    model::{CallToolRequest, CallToolRequestParams, CancelledNotificationParam, ClientRequest},
    service::PeerRequestOptions,
    transport::{ConfigureCommandExt, TokioChildProcess},
    ServiceError, ServiceExt,
};
use serde_json::{json, Value};
use support::command_data::{assert_data_matches_its_command_form, assert_data_matches_one_of};
use support::{
    hold_workspace_lock, read_line_count, temp_workspace, v8_runner_binary, v8_runner_command,
    wait_for_line_count as wait_for_invocation_count, write_shell_script as write_script,
};

const V8_CONFIGURATION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ConfigurationNature";
const EDT_RUNTIME_VERSION: &str = "8.3.27";
const MCP_ADMISSION_TIMEOUT_MS: u64 = 300_000;
const EDT_COMMAND_TIMEOUT_MS: u64 = 5_000;
const EDT_TIMEOUT_TEST_MS: u64 = 5_000;

fn assert_envelope_success(payload: &Value, command: &str) {
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["command"], command);
    assert!(payload.get("error").is_none());
}

fn assert_envelope_business_failure(payload: &Value, command: &str) {
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], command);
    assert!(payload["error"]["code"].is_string());
    assert!(payload["error"]["kind"].is_string());
    assert!(payload["error"]["message"].is_string());
}

/// Отказ адаптера MCP печатает `data` закреплённой формы, а не произвольный объект.
///
/// Клиент разбирает его до того, как узнал об отказе, поэтому состав полей — такое же
/// обещание, как и состав успешного ответа.
fn assert_matches_the_mcp_refusal_form(data: &Value) {
    assert_data_matches_one_of(data, "the MCP refusal", &["mcp-refusal"]);
}

fn assert_launch_platform_resolution(data: &Value) {
    let binary = data["binary"].as_str().expect("launch binary");
    let resolution = &data["platform_resolution"];
    let path = resolution["path"].as_str().expect("resolution path");
    let installation_root = resolution["installation_root"]
        .as_str()
        .expect("resolution installation root");

    assert_eq!(path, binary);
    assert!(Path::new(path).is_absolute());
    assert!(resolution["version"].is_null());
    assert_eq!(resolution["source"], "explicit");
    assert_eq!(
        Path::new(path)
            .parent()
            .and_then(Path::parent)
            .expect("installation root from binary path")
            .to_string_lossy(),
        installation_root
    );
}

fn run_cli_json(config_path: &Path, args: &[&str]) -> Value {
    let (success, payload) = run_cli_json_with_status(config_path, args);
    assert!(success, "CLI command should succeed: {args:?}");
    payload
}

fn run_cli_json_with_status(config_path: &Path, args: &[&str]) -> (bool, Value) {
    let output = v8_runner_command()
        .arg("--config")
        .arg(config_path)
        .arg("--json-message")
        .args(args)
        .output()
        .expect("run cli command");
    assert!(
        output.stderr.is_empty(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (
        output.status.success(),
        serde_json::from_slice(&output.stdout).expect("cli json envelope"),
    )
}

fn write_config(path: &Path, _base_path: &Path, work_path: &Path, platform_path: &Path) {
    let config = format!(
        "workPath: '{}'\nformat: DESIGNER\n{designer_leads}infobase:\n  connection: 'File=ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  platform:\n    path: '{}'\n",
        work_path.display(),
        platform_path.display(),
 designer_leads = support::DESIGNER_LEADS,
);
    fs::write(path, config).expect("config");
}

fn write_edt_config_with_options(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    edt_path: &Path,
    admission_timeout_ms: u64,
    command_timeout_ms: u64,
    max_concurrent_calls: usize,
) {
    let config = format!(
        "workPath: '{}'\nformat: EDT\ninfobase:\n  connection: 'File=ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/main-edt\nmcp:\n  execution:\n    max_concurrent_calls: {}\n    admission_timeout_ms: {}\ntools:\n  edt_cli:\n    path: '{}'\n    interactive-mode: true\n    command_timeout_ms: {}\n",
        work_path.display(),
        max_concurrent_calls,
        admission_timeout_ms,
        edt_path.display(),
        command_timeout_ms,
    );
    fs::write(path, config).expect("edt config");
}

fn write_designer_config_with_options(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    platform_path: &Path,
    command_timeout_ms: u64,
    max_concurrent_calls: usize,
) {
    let config = format!(
        "workPath: '{}'\nformat: DESIGNER\n{designer_leads}infobase:\n  connection: 'File=ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\nmcp:\n  execution:\n    max_concurrent_calls: {}\ntools:\n  platform:\n    path: '{}'\n  edt_cli:\n    command_timeout_ms: {}\n",
        work_path.display(),
        max_concurrent_calls,
        platform_path.display(),
        command_timeout_ms,
 designer_leads = support::DESIGNER_LEADS,
);
    fs::write(path, config).expect("designer config");
}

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
        "<Configuration />\n",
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

fn setup_project() -> (tempfile::TempDir, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let platform_path = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::create_dir_all(&platform_path).expect("platform");
    write_config(&config_path, &base_path, &work_path, &platform_path);

    (dir, config_path)
}

fn setup_edt_project() -> (tempfile::TempDir, PathBuf) {
    setup_edt_project_with_options(
        "if [ \"$validate_count\" -eq 1 ]; then\n  if [ -n \"$out\" ]; then : > \"$out\"; fi\n  prompt\nelse\n  sleep 8\n  prompt\nfi",
        MCP_ADMISSION_TIMEOUT_MS,
        EDT_TIMEOUT_TEST_MS,
        1,
    )
}

fn setup_edt_project_with_options(
    validate_handler: &str,
    admission_timeout_ms: u64,
    command_timeout_ms: u64,
    max_concurrent_calls: usize,
) -> (tempfile::TempDir, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let edt_dir = dir.path().join("edt");
    let edt_path = edt_dir.join("1cedtcli");
    let config_path = dir.path().join("v8project.yaml");

    write_edt_configuration_source(&base_path.join("main-edt"), "main");
    fs::create_dir_all(&work_path).expect("work");
    fs::create_dir_all(&edt_dir).expect("edt dir");
    write_interactive_edt_script(
        &edt_path,
        &work_path.join("edt-workspace"),
        &dir.path().join("edt-commands.log"),
        validate_handler,
    );
    write_edt_config_with_options(
        &config_path,
        &base_path,
        &work_path,
        &edt_path,
        admission_timeout_ms,
        command_timeout_ms,
        max_concurrent_calls,
    );

    (dir, config_path)
}

fn setup_designer_project_with_options(
    script_body: &str,
    command_timeout_ms: u64,
    max_concurrent_calls: usize,
) -> (tempfile::TempDir, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let platform_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&platform_dir.join("bin").join("1cv8"), script_body);
    write_designer_config_with_options(
        &config_path,
        &base_path,
        &work_path,
        &platform_dir,
        command_timeout_ms,
        max_concurrent_calls,
    );

    (dir, config_path)
}

fn write_designer_suite_config(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    platform_path: &Path,
) {
    let config = format!(
        "workPath: '{}'\nformat: DESIGNER\n{designer_leads}infobase:\n  connection: 'File=ib'\ntests:\n  execution_timeout_seconds: 5\nmcp:\n  execution:\n    max_concurrent_calls: 1\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/main\ntools:\n  platform:\n    path: '{}'\n",
        work_path.display(),
        platform_path.display(),
 designer_leads = support::DESIGNER_LEADS,
);
    fs::write(path, config).expect("designer suite config");
}

fn setup_designer_suite_project() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let platform_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");
    let designer_calls_log = dir.path().join("designer.calls.log");
    let enterprise_calls_log = dir.path().join("enterprise.calls.log");
    let captured_config = dir.path().join("captured-config.json");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(base_path.join("main")).expect("main");
    fs::create_dir_all(&work_path).expect("work");
    fs::write(
        base_path.join("main").join("Module.bsl"),
        "procedure Test() endprocedure",
    )
    .expect("module");
    support::commit_sources(&base_path);

    let designer_script = format!(
        "args=\"$*\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nprintf '%s\\n' \"$args\" >> '{}'\nif [ -n \"$out\" ]; then\n  mkdir -p \"$(dirname \"$out\")\"\n  case \"$args\" in\n    *\"/CheckConfig\"*)\n      cat <<'LOG' > \"$out\"\n{{CommonModules.TestModule(4,2)}}: Ошибка компиляции\n{{1}}: context\nLOG\n      exit 101\n      ;;\n    *)\n      : > \"$out\"\n      ;;\n  esac\nfi\nexit 0",
        designer_calls_log.display()
    );
    write_script(&platform_dir.join("bin").join("1cv8"), &designer_script);

    let enterprise_script = format!(
        "args=\"$*\"\nprintf '%s\\n' \"$args\" >> '{}'\npayload=\"\"\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/C\" ]; then payload=\"$arg\"; fi\n  case \"$arg\" in /C*) payload=\"${{arg#/C}}\" ;; esac\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\ncase \"$args\" in\n  *\"RunUnitTests=\"*)\n    cfg=$(printf '%s' \"$payload\" | sed 's/^\"//; s/\"$//; s/^RunUnitTests=//')\n    cp \"$cfg\" '{}'\n    report=$(awk -F '\"' '/reportPath/ {{print $4; exit}}' \"$cfg\")\n    ylog=$(awk -F '\"' '/\"file\"/ {{print $4; exit}}' \"$cfg\")\n    mkdir -p \"$(dirname \"$report\")\" \"$(dirname \"$ylog\")\"\n    cat <<'XML' > \"$report\"\n<testsuites><testsuite name=\"suite\"><testcase name=\"ok\" classname=\"Sample\" time=\"0.1\"/></testsuite></testsuites>\nXML\n    cat <<'LOG' > \"$ylog\"\n12:00:00.000 [INF] ok\nLOG\n    if [ -n \"$out\" ]; then mkdir -p \"$(dirname \"$out\")\" && : > \"$out\"; fi\n    exit 0\n    ;;\n  *)\n    sleep 1\n    exit 0\n    ;;\nesac",
        enterprise_calls_log.display(),
        captured_config.display()
    );
    write_script(&platform_dir.join("bin").join("1cv8c"), &enterprise_script);

    write_designer_suite_config(&config_path, &base_path, &work_path, &platform_dir);
    // Память о базе, как после её создания раннером: сборка идёт не с первого знакомства.
    support::memory::remember_base(
        config_path.parent().expect("project"),
        "origin",
        support::memory::Base::File(&dir.path().join("ib")),
        &[support::memory::Set::configuration(
            "main",
            &base_path.join("main"),
        )],
    );

    (
        dir,
        config_path,
        designer_calls_log,
        enterprise_calls_log,
        captured_config,
    )
}

fn write_ibcmd_config_with_infobase(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    ibcmd_path: &Path,
    infobase_yaml: &str,
) {
    let config = format!(
        "workPath: '{}'\nformat: DESIGNER\nproviders:\n  build: ibcmd\n  dump: ibcmd\n  infobase.configuration.export: ibcmd\ninfobase:\n{}mcp:\n  execution:\n    max_concurrent_calls: 1\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/main\ntools:\n  platform:\n    path: '{}'\n",
        work_path.display(),
        infobase_yaml,
        ibcmd_path.display(),
    );
    fs::write(path, config).expect("ibcmd config");
}

fn write_ibcmd_script(path: &Path, calls_log: &Path, fail_pattern: Option<&str>) {
    let fail_branch = fail_pattern
        .map(|pattern| {
            format!(
                "if printf '%s' \"$args\" | grep -F -q -- '{}'; then exit 17; fi",
                pattern
            )
        })
        .unwrap_or_default();
    let body = format!(
        "args=\"$*\"\nprintf '%s\\n' \"$args\" >> '{}'\ncase \" $args \" in *\" generation-id \"*) exit 0;; esac\n{}\nmkdir -p \"$(printf '%s' \"$args\" | awk '{{print $NF}}')\"\nexit 0",
        calls_log.display(),
        fail_branch
    );
    write_script(path, &body);
}

fn setup_ibcmd_dump_project(fail_pattern: Option<&str>) -> (tempfile::TempDir, PathBuf, PathBuf) {
    setup_ibcmd_dump_project_with_infobase(fail_pattern, "  connection: 'File=ib'\n")
}

fn setup_ibcmd_dump_project_with_infobase(
    fail_pattern: Option<&str>,
    infobase_yaml: &str,
) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let ibcmd_path = dir.path().join("ibcmd");
    let config_path = dir.path().join("v8project.yaml");
    let calls_log = dir.path().join("ibcmd.calls.log");

    fs::create_dir_all(base_path.join("main")).expect("main");
    fs::create_dir_all(&work_path).expect("work");
    fs::write(base_path.join("main").join("old.txt"), "old").expect("old");
    // Каталог вне системы контроля версий с файлами выгрузка не трогает без согласия.
    support::commit_sources(&base_path);
    write_ibcmd_script(&ibcmd_path, &calls_log, fail_pattern);
    write_ibcmd_config_with_infobase(
        &config_path,
        &base_path,
        &work_path,
        &ibcmd_path,
        infobase_yaml,
    );

    (dir, config_path, calls_log)
}

fn write_interactive_edt_script(
    path: &Path,
    workspace: &Path,
    command_log_path: &Path,
    validate_handler: &str,
) {
    let body = format!(
        "set -eu\n\
         prompt() {{ printf '1C:EDT>'; }}\n\
         workspace='{}'\n\
         cwd=\"$workspace\"\n\
         dirty=0\n\
         validate_count=0\n\
         prompt\n\
         while IFS= read -r line; do\n\
           printf '%s\\n' \"$line\" >> '{}'\n\
           eval \"set -- $line\"\n\
           cmd=\"${{1:-}}\"\n\
           if [ \"$#\" -gt 0 ]; then shift; fi\n\
           case \"$cmd\" in\n\
             cd)\n\
               if [ \"$#\" -eq 0 ]; then\n\
                 printf '%s\\n' \"$cwd\"\n\
               else\n\
                 cwd=\"$1\"\n\
                 if [ \"$cwd\" = \"$workspace\" ]; then dirty=0; fi\n\
               fi\n\
               prompt\n\
               ;;\n\
             validate)\n\
               validate_count=$((validate_count + 1))\n\
               out=\"\"\n\
               project=\"\"\n\
               while [ \"$#\" -gt 0 ]; do\n\
                 case \"$1\" in\n\
                   --file)\n\
                     out=\"$2\"\n\
                     shift 2\n\
                     ;;\n\
                   --project-list)\n\
                     project=\"$2\"\n\
                     shift 2\n\
                     ;;\n\
                   *)\n\
                     shift\n\
                     ;;\n\
                 esac\n\
               done\n\
               {}\n\
               ;;\n\
             *)\n\
               printf 'unknown:%s\\n' \"$line\"\n\
               prompt\n\
               ;;\n\
           esac\n\
         done\n",
        workspace.display(),
        command_log_path.display(),
        validate_handler
    );
    write_script(path, &body);
}

fn schema_supports_type(value: &Value, expected: &str) -> bool {
    value == expected
        || value
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item == expected))
}

#[test]
fn mcp_missing_config_reports_error_on_stderr() {
    let output = v8_runner_command()
        .args([
            "--config",
            "/definitely/missing/v8project.yaml",
            "mcp",
            "serve",
            "stdio",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("config"));
    assert!(stderr.contains("not found"));
}

#[test]
fn mcp_legacy_top_level_connection_reports_error_on_stderr() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let config_path = dir.path().join("v8project.yaml");
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::write(
        &config_path,
        format!(
            "basePath: '{}'\nworkPath: '{}'\nformat: DESIGNER\nconnection: 'File={tmp}/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\n",
            base_path.display(),
            work_path.display()
        ),
    )
    .expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "mcp",
            "serve",
            "stdio",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("legacy top-level key 'connection'"));
}

#[test]
fn mcp_legacy_top_level_credentials_reports_error_on_stderr() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let config_path = dir.path().join("v8project.yaml");
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::write(
        &config_path,
        format!(
            "basePath: '{}'\nworkPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\ncredentials:\n  user: Admin\n  password: secret\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\n",
            base_path.display(),
            work_path.display()
        ),
    )
    .expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "mcp",
            "serve",
            "stdio",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("legacy top-level key 'credentials'"));
}

#[test]
fn mcp_top_level_execution_timeout_seconds_reports_error_on_stderr() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let config_path = dir.path().join("v8project.yaml");
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::write(
        &config_path,
        format!(
            "basePath: '{}'\nworkPath: '{}'\nexecution_timeout_seconds: 300\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\n",
            base_path.display(),
            work_path.display()
        ),
    )
    .expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "mcp",
            "serve",
            "stdio",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("top-level key 'execution_timeout_seconds'"));
    assert!(stderr.contains("tests.execution_timeout_seconds"));
}

#[test]
fn mcp_unsupported_main_config_shape_reports_error_on_stderr() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let config_path = dir.path().join("v8project.yaml");
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::write(
        &config_path,
        format!(
            "workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  platform:\n    typo: value\n",
            work_path.display()
        ),
    )
    .expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "mcp",
            "serve",
            "stdio",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("config contains unsupported key or value"));
}

#[test]
fn mcp_unsupported_local_overlay_shape_reports_error_on_stderr() {
    let (dir, config_path) = setup_project();
    fs::write(
        dir.path().join("v8project.local.yaml"),
        "tools:\n  platform:\n    typo: value\n",
    )
    .expect("local overlay");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "mcp",
            "serve",
            "stdio",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("local config overlay contains unsupported key or value"));
}

#[tokio::test]
async fn mcp_stdio_exposes_expected_tools_and_capabilities() {
    let (_dir, config_path) = setup_project();
    let (transport, _stderr) = TokioChildProcess::builder(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let info = serde_json::to_value(client.peer().peer_info().expect("peer info")).expect("info");
    let tools = client.list_all_tools().await.expect("list tools");

    let mut names: Vec<String> = tools.iter().map(|tool| tool.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "build_project",
            "check_infobase",
            "check_syntax_designer_config",
            "check_syntax_designer_modules",
            "check_syntax_edt",
            "dump_config",
            "launch_app",
            "run_all_tests",
            "run_module_tests",
        ]
    );
    assert!(info["capabilities"]["tools"].is_object());
    assert!(info["capabilities"]["resources"].is_null());
    assert!(info["capabilities"]["prompts"].is_null());

    let launch_schema = tools
        .iter()
        .find(|tool| tool.name == "launch_app")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("launch schema"))
        .expect("launch tool");
    assert_eq!(launch_schema["properties"]["utilityType"]["type"], "string");
    assert!(schema_supports_type(
        &launch_schema["properties"]["mcpScenario"]["type"],
        "string"
    ));
    assert!(schema_supports_type(
        &launch_schema["properties"]["mode"]["type"],
        "string"
    ));
    assert!(schema_supports_type(
        &launch_schema["properties"]["mcpConfig"]["type"],
        "string"
    ));
    assert!(schema_supports_type(
        &launch_schema["properties"]["mcpPort"]["type"],
        "integer"
    ));
    assert!(schema_supports_type(
        &launch_schema["properties"]["waitReady"]["type"],
        "boolean"
    ));

    let module_schema = tools
        .iter()
        .find(|tool| tool.name == "run_module_tests")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("module schema"))
        .expect("module tool");
    assert!(module_schema["required"]
        .as_array()
        .expect("required")
        .iter()
        .any(|value| value == "moduleName"));
    let build_schema = tools
        .iter()
        .find(|tool| tool.name == "build_project")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("build schema"))
        .expect("build tool");
    assert!(schema_supports_type(
        &build_schema["properties"]["fullRebuild"]["type"],
        "boolean"
    ));
    assert!(schema_supports_type(
        &build_schema["properties"]["sourceSet"]["type"],
        "string"
    ));

    let tests_schema = tools
        .iter()
        .find(|tool| tool.name == "run_all_tests")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("tests schema"))
        .expect("tests tool");
    assert!(schema_supports_type(
        &tests_schema["properties"]["full"]["type"],
        "boolean"
    ));
    assert!(schema_supports_type(
        &tests_schema["properties"]["runner"]["type"],
        "string"
    ));
    assert!(schema_supports_type(
        &tests_schema["properties"]["profile"]["type"],
        "string"
    ));
    assert!(schema_supports_type(
        &tests_schema["properties"]["feature"]["type"],
        "array"
    ));
    assert!(schema_supports_type(
        &tests_schema["properties"]["filterTag"]["type"],
        "array"
    ));
    assert!(schema_supports_type(
        &tests_schema["properties"]["ignoreTag"]["type"],
        "array"
    ));
    assert!(schema_supports_type(
        &tests_schema["properties"]["scenarioFilter"]["type"],
        "array"
    ));

    let dump_schema = tools
        .iter()
        .find(|tool| tool.name == "dump_config")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("dump schema"))
        .expect("dump tool");
    assert!(schema_supports_type(
        &dump_schema["properties"]["mode"]["type"],
        "string"
    ));
    assert_eq!(dump_schema["properties"]["objects"]["type"], "array");

    let edt_schema = tools
        .iter()
        .find(|tool| tool.name == "check_syntax_edt")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("edt schema"))
        .expect("edt tool");
    assert!(schema_supports_type(
        &edt_schema["properties"]["projectName"]["type"],
        "string"
    ));

    let designer_config_schema = tools
        .iter()
        .find(|tool| tool.name == "check_syntax_designer_config")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("designer config schema"))
        .expect("designer config tool");
    assert!(schema_supports_type(
        &designer_config_schema["properties"]["allExtensions"]["type"],
        "boolean"
    ));
    assert!(schema_supports_type(
        &designer_config_schema["properties"]["checkUseSynchronousCalls"]["type"],
        "boolean"
    ));

    let designer_modules_schema = tools
        .iter()
        .find(|tool| tool.name == "check_syntax_designer_modules")
        .map(|tool| serde_json::to_value(&tool.input_schema).expect("designer modules schema"))
        .expect("designer modules tool");
    assert!(schema_supports_type(
        &designer_modules_schema["properties"]["server"]["type"],
        "boolean"
    ));
    assert!(schema_supports_type(
        &designer_modules_schema["properties"]["extendedModulesCheck"]["type"],
        "boolean"
    ));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_structured_content_matches_cli_json_envelope() {
    let (_dir, config_path, _designer_calls_log, _enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let cli_build = run_cli_json(&config_path, &["push", "--full"]);
    let cli_test = run_cli_json(&config_path, &["test", "--full", "yaxunit", "all"]);
    let cli_dump = run_cli_json(&config_path, &["dump", "--force"]);
    let (cli_syntax_success, cli_syntax) =
        run_cli_json_with_status(&config_path, &["syntax", "designer-modules", "--server"]);
    assert!(!cli_syntax_success);
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let build_response = client
        .peer()
        .call_tool(CallToolRequestParams::new("build_project").with_arguments(
            serde_json::from_value(json!({ "fullRebuild": true })).expect("arguments"),
        ))
        .await
        .expect("build tool");
    let test_response = client
        .peer()
        .call_tool(CallToolRequestParams::new("run_all_tests"))
        .await
        .expect("test tool");
    let dump_response =
        client
            .peer()
            .call_tool(CallToolRequestParams::new("dump_config").with_arguments(
                serde_json::from_value(json!({ "mode": "FULL" })).expect("arguments"),
            ))
            .await
            .expect("dump tool");
    let syntax_response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("check_syntax_designer_modules").with_arguments(
                serde_json::from_value(json!({ "server": true })).expect("arguments"),
            ),
        )
        .await
        .expect("syntax tool");

    assert_eq!(build_response.is_error, Some(false));
    let build_payload: Value = build_response
        .structured_content
        .expect("build structured payload");
    assert_envelope_success(&build_payload, "push");
    assert_eq!(build_payload["ok"], cli_build["ok"]);
    assert_eq!(build_payload["command"], cli_build["command"]);
    assert_eq!(build_payload["data"]["ok"], cli_build["data"]["ok"]);
    assert_eq!(
        build_payload["data"]["steps"][0]["source_set"],
        cli_build["data"]["steps"][0]["source_set"]
    );
    assert_eq!(
        build_payload["data"]["steps"][0]["mode"],
        cli_build["data"]["steps"][0]["mode"]
    );

    assert_eq!(test_response.is_error, Some(false));
    let test_payload: Value = test_response
        .structured_content
        .expect("test structured payload");
    assert_envelope_success(&test_payload, "test");
    assert_eq!(test_payload["ok"], cli_test["ok"]);
    assert_eq!(test_payload["command"], cli_test["command"]);
    assert_eq!(test_payload["data"]["ok"], cli_test["data"]["ok"]);
    assert_eq!(test_payload["data"]["target"], cli_test["data"]["target"]);
    assert_eq!(
        test_payload["data"]["report"]["summary"]["total"],
        cli_test["data"]["report"]["summary"]["total"]
    );

    assert_eq!(dump_response.is_error, Some(false));
    let dump_payload: Value = dump_response
        .structured_content
        .expect("dump structured payload");
    assert_envelope_success(&dump_payload, "pull");
    assert_eq!(dump_payload["ok"], cli_dump["ok"]);
    assert_eq!(dump_payload["command"], cli_dump["command"]);
    assert_eq!(dump_payload["data"]["ok"], cli_dump["data"]["ok"]);
    assert_eq!(dump_payload["data"]["mode"], cli_dump["data"]["mode"]);
    assert_eq!(
        dump_payload["data"]["source_set"],
        cli_dump["data"]["source_set"]
    );

    assert_eq!(syntax_response.is_error, Some(true));
    let syntax_payload: Value = syntax_response
        .structured_content
        .expect("syntax structured payload");
    assert_envelope_business_failure(&syntax_payload, "check");
    assert_eq!(syntax_payload["ok"], cli_syntax["ok"]);
    assert_eq!(syntax_payload["command"], cli_syntax["command"]);
    assert_eq!(syntax_payload["error"], cli_syntax["error"]);
    assert_eq!(
        syntax_payload["data"]["status"],
        cli_syntax["data"]["status"]
    );
    assert_eq!(
        syntax_payload["data"]["summary"]["errors"],
        cli_syntax["data"]["summary"]["errors"]
    );
    assert_eq!(
        syntax_payload["data"]["issues"][0]["kind"],
        cli_syntax["data"]["issues"][0]["kind"]
    );
    assert_eq!(
        syntax_payload["data"]["issues"][0]["path"],
        cli_syntax["data"]["issues"][0]["path"]
    );

    client.cancel().await.expect("cancel client");
}

/// Инструменты MCP отвечают теми же формами `data`, что и их команды в CLI. Сверка идёт
/// только с формами самой команды: общая форма отказа тоже объявлена, и ответ без предмета
/// команды иначе прошёл бы проверку. Перечень вызовов сверяется с поверхностью сервера, так
/// что новый инструмент без вызова здесь тест валит.
#[tokio::test]
async fn mcp_stdio_tools_answer_in_the_forms_of_their_commands() {
    // Живую проверку EDT проект Конфигуратора не поднимет; её форму держит
    // `mcp_stdio_the_live_edt_check_answers_in_the_form_of_check`.
    const CHECKED_ELSEWHERE: &[&str] = &["check_syntax_edt", "check_infobase"];
    let (_dir, config_path, _designer_calls_log, _enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let client = serve_stdio(&config_path).await;

    // Инструмент, команда, чьей формой он отвечает, и аргументы вызова.
    let calls = [
        ("run_all_tests", "test", json!({})),
        (
            "run_module_tests",
            "test",
            json!({ "moduleName": "Billing" }),
        ),
        ("build_project", "push", json!({ "fullRebuild": true })),
        ("dump_config", "pull", json!({ "mode": "FULL" })),
        (
            "dump_config",
            "pull",
            json!({ "mode": "PARTIAL", "objects": ["Catalog.Items"] }),
        ),
        ("launch_app", "launch", json!({ "utilityType": "thin" })),
        ("check_syntax_designer_config", "check", json!({})),
        (
            "check_syntax_designer_modules",
            "check",
            json!({ "server": true }),
        ),
    ];
    let mut published: Vec<String> = client
        .peer()
        .list_all_tools()
        .await
        .expect("list tools")
        .into_iter()
        .map(|tool| tool.name.into_owned())
        .collect();
    published.sort_unstable();
    let mut called: Vec<&str> = calls
        .iter()
        .map(|(tool, _, _)| *tool)
        .chain(CHECKED_ELSEWHERE.iter().copied())
        .collect();
    called.sort_unstable();
    called.dedup();
    assert_eq!(
        called, published,
        "every published tool must be called here or named as checked elsewhere"
    );

    for (tool, command, arguments) in calls {
        let response = client
            .peer()
            .call_tool(
                CallToolRequestParams::new(tool)
                    .with_arguments(serde_json::from_value(arguments).expect("arguments")),
            )
            .await
            .unwrap_or_else(|error| panic!("{tool}: {error}"));
        let Some(payload) = response.structured_content else {
            panic!("{tool}: no structured payload");
        };
        assert_eq!(payload["command"], command, "{tool}: {payload}");
        assert_data_matches_its_command_form(&payload, tool);
        // Заглушки исполнителей здесь действительно запускаются, и признак, поставленный
        // сценарием, доходит до ответа MCP. У формы `test` признака нет.
        if command != "test" {
            assert_eq!(
                payload["data"]["provider_dispatched"], true,
                "{tool}: {payload}"
            );
        }
    }

    client.cancel().await.expect("cancel client");
}

/// Живая проверка EDT идёт в общую сессию сервера тем же исполнителем, что `check` CLI, — и
/// отвечает той же формой `check`, вместе с замечанием вида EDT.
#[tokio::test]
async fn mcp_stdio_the_live_edt_check_answers_in_the_form_of_check() {
    let validate_handler = "if [ -n \"$out\" ]; then printf 'ERROR\\tCatalogs.Items\\t1\\t2\\tUnusedVariables\\tunused variable\\n' > \"$out\"; fi\nprompt";
    let (_dir, config_path) = setup_edt_project_with_options(
        validate_handler,
        MCP_ADMISSION_TIMEOUT_MS,
        EDT_COMMAND_TIMEOUT_MS,
        1,
    );
    let client = serve_stdio(&config_path).await;

    let response = client
        .peer()
        .call_tool(check_syntax_edt_call())
        .await
        .expect("edt syntax call");

    let payload = response.structured_content.expect("structured payload");
    assert_eq!(payload["data"]["status"], "issues_found", "{payload}");
    assert_eq!(payload["data"]["issues"][0]["kind"], "edt", "{payload}");
    assert_data_matches_its_command_form(&payload, "check_syntax_edt");
    // Команда проверки доставлена в общую сессию: исполнитель работу получил.
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");

    client.cancel().await.expect("cancel client");
}

/// Живая проверка EDT, чья сессия так и не поднялась, работы исполнителю не дала: команда
/// проверки в процесс не попала, и признак это говорит.
#[tokio::test]
async fn mcp_stdio_a_live_edt_check_whose_session_never_started_reports_no_work() {
    let (dir, config_path) = setup_edt_project_with_options(
        "prompt",
        MCP_ADMISSION_TIMEOUT_MS,
        EDT_COMMAND_TIMEOUT_MS,
        1,
    );
    // Тот же файл, права прежние: EDT CLI выходит, не выдав подсказки.
    fs::write(
        dir.path().join("edt").join("1cedtcli"),
        "#!/bin/sh\nexit 1\n",
    )
    .expect("broken edt cli");
    let client = serve_stdio(&config_path).await;

    let response = client
        .peer()
        .call_tool(check_syntax_edt_call())
        .await
        .expect("edt syntax call");

    let payload = response.structured_content.expect("structured payload");
    assert_eq!(payload["data"]["provider_dispatched"], false, "{payload}");

    client.cancel().await.expect("cancel client");
}

/// Проверка по нескольким проектам: первый доставлен в общую сессию и проверен, а второй её
/// не дождался — сброс перед ним завис дольше, чем осталось времени у вызова. Работа уже
/// была, поэтому вызов отказывает формой `check` с `provider_dispatched: true`, а не ошибкой
/// протокола. Время вызова не больше потолка сброса: иначе зависший сброс считался бы сбоем
/// сессии, а не ожиданием её; сессия поднята заранее, чтобы первый проект в это время уложился.
#[tokio::test]
async fn mcp_stdio_a_project_that_misses_the_edt_session_after_work_answers_in_the_check_form() {
    let validate_handler = "if [ -n \"$out\" ]; then : > \"$out\"; fi\nprompt";
    let (dir, config_path) =
        setup_edt_project_with_options(validate_handler, MCP_ADMISSION_TIMEOUT_MS, 1_000, 1);
    let second = dir.path().join("project").join("second-edt");
    write_edt_configuration_source(&second, "second");
    fs::write(
        second.join(".project"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>second</name>\n  <natures>\n    <nature>com._1c.g5.v8.dt.core.V8ExtensionNature</nature>\n  </natures>\n</projectDescription>\n",
    )
    .expect("extension project");
    fs::write(
        second.join("DT-INF").join("PROJECT.PMF"),
        format!(
            "Manifest-Version: 1.0\nRuntime-Version: {EDT_RUNTIME_VERSION}\nBase-Project: main\n"
        ),
    )
    .expect("extension manifest");
    fs::write(
        second.join("metadata").join("Configuration.xml"),
        "<Configuration><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>",
    )
    .expect("extension descriptor");
    let config = fs::read_to_string(&config_path).expect("config");
    let with_second = config
        .replace(
            "    path: project/main-edt\n",
            "    path: project/main-edt\n  - name: second\n    type: EXTENSION\n    path: project/second-edt\n",
        )
        .replace(
            "    interactive-mode: true\n",
            "    interactive-mode: true\n    auto-start: true\n",
        );
    assert_ne!(config, with_second, "the sample names its source sets");
    fs::write(&config_path, with_second).expect("config with a second project");
    // Сброс перед вторым проектом зависает: заглушка спит на переходе в рабочее пространство,
    // когда проверка уже была.
    let script = dir.path().join("edt").join("1cedtcli");
    let session_started = dir.path().join("edt-session-started");
    let body = fs::read_to_string(&script).expect("edt script");
    let stalled = body
        .replace(
            "cwd=\"$1\"\n",
            "if [ \"$validate_count\" -ge 1 ]; then sleep 5; fi\ncwd=\"$1\"\n",
        )
        .replacen(
            "set -eu\n",
            &format!(
                "set -eu\nprintf started > '{}'\n",
                session_started.display()
            ),
            1,
        );
    assert_ne!(body, stalled, "the stub changes directory on cd");
    fs::write(&script, stalled).expect("stalled edt script");
    let client = serve_stdio(&config_path).await;
    // Сессия поднимается при старте сервера; вызов ждёт её, чтобы время вызова ушло на
    // проекты, а не на запуск EDT.
    assert!(
        support::wait_for_file(&session_started, Duration::from_secs(30)),
        "the shared EDT session never started"
    );

    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("check_syntax_edt"))
        .await
        .expect("edt syntax call");

    assert_eq!(response.is_error, Some(true), "{response:?}");
    let payload = response.structured_content.expect("structured payload");
    assert_eq!(payload["command"], "check", "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert_data_matches_its_command_form(&payload, "check_syntax_edt after work");
    assert_eq!(payload["data"]["status"], "tool_failed", "{payload}");
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("second") && message.contains("timed out"),
        "{payload}"
    );
    let commands = fs::read_to_string(dir.path().join("edt-commands.log")).expect("command log");
    assert_eq!(
        commands
            .lines()
            .filter(|line| line.starts_with("validate "))
            .count(),
        1,
        "only the first project was checked: {commands}"
    );

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_returns_structured_business_failure() {
    let (_dir, config_path) = setup_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("run_module_tests").with_arguments(
                serde_json::from_value(json!({ "moduleName": "   " })).expect("arguments"),
            ),
        )
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(true));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_business_failure(&payload, "test");
    assert_eq!(payload["error"]["code"], "invalid_argument");
    assert_eq!(payload["data"]["field"], "module_name");
    assert_eq!(payload["data"]["tool"], "run_module_tests");
    assert_matches_the_mcp_refusal_form(&payload["data"]);

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_run_all_tests_returns_success_payload() {
    let (_dir, config_path, designer_calls_log, enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("run_all_tests"))
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "test");
    assert_eq!(payload["data"]["ok"], true);
    assert_eq!(payload["data"]["report"]["summary"]["total"], 1);
    assert!(fs::read_to_string(designer_calls_log)
        .expect("designer calls")
        .contains("/UpdateDBCfg"));
    assert!(fs::read_to_string(enterprise_calls_log)
        .expect("enterprise calls")
        .contains("RunUnitTests="));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_run_module_tests_preserves_module_scope() {
    let (_dir, config_path, _designer_calls_log, enterprise_calls_log, captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("run_module_tests").with_arguments(
                serde_json::from_value(json!({ "moduleName": "Billing" })).expect("arguments"),
            ),
        )
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "test");
    assert_eq!(payload["data"]["ok"], true);
    assert_eq!(payload["data"]["target"]["module"]["name"], "Billing");
    let captured: Value =
        serde_json::from_slice(&fs::read(captured_config).expect("captured config json"))
            .expect("captured config value");
    assert_eq!(captured["filter"]["modules"][0], "Billing");
    assert!(fs::read_to_string(enterprise_calls_log)
        .expect("enterprise calls")
        .contains("RunUnitTests="));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_build_project_runs_full_rebuild_successfully() {
    let (_dir, config_path, designer_calls_log, _enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("build_project").with_arguments(
            serde_json::from_value(json!({ "fullRebuild": true })).expect("arguments"),
        ))
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "push");
    assert_eq!(payload["data"]["ok"], true);
    assert!(fs::read_to_string(designer_calls_log)
        .expect("designer calls")
        .contains("/UpdateDBCfg"));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_launch_app_returns_success_for_thin_client() {
    let (_dir, config_path, _designer_calls_log, enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("launch_app").with_arguments(
            serde_json::from_value(json!({ "utilityType": "thin" })).expect("arguments"),
        ))
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "launch");
    assert_eq!(payload["data"]["ok"], true);
    // Настоящий запуск, не превью: адрес назван и здесь.
    assert_eq!(payload["data"]["via"], "connection", "{payload}");
    assert_launch_platform_resolution(&payload["data"]);
    wait_for_invocation_count(&enterprise_calls_log, 1).await;
    assert!(!fs::read_to_string(enterprise_calls_log)
        .expect("enterprise calls")
        .contains("RunUnitTests="));

    client.cancel().await.expect("cancel client");
}

/// Поверхности не расходятся: `via` есть и у MCP, и отвергается он там по тем же
/// правилам — у толстого клиента развилки нет.
#[tokio::test]
async fn mcp_stdio_launch_app_refuses_via_where_there_is_no_choice() {
    let (_dir, config_path, _designer_calls_log, _enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("launch_app").with_arguments(
                serde_json::from_value(json!({ "utilityType": "thick", "via": "web" }))
                    .expect("arguments"),
            ),
        )
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(true));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_check_syntax_designer_modules_returns_structured_issues() {
    let (_dir, config_path, designer_calls_log, _enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("check_syntax_designer_modules").with_arguments(
                serde_json::from_value(json!({ "server": true })).expect("arguments"),
            ),
        )
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(true));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_business_failure(&payload, "check");
    assert_eq!(payload["data"]["status"], "issues_found");
    assert_eq!(payload["data"]["issues"][0]["kind"], "module");
    assert_eq!(
        payload["data"]["issues"][0]["path"],
        "CommonModules.TestModule"
    );
    assert!(fs::read_to_string(designer_calls_log)
        .expect("designer calls")
        .contains("/CheckConfig"));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_dump_config_full_returns_success_payload() {
    let (_dir, config_path, designer_calls_log, _enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response =
        client
            .peer()
            .call_tool(CallToolRequestParams::new("dump_config").with_arguments(
                serde_json::from_value(json!({ "mode": "FULL" })).expect("arguments"),
            ))
            .await
            .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "pull");
    assert_eq!(payload["data"]["ok"], true);
    assert_eq!(payload["data"]["mode"], "FULL");
    assert!(fs::read_to_string(designer_calls_log)
        .expect("designer calls")
        .contains("DumpConfigToFiles"));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_dump_config_partial_designer_preserves_partial_mode() {
    let (_dir, config_path, designer_calls_log, _enterprise_calls_log, _captured_config) =
        setup_designer_suite_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("dump_config").with_arguments(
                serde_json::from_value(json!({
                    "mode": "PARTIAL",
                    "objects": ["Catalog.Items"]
                }))
                .expect("arguments"),
            ),
        )
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "pull");
    assert_eq!(payload["data"]["ok"], true);
    assert_eq!(payload["data"]["mode"], "PARTIAL");
    let calls = fs::read_to_string(designer_calls_log).expect("designer calls");
    assert!(calls.contains("DumpConfigToFiles"));
    assert!(calls.contains("-partial"));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_dump_config_by_changes_skips_the_ibcmd_forecast() {
    let (dir, config_path, calls_log) = setup_ibcmd_dump_project(None);
    support::memory::remember_version_file(
        dir.path(),
        "origin",
        support::memory::Base::File(&dir.path().join("ib")),
        &support::memory::Set::configuration("main", &dir.path().join("project/main")),
        r#"<ConfigDumpInfo version="2.17"/>"#,
    );
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("dump_config").with_arguments(
            serde_json::from_value(json!({"mode": "INCREMENTAL"})).expect("arguments"),
        ))
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "pull");
    assert_eq!(payload["data"]["requested_mode"], "INCREMENTAL");
    assert_eq!(payload["data"]["mode"], "INCREMENTAL");
    assert!(payload["data"].get("mode_reason").is_none());
    let calls = fs::read_to_string(calls_log).expect("ibcmd calls");
    assert_eq!(calls.matches("config export ").count(), 1, "{calls}");
    assert!(
        calls.contains("--base=") && !calls.contains("export status"),
        "{calls}"
    );
    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_dump_config_partial_ibcmd_returns_degraded_success() {
    let (_dir, config_path, calls_log) = setup_ibcmd_dump_project(None);
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("dump_config").with_arguments(
                serde_json::from_value(json!({
                    "mode": "PARTIAL",
                    "objects": ["Catalog.Items"]
                }))
                .expect("arguments"),
            ),
        )
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "pull");
    assert_eq!(payload["data"]["ok"], true);
    assert_eq!(payload["data"]["requested_mode"], "PARTIAL");
    // Без копии описи раннера выборка `ibcmd` идёт полной выгрузкой (#646).
    assert_eq!(payload["data"]["mode"], "FULL");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("IBCMD does not support object-scoped partial dump"));
    assert!(fs::read_to_string(calls_log)
        .expect("ibcmd calls")
        .contains("--force"));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_dump_config_partial_ibcmd_preserves_partial_mode_on_failure() {
    let (_dir, config_path, calls_log) = setup_ibcmd_dump_project(Some("--force"));
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("dump_config").with_arguments(
                serde_json::from_value(json!({
                    "mode": "PARTIAL",
                    "objects": ["Catalog.Items"]
                }))
                .expect("arguments"),
            ),
        )
        .await
        .expect("call tool");

    assert_eq!(response.is_error, Some(true));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_business_failure(&payload, "pull");
    assert_eq!(payload["data"]["mode"], "PARTIAL");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("IBCMD does not support object-scoped partial dump"));
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("dump failed for source-set 'main' with exit code 17"));
    assert!(fs::read_to_string(calls_log)
        .expect("ibcmd calls")
        .contains("--force"));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_returns_terminal_business_failure_for_edt_syntax_timeout() {
    let (_dir, config_path) = setup_edt_project();
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let ready = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("check_syntax_edt").with_arguments(
                serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
            ),
        )
        .await
        .expect("EDT readiness call");
    assert_eq!(ready.is_error, Some(false));
    let ready_payload: Value = ready.structured_content.expect("readiness payload");
    assert_envelope_success(&ready_payload, "check");

    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("check_syntax_edt").with_arguments(
                serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
            ),
        )
        .await
        .expect("tool call");

    assert_eq!(response.is_error, Some(true));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_business_failure(&payload, "check");
    assert_eq!(payload["data"]["status"], "tool_failed");
    assert!(payload["error"]["message"]
        .as_str()
        .expect("message")
        .contains("terminal state was observed"));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_edt_syntax_resets_interactive_state_before_each_call() {
    let validate_handler = "if [ \"$cwd\" != \"$workspace\" ]; then\n  printf 'cwd mismatch:%s\\n' \"$cwd\"\nelif [ \"$dirty\" -ne 0 ]; then\n  printf 'state leaked\\n'\nelse\n  if [ -n \"$out\" ]; then : > \"$out\"; fi\n  dirty=1\nfi\nprompt";
    let (dir, config_path) = setup_edt_project_with_options(
        validate_handler,
        MCP_ADMISSION_TIMEOUT_MS,
        EDT_COMMAND_TIMEOUT_MS,
        1,
    );
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    for _ in 0..2 {
        let response = client
            .peer()
            .call_tool(
                CallToolRequestParams::new("check_syntax_edt").with_arguments(
                    serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
                ),
            )
            .await
            .expect("edt syntax call");
        assert_eq!(response.is_error, Some(false));
        let payload: Value = response.structured_content.expect("structured payload");
        assert_envelope_success(&payload, "check");
    }

    let commands = fs::read_to_string(dir.path().join("edt-commands.log")).expect("command log");
    let lines: Vec<&str> = commands.lines().collect();
    assert_eq!(lines.len(), 6);
    assert!(lines[0].starts_with("cd "));
    assert_eq!(lines[1], "cd");
    assert!(lines[2].starts_with("validate --file "));
    assert!(lines[3].starts_with("cd "));
    assert_eq!(lines[4], "cd");
    assert!(lines[5].starts_with("validate --file "));
    assert!(lines[0].contains("work/edt-workspace"));

    client.cancel().await.expect("cancel client");
}

/// Читает stdout сервера до ответа с номером `id`; всё прочитанное остаётся в `seen`.
async fn read_until_reply(
    lines: &mut tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    id: u64,
    seen: &mut Vec<String>,
) {
    let reply = async {
        loop {
            let line = lines
                .next_line()
                .await
                .expect("read stdout")
                .unwrap_or_else(|| panic!("stdout closed before reply {id}"));
            let is_reply =
                serde_json::from_str::<Value>(&line).is_ok_and(|frame| frame["id"] == id);
            seen.push(line);
            if is_reply {
                return;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), reply)
        .await
        .unwrap_or_else(|_| panic!("no reply {id} in time; stdout so far: {seen:?}"));
}

/// stdout сервера по stdio занят протоколом: на нём только кадры JSON-RPC, а предупреждение
/// загрузки конфигурации — прежний ключ `infobase` в проектном файле — уходит в журнал
/// действий. Сервер читается сырым, без клиента, который мог бы простить лишнюю строку.
#[tokio::test]
async fn mcp_stdio_stdout_carries_only_protocol_frames() {
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

    let (dir, config_path) = setup_project();
    let mut server = tokio::process::Command::new(v8_runner_binary())
        .arg("--config")
        .arg(&config_path)
        .args(["mcp", "serve", "stdio"])
        .env_remove("V8TR_ACTION_LOG_FILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn server");
    let mut stdin = server.stdin.take().expect("stdin");
    let mut lines = tokio::io::BufReader::new(server.stdout.take().expect("stdout")).lines();
    let mut seen = Vec::new();

    let requests = [
        (
            1,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "raw-stdio-test", "version": "1.0.0"}
            }}),
        ),
        (
            2,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        ),
        (
            3,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
                "name": "run_module_tests",
                "arguments": {"moduleName": "   "}
            }}),
        ),
    ];
    for (id, request) in requests {
        if id == 2 {
            let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
            stdin
                .write_all(format!("{initialized}\n").as_bytes())
                .await
                .expect("write notification");
        }
        stdin
            .write_all(format!("{request}\n").as_bytes())
            .await
            .expect("write request");
        stdin.flush().await.expect("flush");
        read_until_reply(&mut lines, id, &mut seen).await;
    }
    drop(stdin);
    let drained = async {
        while let Some(line) = lines.next_line().await.expect("read stdout") {
            seen.push(line);
        }
    };
    tokio::time::timeout(Duration::from_secs(10), drained)
        .await
        .expect("server closes stdout after stdin");
    tokio::time::timeout(Duration::from_secs(10), server.wait())
        .await
        .expect("server exits after stdin closes")
        .expect("wait server");

    for line in &seen {
        let frame: Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("stdout carries a non-JSON line {line:?}: {error}"));
        assert_eq!(frame["jsonrpc"], "2.0", "not a JSON-RPC frame: {line}");
    }
    let action_log = fs::read_to_string(dir.path().join("work/logs/mcp/actions.log"))
        .expect("the action log is written");
    assert!(
        action_log.contains("moves to v8project.local.yaml"),
        "the load warning did not reach the action log:\n{action_log}"
    );
}

/// Файл, которым тест отпускает двойника, — и на выходе из теста, как бы он ни кончился.
struct ReleaseOnDrop(PathBuf);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, "");
    }
}

/// Сервер MCP по stdio над проектом из `config_path`.
async fn serve_stdio(config_path: &Path) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");
    ().serve(transport).await.expect("connect rmcp client")
}

fn check_syntax_edt_call() -> CallToolRequestParams {
    CallToolRequestParams::new("check_syntax_edt").with_arguments(
        serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
    )
}

/// Отказ занятого каталога: один конверт отказа, названа команда, и EDT не спрашивали.
fn assert_refused_as_busy(response: &rmcp::model::CallToolResult) {
    assert_eq!(response.is_error, Some(true));
    let payload = response
        .structured_content
        .as_ref()
        .expect("structured payload");
    assert_envelope_business_failure(payload, "check");
    // MCP сводит рода к `validation`, `runtime` и `platform`: `workspace_busy` командной
    // строки здесь приезжает как `runtime_failure`.
    assert_eq!(payload["error"]["code"], "runtime_failure", "{payload}");
    assert_eq!(payload["error"]["kind"], "runtime", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("cannot start check")),
        "{payload}"
    );
    assert_matches_the_mcp_refusal_form(&payload["data"]);
}

/// Живая EDT-проверка берёт замок `workPath`, как любой инструмент порта: занятый каталог —
/// отказ сразу, и до EDT вызов не доходит.
#[tokio::test]
async fn mcp_stdio_edt_syntax_refuses_a_busy_workspace() {
    let (dir, config_path) = setup_edt_project();
    let _workspace_lock = hold_workspace_lock(&dir.path().join("work"));
    let client = serve_stdio(&config_path).await;

    let response = client
        .peer()
        .call_tool(check_syntax_edt_call())
        .await
        .expect("edt syntax call");

    assert_refused_as_busy(&response);
    let commands = fs::read_to_string(dir.path().join("edt-commands.log")).unwrap_or_default();
    assert!(
        !commands.lines().any(|line| line.starts_with("validate")),
        "{commands}"
    );

    client.cancel().await.expect("cancel client");
}

/// При двух слотах допуска вторая проверка на том же `workPath` не встаёт в очередь сессии
/// EDT, а отказывает сразу, как любой инструмент порта: каталог держит первая. Двойник EDT
/// держит первую проверку, пока тест не отпустит её, — порядок задан, а не угадан.
#[tokio::test]
async fn mcp_stdio_a_second_edt_syntax_call_on_a_busy_workspace_is_refused_at_once() {
    // Рабочая область EDT ещё может не существовать, поэтому корень стенда берётся от её
    // имени строкой, а не путём `../..`.
    let validate_handler = "if [ \"$validate_count\" -eq 1 ]; then\n  root=$(dirname \"$(dirname \"$workspace\")\")\n  : > \"$root/validate-started\"\n  waited=0\n  while [ ! -e \"$root/validate-release\" ] && [ \"$waited\" -lt 600 ]; do\n    sleep 0.05\n    waited=$((waited + 1))\n  done\nfi\nif [ -n \"$out\" ]; then : > \"$out\"; fi\nprompt";
    let (dir, config_path) =
        setup_edt_project_with_options(validate_handler, MCP_ADMISSION_TIMEOUT_MS, 60_000, 2);
    let client = serve_stdio(&config_path).await;
    // Первую проверку отпускает и упавшее утверждение: двойник EDT не ждёт до конца срока.
    let release = ReleaseOnDrop(dir.path().join("validate-release"));

    let first = tokio::spawn({
        let peer = client.peer().clone();
        async move { peer.call_tool(check_syntax_edt_call()).await }
    });
    let started = dir.path().join("validate-started");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !started.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the first check never reached EDT"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let second = client
        .peer()
        .call_tool(check_syntax_edt_call())
        .await
        .expect("second call");
    assert_refused_as_busy(&second);

    drop(release);
    let first = first.await.expect("first call task").expect("first call");
    assert_eq!(first.is_error, Some(false));

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_cancels_running_edt_tool_and_retains_capacity_until_detached_completion() {
    let dir = temp_workspace();
    let starts_log = dir.path().join("edt-starts.log");
    let validate_handler = format!(
        "printf 'start\\n' >> '{}'\nif [ -n \"$out\" ]; then : > \"$out\"; fi\nsleep 0.2\nprompt",
        starts_log.display()
    );
    let (_project, config_path) = setup_edt_project_with_options(
        &validate_handler,
        MCP_ADMISSION_TIMEOUT_MS,
        EDT_COMMAND_TIMEOUT_MS,
        1,
    );
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(
                CallToolRequestParams::new("check_syntax_edt").with_arguments(
                    serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
                ),
            )),
            PeerRequestOptions::default(),
        )
        .await
        .expect("send cancellable request");

    wait_for_invocation_count(&starts_log, 1).await;
    handle
        .peer
        .notify_cancelled(CancelledNotificationParam {
            request_id: handle.id.clone(),
            reason: Some(String::from("integration-test")),
        })
        .await
        .expect("cancel request");

    let error = handle
        .await_response()
        .await
        .expect_err("cancelled call must return transport error");
    match error {
        ServiceError::Cancelled { reason } => {
            assert_eq!(reason.as_deref(), Some("integration-test"));
        }
        other => panic!("expected cancelled request, got {other:?}"),
    }

    let follow_up = tokio::spawn({
        let peer = client.peer().clone();
        async move {
            peer.call_tool(
                CallToolRequestParams::new("check_syntax_edt").with_arguments(
                    serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
                ),
            )
            .await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(read_line_count(&starts_log), 1);

    let follow_up = follow_up
        .await
        .expect("follow-up task join")
        .expect("capacity must recover after detached work finishes");
    assert_eq!(follow_up.is_error, Some(false));
    assert_eq!(read_line_count(&starts_log), 2);

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_edt_syntax_preserves_issues_found_when_stdout_is_non_empty() {
    let validate_handler = "printf 'informational stdout\\n'\nif [ -n \"$out\" ]; then printf 'ERROR\\tCatalogs.Items\\t1\\t2\\tUnusedVariables\\tunused variable\\n' > \"$out\"; fi\nprompt";
    let (_dir, config_path) = setup_edt_project_with_options(
        validate_handler,
        MCP_ADMISSION_TIMEOUT_MS,
        EDT_COMMAND_TIMEOUT_MS,
        1,
    );
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("check_syntax_edt").with_arguments(
                serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
            ),
        )
        .await
        .expect("tool call");

    assert_eq!(response.is_error, Some(true));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_business_failure(&payload, "check");
    assert_eq!(payload["data"]["status"], "issues_found");
    assert_eq!(payload["data"]["issues"][0]["path"], "Catalogs.Items");

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_edt_syntax_treats_stdout_without_issues_as_tool_failure() {
    let validate_handler =
        "printf 'unexpected stdout\\n'\nif [ -n \"$out\" ]; then : > \"$out\"; fi\nprompt";
    let (_dir, config_path) = setup_edt_project_with_options(
        validate_handler,
        MCP_ADMISSION_TIMEOUT_MS,
        EDT_COMMAND_TIMEOUT_MS,
        1,
    );
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(
            CallToolRequestParams::new("check_syntax_edt").with_arguments(
                serde_json::from_value(json!({ "projectName": "main" })).expect("arguments"),
            ),
        )
        .await
        .expect("tool call");

    assert_eq!(response.is_error, Some(true));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_business_failure(&payload, "check");
    assert_eq!(payload["data"]["status"], "tool_failed");

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_cancels_running_standard_tool_and_recovers_capacity_after_terminal_state() {
    let dir = temp_workspace();
    let starts_log = dir.path().join("designer-starts.log");
    let script_body = format!(
        "printf 'start\\n' >> '{}'\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$out\" ]; then printf '' > \"$out\"; fi\nsleep 1\nexit 0",
        starts_log.display()
    );
    let (_project, config_path) = setup_designer_project_with_options(&script_body, 20, 1);
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let handle = client
        .peer()
        .send_cancellable_request(
            ClientRequest::CallToolRequest(CallToolRequest::new(CallToolRequestParams::new(
                "check_syntax_designer_config",
            ))),
            PeerRequestOptions::default(),
        )
        .await
        .expect("send cancellable request");

    wait_for_invocation_count(&starts_log, 1).await;
    handle
        .peer
        .notify_cancelled(CancelledNotificationParam {
            request_id: handle.id.clone(),
            reason: Some(String::from("integration-test")),
        })
        .await
        .expect("cancel request");

    let error = handle
        .await_response()
        .await
        .expect_err("cancelled call must return transport error");
    match error {
        ServiceError::Cancelled { reason } => {
            assert_eq!(reason.as_deref(), Some("integration-test"));
        }
        other => panic!("expected cancelled request, got {other:?}"),
    }

    let follow_up = tokio::spawn({
        let peer = client.peer().clone();
        async move {
            peer.call_tool(CallToolRequestParams::new("check_syntax_designer_config"))
                .await
        }
    });

    follow_up
        .await
        .expect("follow-up task join")
        .expect("capacity must recover after terminal state");
    assert_eq!(read_line_count(&starts_log), 2);

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_stdio_standard_tools_do_not_inherit_edt_running_timeout() {
    let (_dir, config_path) = setup_designer_project_with_options(
        "out=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"/Out\" ]; then out=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$out\" ]; then printf '' > \"$out\"; fi\nsleep 1\nexit 0",
        20,
        1,
    );
    let transport = TokioChildProcess::new(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config_path.as_os_str())
                .arg("mcp")
                .arg("serve")
                .arg("stdio");
        }),
    )
    .expect("spawn stdio transport");

    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("check_syntax_designer_config"))
        .await
        .expect("standard tool should not time out");

    assert_eq!(response.is_error, Some(false));
    let payload: Value = response.structured_content.expect("structured payload");
    assert_envelope_success(&payload, "check");
    assert_eq!(payload["data"]["status"], "clean");

    client.cancel().await.expect("cancel client");
}

#[tokio::test]
async fn mcp_check_infobase_confirms_login_and_reports_a_missing_file() {
    let (dir, config) = setup_project();
    let platform = dir.path().join("8.3.27.2074");
    let document = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        document.replace(
            &dir.path().join("platform").display().to_string(),
            &platform.display().to_string(),
        ),
    )
    .unwrap();
    let (transport, _stderr) = TokioChildProcess::builder(
        tokio::process::Command::new(v8_runner_binary()).configure(|cmd| {
            cmd.arg("--config")
                .arg(config)
                .args(["mcp", "serve", "stdio"]);
        }),
    )
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn stdio transport");
    let client = ().serve(transport).await.expect("connect rmcp client");
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("check_infobase"))
        .await
        .expect("check tool");
    assert_eq!(response.is_error, Some(true));
    let envelope = response.structured_content.expect("structured refusal");
    assert_envelope_business_failure(&envelope, "infobase.check");
    assert_eq!(envelope["error"]["code"], "infobase_not_found");
    assert!(!dir.path().join("ib").exists());
    assert!(!dir.path().join("work/temp").exists());

    fs::create_dir(dir.path().join("ib")).unwrap();
    fs::write(dir.path().join("ib/1Cv8.1CD"), "db").unwrap();
    write_script(
        &platform.join("bin/1cv8"),
        r#"
previous=''
for argument in "$@"; do
  if [ "$previous" = /Out ]; then out="$argument"; fi
  previous="$argument"
done
printf '%s\n' 76cf68b0126837418abc9e878db8df1300000000 > "$out"
"#,
    );
    let response = client
        .peer()
        .call_tool(CallToolRequestParams::new("check_infobase"))
        .await
        .expect("check tool after creating a base");
    let envelope = response.structured_content.expect("structured success");
    assert_envelope_success(&envelope, "infobase.check");
    assert_eq!(envelope["data"]["platform_version"], "8.3.27.2074");
    assert_data_matches_its_command_form(&envelope, "check_infobase");
    assert_eq!(
        fs::read_dir(dir.path().join("work/temp")).unwrap().count(),
        0
    );
    client.cancel().await.expect("close server");
}
