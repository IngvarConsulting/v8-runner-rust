mod support;

use support::{temp_workspace, v8_runner_command};

#[test]
fn a_file_base_refuses_sessions_with_the_apply_recipe() {
    let project = temp_workspace();
    let config = project.path().join("v8project.yaml");
    std::fs::write(&config, "format: DESIGNER\n").unwrap();
    std::fs::write(
        project.path().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: 'File=./base'\n",
    )
    .unwrap();
    let output = v8_runner_command()
        .arg("--config")
        .arg(config)
        .args(["--json-message", "sessions", "list"])
        .output()
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    assert!(!output.status.success(), "{body}");
    assert_eq!(body["command"], "sessions list", "{body}");
    assert_eq!(body["error"]["code"], "target", "{body}");
    assert!(
        body.to_string().contains("apply --sessions force"),
        "{body}"
    );
}

#[cfg(unix)]
mod rac {
    #[cfg(target_os = "linux")]
    mod containers {
        include!("cli_sessions/containers.rs");
    }

    use std::path::{Path, PathBuf};
    use std::process::Output;

    use super::*;
    use support::write_shell_script;

    const CLIENT: &str = "11111111-1111-1111-1111-111111111111";
    const JOB: &str = "22222222-2222-2222-2222-222222222222";

    struct Project {
        _root: tempfile::TempDir,
        config: PathBuf,
        calls: PathBuf,
    }

    fn project(actions: &str, credentials: &str) -> Project {
        let root = temp_workspace();
        let config = root.path().join("v8project.yaml");
        let calls = root.path().join("calls");
        let bin = root.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        write_shell_script(
            &bin.join("rac"),
            &format!(
                r#"for arg; do
  case "$arg" in --permission-code=*) arg='--permission-code=<masked>';; esac
  printf '%s ' "$arg"
done >> '{}'
printf '\n' >> '{}'
case "$1 $2" in
  'help infobase')
    if [ -f "$0.versioned" ]; then
      cat "$0.versioned"
    else
      cat "$0.legacy"
    fi;;
  '--version ') echo '8.5.4.2028';;
  'cluster list') printf 'cluster : aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa\nhost : localhost\nport : 1541\n';;
  'infobase summary') printf 'infobase : bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb\nname : fixture\n';;
  {}
esac"#,
                calls.display(),
                calls.display(),
                actions,
            ),
        );
        std::fs::write(
            bin.join("rac.legacy"),
            include_str!("fixtures/rac/legacy.txt"),
        )
        .unwrap();
        std::fs::write(
            &config,
            format!(
                "format: DESIGNER\ntools:\n  platform:\n    path: '{}'\n",
                bin.display()
            ),
        )
        .unwrap();
        std::fs::write(root.path().join("v8project.local.yaml"), format!(
            "infobases:\n  origin:\n    connection: 'Srvr=localhost;Ref=fixture'\n{credentials}    cluster:\n      ras: localhost:1545\n"
        )).unwrap();
        Project {
            _root: root,
            config,
            calls,
        }
    }

    fn run(config: &Path, arguments: &[&str]) -> (Output, serde_json::Value) {
        run_with_code(config, arguments, None)
    }

    fn run_with_code(
        config: &Path,
        arguments: &[&str],
        code: Option<&str>,
    ) -> (Output, serde_json::Value) {
        let mut command = v8_runner_command();
        if let Some(code) = code {
            command.env("V8TR_MAINTENANCE_CODE", code);
        } else {
            command.env_remove("V8TR_MAINTENANCE_CODE");
        }
        let output = command
            .arg("--config")
            .arg(config)
            .arg("--json-message")
            .args(arguments)
            .output()
            .unwrap();
        let body = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, body)
    }

    fn session(id: &str, number: u32, app: &str) -> String {
        format!("session : {id}\nsession-id : {number}\napp-id : {app}\nhost : localhost\nuser-name : operator\nstarted-at : 2026-11-16T08:00:00\nhibernate : no\n\n")
    }

    #[test]
    fn cluster_key_refuses_conflicts_and_other_logins_before_rac() {
        let project = project("'session list') exit 0;;", "");
        let local = project.config.with_file_name("v8project.local.yaml");
        let settings = std::fs::read_to_string(&local).unwrap();
        let key = project.config.display();
        for (fields, command) in [
            (format!("key: '{key}'"), &["sessions", "list"][..]),
            (
                format!("user: admin\n      key: '{key}'\n      password: secret-marker"),
                &["sessions", "list"],
            ),
            (
                "user: admin\n      key: relative".into(),
                &["sessions", "list"],
            ),
            (
                format!("user: admin\n      key: '{key}'"),
                &["sessions", "terminate", "--all"],
            ),
        ] {
            std::fs::write(&local, format!("{settings}      {fields}\n")).unwrap();
            let (output, body) = run(&project.config, command);
            assert!(!output.status.success(), "{body}");
            assert!(
                body.to_string().contains("cluster administrator level"),
                "{body}"
            );
            assert!(!body.to_string().contains("secret-marker"));
            assert!(!project.calls.exists());
        }
    }

    #[test]
    fn sessions_list_uses_only_the_cluster_key() {
        for mode in ["key", "missing", "refused", "password", "anonymous"] {
            let action = if mode == "refused" {
                "'session list') echo private-material >&2; exit 1;;"
            } else {
                "'session list') exit 0;;"
            };
            let project = project(action, "    user: ib\n    password: ib-secret\n");
            let root = project.config.parent().unwrap();
            let key = root.join("private file.pem");
            if mode != "missing" {
                std::fs::write(&key, "private-material").unwrap();
            }
            let local = root.join("v8project.local.yaml");
            let mut settings = std::fs::read_to_string(&local).unwrap();
            if mode != "anonymous" {
                settings.push_str("      user: admin\n");
                if mode == "password" {
                    settings.push_str("      password: cluster-secret\n");
                } else {
                    settings.push_str(&format!("      key: '{}'\n", key.display()));
                }
            }
            std::fs::write(local, settings).unwrap();
            let work = root.join("work");
            let args = ["--workdir", work.to_str().unwrap(), "sessions", "list"];
            let (output, body) = run(&project.config, &args);
            let success = !matches!(mode, "missing" | "refused");
            assert_eq!(output.status.success(), success, "{mode}: {body}");
            if !success {
                assert!(
                    body.to_string().contains("cluster administrator level"),
                    "{body}"
                );
            }
            let calls = std::fs::read_to_string(&project.calls).unwrap_or_default();
            let reads: Vec<_> = calls
                .lines()
                .filter(|line| {
                    line.starts_with("infobase summary list") || line.starts_with("session list")
                })
                .collect();
            assert_eq!(
                reads.len(),
                if mode == "missing" { 0 } else { 2 },
                "{calls}"
            );
            for call in reads {
                assert_eq!(call.contains("--cluster-user=admin"), mode != "anonymous");
                assert_eq!(call.contains("--cluster-pwd="), mode == "password");
                assert_eq!(
                    call.contains(&format!("--cluster-key={}", key.display())),
                    matches!(mode, "key" | "refused")
                );
                assert!(!call.contains("private-material"));
            }
            let plain = v8_runner_command()
                .arg("--config")
                .arg(&project.config)
                .args(args)
                .output()
                .unwrap();
            assert_eq!(plain.status.success(), success);
            let log = std::fs::read_to_string(work.join("logs/mcp/actions.log")).unwrap();
            for bytes in [
                &output.stdout[..],
                &output.stderr,
                &plain.stdout,
                &plain.stderr,
                log.as_bytes(),
            ] {
                let text = String::from_utf8_lossy(bytes);
                for secret in ["private-material", "ib-secret", "cluster-secret"] {
                    assert!(!text.contains(secret), "{text}");
                }
            }
        }
    }

    #[test]
    fn sessions_list_skips_the_workspace_lock() {
        let project = project("'session list') exit 0;;", "");
        let work = project.config.with_file_name("work");
        let _lock = support::hold_workspace_lock(&work);
        let path = work.to_str().unwrap();
        let (output, listed) = run(&project.config, &["--workdir", path, "sessions", "list"]);
        assert!(output.status.success(), "{listed}");
        assert_eq!(listed["data"]["sessions"], serde_json::json!([]));
    }

    #[test]
    fn terminate_all_includes_application_jobs_and_leaves_protected_sessions() {
        let listing = [
            session(CLIENT, 8, "1CV8C"),
            session(JOB, 9, "BackgroundJob"),
            session(
                "33333333-3333-3333-3333-333333333333",
                10,
                "SystemBackgroundJob",
            ),
            session("44444444-4444-4444-4444-444444444444", 11, "RAS"),
            session("55555555-5555-5555-5555-555555555555", 12, "Designer"),
        ]
        .concat();
        let project = project(
            &format!("'session list') printf '%s' '{listing}';;\n  'session terminate') exit 0;;"),
            "",
        );
        let (output, listed) = run(&project.config, &["sessions", "list"]);
        assert!(output.status.success(), "{listed}");
        let sessions = listed["data"]["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 5);
        assert_eq!(sessions[0]["id"], CLIENT);
        assert_eq!(sessions[0]["number"], 8);
        assert_eq!(sessions[2]["excluded"], true);
        let (output, terminated) = run(&project.config, &["sessions", "terminate", "--all"]);
        assert!(output.status.success(), "{terminated}");
        assert_eq!(
            terminated["data"]["terminated_session_ids"],
            serde_json::json!([CLIENT, JOB])
        );
        let calls = std::fs::read_to_string(&project.calls).unwrap();
        assert_eq!(
            calls
                .lines()
                .filter(|call| call.starts_with("session terminate "))
                .count(),
            2
        );
    }

    #[test]
    fn a_malformed_session_listing_refuses_before_any_termination() {
        let project = project("'session list') printf 'session : not-a-uuid\\n';;", "");
        let (output, error) = run(&project.config, &["sessions", "terminate", "--all"]);
        assert!(!output.status.success(), "{error}");
        assert!(
            error.to_string().contains("incomplete session list"),
            "{error}"
        );
        let calls = std::fs::read_to_string(&project.calls).unwrap();
        assert!(!calls.contains("session terminate"), "{calls}");
    }

    #[test]
    fn terminate_preserves_successful_ids_when_another_session_is_refused() {
        let listing = [
            session(CLIENT, 8, "1CV8C"),
            session(JOB, 9, "BackgroundJob"),
        ]
        .concat();
        let project = project(
            &format!(
                "'session list') printf '%s' '{listing}';;\n  'session terminate')\n    case \"$*\" in *{CLIENT}*) exit 0;; esac\n    printf 'permission denied\\n' >&2; exit 1;;"
            ),
            "",
        );
        let (output, result) = run(&project.config, &["sessions", "terminate", "--all"]);
        assert!(!output.status.success(), "{result}");
        assert_eq!(
            result["data"]["terminated_session_ids"],
            serde_json::json!([CLIENT])
        );
        assert_eq!(result["data"]["errors"][0]["session_id"], JOB);
        assert!(result.to_string().contains("permission denied"), "{result}");
    }

    fn assert_cluster_refusal(output: &Output, error: &serde_json::Value) {
        assert!(!output.status.success());
        for stream in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(stream);
            for secret in ["ib-secret", "private-code", "server-code"] {
                assert!(!text.contains(secret));
            }
        }
        let message = error.to_string();
        assert!(message.contains("infobase.cluster.user"), "{error}");
        assert!(message.contains("infobase.cluster.password"), "{error}");
        assert!(message.contains("exited with code 77"), "{error}");
    }

    #[test]
    fn lock_commands_name_the_missing_credential_level() {
        let project = project("*) exit 88;;", "");
        for action in ["deny", "allow"] {
            let (output, error) = run(&project.config, &["sessions", action]);
            assert!(!output.status.success(), "{error}");
            assert!(error.to_string().contains("infobase.user"), "{error}");
        }
        let protected = self::project(
            r#"'infobase info')
    echo 'permission-code : server-code'
    echo 'ib-secret private-code' >&2
    exit 77;;"#,
            "    user: ib-admin\n    password: ib-secret\n",
        );
        for action in ["deny", "allow"] {
            let (output, error) = run(&protected.config, &["sessions", action]);
            assert_cluster_refusal(&output, &error);
        }
        let calls = std::fs::read_to_string(protected.calls).unwrap();
        assert!(!calls.contains("infobase update"));
    }

    fn maintenance_project() -> Project {
        maintenance_with_credentials("    user: ib-admin\n    password: ib-secret\n")
    }

    fn maintenance_with_credentials(credentials: &str) -> Project {
        let script = r#"'session list') exit 0;;
  'infobase info')
    if [ -f "$0.versioned" ]; then
      case " $* " in *" --get-data-version "*) ;; *) exit 89;; esac
      if [ -f "$0.revision" ]; then read revision < "$0.revision"; else revision=12; fi
      revision=$((revision + 1))
      printf '%s\n' "$revision" > "$0.revision"
      printf 'data-version : %064d\n' "$revision"
    fi
    if [ -f "$0.countdown" ]; then
      read countdown < "$0.countdown"
      if [ "$countdown" -eq 1 ]; then
        printf 'off\n' > "$0.jobs"
        rm "$0.countdown"
      else
        printf '%s\n' "$((countdown - 1))" > "$0.countdown"
      fi
    fi
    if [ -f "$0.prevent-spawn" ]; then
      read step < "$0.prevent-spawn"
      if [ "$step" -eq 1 ]; then chmod -x "$0"; else echo 1 > "$0.prevent-spawn"; fi
    fi
    read denied < "$0.denied"
    read jobs < "$0.jobs"
    read marker < "$0.marker"
    code=$(cat "$0.code")
    message=$(cat "$0.message" 2>/dev/null || :)
    start=$(cat "$0.start" 2>/dev/null || :)
    printf 'infobase : bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb\nsessions-deny : %s\nscheduled-jobs-deny : %s\ndenied-parameter : %s\ndenied-message : %s\ndenied-from : %s\npermission-code : "%s"\n' "$denied" "$jobs" "$marker" "$message" "$start" "$code";;
  'infobase update')
    if [ -f "$0.versioned" ]; then
      read revision < "$0.revision"
      case " $* " in *" --data-version=$(printf '%064d' "$revision") "*) ;; *) exit 89;; esac
    fi
    if [ -f "$0.fail-update" ]; then
      echo 'permission-code : server-code'
      if [ -f "$0.versioned" ]; then
        echo 'version conflict private-code' >&2
      else
        echo 'ib-secret private-code' >&2
      fi
      exit 77
    fi
    old_code=$(cat "$0.code")
    for arg; do
      case "$arg" in
        --sessions-deny=*) printf '%s\n' "${arg#*=}" > "$0.denied";;
        --scheduled-jobs-deny=*) printf '%s\n' "${arg#*=}" > "$0.jobs";;
        --denied-parameter=*) printf '%s\n' "${arg#*=}" > "$0.marker";;
        --denied-message=*) printf '%s\n' "${arg#*=}" > "$0.message";;
        --permission-code=*) printf '%s\n' "${arg#*=}" > "$0.code";;
      esac
    done
    if [ -f "$0.lose-reply" ]; then
      printf 'old=%s new=%s\n' "$old_code" "$(cat "$0.code")" >&2
      exit 78
    fi;;"#;

        let project = project(script, credentials);
        let bin = project.config.parent().unwrap().join("bin");
        write_shell_script(
            &bin.join("1cv8"),
            r#"echo invoked >> "$0.transfers"
[ -z "$V8TR_MAINTENANCE_CODE" ] || exit 92
while [ "$#" -gt 0 ]; do
  case "$1" in
    /UC) [ "$2" = private-code ] || exit 91; code=$2;;
    /Out) exit 94;;
    /DumpCfg|/DumpIB|/RestoreIB) operation=$1; target=$2;;
    -Extension) extension=$2;;
  esac
  shift
done
[ -n "$code" ] || exit 93
printf '%s\n' "$code" >&2
case "$target" in *refused*) exit 95;; esac
case "$operation" in
  /DumpCfg) printf 'configuration %s' "$extension" > "$target";;
  /DumpIB) printf 'snapshot' > "$target";;
  /RestoreIB) [ -f "$target" ] && [ ! -f "$0.fail-restore" ] || exit 96;;
  *) exit 97;;
esac"#,
        );
        project
    }

    #[test]
    fn session_changes_skip_the_workspace_but_keep_the_memory_lock() {
        let project = maintenance_project();
        let root = project.config.parent().unwrap();
        for (name, value) in [
            ("denied", "off"),
            ("jobs", "off"),
            ("marker", ""),
            ("code", ""),
        ] {
            std::fs::write(root.join(format!("bin/rac.{name}")), format!("{value}\n")).unwrap();
        }
        let work = root.join("work");
        let path = work.to_str().unwrap();
        let changes = [
            &["--workdir", path, "sessions", "terminate", "--all"][..],
            &["--workdir", path, "sessions", "deny", "--jobs"],
            &["--workdir", path, "sessions", "allow"],
        ];
        let workspace = support::hold_workspace_lock(&work);
        for args in changes {
            let (output, result) = run_with_code(&project.config, args, Some("private-code"));
            assert!(output.status.success(), "{args:?}: {result}");
        }
        drop(workspace);

        let memory = std::fs::File::create(root.join(".local/infobases/origin/.lock")).unwrap();
        memory.try_lock().unwrap();
        let calls = std::fs::read(&project.calls).unwrap();
        for args in changes {
            let (output, result) = run_with_code(&project.config, args, Some("private-code"));
            assert_eq!(output.status.code(), Some(3), "{args:?}: {result}");
            assert_eq!(result["error"]["code"], "workspace_busy", "{result}");
        }
        assert_eq!(std::fs::read(&project.calls).unwrap(), calls);
    }

    #[test]
    fn versioned_rac_maintains_without_infobase_flags() {
        let project = maintenance_with_credentials("");
        let bin = project.config.parent().unwrap().join("bin");
        std::fs::write(
            bin.join("rac.versioned"),
            include_str!("fixtures/rac/854.txt"),
        )
        .unwrap();
        for (name, value) in [
            ("denied", "off"),
            ("jobs", "off"),
            ("marker", ""),
            ("code", ""),
        ] {
            std::fs::write(bin.join(format!("rac.{name}")), format!("{value}\n")).unwrap();
        }
        let invoke = |args: &[&str]| run_with_code(&project.config, args, Some("private-code"));
        let (output, receipt) = invoke(&["sessions", "deny", "--jobs"]);
        assert!(output.status.success(), "{receipt}");
        let path = bin.join("window.dt");
        let (output, receipt) = invoke(&["infobase", "dump", "--output", path.to_str().unwrap()]);
        assert!(output.status.success(), "{receipt}");
        let calls = std::fs::read_to_string(&project.calls).unwrap();
        assert!(calls.contains("--get-data-version"));
        assert!(!calls.contains("--infobase-user") && !calls.contains("--infobase-pwd"));
        std::fs::write(bin.join("rac.fail-update"), "").unwrap();
        let (output, receipt) = invoke(&["sessions", "allow"]);
        assert_cluster_refusal(&output, &receipt);
        let calls = std::fs::read_to_string(&project.calls).unwrap();
        assert_eq!(calls.matches("infobase update ").count(), 2);
        assert_eq!(calls.matches("--data-version=").count(), 2);
        std::fs::remove_file(bin.join("rac.fail-update")).unwrap();
        let (output, receipt) = invoke(&["sessions", "allow"]);
        assert!(output.status.success(), "{receipt}");
        assert_eq!(receipt["data"]["jobs_denied"], false);
    }

    #[test]
    fn maintenance_checks_jobs_and_keeps_unconfirmed_restore_closed() {
        let project = maintenance_project();
        let bin = project.config.parent().unwrap().join("bin");
        for (name, value) in [
            ("denied", "off"),
            ("jobs", "on"),
            ("marker", ""),
            ("code", ""),
        ] {
            std::fs::write(bin.join(format!("rac.{name}")), format!("{value}\n")).unwrap();
        }
        let invoke = |args: &[&str]| {
            let (output, result) = run_with_code(&project.config, args, Some("private-code"));
            for stream in [&output.stdout, &output.stderr] {
                assert!(!String::from_utf8_lossy(stream).contains("private-code"));
            }
            (output.status.success(), result)
        };
        let cfe = bin.join("addon.cfe");
        let snapshot = bin.join("backup.dt");
        let dump = ["infobase", "dump", "--output", snapshot.to_str().unwrap()];
        let restore = [
            "infobase",
            "restore",
            "--input",
            snapshot.to_str().unwrap(),
            "--replace",
        ];
        let (ok, missing) = invoke(&dump);
        assert!(!ok, "{missing}");
        assert!(!bin.join("1cv8.transfers").exists());
        let (ok, result) = invoke(&["sessions", "deny", "--jobs"]);
        assert!(ok, "{result}");
        let (ok, result) = invoke(&[
            "download",
            "--extension",
            "Addon",
            "--output",
            cfe.to_str().unwrap(),
        ]);
        assert!(ok, "{result}");
        assert_eq!(std::fs::read_to_string(cfe).unwrap(), "configuration Addon");
        let (ok, result) = invoke(&dump);
        assert!(ok, "{result}");
        assert_eq!(std::fs::read_to_string(&snapshot).unwrap(), "snapshot");
        let calls = bin.join("1cv8.transfers");
        let before = std::fs::read(&calls).unwrap();
        std::fs::write(bin.join("rac.jobs"), "off\n").unwrap();
        let (ok, refused) = invoke(&restore);
        assert!(!ok, "{refused}");
        assert_eq!(
            refused["error"]["code"], "environment_unavailable",
            "{refused}"
        );
        assert_eq!(std::fs::read(&calls).unwrap(), before);
        assert!(!invoke(&["sessions", "allow"]).0);
        std::fs::write(bin.join("rac.jobs"), "on\n").unwrap();
        let (ok, result) = invoke(&restore);
        assert!(ok, "{result}");
        std::fs::write(bin.join("1cv8.fail-restore"), "").unwrap();
        let (ok, failed) = invoke(&restore);
        assert!(!ok, "{failed}");
        assert_eq!(failed["data"]["target_state"], "uncertain", "{failed}");
        let before = std::fs::read(&calls).unwrap();
        assert!(!invoke(&restore).0);
        assert_eq!(std::fs::read(&calls).unwrap(), before);
        let (ok, blocked) = invoke(&["sessions", "allow"]);
        assert!(!ok, "{blocked}");
        assert_eq!(
            std::fs::read_to_string(bin.join("rac.denied")).unwrap(),
            "on\n"
        );
    }

    #[test]
    fn a_maintenance_window_restores_only_its_own_jobs_change() {
        let project = maintenance_project();
        let overlay = project.config.with_file_name("v8project.local.yaml");
        let bin = project.config.parent().unwrap().join("bin");
        std::fs::write(bin.join("rac.fail-update"), "").unwrap();
        for original_jobs in ["off", "on"] {
            let calls_before =
                std::fs::metadata(&project.calls).map_or(0, |file| file.len()) as usize;
            std::fs::write(bin.join("rac.denied"), "off\n").unwrap();
            std::fs::write(bin.join("rac.marker"), "\n").unwrap();
            std::fs::write(bin.join("rac.code"), "\n").unwrap();
            std::fs::write(bin.join("rac.jobs"), format!("{original_jobs}\n")).unwrap();
            if original_jobs == "off" {
                let (output, failed) = run_with_code(
                    &project.config,
                    &["sessions", "deny", "--jobs"],
                    Some("private-code"),
                );
                assert_cluster_refusal(&output, &failed);
                let (output, failed) = run_with_code(
                    &project.config,
                    &["sessions", "allow"],
                    Some("private-code"),
                );
                assert!(!output.status.success(), "{failed}");
                assert!(
                    failed.to_string().contains("unconfirmed outcome"),
                    "{failed}"
                );
                std::fs::remove_file(bin.join("rac.fail-update")).unwrap();
            } else {
                use std::io::Write as _;
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&overlay)
                    .unwrap()
                    .write_all(b"      user: cluster-admin\n      password: cluster-secret\n")
                    .unwrap();
            }
            let owner_code = (original_jobs == "off").then_some("private-code");
            let deny_args = if owner_code.is_some() {
                &["sessions", "deny", "--jobs"][..]
            } else {
                &["sessions", "deny", "--jobs", "--code", "private-code"][..]
            };
            let (output, denied) = run_with_code(&project.config, deny_args, owner_code);
            assert!(output.status.success(), "{denied}");
            assert_eq!(denied["data"]["sessions_denied"], true);
            assert_eq!(denied["data"]["jobs_denied"], true);
            for secret in ["private-code", "cluster-secret", "ib-secret"] {
                assert!(!denied.to_string().contains(secret));
                assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
            }
            if original_jobs == "off" {
                for code in [None, Some("wrong-code")] {
                    for action in ["deny", "allow"] {
                        let (output, receipt) =
                            run_with_code(&project.config, &["sessions", action], code);
                        assert!(!output.status.success(), "{receipt}");
                    }
                }
                let (output, repeated) = run_with_code(&project.config, deny_args, owner_code);
                assert!(output.status.success(), "{repeated}");
                assert_eq!(repeated["data"]["changed"], false);
                let target = bin.join("maintenance.cf");
                for (code, live_code, accepted) in [
                    ("wrong-code", "private-code", false),
                    ("private-code", "foreign-code", false),
                    ("private-code", "private-code", true),
                ] {
                    std::fs::write(bin.join("rac.code"), format!("{live_code}\n")).unwrap();
                    let output = v8_runner_command()
                        .arg("--config")
                        .arg(&project.config)
                        .arg("--json-message")
                        .env("V8TR_MAINTENANCE_CODE", code)
                        .args(["download", "--output"])
                        .arg(&target)
                        .output()
                        .unwrap();
                    assert_eq!(
                        output.status.success(),
                        accepted,
                        "{}",
                        String::from_utf8_lossy(&output.stdout)
                    );
                    for stream in [&output.stdout, &output.stderr] {
                        assert!(!String::from_utf8_lossy(stream).contains(code));
                    }
                    if !accepted {
                        let receipt: serde_json::Value =
                            serde_json::from_slice(&output.stdout).unwrap();
                        assert_eq!(
                            receipt["error"]["code"], "environment_unavailable",
                            "{receipt}"
                        );
                        assert_eq!(receipt["data"]["target_state"], "unchanged", "{receipt}");
                    }
                    assert_eq!(target.is_file(), accepted);
                }
                let target = bin.join("refused").join("export.cf");
                std::fs::create_dir(target.parent().unwrap()).unwrap();
                let output = v8_runner_command()
                    .arg("--config")
                    .arg(&project.config)
                    .arg("--json-message")
                    .env("V8TR_MAINTENANCE_CODE", "private-code")
                    .args(["download", "--output"])
                    .arg(&target)
                    .output()
                    .unwrap();
                assert!(!output.status.success());
                assert!(!target.exists());
                let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(receipt["error"]["code"], "platform_failure", "{receipt}");
                assert!(!String::from_utf8_lossy(&output.stdout).contains("private-code"));
                assert!(!String::from_utf8_lossy(&output.stderr).contains("private-code"));
                std::fs::write(bin.join("rac.fail-update"), "").unwrap();
                let (output, failed) =
                    run_with_code(&project.config, &["sessions", "allow"], owner_code);
                assert_cluster_refusal(&output, &failed);
                std::fs::remove_file(bin.join("rac.fail-update")).unwrap();
            } else {
                let (output, repeated) = run(&project.config, &["sessions", "deny"]);
                assert!(output.status.success(), "{repeated}");
                assert_eq!(repeated["data"]["changed"], false);
                assert_eq!(
                    std::fs::read_to_string(bin.join("rac.code"))
                        .unwrap()
                        .trim(),
                    "private-code"
                );
            }
            let (output, allowed) =
                run_with_code(&project.config, &["sessions", "allow"], owner_code);
            assert!(output.status.success(), "{allowed}");
            assert_eq!(allowed["data"]["sessions_denied"], false);
            assert_eq!(allowed["data"]["jobs_denied"], original_jobs == "on");
            let (output, repeated) = run(&project.config, &["sessions", "allow"]);
            assert!(output.status.success(), "{repeated}");
            assert_eq!(repeated["data"]["changed"], false);
            let calls = std::fs::read_to_string(&project.calls).unwrap();
            for operation in ["infobase info ", "infobase update "] {
                let mut matching = calls[calls_before..]
                    .lines()
                    .filter(|call| call.starts_with(operation))
                    .peekable();
                assert!(matching.peek().is_some(), "missing {operation}");
                for call in matching {
                    assert!(call.contains("--infobase-user=ib-admin"), "{call}");
                    assert!(call.contains("--infobase-pwd=ib-secret"), "{call}");
                    assert_eq!(
                        call.contains("--cluster-user=cluster-admin"),
                        original_jobs == "on",
                        "{call}"
                    );
                    assert_eq!(
                        call.contains("--cluster-pwd=cluster-secret"),
                        original_jobs == "on",
                        "{call}"
                    );
                }
            }
        }
        std::fs::write(bin.join("rac.denied"), "on\n").unwrap();
        std::fs::write(bin.join("rac.marker"), "foreign\n").unwrap();
        let before = std::fs::read(&project.calls).unwrap();
        let (output, error) = run(&project.config, &["sessions", "allow"]);
        assert!(!output.status.success(), "{error}");
        assert!(
            error.to_string().contains("foreign maintenance lock"),
            "{error}"
        );
        let after = std::fs::read(&project.calls).unwrap();
        assert!(!String::from_utf8_lossy(&after[before.len()..]).contains("infobase update"));
    }
    #[test]
    fn only_an_unsent_deny_can_discard_the_record_on_a_conflict() {
        let project = maintenance_project();
        let root = project.config.parent().unwrap();
        let bin = root.join("bin");
        let set = |key, value| std::fs::write(bin.join(format!("rac.{key}")), value).unwrap();
        set("denied", "off\n");
        set("jobs", "on\n");
        set("marker", "\n");
        set("code", "preset\n");
        let deny = ["sessions", "deny", "--jobs"];
        let intent = root.join(".local/maintenance/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa-bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.json");
        set("countdown", "2\n");
        assert!(!run(&project.config, &deny).0.status.success());
        assert!(!intent.exists());
        assert!(!std::fs::read_to_string(&project.calls)
            .unwrap()
            .contains("infobase update"));
        set("jobs", "on\n");
        set("prevent-spawn", "2\n");
        assert!(!run(&project.config, &deny).0.status.success());
        assert!(!intent.exists());
        support::make_executable(&bin.join("rac"));
        std::fs::remove_file(bin.join("rac.prevent-spawn")).unwrap();
        set("fail-update", "");
        assert!(!run(&project.config, &deny).0.status.success());
        let sent = std::fs::read(&intent).unwrap();
        std::fs::remove_file(bin.join("rac.fail-update")).unwrap();
        set("countdown", "2\n");
        assert!(!run(&project.config, &deny).0.status.success());
        assert!(std::fs::read(&intent).unwrap() == sent);
        set("jobs", "on\n");
        assert!(run(&project.config, &deny).0.status.success());
        let saved: serde_json::Value = serde_json::from_slice(&sent).unwrap();
        let dir = support::test_state_dir()
            .join("maintenance")
            .join(saved["recovery_token"].as_str().unwrap());
        let allow = ["sessions", "allow"];
        let mut stale = saved.clone();
        stale["recovery"]["Account"]["active"] = serde_json::json!(false);
        std::fs::write(&intent, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(!run(&project.config, &allow).0.status.success());
        assert!(intent.exists() && dir.join("codes").exists());
        std::fs::write(&intent, sent).unwrap();
        // Interrupt cleanup after the codes file has gone but before directory removal.
        std::fs::write(dir.join("busy"), "").unwrap();
        assert!(!run(&project.config, &allow).0.status.success());
        assert!(intent.exists() && !dir.join("codes").exists());
        assert!(std::fs::read_to_string(bin.join("rac.code")).unwrap() == "preset\n");
        std::fs::remove_file(dir.join("busy")).unwrap();
        let (output, receipt) = run(&project.config, &allow);
        assert!(output.status.success() && receipt["data"]["changed"] == false);
        assert!(!intent.exists() && !dir.exists());
        assert_eq!(
            std::fs::read_to_string(&project.calls)
                .unwrap()
                .matches("infobase update")
                .count(),
            3
        );
    }

    #[test]
    fn a_preconfigured_code_and_denied_jobs_survive_maintenance() {
        let project = maintenance_project();
        let root = project.config.parent().unwrap();
        let set = |key, value| std::fs::write(root.join(format!("bin/rac.{key}")), value).unwrap();
        let get = |key| std::fs::read_to_string(root.join(format!("bin/rac.{key}"))).unwrap();
        let original = "permanent code";
        set("denied", "off\n");
        set("jobs", "on\n");
        set("marker", "\n");
        set("code", original);
        for invalid in ["", original] {
            let (output, error) = run(
                &project.config,
                &["sessions", "deny", "--jobs", "--code", invalid],
            );
            assert!(!output.status.success(), "{error}");
            assert!(error.to_string().contains("non-empty temporary code"));
            assert!(!error.to_string().contains(original));
            assert_eq!(get("code"), original);
        }
        let (output, denied) = run(&project.config, &["sessions", "deny", "--jobs"]);
        assert!(output.status.success(), "{denied}");
        let temporary = get("code");
        assert!(!temporary.trim().is_empty());
        assert_ne!(temporary.trim(), original);

        let (output, repeated) = run(&project.config, &["sessions", "deny", "--jobs"]);
        assert!(output.status.success(), "{repeated}");
        assert_eq!(repeated["data"]["changed"], false);
        assert_eq!(get("code"), temporary);

        for (field, changed, owned) in [
            ("jobs", "off\n", "on\n"),
            ("start", "2030-01-01T10:00:00\n", "\n"),
            ("message", "admin maintenance\n", "\n"),
            ("denied", "off\n", "on\n"),
            ("code", "admin code\n", temporary.as_str()),
        ] {
            set(field, changed);
            let (output, refused) = run(&project.config, &["sessions", "allow"]);
            assert!(!output.status.success(), "{refused}");
            assert!(refused.to_string().contains("foreign maintenance lock"));
            assert_eq!(get(field), changed);
            for secret in [original, temporary.trim(), "admin code"] {
                assert!(!refused.to_string().contains(secret));
            }
            set(field, owned);
        }
        set("countdown", "2\n");
        let (output, refused) = run(&project.config, &["sessions", "allow"]);
        assert!(!output.status.success(), "{refused}");
        assert!(refused
            .to_string()
            .contains("changed outside this operation"));
        assert_eq!(get("jobs"), "off\n");
        assert_eq!(get("denied"), "on\n");
        assert_eq!(get("code"), temporary);
        set("jobs", "on\n");
        let (output, allowed) = run(&project.config, &["sessions", "allow"]);
        assert!(output.status.success(), "{allowed}");
        assert_eq!(get("code").trim_end_matches('\n'), original);
        assert_eq!(get("jobs"), "on\n");
        assert_eq!(get("denied"), "off\n");

        for (field, changed, baseline) in [
            ("denied", "on\n", "off\n"),
            ("start", "2030-01-01T10:00:00\n", "\n"),
            ("marker", "foreign marker\n", "\n"),
            ("message", "foreign message\n", "\n"),
        ] {
            set(field, changed);
            let (output, refused) = run(&project.config, &["sessions", "deny", "--jobs"]);
            assert!(!output.status.success(), "{refused}");
            assert!(refused.to_string().contains("foreign maintenance lock"));
            assert_eq!(get(field), changed);
            assert_eq!(get("code").trim_end_matches('\n'), original);
            set(field, baseline);
        }
    }

    #[test]
    fn maintenance_recovers_both_updates_when_the_rac_reply_is_lost() {
        let project = maintenance_project();
        let root = project.config.parent().unwrap();
        let set = |key, value| std::fs::write(root.join(format!("bin/rac.{key}")), value).unwrap();
        let get = |key| std::fs::read_to_string(root.join(format!("bin/rac.{key}"))).unwrap();
        let original = "permanent-code";
        let temporary = "0123456789ab4def8123456789abcdef";
        let deny = ["sessions", "deny", "--jobs"];
        let allow = ["sessions", "allow"];
        set("denied", "off\n");
        set("jobs", "on\n");
        set("marker", "\n");
        set("code", original);
        set("lose-reply", "");
        for args in [&deny[..], &allow[..]] {
            let (output, error) = run_with_code(&project.config, args, Some(temporary));
            assert!(!output.status.success(), "{error}");
            assert!(error.to_string().contains("code 78"), "{error}");
            for secret in [original, temporary] {
                assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
                assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
            }
            let recovery = root.join(".local/maintenance/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa-bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.json");
            let state = std::fs::read_to_string(recovery).unwrap();
            assert!(state.contains("Encrypted"));
            assert!(!state.contains(original));
            assert!(!state.contains(temporary));
            let intent: serde_json::Value = serde_json::from_str(&state).unwrap();
            let token = intent["recovery_token"].as_str().unwrap();
            assert!(!support::test_state_dir()
                .join("maintenance")
                .join(token)
                .exists());
            let (output, _) = run_with_code(&project.config, args, Some("wrong"));
            assert!(!output.status.success());
            let (output, repeated) = run_with_code(&project.config, args, Some(temporary));
            assert!(output.status.success(), "{repeated}");
            assert_eq!(repeated["data"]["changed"], false);
            assert_eq!(
                get("code").trim(),
                if args == deny { temporary } else { original }
            );
            assert_eq!(get("jobs"), "on\n");
        }
        assert_eq!(get("denied"), "off\n");
    }
}
