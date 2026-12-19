#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{hold_workspace_lock, temp_workspace, v8_runner_command, write_shell_script};

/// Прежний глобальный `builder` в тестовых конфигах: `DESIGNER` — умолчания матрицы,
/// `IBCMD` — `ibcmd` всюду, где у операции есть развилка.
/// `IBCMD` — `ibcmd` всюду, где у операции файловой базы есть развилка; `DESIGNER` —
/// Конфигуратор первым (двойник платформы здесь — пакетный Конфигуратор, агента он не
/// поднимает); `DEFAULT` — без ключей, цепочка умолчаний матрицы.
fn providers_yaml(builder: &str) -> &'static str {
    match builder {
        "IBCMD" => "providers:\n  init: ibcmd\n  build: ibcmd\n  dump: ibcmd\n  infobase.configuration.export: ibcmd\n",
        "DESIGNER" => support::DESIGNER_LEADS,
        _ => "",
    }
}

fn write_designer(path: &Path, calls: &Path) {
    write_shell_script(
        path,
        &format!(
            r#"printf '%s\n' "$*" >> "{}"
previous=''
out=''
for argument in "$@"; do
  case "$previous" in
    /DumpCfg|/DumpDBCfg|/DumpIB) printf 'payload' > "$argument" ;;
    /Out) out="$argument" ;;
  esac
  previous="$argument"
done
if [ -n "$out" ]; then printf 'platform log' > "$out"; fi
exit 0"#,
            calls.display()
        ),
    );
}

fn write_ibcmd(path: &Path, calls: &Path) {
    write_shell_script(
        path,
        &format!(
            r#"printf '%s\n' "$*" >> "{}"
last=''
for argument in "$@"; do last="$argument"; done
printf 'payload' > "$last"
exit 0"#,
            calls.display()
        ),
    );
}

fn write_config(path: &Path, base: &Path, work: &Path, builder: &str, platform: &Path) {
    fs::create_dir_all(base.join("main")).expect("base");
    fs::create_dir_all(work).expect("work");
    let infobase = base.join("ib");
    fs::create_dir_all(&infobase).expect("infobase");
    fs::write(infobase.join("1Cv8.1CD"), "database").expect("infobase file");
    fs::write(
        path,
        format!(
            "workPath: '{}'\nformat: DESIGNER\n{}infobase:\n  connection: 'File={}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/main\ntools:\n  platform:\n    path: '{}'\n",
            work.display(),
            providers_yaml(builder),
            infobase.display(),
            platform.display(),
        ),
    )
    .expect("config");
}

#[test]
fn configuration_cf_dry_run_selects_provider_without_process_or_filesystem_mutation() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let work = dir.path().join("work");
    fs::remove_dir_all(&work).expect("remove setup work path");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
            "--dry-run",
        ])
        .output()
        .expect("preview configuration export");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "download");
    assert_eq!(envelope["data"]["mode"], "preview");
    assert_eq!(envelope["data"]["provider_dispatched"], false);
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["artifact_kind"], "cf");
    assert_eq!(envelope["data"]["published"], false);
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert_eq!(envelope["data"]["execution"]["status"], "succeeded");
    let expected_output = fs::canonicalize(&base)
        .expect("canonical base")
        .join("dist/main.cf");
    assert_eq!(
        envelope["data"]["plan"]["output"],
        expected_output.display().to_string()
    );
    assert_eq!(envelope["data"]["plan"]["provider"], "designer");
    assert!(!calls.exists(), "preview must not start the platform");
    assert!(!work.exists(), "preview must not recreate workPath");
    assert!(!output.exists(), "preview must not create the output");
    assert!(!output.parent().expect("output parent").exists());
}

#[test]
fn configuration_cfe_dry_run_preserves_extension_intent_without_dispatch() {
    let (dir, config, base, calls) = setup("IBCMD");
    let work = dir.path().join("work");
    fs::remove_dir_all(&work).expect("remove setup work path");
    let output = base.join("dist/sales.cfe");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "--state",
            "database",
            "--extension",
            "SalesAddon",
            "--output",
            &output.display().to_string(),
            "--dry-run",
        ])
        .output()
        .expect("preview extension export");

    assert!(command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["mode"], "preview");
    assert_eq!(envelope["data"]["subject"]["kind"], "extension");
    assert_eq!(envelope["data"]["subject"]["name"], "SalesAddon");
    assert_eq!(envelope["data"]["provider"]["selected"], "ibcmd");
    assert_eq!(envelope["data"]["artifact_kind"], "cfe");
    assert_eq!(envelope["data"]["provider_dispatched"], false);
    assert!(!calls.exists());
    assert!(!work.exists());
    assert!(!output.parent().expect("output parent").exists());
}

#[test]
fn dt_dry_run_reports_the_default_chain_without_dispatch() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_ibcmd(&platform.join("ibcmd"), &calls);
    write_designer(&platform.join("1cv8"), &calls);
    write_config(&config, &base, &work, "IBCMD", &platform);
    fs::remove_dir_all(&work).expect("remove setup work path");
    let output = base.join("dist/base.dt");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "dump",
            "--output",
            &output.display().to_string(),
            "--dry-run",
        ])
        .output()
        .expect("preview DT export");

    assert!(command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "infobase.dump");
    assert_eq!(envelope["data"]["mode"], "preview");
    // Ключи `ibcmd` у других операций снимок не трогают: первым в его цепочке стоит
    // агент, экспериментальный `ibcmd` в неё не входит.
    assert_eq!(envelope["data"]["provider"]["selected"], "agent");
    assert_eq!(envelope["data"]["artifact_kind"], "dt");
    assert_eq!(envelope["data"]["provider_dispatched"], false);
    assert!(!calls.exists());
    assert!(!work.exists());
    assert!(!output.parent().expect("output parent").exists());
}

#[test]
fn unavailable_dry_run_is_typed_as_preview_failure_without_side_effects() {
    let (dir, config, base, calls) = setup("DESIGNER");
    fs::remove_file(base.join("ib/1Cv8.1CD")).expect("remove infobase file");
    let work = dir.path().join("work");
    fs::remove_dir_all(&work).expect("remove setup work path");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
            "--dry-run",
        ])
        .output()
        .expect("preview unavailable export");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    assert_eq!(envelope["data"]["mode"], "preview");
    assert_eq!(envelope["data"]["provider_dispatched"], false);
    assert_eq!(envelope["data"]["published"], false);
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert!(!calls.exists());
    assert!(!work.exists());
    assert!(!output.parent().expect("output parent").exists());
}

#[test]
fn dry_run_rejects_an_existing_output_directory_before_runtime_mutation() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let work = dir.path().join("work");
    fs::remove_dir_all(&work).expect("remove setup work path");
    let output = base.join("dist/main.cf");
    fs::create_dir_all(&output).expect("directory masquerading as CF output");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
            "--dry-run",
        ])
        .output()
        .expect("preview invalid target");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["mode"], "preview");
    assert_eq!(envelope["data"]["provider_dispatched"], false);
    assert_eq!(envelope["steps"][0]["name"], "resolve target");
    assert!(envelope["error"]["message"]
        .as_str()
        .is_some_and(|message| message.contains("is a directory")));
    assert!(!calls.exists());
    assert!(!work.exists());
    assert!(output.is_dir());
}

#[test]
fn missing_file_infobase_is_unavailable_before_designer_dispatch() {
    let (_dir, config, base, calls) = setup("DESIGNER");
    fs::remove_file(base.join("ib/1Cv8.1CD")).expect("remove infobase file");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    // Нет файла базы, а не утилиты: слой не определён, и поля нет.
    assert!(envelope["error"].get("layer").is_none(), "{envelope}");
    assert_eq!(envelope["data"]["provider"]["selected"], Value::Null);
    assert_eq!(
        envelope["data"]["provider"]["skipped"][0]["provider"],
        "designer"
    );
    assert!(envelope["data"]["provider"]["skipped"][0]["reason"]
        .as_str()
        .is_some_and(|reason| reason.contains("1Cv8.1CD")));
    assert!(!calls.exists());
    assert!(!output.exists());
}

/// Строка без формы отвергается валидацией до выбора исполнителя: третий ответ на
/// вопрос о виде цели получает только серверная форма
/// (`DEC.2026-09-21.TARGET-KIND-IS-ANSWERED-BY-THREE-QUESTIONS`).
#[test]
fn malformed_server_connection_is_refused_by_validation_before_provider_dispatch() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let yaml = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        yaml.replace(
            &format!("File={}", base.join("ib").display()),
            "not a connection",
        ),
    )
    .expect("malformed connection config");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["kind"], "validation", "{envelope}");
    assert!(
        envelope["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("neither a file address")),
        "{envelope}"
    );
    // Выбор исполнителя не начинался: квитанции нет, а не «никто не подошёл».
    assert!(envelope["data"]["provider"].is_null(), "{envelope}");
    assert_eq!(envelope["steps"][0]["name"], "configuration load");
    assert!(!calls.exists());
    assert!(!output.exists());
    assert!(!dir.path().join("work/logs/mcp/actions.log").exists());
}

#[test]
fn malformed_config_keeps_the_typed_infobase_failure_payload() {
    let dir = temp_workspace();
    let config = dir.path().join("v8project.yaml");
    fs::write(&config, "workPath: [unterminated").expect("malformed config");
    let output = dir.path().join("main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "download");
    // Выбор исполнителя не начинался: квитанции нет, а не «никто не подошёл».
    assert!(envelope["data"]["provider"].is_null());
    assert_eq!(envelope["data"]["published"], false);
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert_eq!(envelope["data"]["execution"]["status"], "failed");
    assert_eq!(envelope["steps"][0]["name"], "configuration load");
    assert!(!output.exists());
}

fn setup(builder: &str) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let binary = dir
        .path()
        .join(if builder == "IBCMD" { "ibcmd" } else { "1cv8" });
    let calls = dir.path().join("calls.log");
    if builder == "IBCMD" {
        write_ibcmd(&binary, &calls);
    } else {
        write_designer(&binary, &calls);
    }
    write_config(&config, &base, &work, builder, &binary);
    (dir, config, base, calls)
}

#[test]
fn designer_exports_database_extension_to_cfe_with_typed_json() {
    let (dir, config, base, calls) = setup("DEFAULT");
    let output = base.join("dist/sales.cfe");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--log-level",
            "debug",
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "--state",
            "database",
            "--extension",
            "SalesAddon",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "download");
    assert_eq!(envelope["data"]["state"], "database");
    assert_eq!(envelope["data"]["subject"]["kind"], "extension");
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["artifact_kind"], "cfe");
    assert_eq!(envelope["data"]["published"], true);
    assert_eq!(envelope["data"]["target_state"], "created");
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "default");
    // Агент, первый в цепочке, конфигурацию базы данных не выгружает: он пропущен.
    assert_eq!(
        envelope["data"]["provider"]["skipped"][0]["provider"], "agent",
        "{}",
        envelope["data"]["provider"]
    );
    assert_eq!(
        envelope["data"]["provider"]["skipped"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "{}",
        envelope["data"]["provider"]
    );
    assert_eq!(envelope["data"]["execution"]["status"], "succeeded");
    assert_eq!(envelope["steps"].as_array().map(Vec::len), Some(2));
    assert_eq!(fs::read(&output).expect("published cfe"), b"payload");
    let argv = fs::read_to_string(calls).expect("calls");
    assert!(argv.contains("/DumpDBCfg"));
    assert!(argv.contains("-Extension SalesAddon"));
    let action_log =
        fs::read_to_string(dir.path().join("work/logs/mcp/actions.log")).expect("action log");
    assert!(action_log.contains("starting command under workspace lock"));
    assert!(!action_log.contains("command finished successfully"));
}

#[test]
fn designer_dumps_dt_and_labels_it_as_transfer_snapshot() {
    let (_dir, config, base, calls) = setup("DESIGNER");
    let output = base.join("dist/base.dt");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "dump",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run dump");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "infobase.dump");
    assert_eq!(envelope["data"]["subject"]["kind"], "infobase");
    assert_eq!(envelope["data"]["artifact_kind"], "dt");
    assert_eq!(envelope["data"]["published"], true);
    assert_eq!(fs::read(&output).expect("published dt"), b"payload");
    assert!(fs::read_to_string(calls)
        .expect("calls")
        .contains("/DumpIB"));
}

fn write_dt(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("dt parent");
    }
    fs::write(path, "payload").expect("dt");
    path.to_path_buf()
}

#[test]
fn ibcmd_dumps_dt_only_when_the_file_infobase_has_no_sessions() {
    let (_dir, config, base, calls) = setup("IBCMD");
    let text = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        text.replace("providers:\n", "providers:\n  infobase.dump: ibcmd\n"),
    )
    .expect("explicit snapshot provider");
    let output = base.join("dist/base.dt");
    let result = v8_runner_command()
        .args([
            "--config",
            config.to_str().unwrap(),
            "--json-message",
            "infobase",
            "dump",
            "--output",
            output.to_str().unwrap(),
        ])
        .output()
        .expect("dump");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert_eq!(fs::read(output).expect("snapshot"), b"payload");
    assert!(fs::read_to_string(calls).expect("argv").contains("dump"));
}

fn hold_platform_session(database: &Path, ready: &Path) -> support::RunnerGuard {
    let child = std::process::Command::new("python3")
        .args(["-c", "import fcntl, pathlib, sys, time; f=open(sys.argv[1], 'rb'); fcntl.lockf(f, fcntl.LOCK_SH, 1, 0x7ffffffffffffffe); pathlib.Path(sys.argv[2]).touch(); time.sleep(60)"])
        .arg(database).arg(ready).spawn().expect("session holder");
    let holder = support::RunnerGuard(child);
    assert!(
        support::wait_for_file(ready, std::time::Duration::from_secs(10)),
        "session must hold the file"
    );
    holder
}

#[test]
// Reintroduction guard: ibcmd truncates a failed dump. The DSL owns the kernel probe;
// exercising both CLI operations detects a new dispatch path that bypasses that owner.
fn a_busy_ibcmd_dt_transfer_names_the_holder_and_dispatches_nothing() {
    let (dir, config, base, calls) = setup("IBCMD");
    let text = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        text.replace(
            "providers:\n",
            "providers:\n  infobase.dump: ibcmd\n  infobase.restore: ibcmd\n",
        ),
    )
    .expect("providers");
    let database = base.join("ib/1Cv8.1CD");
    let holder = hold_platform_session(&database, &dir.path().join("session-ready"));
    let input = write_dt(&dir.path().join("input.dt"));
    let output = write_dt(&base.join("dist/existing.dt"));
    for args in [
        vec!["dump", "--output", output.to_str().unwrap()],
        vec!["restore", "--input", input.to_str().unwrap(), "--replace"],
    ] {
        let preview = v8_runner_command()
            .args([
                "--config",
                config.to_str().unwrap(),
                "--json-message",
                "--dry-run",
                "infobase",
            ])
            .args(&args)
            .output()
            .expect("preview");
        assert!(
            preview.status.success(),
            "{}",
            String::from_utf8_lossy(&preview.stdout)
        );
        let result = v8_runner_command()
            .args([
                "--config",
                config.to_str().unwrap(),
                "--json-message",
                "infobase",
            ])
            .args(args)
            .output()
            .expect("busy transfer");
        assert!(!result.status.success());
        let envelope: Value = serde_json::from_slice(&result.stdout).expect("envelope");
        assert_eq!(envelope["error"]["code"], "infobase_busy", "{envelope:#?}");
        assert_eq!(
            envelope["data"]["target_state"], "unchanged",
            "{envelope:#?}"
        );
        assert!(
            envelope.to_string().contains(&holder.0.id().to_string()),
            "{envelope:#?}"
        );
        assert!(!calls.exists(), "busy transfer must never start ibcmd");
        assert_eq!(fs::read(&database).expect("database"), b"database");
        assert_eq!(fs::read(&input).expect("source"), b"payload");
        assert_eq!(fs::read(&output).expect("old snapshot"), b"payload");
    }
}

#[test]
fn a_failed_ibcmd_dump_preserves_the_published_snapshot() {
    let (dir, config, base, _calls) = setup("IBCMD");
    let text = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        text.replace("providers:\n", "providers:\n  infobase.dump: ibcmd\n"),
    )
    .expect("provider");
    write_shell_script(
        &dir.path().join("ibcmd"),
        "for last in \"$@\"; do :; done\nprintf partial > \"$last\"\nexit 255",
    );
    let output = write_dt(&base.join("dist/existing.dt"));
    let result = v8_runner_command()
        .args([
            "--config",
            config.to_str().unwrap(),
            "--json-message",
            "infobase",
            "dump",
            "--output",
            output.to_str().unwrap(),
        ])
        .output()
        .expect("failed dump");
    assert!(!result.status.success());
    let envelope: Value = serde_json::from_slice(&result.stdout).expect("envelope");
    assert_eq!(
        envelope["error"]["code"], "platform_failure",
        "{envelope:#?}"
    );
    assert_eq!(fs::read(output).expect("published snapshot"), b"payload");
    assert_eq!(fs::read_dir(base.join("dist")).expect("dist").count(), 1);
}

#[test]
fn ibcmd_restores_an_existing_or_new_file_infobase() {
    for mode in ["--replace", "--create"] {
        let (dir, config, base, calls) = setup("IBCMD");
        let text = fs::read_to_string(&config).expect("config").replace(
            "infobase:\n",
            "infobase:\n  user: admin\n  password: secret\n",
        );
        fs::write(
            &config,
            text.replace("providers:\n", "providers:\n  infobase.restore: ibcmd\n"),
        )
        .expect("provider");
        if mode == "--create" {
            fs::remove_file(base.join("ib/1Cv8.1CD")).expect("absent target");
        }
        let input = write_dt(&dir.path().join("input.dt"));
        write_shell_script(
            &dir.path().join("ibcmd"),
            &format!("printf '%s\\n' \"$@\" > '{}'\nexit 0", calls.display()),
        );
        let result = v8_runner_command()
            .args([
                "--config",
                config.to_str().unwrap(),
                "--json-message",
                "infobase",
                "restore",
                "--input",
                input.to_str().unwrap(),
                mode,
            ])
            .output()
            .expect("restore");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        let args = fs::read_to_string(&calls).expect("argv");
        assert!(args.contains("restore\n"), "{args}");
        assert_eq!(
            args.contains("--create-database"),
            mode == "--create",
            "{args}"
        );
        assert_eq!(
            args.contains("--user\nadmin\n"),
            mode == "--replace",
            "{args}"
        );
        assert_eq!(
            args.contains("--password\nsecret\n"),
            mode == "--replace",
            "{args}"
        );
        assert!(
            !args.contains("--force"),
            "restore must not terminate sessions"
        );
        assert!(args.contains("--data\n"), "{args}");
        assert_eq!(fs::read(input).expect("source"), b"payload");
    }
}

#[test]
fn restore_replaces_an_existing_infobase_through_designer() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let input = write_dt(&dir.path().join("transfer/base.dt"));
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--replace",
        ])
        .output()
        .expect("run restore");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "infobase.restore");
    assert_eq!(envelope["data"]["artifact_kind"], "dt");
    assert_eq!(envelope["data"]["target_mode"], "replace");
    assert_eq!(envelope["data"]["restored"], true);
    assert_eq!(envelope["data"]["target_state"], "replaced");
    let dispatched = fs::read_to_string(calls).expect("calls");
    assert!(dispatched.contains("/RestoreIB"), "{dispatched}");
    assert!(
        dispatched.contains(input.display().to_string().as_str()),
        "{dispatched}"
    );
    // The DT is the source, so it must survive the restore untouched.
    assert_eq!(fs::read(&input).expect("input dt"), b"payload");
    assert!(base.join("ib").join("1Cv8.1CD").is_file());
}

#[test]
fn restore_creates_an_absent_infobase_through_designer() {
    let (dir, config, base, calls) = setup("DEFAULT");
    let input = write_dt(&dir.path().join("transfer/base.dt"));
    fs::remove_file(base.join("ib").join("1Cv8.1CD")).expect("drop infobase file");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--create",
        ])
        .output()
        .expect("run restore");

    assert!(command.status.success(), "{:?}", command);
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["target_mode"], "create");
    assert_eq!(envelope["data"]["target_state"], "created");
    // Агент открывает сессию к существующей базе: с `--create` цепочка идёт мимо него.
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "default");
    assert_eq!(
        envelope["data"]["provider"]["skipped"][0]["provider"],
        "agent"
    );
    assert!(envelope["data"]["provider"]["skipped"][0]["reason"]
        .as_str()
        .is_some_and(|reason| reason.contains("--create")));
    assert!(fs::read_to_string(calls)
        .expect("calls")
        .contains("/RestoreIB"));
}

#[test]
fn restore_dry_run_plans_the_provider_without_dispatching_it() {
    let (dir, config, _base, calls) = setup("DESIGNER");
    let input = write_dt(&dir.path().join("transfer/base.dt"));
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--replace",
            "--dry-run",
        ])
        .output()
        .expect("run restore preview");

    assert!(command.status.success(), "{:?}", command);
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    let data = &envelope["data"];
    assert_eq!(data["mode"], "preview");
    assert_eq!(data["provider_dispatched"], false);
    assert_eq!(data["restored"], false);
    assert_eq!(data["target_state"], "unchanged");
    assert_eq!(data["plan"]["provider"], "designer");
    assert_eq!(data["plan"]["target_mode"], "replace");
    assert_eq!(
        data["plan"]["input"].as_str().expect("planned input"),
        input.display().to_string()
    );
    assert!(!calls.exists(), "preview must not dispatch a provider");
}

#[test]
fn restore_without_a_target_mode_is_refused_before_provider_selection() {
    let (dir, config, _base, calls) = setup("DESIGNER");
    let input = write_dt(&dir.path().join("transfer/base.dt"));
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
        ])
        .output()
        .expect("run restore");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "invalid_argument");
    assert!(envelope["error"].get("target_present").is_none());
    assert!(
        envelope["error"]["message"]
            .as_str()
            .expect("message")
            .contains("exactly one of --create or --replace"),
        "{envelope:#?}"
    );
    assert!(!calls.exists(), "a refused request must not dispatch");
}

#[test]
fn restore_create_over_an_existing_infobase_is_refused_as_a_validation_error() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let input = write_dt(&dir.path().join("transfer/base.dt"));
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--create",
        ])
        .output()
        .expect("run restore");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "invalid_argument");
    assert_eq!(envelope["error"]["target_present"], true);
    let message = "--create was requested but the target infobase already exists; pass --replace to discard its data";
    assert_eq!(envelope["error"]["message"], message);
    assert_eq!(
        envelope["steps"][0]["message"],
        format!("validation error: {message}")
    );
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert!(envelope["data"].get("provider").is_none());
    assert_eq!(
        fs::read_to_string(base.join("ib/1Cv8.1CD")).expect("existing target"),
        "database"
    );
    assert!(!calls.exists(), "a refused request must not dispatch");
}

#[test]
fn restore_replace_of_an_absent_infobase_is_refused_as_a_validation_error() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let input = write_dt(&dir.path().join("transfer/base.dt"));
    fs::remove_file(base.join("ib").join("1Cv8.1CD")).expect("drop infobase file");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--replace",
        ])
        .output()
        .expect("run restore");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "invalid_argument");
    assert_eq!(envelope["error"]["target_present"], false);
    let message = "--replace was requested but the target infobase does not exist; pass --create to create it";
    assert_eq!(envelope["error"]["message"], message);
    assert_eq!(
        envelope["steps"][0]["message"],
        format!("validation error: {message}")
    );
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert!(envelope["data"].get("provider").is_none());
    assert!(!base.join("ib/1Cv8.1CD").exists());
    assert!(!calls.exists(), "a refused request must not dispatch");
}

#[test]
fn restore_rejects_a_non_dt_input_and_an_unreadable_one_before_dispatch() {
    let (dir, config, _base, calls) = setup("DESIGNER");
    let wrong_suffix = write_dt(&dir.path().join("transfer/base.cf"));
    for input in [wrong_suffix, dir.path().join("transfer/missing.dt")] {
        let command = v8_runner_command()
            .args([
                "--config",
                &config.display().to_string(),
                "--json-message",
                "infobase",
                "restore",
                "--input",
                &input.display().to_string(),
                "--replace",
            ])
            .output()
            .expect("run restore");

        assert!(!command.status.success(), "{}", input.display());
        let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
        assert_eq!(envelope["error"]["code"], "invalid_argument");
        assert!(envelope["error"].get("target_present").is_none());
    }
    assert!(!calls.exists(), "a refused request must not dispatch");
}

/// У `infobase restore` в цепочке умолчаний один Конфигуратор: `ibcmd` для DT
/// экспериментален и назначается только явно. Без Конфигуратора восстанавливать некому.
#[test]
fn restore_is_not_dispatched_when_ibcmd_is_the_only_environment() {
    let (dir, config, _base, calls) = setup("IBCMD");
    let input = write_dt(&dir.path().join("transfer/base.dt"));
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--replace",
        ])
        .output()
        .expect("run restore");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    assert_eq!(envelope["data"]["provider"]["selected"], Value::Null);
    let skipped = envelope["data"]["provider"]["skipped"]
        .as_array()
        .expect("skipped providers");
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(skipped[0]["provider"], "agent");
    assert_eq!(skipped[1]["provider"], "designer");
    assert!(
        !calls.exists(),
        "experimental IBCMD restore must not dispatch"
    );
}

#[test]
fn dt_ignores_ibcmd_named_for_other_operations() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_ibcmd(&platform.join("ibcmd"), &calls);
    write_designer(&platform.join("1cv8"), &calls);
    write_config(&config, &base, &work, "IBCMD", &platform);
    // Конфигуратор назначен снимку ключом: агент, первый в цепочке, здесь не поднимается.
    let text = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        text.replace("providers:\n", "providers:\n  infobase.dump: designer\n"),
    )
    .expect("designer for the snapshot");
    let output = base.join("dist/base.dt");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "dump",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run dump");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "infobase.dump");
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["published"], true);
    let argv = fs::read_to_string(calls).expect("calls");
    assert!(argv.contains("/DumpIB"));
    assert!(!argv.contains("infobase dump"));
}

/// Переопределение строгое: названный исполнитель не готов — отказ с причиной, а не
/// откат на умолчание. Иначе эксперимент, вернувшийся к умолчанию, ничего не измерил.
#[test]
fn an_override_does_not_fall_back_when_its_provider_is_missing() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_designer(&platform.join("1cv8"), &calls);
    write_config(&config, &base, &work, "IBCMD", &platform);
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(
        !command.status.success(),
        "an override must not fall back: stdout={}",
        String::from_utf8_lossy(&command.stdout)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    assert_eq!(envelope["data"]["provider"]["selected"], Value::Null);
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "override");
    assert_eq!(
        envelope["data"]["provider"]["origin"]["file"],
        "v8project.yaml"
    );
    let skipped = envelope["data"]["provider"]["skipped"]
        .as_array()
        .expect("skipped providers");
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(skipped[0]["provider"], "ibcmd");
    assert!(
        !calls.exists(),
        "the ready Designer must not be tried behind an override"
    );
}

#[test]
fn a_default_chain_skips_the_missing_designer_and_selects_ibcmd() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_ibcmd(&platform.join("ibcmd"), &calls);
    write_config(&config, &base, &work, "DEFAULT", &platform);
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["provider"]["selected"], "ibcmd");
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "default");
    // Агенту файловой базы нужна та же платформа, что и Конфигуратору: без неё
    // пропущены оба.
    let skipped = envelope["data"]["provider"]["skipped"]
        .as_array()
        .expect("skipped providers");
    assert_eq!(
        skipped
            .iter()
            .map(|entry| entry["provider"].as_str().unwrap_or_default())
            .collect::<Vec<_>>(),
        ["agent", "designer"]
    );
    assert!(skipped.iter().all(|entry| entry["reason"]
        .as_str()
        .is_some_and(|reason| reason.contains("environment is not ready"))));
    assert!(fs::read_to_string(calls)
        .expect("calls")
        .contains("config save"));
}

/// Файловая база, у которой на машине раннера есть Конфигуратор и `ibcmd`: каждый пишет
/// свой журнал вызовов. `providers` — блок ключей `providers:` или пустая строка.
fn setup_designer_and_ibcmd(
    providers: &str,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let designer_calls = dir.path().join("designer-calls.log");
    let ibcmd_calls = dir.path().join("ibcmd-calls.log");
    write_designer(&platform.join("1cv8"), &designer_calls);
    write_ibcmd(&platform.join("ibcmd"), &ibcmd_calls);
    write_config(&config, &base, &work, "DEFAULT", &platform);
    if !providers.is_empty() {
        let text = fs::read_to_string(&config).expect("config");
        fs::write(&config, format!("{providers}{text}")).expect("providers");
    }
    (dir, config, base, designer_calls, ibcmd_calls)
}

fn download_database_configuration(config: &Path, output: &Path, extra: &[&str]) -> Value {
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "download",
            "main",
            "--state",
            "db",
            "--output",
            &output.display().to_string(),
        ])
        .args(extra)
        .output()
        .expect("run download");
    serde_json::from_slice(&command.stdout).unwrap_or_else(|error| {
        panic!(
            "no json envelope: {error}\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&command.stdout),
            String::from_utf8_lossy(&command.stderr)
        )
    })
}

/// `download --state db` без ключа берёт первого из цепочки, кто её выгружает, —
/// Конфигуратор с `/DumpDBCfg`; агент пропущен с причиной, `ibcmd` не запускается.
#[test]
fn download_state_db_selects_designer_by_default() {
    let (_dir, config, base, designer_calls, ibcmd_calls) = setup_designer_and_ibcmd("");
    let output = base.join("dist/main.cf");

    let envelope = download_database_configuration(&config, &output, &[]);

    assert_eq!(envelope["ok"], true, "{envelope}");
    assert_eq!(envelope["data"]["state"], "database", "{envelope}");
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "default");
    assert_eq!(
        envelope["data"]["provider"]["skipped"],
        serde_json::json!([{
            "provider": "agent",
            "reason": "agent has no command for the database configuration that download --state db takes"
        }]),
        "{envelope}"
    );
    assert_eq!(fs::read(&output).expect("published cf"), b"payload");
    let argv = fs::read_to_string(designer_calls).expect("designer calls");
    assert!(argv.contains("/DumpDBCfg"), "{argv}");
    assert!(
        !ibcmd_calls.exists(),
        "ibcmd runs only when designer is not ready"
    );
}

/// Конфигуратора на машине нет: `download --state db` идёт дальше по цепочке к `ibcmd`
/// (`config save --db`), квитанция называет пропущенными агента и Конфигуратор.
#[test]
fn download_state_db_goes_through_ibcmd_without_designer() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_ibcmd(&platform.join("ibcmd"), &calls);
    write_config(&config, &base, &work, "DEFAULT", &platform);
    let output = base.join("dist/main.cf");

    let envelope = download_database_configuration(&config, &output, &[]);

    assert_eq!(envelope["ok"], true, "{envelope}");
    assert_eq!(envelope["data"]["state"], "database", "{envelope}");
    assert_eq!(envelope["data"]["provider"]["selected"], "ibcmd");
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "default");
    let skipped = envelope["data"]["provider"]["skipped"]
        .as_array()
        .expect("skipped providers");
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(skipped[0]["provider"], "agent");
    assert_eq!(skipped[1]["provider"], "designer");
    assert_eq!(fs::read(&output).expect("published cf"), b"payload");
    let argv = fs::read_to_string(calls).expect("calls");
    assert!(argv.contains("config save"), "{argv}");
    assert!(
        argv.split_whitespace().any(|argument| argument == "--db"),
        "{argv}"
    );
}

/// `providers.download: agent` при `--state db` отказывает при выборе исполнителя — и в
/// превью, и в работе, до запуска платформы. Отказ называет причину и что сделать.
#[test]
fn download_state_db_refuses_the_agent_before_the_platform() {
    for extra in [&[][..], &["--dry-run"][..]] {
        let (_dir, config, base, designer_calls, ibcmd_calls) =
            setup_designer_and_ibcmd("providers:\n  download: agent\n");
        let output = base.join("dist/main.cf");

        let envelope = download_database_configuration(&config, &output, extra);

        assert_eq!(envelope["ok"], false, "{extra:?}: {envelope}");
        assert_eq!(envelope["error"]["kind"], "capability", "{envelope}");
        assert_eq!(
            envelope["error"]["code"], "capability_unavailable",
            "{envelope}"
        );
        assert_eq!(
            envelope["error"]["message"],
            "download --state db takes the database configuration, which only designer or ibcmd exports: agent has no command for it; providers.download in v8project.yaml assigns agent: remove the key or assign designer or ibcmd",
            "{envelope}"
        );
        assert_eq!(envelope["data"]["provider"]["selected"], Value::Null);
        assert_eq!(
            envelope["data"]["provider"]["origin"],
            serde_json::json!({"kind": "override", "file": "v8project.yaml"})
        );
        assert_eq!(
            envelope["data"]["provider"]["skipped"],
            serde_json::json!([{
                "provider": "agent",
                "reason": "agent has no command for the database configuration that download --state db takes"
            }]),
            "{envelope}"
        );
        assert!(!designer_calls.exists() && !ibcmd_calls.exists());
        assert!(!output.exists());
    }
}

/// Ключ `providers.download` с Конфигуратором или `ibcmd` при `--state db` исполняется
/// назначенным без отката: другой, готовый на той же машине, не запускается.
#[test]
fn download_state_db_follows_a_providers_key_naming_designer_or_ibcmd() {
    for (provider, marker) in [("designer", "/DumpDBCfg"), ("ibcmd", "--db")] {
        let (_dir, config, base, designer_calls, ibcmd_calls) =
            setup_designer_and_ibcmd(&format!("providers:\n  download: {provider}\n"));
        let output = base.join("dist/main.cf");

        let envelope = download_database_configuration(&config, &output, &[]);

        assert_eq!(envelope["ok"], true, "{provider}: {envelope}");
        assert_eq!(envelope["data"]["state"], "database", "{envelope}");
        assert_eq!(envelope["data"]["provider"]["selected"], provider);
        assert!(
            envelope["data"]["provider"].get("skipped").is_none(),
            "{provider}: {envelope}"
        );
        assert_eq!(
            envelope["data"]["provider"]["origin"],
            serde_json::json!({"kind": "override", "file": "v8project.yaml"})
        );
        assert_eq!(fs::read(&output).expect("published cf"), b"payload");
        let (used, unused) = if provider == "designer" {
            (designer_calls, ibcmd_calls)
        } else {
            (ibcmd_calls, designer_calls)
        };
        let argv = fs::read_to_string(used).expect("calls");
        assert!(
            argv.split_whitespace().any(|argument| argument == marker),
            "{argv}"
        );
        assert!(
            !unused.exists(),
            "{provider}: the other executor must not run"
        );
    }
}

#[test]
fn ibcmd_only_environment_cannot_dump_dt_until_capability_is_implemented() {
    let (_dir, config, base, calls) = setup("IBCMD");
    let output = base.join("dist/base.dt");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "dump",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run dump");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    // `ibcmd` для DT в цепочку умолчаний не входит вовсе: пропущены агент и Конфигуратор.
    assert_eq!(envelope["data"]["provider"]["selected"], Value::Null);
    let skipped = envelope["data"]["provider"]["skipped"]
        .as_array()
        .expect("skipped providers");
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(skipped[0]["provider"], "agent");
    assert_eq!(skipped[1]["provider"], "designer");
    assert!(!calls.exists());
    assert!(!output.exists());
}

#[test]
fn thin_client_alone_is_not_reported_as_designer_ready() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_designer(&platform.join("1cv8c"), &calls);
    write_config(&config, &base, &work, "DESIGNER", &platform);
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    assert_eq!(
        envelope["data"]["provider"]["skipped"][0]["provider"],
        "designer"
    );
    assert!(!calls.exists());
    assert!(!output.exists());
}

/// `infobase.dbms` нужна, чтобы создать серверную базу, а не чтобы с ней работать:
/// экспорт на серверном подключении без неё идёт через Конфигуратор как ни в чём не бывало.
/// Конфигуратор назначен ключом: первым в цепочке кластера стоит агент.
#[test]
fn a_server_connection_without_dbms_still_exports_through_the_designer() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&base).expect("base");
    fs::create_dir_all(&work).expect("work");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_ibcmd(&platform.join("ibcmd"), &calls);
    write_designer(&platform.join("1cv8"), &calls);
    fs::write(
        &config,
        format!(
            "workPath: '{}'\nformat: DESIGNER\nproviders:\n  download: designer\ninfobase:\n  connection: 'Srvr=localhost;Ref=demo'\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n",
            work.display(),
            platform.display(),
        ),
    )
    .expect("config");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "override");
    let argv = fs::read_to_string(calls).expect("calls");
    assert!(argv.contains("/DumpCfg"));
    assert!(!argv.contains("config save"));
    assert!(argv.contains("/S localhost\\demo"), "{argv}");
    assert!(!argv.contains("/IBConnectionString"), "{argv}");
}

/// Реквизиты серверной базы доходят до Конфигуратора рядом с адресом в его форме:
/// `/S host\name /N user /P pwd`. Рядом с `/IBConnectionString` платформа 8.3.27.1936
/// на Windows их не принимала — «Пользователь ИБ не идентифицирован» (#55).
#[test]
fn a_declared_server_address_reaches_the_designer_as_s_with_separate_credentials() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&base).expect("base");
    fs::create_dir_all(&work).expect("work");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_designer(&platform.join("1cv8"), &calls);
    fs::write(
        &config,
        format!(
            "workPath: '{}'\nformat: DESIGNER\nproviders:\n  download: designer\ninfobase:\n  connection: 'Srvr=\"srv:1541\";Ref=\"demo\";'\n  user: Admin\n  password: secret\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n",
            work.display(),
            platform.display(),
        ),
    )
    .expect("config");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let argv = fs::read_to_string(calls).expect("calls");
    assert!(
        argv.contains("/S srv:1541\\demo /N Admin /P secret"),
        "{argv}"
    );
    assert!(!argv.contains("/IBConnectionString"), "{argv}");
}

/// Полная секция `dbms` и готовый `ibcmd` не вводят его в цепочку кластера (#206):
/// `download --state db` пробует агента и Конфигуратор, а `ibcmd` не запускается.
#[test]
fn a_complete_server_dbms_contract_does_not_bring_ibcmd_into_a_cluster_download() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&base).expect("base");
    fs::create_dir_all(&work).expect("work");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_ibcmd(&platform.join("ibcmd"), &calls);
    fs::write(
        &config,
        format!(
            "workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'Srvr=cluster;Ref=demo'\n  dbms:\n    kind: PostgreSQL\n    server: db.example.test\n    name: demo_data\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n",
            work.display(),
            platform.display(),
        ),
    )
    .expect("config");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "download",
            "--state",
            "db",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run download");
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");

    assert_eq!(envelope["ok"], false, "{envelope}");
    assert_eq!(envelope["data"]["provider"]["selected"], Value::Null);
    let skipped = envelope["data"]["provider"]["skipped"]
        .as_array()
        .expect("skipped providers")
        .iter()
        .map(|entry| entry["provider"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(skipped, ["agent", "designer"], "{envelope}");
    assert!(
        !calls.exists(),
        "ibcmd must not run against a cluster infobase"
    );
    assert!(!output.exists());
}

#[test]
fn ibcmd_exports_working_configuration_without_designer_fallback() {
    let (_dir, config, base, calls) = setup("IBCMD");
    let output = base.join("dist/main.cf");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["provider"]["selected"], "ibcmd");
    assert_eq!(envelope["data"]["state"], "working");
    assert_eq!(envelope["data"]["published"], true);
    assert_eq!(fs::read(&output).expect("published cf"), b"payload");
    let argv = fs::read_to_string(calls).expect("calls");
    assert!(argv.contains("config save"));
    assert!(!argv.split_whitespace().any(|argument| argument == "--db"));
    assert!(!argv.contains("DESIGNER"));
}

#[test]
fn invalid_suffix_is_rejected_before_workspace_lock_and_provider_dispatch() {
    let (_dir, config, base, calls) = setup("DESIGNER");
    let _workspace_lock = hold_workspace_lock(&base.join("../work"));
    let output = base.join("dist/main.cfe");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run invalid export");

    assert_eq!(command.status.code(), Some(2));
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["command"], "download");
    assert_eq!(envelope["error"]["kind"], "validation");
    assert_eq!(envelope["error"]["code"], "invalid_argument");
    assert_eq!(envelope["data"]["subject"]["kind"], "main");
    assert!(envelope["data"]["provider"].is_null());
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert_eq!(envelope["data"]["execution"]["status"], "failed");
    assert_eq!(
        envelope["data"]["execution"]["errors"][0]["code"],
        "invalid_argument"
    );
    assert!(
        !calls.exists(),
        "invalid request must not dispatch a provider"
    );
}

#[test]
fn clean_before_failure_is_reported_as_workspace_preparation() {
    let (dir, config, base, calls) = setup("DESIGNER");
    fs::write(dir.path().join("work/logs"), "blocks log directory").expect("log blocker");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "--clean-before-execution",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert_eq!(command.status.code(), Some(3));
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "runtime_failure");
    assert_eq!(envelope["steps"][0]["name"], "workspace preparation");
    assert_eq!(envelope["steps"][0]["kind"], "prepare_workspace");
    assert!(!calls.exists());
    assert!(!output.exists());
}

#[test]
fn workspace_lock_io_failure_is_reported_as_lock_acquisition() {
    let (dir, config, base, calls) = setup("DESIGNER");
    fs::remove_dir_all(dir.path().join("work")).expect("remove work directory");
    fs::write(dir.path().join("work"), "not a directory").expect("work path blocker");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert_eq!(command.status.code(), Some(3));
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "runtime_failure");
    assert_eq!(envelope["steps"][0]["name"], "workspace lock");
    assert_eq!(envelope["steps"][0]["kind"], "prepare_workspace");
    assert!(!calls.exists());
    assert!(!output.exists());
}

#[test]
fn ready_provider_reports_workspace_busy_without_dispatch() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let _workspace_lock = hold_workspace_lock(&base.join("../work"));
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run busy export");

    assert_eq!(command.status.code(), Some(3));
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "workspace_busy");
    assert_eq!(envelope["error"]["kind"], "workspace");
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert_eq!(envelope["data"]["execution"]["status"], "failed");
    assert_eq!(
        envelope["data"]["execution"]["errors"][0]["code"],
        "workspace_busy"
    );
    assert!(!calls.exists());
    assert!(!output.exists());
    assert!(!dir.path().join("work/logs/mcp/actions.log").exists());
}

/// Занятый каталог у восстановления — один конверт: прежде отказ замка печатался общей
/// формой, а следом — формой восстановления, и stdout нёс два документа JSON.
#[test]
fn restore_on_a_busy_workspace_prints_one_envelope() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let _workspace_lock = hold_workspace_lock(&base.join("../work"));
    let input = write_dt(&dir.path().join("transfer/base.dt"));

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "restore",
            "--input",
            &input.display().to_string(),
            "--replace",
        ])
        .output()
        .expect("run busy restore");

    assert_eq!(command.status.code(), Some(3));
    let envelopes = serde_json::Deserializer::from_slice(&command.stdout)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .expect("json envelopes");
    assert_eq!(
        envelopes.len(),
        1,
        "{}",
        String::from_utf8_lossy(&command.stdout)
    );
    let envelope = &envelopes[0];
    assert_eq!(envelope["command"], "infobase.restore");
    assert_eq!(envelope["error"]["code"], "workspace_busy");
    assert_eq!(envelope["error"]["kind"], "workspace");
    assert_eq!(envelope["steps"][0]["name"], "workspace lock");
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert_eq!(
        envelope["data"]["execution"]["errors"][0]["code"],
        "workspace_busy"
    );
    assert!(!calls.exists());
}

#[test]
fn text_output_uses_the_same_canonical_provider_name_as_json() {
    let (_dir, config, base, _calls) = setup("DESIGNER");
    let output = base.join("dist/base.dt");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "infobase",
            "dump",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run text dump");

    assert!(command.status.success());
    let stdout = String::from_utf8_lossy(&command.stdout);
    assert!(stdout.contains("command: infobase.dump"));
    assert!(stdout.contains("Infobase DT export"));
    assert!(stdout.contains("provider: designer"));
    assert!(!stdout.contains("DesignerBatch"));
    assert!(stdout.contains("published: true"));
    assert!(stdout.contains("subject: infobase"));
    assert!(
        stdout.contains("provider: designer (providers.* in v8project.yaml)"),
        "{stdout}"
    );
    assert!(stdout.contains("artifact kind: dt"));
    assert!(stdout.contains("execution status: succeeded"));
}

#[test]
fn text_output_explains_the_skipped_default_and_the_selected_alternate() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_ibcmd(&platform.join("ibcmd"), &calls);
    write_config(&config, &base, &work, "DEFAULT", &platform);
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run text export");

    assert!(
        command.status.success(),
        "stdout={}",
        String::from_utf8_lossy(&command.stdout)
    );
    let stdout = String::from_utf8_lossy(&command.stdout);
    assert!(stdout.contains("provider: ibcmd (default)"), "{stdout}");
    assert!(stdout.contains("[skipped:agent]"), "{stdout}");
    assert!(stdout.contains("[skipped:designer]"), "{stdout}");
}

#[test]
fn provider_failure_preserves_an_existing_target() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let output = base.join("dist/main.cf");
    fs::create_dir_all(output.parent().expect("parent")).expect("output parent");
    fs::write(&output, "old package").expect("old target");
    write_shell_script(
        &dir.path().join("1cv8"),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'; printf 'provider stderr' >&2; exit 19",
            calls.display()
        ),
    );

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run failed export");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["published"], false);
    assert_eq!(envelope["data"]["target_state"], "unchanged");
    assert_eq!(envelope["data"]["execution"]["status"], "failed");
    assert_eq!(
        envelope["data"]["execution"]["errors"][0]["code"],
        "platform_failure"
    );
    assert!(envelope["data"]["execution"]["errors"][0]["message"]
        .as_str()
        .is_some_and(|message| message.contains("provider stderr")));
    let provider_steps = envelope["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter(|step| step["name"] == "provider command")
        .collect::<Vec<_>>();
    assert_eq!(provider_steps.len(), 1);
    assert_eq!(provider_steps[0]["status"], "failed");
    assert_eq!(
        fs::read_to_string(&output).expect("preserved target"),
        "old package"
    );
    assert_eq!(
        fs::read_to_string(calls)
            .expect("single provider call")
            .lines()
            .count(),
        1
    );
}

#[test]
fn provider_failure_never_dispatches_a_ready_alternate_after_spawn() {
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("platform");
    fs::create_dir_all(&platform).expect("platform");
    let calls = dir.path().join("calls.log");
    write_shell_script(
        &platform.join("1cv8"),
        &format!(
            "printf 'designer-failed\\n' >> '{}'; exit 19",
            calls.display()
        ),
    );
    write_ibcmd(&platform.join("ibcmd"), &calls);
    write_config(&config, &base, &work, "DESIGNER", &platform);
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run failed export");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["provider"]["selected"], "designer");
    assert_eq!(envelope["data"]["published"], false);
    assert_eq!(
        fs::read_to_string(calls).expect("single provider call"),
        "designer-failed\n"
    );
    assert!(!output.exists());
}

#[test]
fn successful_overwrite_reports_replaced_target_state() {
    let (_dir, config, base, _calls) = setup("DESIGNER");
    let output = base.join("dist/main.cf");
    fs::create_dir_all(output.parent().expect("parent")).expect("output parent");
    fs::write(&output, "old package").expect("old target");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run overwrite");

    assert!(command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["target_state"], "replaced");
    assert_eq!(fs::read(&output).expect("target"), b"payload");
}

#[test]
fn infobase_export_does_not_require_project_source_sets() {
    let (dir, config, base, calls) = setup("DESIGNER");
    let yaml = fs::read_to_string(&config).expect("config");
    let source_set =
        "source-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/main\n";
    fs::write(&config, yaml.replace(source_set, "")).expect("source-free config");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run source-free export");

    assert!(
        command.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&command.stdout),
        String::from_utf8_lossy(&command.stderr)
    );
    assert_eq!(fs::read(&output).expect("published cf"), b"payload");
    assert!(fs::read_to_string(calls)
        .expect("calls")
        .contains("/DumpCfg"));
    drop(dir);
}

#[test]
fn missing_provider_artifact_has_invalid_output_terminal_status() {
    let (dir, config, base, _calls) = setup("DESIGNER");
    write_shell_script(&dir.path().join("1cv8"), "exit 0");
    let output = base.join("dist/main.cf");
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run invalid provider output");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["data"]["execution"]["status"], "invalid_output");
    assert_eq!(
        envelope["data"]["execution"]["errors"][0]["code"],
        "invalid_output"
    );
    assert_eq!(envelope["error"]["code"], "invalid_output");
    assert_eq!(envelope["error"]["kind"], "invalid_output");
    assert_eq!(envelope["data"]["published"], false);
    assert_eq!(envelope["data"]["target_state"], "unchanged");
}

/// DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE, проверка на настоящей команде.
///
/// Раньше `execution_timeout: 50` убивал этот шаг на 50-й миллисекунде и выдавал
/// `timed_out`. Теперь у команды срока нет: медленный исполнитель доводится до конца, и
/// провал приходит по результату его работы, а не по часам. Сам `timed_out` остаётся
/// живым значением провода — его выдаёт шаг со своим объявленным пределом, см.
/// `tests/cli_test.rs`.
#[test]
fn a_slow_provider_runs_to_its_end_instead_of_being_timed_out() {
    let (dir, config, base, _calls) = setup("DESIGNER");
    write_shell_script(&dir.path().join("1cv8"), "sleep 1");
    let output = base.join("dist/main.cf");
    let started = std::time::Instant::now();
    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "main",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run slow provider");
    let elapsed = started.elapsed();

    assert!(!command.status.success());
    assert!(
        elapsed >= std::time::Duration::from_secs(1),
        "the slow provider must be waited for, not cut short; elapsed={elapsed:?}"
    );
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_ne!(
        envelope["data"]["execution"]["status"], "timed_out",
        "a command carries no deadline, so nothing here may report a timeout: {envelope}"
    );
    assert_ne!(envelope["error"]["kind"], "interruption");
    assert_eq!(envelope["data"]["published"], false);
    assert_eq!(envelope["data"]["target_state"], "unchanged");
}

#[test]
fn no_ready_provider_wins_over_workspace_contention_without_side_effects() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let base = dir.path().join("project");
    let work = dir.path().join("work");
    let config = dir.path().join("v8project.yaml");
    let platform = dir.path().join("empty-platform");
    fs::create_dir_all(&base).expect("base");
    fs::create_dir_all(&platform).expect("platform");
    fs::write(
        &config,
        format!(
            "workPath: '{}'\nformat: DESIGNER\nproviders:\n  init: ibcmd\n  build: ibcmd\n  dump: ibcmd\n  infobase.configuration.export: ibcmd\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n    strict: true\n    version: '8.3.27'\n",
            work.display(),
            platform.display()
        ),
    )
    .expect("config");
    let _workspace_lock = hold_workspace_lock(&work);
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "configuration",
            "export",
            "--state",
            "working",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run export");

    assert_eq!(command.status.code(), Some(2));
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    assert_eq!(envelope["error"]["kind"], "environment");
    assert!(!output.parent().expect("output parent").exists());
    assert!(!work.join("platform-logs").exists());
    assert!(
        !work.join("logs/mcp/actions.log").exists(),
        "selection failure must not create the JSON action log"
    );
}

/// `infobase dump` без утилиты: род конверта `environment`, и код шага в
/// `data.execution.errors[]` тот же — `environment_unavailable`, а не `platform_failure`.
#[test]
fn infobase_dump_without_its_utility_records_an_environment_step_code() {
    let (dir, config, base, calls) = setup("DESIGNER");
    fs::remove_file(dir.path().join("1cv8")).expect("remove designer");
    let output = base.join("dist/main.dt");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "infobase",
            "dump",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run dump");

    assert_eq!(command.status.code(), Some(2));
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(envelope["error"]["code"], "environment_unavailable");
    assert_eq!(envelope["error"]["kind"], "environment");
    assert_eq!(
        envelope["data"]["execution"]["status"], "failed",
        "{envelope}"
    );
    assert_eq!(
        envelope["data"]["execution"]["errors"][0]["code"], "environment_unavailable",
        "{envelope}"
    );
    assert!(!calls.exists());
    assert!(!output.exists());
}

/// Пакет конфигурации — не образ базы: `infobase dump --output main.cf` отказывает до
/// платформы и называет `download`, которая такой файл и пишет.
#[test]
fn infobase_dump_into_a_package_names_download() {
    for name in ["main.cf", "sales.CFE"] {
        let (_dir, config, base, calls) = setup("DESIGNER");
        let output = base.join("dist").join(name);
        let command = v8_runner_command()
            .args([
                "--config",
                &config.display().to_string(),
                "--json-message",
                "infobase",
                "dump",
                "--output",
                &output.display().to_string(),
            ])
            .output()
            .expect("run dump");

        assert_eq!(command.status.code(), Some(2), "{name}");
        let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
        assert_eq!(envelope["command"], "infobase.dump");
        assert_eq!(envelope["error"]["kind"], "validation");
        let message = envelope["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("`download`"), "{name}: {envelope}");
        assert!(!calls.exists(), "{name}: the platform must not be started");
        assert!(!output.exists());
    }
}

/// Управляемый агент не поднялся — `1cv8` в агентском режиме сразу вышел. Выбор исполнителя
/// закончился до запуска: команда отказывает, квитанция называет агента, и Конфигуратор
/// пакетным процессом не вызывается — отката по цепочке после запуска нет.
#[test]
fn a_managed_agent_that_did_not_start_fails_the_command_without_the_designer() {
    let (_dir, config, base, calls) = setup("DEFAULT");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "download",
            "main",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run download");

    assert!(!command.status.success());
    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(
        envelope["error"]["code"], "environment_unavailable",
        "{envelope}"
    );
    assert_eq!(
        envelope["data"]["provider"]["selected"], "agent",
        "{envelope}"
    );
    assert_eq!(envelope["data"]["provider"]["origin"]["kind"], "default");
    let argv = fs::read_to_string(&calls).expect("calls");
    assert!(argv.contains("/AgentMode"), "{argv}");
    assert!(
        argv.lines().all(|line| line.contains("/AgentMode")),
        "the Designer ran as a batch process after the agent: {argv}"
    );
    assert!(!output.exists());
}

/// Агент, который поднялся и вышел, не приняв сессии (замер #429: занятый порт и нечитаемый
/// ключ — rc=0, причина только в `/Out`), отказывает сразу, а не по сроку подъёма, и
/// приводит строку `/Out`. Порт, занятый после выхода, назван занятым.
#[test]
fn a_managed_agent_that_exits_before_a_session_is_refused_at_once() {
    for hold_port in [true, false] {
        let (dir, config, base, calls) = setup("DEFAULT");
        let binary = dir.path().join("1cv8");
        write_shell_script(
            &binary,
            &format!(
                r#"printf '%s\n' "$*" >> "{}"
previous=''
out=''
for argument in "$@"; do
  if [ "$previous" = /Out ]; then out="$argument"; fi
  previous="$argument"
done
sleep 1
printf '\357\273\277Фатальная ошибка SSH-сервера: Binding: Address already in use\r\n' > "$out"
exit 0"#,
                calls.display()
            ),
        );
        let holder = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("hold a port");
        let port = holder.local_addr().expect("address").port();
        let text = fs::read_to_string(&config).expect("config");
        let declared = if hold_port {
            format!("    port: {port}\n")
        } else {
            String::new()
        };
        fs::write(
            &config,
            format!("{text}  designer_agent:\n    startup_timeout_ms: 60000\n    live: false\n{declared}"),
        )
        .expect("agent settings");
        let output = base.join("dist/main.cf");

        let started = std::time::Instant::now();
        let command = v8_runner_command()
            .args([
                "--config",
                &config.display().to_string(),
                "--json-message",
                "download",
                "main",
                "--output",
                &output.display().to_string(),
            ])
            .output()
            .expect("run download");

        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "the runner waited for the startup deadline"
        );
        let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
        assert_eq!(
            envelope["error"]["code"], "environment_unavailable",
            "{envelope}"
        );
        let message = envelope["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("Address already in use"), "{message}");
        assert!(
            !message.contains('\u{feff}') && !message.contains('\r'),
            "{message}"
        );
        if hold_port {
            assert!(
                message.contains(&format!(
                    "port {port} of the managed agent is taken by another process"
                )),
                "{message}"
            );
        } else {
            assert!(message.contains("before accepting a session"), "{message}");
        }
        drop(holder);
    }
}

/// Объявленный порт агента занят другим процессом, и агент на нём не поднялся: отказ
/// называет порт занятым и советует другой, Конфигуратор пакетно не вызывается.
#[test]
fn a_taken_port_of_the_managed_agent_is_named() {
    let (_dir, config, base, calls) = setup("DEFAULT");
    let holder = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("hold a port");
    let port = holder.local_addr().expect("address").port();
    let text = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        format!("{text}  designer_agent:\n    port: {port}\n    live: false\n"),
    )
    .expect("declared port");
    let output = base.join("dist/main.cf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config.display().to_string(),
            "--json-message",
            "download",
            "main",
            "--output",
            &output.display().to_string(),
        ])
        .output()
        .expect("run download");

    let envelope: Value = serde_json::from_slice(&command.stdout).expect("json envelope");
    assert_eq!(
        envelope["error"]["code"], "environment_unavailable",
        "{envelope}"
    );
    assert_eq!(envelope["error"]["layer"], "agent_start", "{envelope}");
    let message = envelope["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(&format!(
            "port {port} of the managed agent is taken by another process"
        )),
        "{message}"
    );
    let argv = fs::read_to_string(&calls).expect("calls");
    let launches: Vec<_> = argv.lines().collect();
    assert_eq!(launches.len(), 1, "an explicit port is tried once: {argv}");
    assert!(launches[0].contains("/AgentMode"), "{argv}");
    drop(holder);
}

#[test]
fn infobase_check_needs_native_login_evidence_and_leaves_no_files() {
    const FILE_ADDRESS: &str = r#"File="Тестовая БСП""#;
    let dir = temp_workspace();
    let root = dir.path();
    let config = root.join("v8project.yaml");
    let platform = root.join("8.3.27.2074");
    fs::create_dir(&platform).unwrap();
    let binary = platform.join("1cv8");
    let database = root.join("Тестовая БСП");
    fs::create_dir(&database).unwrap();
    fs::write(database.join("1Cv8.1CD"), "db").unwrap();
    fs::write(
        &config,
        format!("workPath: work\nformat: DESIGNER\ninfobase:\n  connection: '{FILE_ADDRESS}'\n  user: Admin\n  password: ''\ntools:\n  platform:\n    path: 8.3.27.2074\n"),
    ).unwrap();
    let run = || {
        let output = v8_runner_command()
            .current_dir(root)
            .env("EXPECTED_DATABASE", database.canonicalize().unwrap())
            .args([
                "--config",
                "v8project.yaml",
                "--json-message",
                "infobase",
                "check",
            ])
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {:?}", output));
        assert_eq!(reply["command"], "infobase.check");
        assert_eq!(output.status.success(), reply["ok"] == true);
        let work = root.join("work");
        assert!(!work.join("logs").exists());
        if work.join("temp").exists() {
            assert_eq!(fs::read_dir(work.join("temp")).unwrap().count(), 0);
        }
        assert!(!root.join("1cv8u.pfl").exists());
        reply
    };

    write_shell_script(
        &binary,
        r#"
[ "$1" = DESIGNER ] || exit 20
[ "$4" = /F ] && [ "$5" = "$EXPECTED_DATABASE" ] || exit 23
case "$*" in *"/GetConfigGenerationID"*) ;; *) exit 21 ;; esac
previous=''
for argument in "$@"; do
  [ "$argument" != /P ] || exit 22
  [ "$previous" != /Out ] || out="$argument"
  previous="$argument"
done
touch 1cv8u.pfl
printf '%s\n' 76cf68b0126837418abc9e878db8df1300000000 > "$out"
"#,
    );
    let success = run();
    assert_eq!(
        success["data"]["platform_version"], "8.3.27.2074",
        "{success}"
    );
    support::command_data::assert_data_matches_its_command_form(&success, "infobase check success");

    write_shell_script(&binary, "touch 1cv8u.pfl\nexit 1");
    let refusal = run();
    assert_eq!(refusal["error"]["code"], "connection_failed");
    assert_eq!(refusal["data"], serde_json::json!({}));

    write_shell_script(&binary, "touch 1cv8u.pfl\nexit 0");
    assert_eq!(run()["error"]["code"], "invalid_output");

    let file_config = fs::read_to_string(&config).unwrap();
    let credentials = "Пользователь ИБ не идентифицирован";
    let busy = "Ошибка блокировки информационной базы для конфигурирования.\nВозможно, информационная база уже открыта Конфигуратором.";
    let advice = "С этой информационной базой уже работает конфигуратор:";
    for address in [FILE_ADDRESS, "Srvr=cluster:1541;Ref=probe"] {
        fs::write(&config, file_config.replace(FILE_ADDRESS, address)).unwrap();
        let busy_log = if address.starts_with("File=") {
            busy.to_owned()
        } else {
            format!("{busy}\n{advice}\nКомпьютер: private-session-sentinel, Пользователь: test, Сеанс: 1, Начат: test, Приложение: test")
        };
        for (log, expected) in [
            (credentials.to_owned(), "credentials_rejected"),
            (busy_log.clone(), "infobase_designer_busy"),
            (
                format!("{busy_log}\nНеизвестная ошибка"),
                "connection_failed",
            ),
            (format!("{credentials}\n{busy}"), "connection_failed"),
        ] {
            write_shell_script(
                &binary,
                &format!(
                    "old=''\nfor arg in \"$@\"; do [ \"$old\" != /Out ] || out=\"$arg\"; old=\"$arg\"; done\nprintf '%s\\n' '{log}' > \"$out\"\nexit 1"
                ),
            );
            let reply = run();
            assert_eq!(reply["error"]["code"], expected, "{reply}");
            assert_eq!(reply["data"], serde_json::json!({}));
            assert!(!reply.to_string().contains("private-session-sentinel"));
        }
        write_shell_script(
            &binary,
            &format!("printf '%s\\n' '{credentials}' >&2\nexit 1"),
        );
        assert_eq!(run()["error"]["code"], "connection_failed");
    }

    fs::write(
        &config,
        file_config.replace(FILE_ADDRESS, "/F \"Тестовая БСП\" /DumpIB extra.dt"),
    )
    .unwrap();
    write_shell_script(&binary, "touch extra.dt\nexit 1");
    assert_eq!(run()["error"]["code"], "invalid_argument");

    fs::write(
        &config,
        file_config.replace(FILE_ADDRESS, "Srvr=cluster:1541;Ref=probe"),
    )
    .unwrap();
    write_shell_script(
        &binary,
        r#"
[ "$4" = /S ] && [ "$5" = 'cluster:1541\probe' ] || exit 25
previous=''
for argument in "$@"; do
  if [ "$previous" = /Out ]; then out="$argument"; fi
  previous="$argument"
done
printf '%s\n' 76cf68b0126837418abc9e878db8df1300000000 > "$out"
"#,
    );
    assert_eq!(run()["data"]["platform_version"], "8.3.27.2074");

    let started = root.join("probe-started");
    write_shell_script(&binary, "touch 1cv8u.pfl \"$PROBE_STARTED\"\nexec sleep 20");
    let child = v8_runner_command()
        .current_dir(root)
        .env("PROBE_STARTED", &started)
        .args([
            "--config",
            "v8project.yaml",
            "--json-message",
            "infobase",
            "check",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !started.is_file() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let dispatched = started.is_file();
    let signal = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .output()
        .unwrap();
    let cancelled = child.wait_with_output().unwrap();
    assert!(dispatched, "expected the fake Designer to start");
    assert!(signal.status.success());
    let cancelled: Value = serde_json::from_slice(&cancelled.stdout).unwrap();
    assert_eq!(cancelled["error"]["code"], "cancelled");
    assert_eq!(cancelled["data"], serde_json::json!({}));
    assert_eq!(fs::read_dir(root.join("work/temp")).unwrap().count(), 0);

    fs::write(config, file_config).unwrap();
    fs::remove_file(database.join("1Cv8.1CD")).unwrap();
    fs::remove_file(binary).unwrap();
    assert_eq!(run()["error"]["code"], "infobase_not_found");
}
