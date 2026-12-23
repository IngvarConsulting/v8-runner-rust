//! Contract of project-backed repository commands at the Designer process boundary.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use quick_xml::{events::Event, Reader};
use serde_json::{json, Value};
use support::{temp_workspace, v8_runner_command, write_shell_script};

const PASSWORD_ENV: &str = "V8_RUNNER_REPO_PASSWORD";
const REPO_PASSWORD: &str = "sample-repo-pass";
const IB_PASSWORD: &str = "sample-base-pass";
const MODULE: &str = "ОбщийМодуль.Модуль";
const CATALOG: &str = "Справочник.Товары";

fn project() -> tempfile::TempDir {
    let dir = temp_workspace();
    let root = dir.path();
    let designer = root.join("1cv8");
    write_shell_script(
        &designer,
        r#"set -eu
printf '%s\n' CALL "$@" >> "$0.args"
if [ "${V8_RUNNER_REPO_PASSWORD+set}" = set ]; then touch "$0.inherited"; fi
prev=''
for arg in "$@"; do
  case "$prev" in
    /P) ib="$arg" ;;
    /ConfigurationRepositoryP) repo="$arg" ;;
    -objects) cp "$arg" "$0.xml" ;;
    /Out) : > "$arg" ;;
  esac
  prev="$arg"
done
if [ -f "$0.cancel" ]; then
  kill -INT "$PPID"
  sleep 0.4
fi
if [ -f "$0.fail" ]; then
  echo "rejected [$repo] / [$ib]"
  echo "failure ($ib) ($repo)" >&2
  exit 1
fi"#,
    );
    let base = root.join("sample ib");
    fs::create_dir(&base).unwrap();
    fs::write(base.join("1Cv8.1CD"), "fixture").unwrap();
    fs::write(
        root.join("v8project.yaml"),
        format!(
            "workPath: work\nformat: DESIGNER\nsource-set: []\ninfobase:\n  connection: 'File={}'\n  user: DatabaseUser\n  password: {IB_PASSWORD}\ntools:\n  platform:\n    path: '{}'\n",
            base.display(),
            designer.display()
        ),
    )
    .unwrap();
    dir
}

fn operation(root: &Path, verb: &str, login: &str) -> Command {
    let mut cmd = v8_runner_command();
    cmd.current_dir(root)
        .env_remove("V8TR_CONFIG")
        .env_remove("V8TR_ACTION_LOG_FILE")
        .env(PASSWORD_ENV, REPO_PASSWORD)
        .args(["--json-message", "repo", verb])
        .arg(root.join("repository"))
        .args(["--login", login]);
    cmd
}

fn assert_masked(bytes: &[u8]) {
    let text = String::from_utf8_lossy(bytes);
    for secret in [IB_PASSWORD, REPO_PASSWORD] {
        assert!(!text.contains(secret));
    }
}

fn reply(cmd: &mut Command, success: bool) -> Value {
    let output = cmd.output().unwrap();
    assert_masked(&output.stdout);
    assert_masked(&output.stderr);
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("JSON response");
    assert_eq!(output.status.success(), success, "{envelope}");
    assert_eq!(envelope["ok"], success, "{envelope}");
    if success || envelope["data"]["provider_dispatched"] == true {
        support::command_data::assert_data_matches_its_command_form(&envelope, "repo");
    }
    envelope
}

fn take_call(root: &Path, verb: &str, login: &str) -> Vec<String> {
    let log = root.join("1cv8.args");
    let args: Vec<_> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    fs::remove_file(log).unwrap();
    assert_eq!(args.iter().filter(|arg| *arg == "CALL").count(), 1);
    assert!(!root.join("1cv8.inherited").exists());
    assert!(args.contains(&format!("/ConfigurationRepository{verb}")));
    let address = root.join("repository");
    for pair in [
        ["/ConfigurationRepositoryF", address.to_str().unwrap()],
        ["/ConfigurationRepositoryN", login],
        ["/ConfigurationRepositoryP", REPO_PASSWORD],
    ] {
        assert!(args.windows(2).any(|window| window == pair), "{}", pair[0]);
    }
    args
}

#[test]
fn binding_only_forces_the_requested_transition() {
    let dir = project();
    let root = dir.path();
    for (verb, switch, flag) in [
        ("bind", None, None),
        ("bind", Some("--replace"), Some("-forceReplaceCfg")),
        (
            "bind",
            Some("--rebind"),
            Some("-forceBindAlreadyBindedUser"),
        ),
        ("unbind", None, None),
        ("unbind", Some("--force"), Some("-force")),
    ] {
        let mut cmd = operation(root, verb, "Reader");
        let answer = reply(cmd.args(switch), true);
        assert_eq!(answer["data"]["provider_dispatched"], true);
        assert_eq!(answer["data"]["exit_code"], 0);
        let action = if verb == "bind" {
            "BindCfg"
        } else {
            "UnbindCfg"
        };
        let args = take_call(root, action, "Reader");
        let forces = args
            .iter()
            .map(String::as_str)
            .filter(|arg| arg.starts_with("-force"));
        assert!(forces.eq(flag));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "/F" && Path::new(&pair[1]).ends_with("sample ib")));
        assert!(args.windows(2).any(|pair| pair == ["/N", "DatabaseUser"]));
        assert!(args.windows(2).any(|pair| pair == ["/P", IB_PASSWORD]));
    }
    let mut selected = operation(root, "unbind", "AnotherUser");
    reply(
        selected.args(["--infobase", "Srvr=localhost;Ref=Copy"]),
        true,
    );
    let args = take_call(root, "UnbindCfg", "AnotherUser");
    assert!(args
        .windows(2)
        .any(|pair| pair == ["/S", "localhost\\Copy"]));
}

fn assert_selection(root: &Path, args: &[String]) {
    let paths: Vec<_> = args
        .windows(2)
        .filter(|pair| pair[0] == "-objects")
        .collect();
    assert_eq!(paths.len(), 1);
    assert!(!Path::new(&paths[0][1]).exists());
    let xml = fs::read_to_string(root.join("1cv8.xml")).unwrap();
    let mut reader = Reader::from_str(&xml);
    let mut names = Vec::new();
    let mut root_seen = false;
    loop {
        match reader.read_event().expect("object list XML") {
            Event::Start(tag) | Event::Empty(tag) => {
                let attr = |key: &str| {
                    tag.try_get_attribute(key)
                        .unwrap()
                        .unwrap()
                        .decode_and_unescape_value(reader.decoder())
                        .unwrap()
                        .into_owned()
                };
                if !root_seen {
                    assert_eq!(tag.name().as_ref(), b"Objects");
                    assert_eq!(attr("xmlns"), "http://v8.1c.ru/8.3/config/objects");
                    assert_eq!(attr("version"), "1.0");
                    root_seen = true;
                    continue;
                }
                assert_eq!(tag.name().as_ref(), b"Object");
                assert_eq!(attr("includeChildObjects"), "false");
                names.push(attr("fullName"));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    assert_eq!(names, [MODULE, CATALOG]);
}

#[test]
fn each_object_operation_passes_the_exact_selection_without_children() {
    let dir = project();
    let root = dir.path();
    for (verb, action) in [("lock", "Lock"), ("unlock", "Unlock"), ("commit", "Commit")] {
        let mut cmd = operation(root, verb, "Editor");
        cmd.args(["--object", MODULE, "--object", CATALOG]);
        let comment = "Исправить загрузку данных";
        if verb == "commit" {
            cmd.args(["--comment", comment]);
        }
        let answer = reply(&mut cmd, true);
        assert_eq!(answer["data"]["objects"], json!([MODULE, CATALOG]));
        let args = take_call(root, action, "Editor");
        assert_selection(root, &args);
        assert!(!args.iter().any(|arg| arg.starts_with("-force")));
        assert_eq!(
            args.windows(2).any(|pair| pair == ["-comment", comment]),
            verb == "commit"
        );
    }
}

#[test]
fn invalid_selection_missing_comment_or_password_never_starts_designer() {
    let dir = project();
    let root = dir.path();
    for args in [
        &["lock"][..],
        &["unlock"],
        &["commit", "--comment", "message"],
        &["lock", "--object", ""],
        &["unlock", "--object", MODULE, "--object", "Товары"],
        &["commit", "--object", MODULE],
        &["commit", "--object", MODULE, "--comment", "   "],
    ] {
        let out = operation(root, args[0], "Editor")
            .args(&args[1..])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?}");
    }
    let mut cmd = operation(root, "unbind", "Editor");
    reply(cmd.env_remove(PASSWORD_ENV), false);
    assert!(!root.join("1cv8.args").exists());
}

#[test]
fn standalone_without_a_native_address_is_rejected_before_designer() {
    let dir = project();
    let root = dir.path();
    let config = root.join("v8project.yaml");
    fs::write(
        &config,
        format!(
            "workPath: work\nformat: DESIGNER\nsource-set: []\ninfobase:\n  user: Editor\n  standalone:\n    gate: localhost:1543\n    exchange: sftp\ntools:\n  platform:\n    path: '{}'\n",
            root.join("1cv8").display(),
        ),
    ).unwrap();
    let answer = reply(operation(root, "bind", "Editor").arg("--dry-run"), false);
    assert_eq!(answer["data"]["provider_dispatched"], false, "{answer}");
    assert!(answer["error"]["message"]
        .as_str()
        .unwrap()
        .contains("single infobase address"));
    assert!(!root.join("1cv8.args").exists());
}

#[test]
fn preview_needs_no_repository_password_and_writes_nothing() {
    let dir = project();
    let root = dir.path();
    let mut cmd = operation(root, "lock", "Editor");
    let answer = reply(
        cmd.env_remove(PASSWORD_ENV)
            .args(["--dry-run", "--object", MODULE]),
        true,
    );
    let data = &answer["data"];
    assert_eq!(data["dry_run"], true);
    assert_eq!(data["provider_dispatched"], false);
    assert_eq!(data["objects"], json!([MODULE]));
    assert_eq!(data.get("exit_code"), Some(&Value::Null));
    for name in ["1cv8.args", "work", "repository"] {
        assert!(!root.join(name).exists(), "{name}");
    }
}

#[test]
fn cancellation_waits_for_designer_and_preserves_its_outcome() {
    for success in [true, false] {
        let dir = project();
        let root = dir.path();
        fs::write(root.join("1cv8.cancel"), "").unwrap();
        if !success {
            fs::write(root.join("1cv8.fail"), "").unwrap();
        }
        let mut cmd = operation(root, "lock", "Editor");
        let answer = reply(cmd.args(["--object", MODULE]), success);
        let data = &answer["data"];
        assert_eq!(data["exit_code"], if success { 0 } else { 1 });
        assert!(data["warnings"][0]
            .as_str()
            .unwrap()
            .contains("critical phase"));
        assert_eq!(data.get("locks"), Some(&Value::Null));
        take_call(root, "Lock", "Editor");
    }
}

#[test]
fn a_partial_failure_is_not_replayed_and_unavailable_locks_are_not_an_empty_list() {
    let dir = project();
    let root = dir.path();
    fs::write(root.join("1cv8.fail"), "").unwrap();
    let journal = root.join("action.log");
    let mut cmd = operation(root, "lock", "Editor");
    cmd.env("V8TR_ACTION_LOG_FILE", &journal)
        .args(["--object", MODULE, "--object", CATALOG]);
    let answer = reply(&mut cmd, false);
    let data = &answer["data"];
    assert_eq!(data["provider_dispatched"], true);
    assert_eq!(data["exit_code"], 1);
    assert_eq!(data.get("locks"), Some(&Value::Null));
    let args = take_call(root, "Lock", "Editor");
    assert_selection(root, &args);
    if journal.exists() {
        assert_masked(&fs::read(journal).unwrap());
    }
}
