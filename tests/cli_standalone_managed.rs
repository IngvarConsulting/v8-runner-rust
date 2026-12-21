//! Команды `standalone` со стороны командной строки. Сценарий с подделкой машины — в
//! `src/use_cases/managed_stand/standalone.rs`.

mod support;

use std::fs;
use std::path::Path;

use serde_json::Value;
use support::{hold_workspace_lock, temp_workspace, v8_runner_command};

const MANAGED: &str = "infobases:\n  origin:\n    standalone:\n      managed:\n        name: demo\n        db-path: build/ib\n";

fn project(dir: &Path, local: &str) {
    fs::write(
        dir.join("v8project.yaml"),
        "workPath: work\nformat: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
    )
    .expect("project");
    fs::create_dir_all(dir.join("src")).expect("src");
    fs::write(dir.join("src/Configuration.xml"), "<MetaDataObject/>").expect("marker");
    fs::write(dir.join("v8project.local.yaml"), local).expect("local");
}

fn run(dir: &Path, arguments: &[&str]) -> (i32, Value) {
    let output = v8_runner_command()
        .current_dir(dir)
        .env_remove("V8TR_CONFIG")
        .arg("--json-message")
        .args(arguments)
        .output()
        .expect("run");
    let code = output.status.code().expect("code");
    let text = String::from_utf8_lossy(&output.stdout);
    (
        code,
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("not an envelope: {text}")),
    )
}

#[test]
fn status_answers_while_another_command_holds_the_work_path() {
    let dir = temp_workspace();
    project(dir.path(), MANAGED);
    let _workspace_lock = hold_workspace_lock(&dir.path().join("work"));
    let (code, answer) = run(dir.path(), &["standalone", "status"]);
    assert_eq!(code, 0, "{answer}");
    assert_eq!(answer["command"], "standalone status");
    assert_eq!(answer["data"]["state"], "not_running");
}

#[test]
fn a_working_command_without_the_server_is_refused_and_names_the_next_command() {
    let dir = temp_workspace();
    project(dir.path(), MANAGED);
    let (code, answer) = run(dir.path(), &["extensions", "list"]);
    assert_ne!(code, 0, "{answer}");
    assert_eq!(answer["error"]["kind"], "validation", "{answer}");
    assert!(answer.to_string().contains("standalone start"), "{answer}");
}

#[test]
fn start_without_an_infobase_names_infobase_create() {
    let dir = temp_workspace();
    project(dir.path(), MANAGED);
    let _workspace_lock = hold_workspace_lock(&dir.path().join("work"));
    let (code, answer) = run(dir.path(), &["standalone", "start"]);
    assert_ne!(code, 0, "{answer}");
    let text = answer.to_string();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    // SAFETY: geteuid has no arguments or side effects.
    let unprivileged_unix = unsafe { libc::geteuid() != 0 };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let unprivileged_unix = false;

    if cfg!(windows) || unprivileged_unix {
        assert_eq!(answer["error"]["code"], "invalid_argument", "{answer}");
        assert!(text.contains("infobase create"), "{text}");
    } else {
        assert_eq!(
            answer["error"]["code"], "environment_unavailable",
            "{answer}"
        );
        assert!(text.contains("ordinary user"), "{text}");
    }
}

#[test]
fn a_base_without_a_managed_server_is_refused() {
    let dir = temp_workspace();
    project(
        dir.path(),
        "infobases:\n  origin:\n    connection: 'Srvr=srv;Ref=demo'\n",
    );
    let (code, answer) = run(dir.path(), &["standalone", "status"]);
    assert_ne!(code, 0, "{answer}");
    assert!(
        answer.to_string().contains("standalone.managed"),
        "{answer}"
    );
}

#[test]
fn a_preview_of_infobase_create_goes_for_the_file_base_of_the_server() {
    let dir = temp_workspace();
    project(dir.path(), MANAGED);
    let (_, answer) = run(dir.path(), &["infobase", "create", "--dry-run"]);
    assert!(
        !answer.to_string().contains("not running"),
        "the server is not needed to create its base: {answer}"
    );
}

#[test]
fn status_and_platforms_work_without_the_server() {
    let dir = temp_workspace();
    project(dir.path(), MANAGED);
    let (code, status) = run(dir.path(), &["status"]);
    assert_eq!(code, 0, "{status}");
    assert_eq!(status["data"]["infobases"][0]["name"], "origin");
    let (code, platforms) = run(dir.path(), &["platforms"]);
    assert_eq!(code, 0, "{platforms}");
    assert!(
        !platforms.to_string().contains("standalone start"),
        "{platforms}"
    );
}

#[test]
fn status_reports_an_unavailable_managed_server_per_base() {
    let dir = temp_workspace();
    project(dir.path(), MANAGED);
    let (code, answer) = run(dir.path(), &["status"]);
    assert_eq!(code, 0, "{answer}");
    let base = &answer["data"]["infobases"][0];
    let set = &base["source_sets"][0];
    assert_eq!(set["memory"], "none", "{answer}");
    assert!(set["base"]["token"].is_null(), "{answer}");
    assert!(
        set["base"]["reason"]
            .as_str()
            .unwrap()
            .contains("standalone start"),
        "{answer}"
    );
    assert!(base["extensions"]["installed"].is_null(), "{answer}");
    assert!(base["extensions"]["reason"].is_string(), "{answer}");
}

#[test]
fn standalone_commands_skip_a_busy_workdir_but_refuse_a_busy_stand() {
    let dir = temp_workspace();
    project(dir.path(), MANAGED);
    let other = dir.path().join("other");
    let _workspace_lock = hold_workspace_lock(&other);
    let service = |action| {
        run(
            dir.path(),
            &["--workdir", other.to_str().unwrap(), "standalone", action],
        )
    };
    let (code, answer) = service("stop");
    assert_eq!(code, 0, "{answer}");
    assert_eq!(answer["data"]["action"], "nothing_to_stop", "{answer}");

    let ib = dir.path().join("build/ib");
    fs::create_dir_all(&ib).unwrap();
    let id = "47e21684-f82c-4059-b5cb-f3a2a0782128";
    fs::write(ib.join("DoNotCopy.txt"), id).unwrap();
    let stand = dir.path().join(format!(".local/infobases/@bsp-{id}"));
    fs::create_dir_all(&stand).unwrap();
    let lock = fs::File::create(stand.join(".stand.lock")).unwrap();
    lock.try_lock().unwrap();
    for action in ["start", "stop", "restart"] {
        let (code, answer) = service(action);
        assert_eq!(code, 3, "{answer}");
        assert_eq!(answer["error"]["code"], "workspace_busy", "{answer}");
        assert!(
            answer["error"]["message"]
                .as_str()
                .unwrap()
                .contains("localPath"),
            "{answer}"
        );
    }
}
