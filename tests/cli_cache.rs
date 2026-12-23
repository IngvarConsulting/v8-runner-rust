//! The maintenance command must never need a project or an installed 1C.
#![cfg(windows)]

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

const A: &str = "01111111-1111-4111-8111-111111111111";
const B: &str = "02222222-2222-4222-8222-222222222222";

fn isolated(profile: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
    cmd.current_dir(profile)
        .env("LOCALAPPDATA", profile.join("local"))
        .env("APPDATA", profile.join("roaming"))
        .env_remove("V8TR_CONFIG")
        .env_remove("V8TR_ACTION_LOG_FILE");
    cmd
}

fn command(profile: &Path) -> Command {
    let mut cmd = isolated(profile);
    cmd.args(["cache", "clean"]);
    cmd
}

fn seed(root: &Path, base: &str, cache: &str) -> std::path::PathBuf {
    let path = root.join("local/1C/1cv8").join(base).join(cache);
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("data"), b"12345").unwrap();
    path
}

#[test]
fn preview_and_apply_do_not_depend_on_project_or_base_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = seed(root, A, &format!("{B}/vrs-cache"));
    let other = seed(root, B, "Config");
    let profile = root.join("local/1C/1cv8");
    fs::write(profile.join(A).join("dbg.pfl"), b"settings").unwrap();
    fs::write(other.join("keep.pfl"), b"settings").unwrap();
    let unrelated = seed(root, "not-a-uuid", "Config");
    let unknown = seed(root, A, "unrelated");
    fs::create_dir_all(root.join("roaming/1C/1cv8")).unwrap();
    fs::write(root.join("roaming/1C/1cv8/1cv8u.pfl"), [0xff]).unwrap();
    fs::write(root.join("v8project.yaml"), "[").unwrap();
    let preview = command(root).arg("--json-message").output().unwrap();
    let value: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert!(preview.status.success(), "{value}");
    assert_eq!(value["command"], "cache clean");
    assert_eq!(value["data"]["dry_run"], true);
    assert_eq!(value["data"]["directories"].as_array().unwrap().len(), 2);
    assert!(value["data"].get("all").is_none());
    let apply = ["cache", "clean", "--apply"];
    for position in 0..=apply.len() {
        let mut args = apply.to_vec();
        args.insert(position, "--dry-run");
        let output = isolated(root)
            .args(args)
            .arg("--json-message")
            .output()
            .unwrap();
        let error: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!output.status.success(), "{position}: {error}");
        assert!(error["error"].to_string().contains("--apply"), "{error}");
        assert!(cache.join("data").exists() && other.join("data").exists());
    }
    assert!(cache.join("data").exists() && other.join("data").exists());
    let applied = command(root).arg("--apply").output().unwrap();
    assert!(applied.status.success(), "{applied:?}");
    assert!(String::from_utf8_lossy(&applied.stdout).contains("10 bytes"));
    assert!(!cache.exists() && !other.join("data").exists());
    assert!(unknown.join("data").exists() && unrelated.join("data").exists());
    assert!(other.join("keep.pfl").exists() && profile.join(A).join("dbg.pfl").exists());
}

#[test]
fn removed_selection_flag_is_rejected_before_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = seed(root, A, "Config");
    let help = command(root).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("--apply") && !help.contains("--all"));
    for args in [&["--all"][..], &["--all", "--apply"]] {
        let result = command(root).args(args).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("unexpected argument"));
        assert!(cache.join("data").exists());
    }
}

#[test]
fn locked_file_does_not_hide_the_rest_of_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let cache = seed(root, A, "Config");
    fs::create_dir(root.join("roaming")).unwrap();
    let blocked = cache.join("blocked");
    fs::write(&blocked, b"locked").unwrap();
    let _guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&blocked)
        .unwrap();
    for json in [true, false] {
        let next = seed(root, B, "SICache");
        let mut cmd = command(root);
        cmd.arg("--apply");
        if json {
            cmd.arg("--json-message");
        }
        let result = cmd.output().unwrap();
        assert!(!result.status.success());
        assert!(blocked.exists() && !cache.join("data").exists() && !next.exists());
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(
            text.contains("blocked") && text.contains("SICache"),
            "{text}"
        );
        if json {
            let value: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["ok"], false);
            let data = &value["data"];
            assert_eq!(data["directories"][0]["bytes"], 5);
            assert_eq!(data["directories"][1]["bytes"], 5);
            assert!(!data["errors"][0]["reason"].as_str().unwrap().is_empty());
        } else {
            assert!(text.contains("5 bytes"));
        }
    }
}

#[test]
fn never_traverses_profile_or_cache_junctions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep"), "safe").unwrap();
    let cache = seed(root, A, "Config");
    junction::create(&outside, cache.join("link")).unwrap();
    let roaming = root.join("roaming");
    fs::create_dir(&roaming).unwrap();
    let redirected = outside.join("1cv8").join(B).join("Config");
    fs::create_dir_all(&redirected).unwrap();
    fs::write(redirected.join("keep"), "safe").unwrap();
    junction::create(&outside, roaming.join("1C")).unwrap();
    let result = command(root)
        .args(["--apply", "--json-message"])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(!result.status.success(), "{value}");
    assert_eq!(value["data"]["errors"].as_array().unwrap().len(), 2);
    assert!(outside.join("keep").exists() && redirected.join("keep").exists());
    assert!(!cache.join("data").exists());
}

#[test]
fn rejects_redirected_ancestors_and_counts_shared_roots_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let outside = root.join("outside");
    let cache = seed(&outside, A, "Config");
    let link = root.join("redirected");
    junction::create(&outside, &link).unwrap();
    let result = command(root)
        .env("LOCALAPPDATA", link.join("local"))
        .args(["--apply", "--json-message"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(cache.join("data").exists());
    let result = command(&outside)
        .env("APPDATA", outside.join("local").join(""))
        .arg("--json-message")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["data"]["directories"].as_array().unwrap().len(), 1);
}
