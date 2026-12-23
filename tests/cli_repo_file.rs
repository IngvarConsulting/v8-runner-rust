//! Synthetic, single-page 1CD tables. No platform or repository server required.
mod support;

use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;

const PAGE: usize = 4096;
const FILE: &str = "1cv8ddb.1CD";
const OBJECTS: usize = 5 * PAGE;
const OBJECT_WIDTH: usize = 1 + 16 + 1 + 16 + 7 + 2;
const REVISED: usize = 1 + 16;
const DATE: usize = REVISED + 1 + 16;

fn store(image: &mut [u8], page: u32, data: &[u8]) {
    assert!(data.len() <= PAGE);
    let start = page as usize * PAGE;
    let header = &mut image[start..start + PAGE];
    header[..2].copy_from_slice(&[0x1c, 0xfd]);
    header[16..24].copy_from_slice(&(data.len() as u64).to_le_bytes());
    header[24..28].copy_from_slice(&(page + 1).to_le_bytes());
    image[start + PAGE..start + PAGE + data.len()].copy_from_slice(data);
}

fn block(directory: &mut [u8], index: usize, bytes: &[u8]) {
    assert!(bytes.len() <= 250);
    let start = index * 256;
    directory[start + 4..start + 6].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
    directory[start + 6..start + 6 + bytes.len()].copy_from_slice(bytes);
}

fn append_name(data: &mut Vec<u8>, name: &str) {
    let end = data.len() + 2 + 12 * 2;
    data.extend((name.encode_utf16().count() as u16).to_le_bytes());
    data.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    assert!(data.len() <= end);
    data.resize(end, 0);
}

fn fixture() -> Vec<u8> {
    let mut image = vec![0; 10 * PAGE];
    image[..12].copy_from_slice(b"1CDBMSV8\x08\x03\x08\0");
    image[12..16].copy_from_slice(&10u32.to_le_bytes());
    image[20..24].copy_from_slice(&(PAGE as u32).to_le_bytes());

    let mut directory = [0; 5 * 256];
    let mut root = [0; 48];
    let (words, _) = root[32..].as_chunks_mut::<4>();
    for (word, value) in words.iter_mut().zip([3u32, 2, 3, 4]) {
        word.copy_from_slice(&value.to_le_bytes());
    }
    block(&mut directory, 1, &root);
    let descriptors = [
        r#"{"OBJECTS",
{"Fields",
{"OBJID","B",0,16,0,0},
{"REVISED","L",0,1,0,0},
{"REVISORID","B",0,16,0,0},
{"REVISEDATE","DT",0,7,0,0},
{"SELFVERNUM","N",0,3,0,0}
},
{"Indexes"},
{"Files",4,0,0}}"#,
        r#"{"USERS",
{"Fields",
{"USERID","B",0,16,0,0},
{"NAME","NVC",0,12,0,0}
},
{"Indexes"},
{"Files",6,0,0}}"#,
        r#"{"HISTORY",
{"Fields",
{"OBJID","B",0,16,0,0},
{"VERNUM","N",0,3,0,0},
{"OBJNAME","NVC",0,12,0,0}
},
{"Indexes"},
{"Files",8,0,0}}"#,
    ];
    for (index, descriptor) in descriptors.iter().enumerate() {
        block(&mut directory, index + 2, descriptor.as_bytes());
    }
    store(&mut image, 2, &directory);

    let first = [4u8, 3, 2, 1, 6, 5, 8, 7, 9, 10, 11, 12, 13, 14, 15, 16];
    let second = [0x22u8; 16];
    let mut objects = Vec::new();
    for (id, owner, version, hour) in [(first, 7, 2, 0x13), (second, 8, 1, 0x09)] {
        objects.push(0);
        objects.extend(id);
        objects.push(1);
        objects.extend([owner; 16]);
        objects.extend([0x20, 0x24, 0x02, 0x29, hour, 0x45, 0x56]);
        objects.extend([0x10, version]);
    }
    store(&mut image, 4, &objects);

    let mut users = Vec::new();
    for (id, name) in [(8, "Лена"), (7, "Мария")] {
        users.push(0);
        users.extend([id; 16]);
        append_name(&mut users, name);
    }
    store(&mut image, 6, &users);

    let mut history = Vec::new();
    for (id, version, name) in [
        (first, 2, "Тарифы"),
        (second, 1, "Города"),
        (first, 1, "СтараяЦена"),
    ] {
        history.push(0);
        history.extend(id);
        history.extend([0x10, version]);
        append_name(&mut history, name);
    }
    store(&mut image, 8, &history);
    image
}

fn command(dir: &Path, login: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
    cmd.current_dir(dir)
        .args([
            "repo",
            "locks",
            ".",
            "--login",
            login,
            "--platform-version",
            "8.5.4.2028",
        ])
        .env_remove("V8_RUNNER_REPO_PASSWORD")
        .env_remove("V8TR_CONFIG")
        .env_remove("V8TR_ACTION_LOG_FILE");
    cmd
}

fn query(dir: &Path, login: &str, extra: &[&str]) -> Value {
    let out = command(dir, login)
        .args(extra)
        .arg("--json-message")
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["command"], "repo locks");
    assert_eq!(reply["ok"], out.status.success());
    reply
}

#[test]
fn rejected_lock_keeps_the_error_and_reports_current_owners_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join(FILE), fixture()).unwrap();
    // The export-only fixture rejects the repository operation with exit code 2.
    let designer = support::compile_fake_designer(&dir.join("platform"));
    let calls = dir.join("calls");
    fs::create_dir(dir.join("ib")).unwrap();
    fs::write(dir.join("ib/1Cv8.1CD"), "fixture").unwrap();
    fs::write(
        dir.join("v8project.yaml"),
        format!(
            "workPath: work\nformat: DESIGNER\nsource-set: []\ninfobase:\n  connection: 'File={}'\ntools:\n  platform:\n    path: '{}'\n",
            dir.join("ib").display(),
            designer.display(),
        ),
    ).unwrap();

    let out = support::v8_runner_command()
        .current_dir(dir)
        .env_remove("V8TR_CONFIG")
        .env_remove("V8TR_ACTION_LOG_FILE")
        .env("V8_RUNNER_REPO_PASSWORD", "sample")
        .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
        .args([
            "repo",
            "lock",
            ".",
            "--login",
            "Лена",
            "--object",
            "Справочник.Города",
            "--object",
            "Справочник.Тарифы",
            "--json-message",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["data"]["exit_code"], 2);
    assert_eq!(
        reply["data"]["locks"],
        query(dir, "Лена", &[])["data"]["locks"]
    );
    assert_eq!(reply["data"]["locks"][1]["owner"], "Мария");
    let log = fs::read_to_string(calls).unwrap();
    assert_eq!(log.lines().count(), 1);
    assert!(log.contains("/ConfigurationRepositoryLock"));
    support::command_data::assert_data_matches_its_command_form(&reply, "repo lock");
}

#[test]
fn file_locks_use_os_access_and_the_name_at_the_captured_version() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join(FILE);
    let image = fixture();
    fs::write(&path, &image).unwrap();
    let original = path.metadata().unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&path, read_only).unwrap();

    let expected = json!([
        {"name":"Города","owner":"Лена","captured_at":"2024-02-29T09:45:56",
         "object_id":"22222222-2222-2222-2222-222222222222"},
        {"name":"Тарифы","owner":"Мария","captured_at":"2024-02-29T13:45:56",
         "object_id":"01020304-0506-0708-090a-0b0c0d0e0f10"}
    ]);
    for login in ["Лена", "Nobody"] {
        let reply = query(dir, login, &[]);
        assert_eq!(reply["data"]["dry_run"], false);
        assert_eq!(reply["data"]["locks"], expected, "{reply}");
    }
    for (index, owner) in ["ЛЕНА", "Мария"].iter().enumerate() {
        let reply = query(dir, "Nobody", &["--filter-owner", owner]);
        assert_eq!(reply["data"]["locks"], json!([expected[index]]));
    }
    let out = command(dir, "Nobody").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 2);
    for (line, row) in text.lines().zip(expected.as_array().unwrap()) {
        for key in ["name", "owner", "captured_at", "object_id"] {
            assert!(line.contains(row[key].as_str().unwrap()), "{line}");
        }
    }
    fs::set_permissions(&path, original).unwrap();
    assert_eq!(fs::read(&path).unwrap(), image);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
}

#[test]
fn file_locks_ignore_a_busy_workspace() {
    let tmp = support::temp_workspace();
    let dir = tmp.path();
    fs::write(
        dir.join("v8project.yaml"),
        "workPath: work\nformat: DESIGNER\nsource-set: []\n",
    )
    .unwrap();
    fs::write(dir.join(FILE), fixture()).unwrap();
    let _lock = support::hold_workspace_lock(&dir.join("work"));

    let reply = query(dir, "Reader", &[]);
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["data"]["locks"].as_array().unwrap().len(), 2);
}

#[test]
fn file_unlock_without_a_new_version_removes_the_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut image = fixture();
    for (index, expected) in [(0, 1), (1, 0)] {
        image[OBJECTS + index * OBJECT_WIDTH + REVISED] = 0;
        fs::write(dir.join(FILE), &image).unwrap();
        let reply = query(dir, "Reader", &[]);
        assert_eq!(reply["data"]["locks"].as_array().unwrap().len(), expected);
    }
}

#[test]
fn file_locks_reject_unavailable_or_partial_data_even_with_an_owner_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let absent = query(dir, "Reader", &[]);
    assert_eq!(absent["error"]["code"], "connection_failed");
    assert_eq!(
        absent["data"],
        json!({"message":absent["error"]["message"]})
    );

    // Unsupported format, invalid date outside the filter, missing history for a held object.
    for (offset, byte) in [
        (8, 0xff),
        (OBJECTS + OBJECT_WIDTH + DATE + 2, 0x13),
        (OBJECTS + OBJECT_WIDTH - 1, 3),
    ] {
        let mut image = fixture();
        image[offset] = byte;
        fs::write(dir.join(FILE), image).unwrap();
        let reply = query(dir, "Reader", &["--filter-owner", "Мария"]);
        assert_eq!(reply["error"]["code"], "invalid_output", "{reply}");
        assert_eq!(
            reply["data"],
            json!({"message":reply["error"]["message"]}),
            "{reply}"
        );
    }
}

#[test]
fn file_locks_allow_concurrent_write_access() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(FILE);
    fs::write(&path, fixture()).unwrap();
    let writer = fs::OpenOptions::new().write(true).open(path).unwrap();
    let reply = query(tmp.path(), "Reader", &[]);
    assert_eq!(reply["data"]["locks"].as_array().unwrap().len(), 2);
    drop(writer);
}

#[test]
#[cfg(windows)]
fn file_locks_report_denied_access_without_data() {
    use std::os::windows::fs::OpenOptionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(FILE);
    fs::write(&path, fixture()).unwrap();
    let exclusive = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(path)
        .unwrap();
    let reply = query(tmp.path(), "Reader", &[]);
    assert_eq!(reply["error"]["code"], "connection_failed");
    assert_eq!(reply["data"], json!({"message":reply["error"]["message"]}));
    drop(exclusive);
}
