//! Public source history over JSONL, with a fresh runner process for every command.
mod support;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use walkdir::WalkDir;

fn ibcmd() -> PathBuf {
    static PLATFORM: OnceLock<TempDir> = OnceLock::new();
    let directory = PLATFORM.get_or_init(|| {
        let directory = support::temp_workspace();
        let bin = directory.path().join("8.3.27.2074/bin");
        fs::create_dir_all(&bin).unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/fake_platform.rs");
        let status = Command::new("rustc")
            .arg("--edition=2021")
            .arg(source)
            .arg("-o")
            .arg(bin.join(format!("ibcmd{}", std::env::consts::EXE_SUFFIX)))
            .status()
            .expect("compile fake ibcmd");
        assert!(status.success());
        let suffix = std::env::consts::EXE_SUFFIX;
        fs::copy(
            bin.join(format!("ibcmd{suffix}")),
            bin.join(format!("1cv8c{suffix}")),
        )
        .expect("fake thin client");
        directory
    });
    directory
        .path()
        .join("8.3.27.2074/bin")
        .join(format!("ibcmd{}", std::env::consts::EXE_SUFFIX))
}

struct Project {
    root: TempDir,
    generation: String,
}

impl Project {
    fn new(sets: &[&str]) -> Self {
        let project = Self {
            root: support::temp_workspace(),
            generation: "1".repeat(40),
        };
        let root = project.root.path();
        fs::create_dir(root.join("ib")).unwrap();
        fs::write(root.join("ib/1Cv8.1CD"), "database").unwrap();
        let mut sources = Vec::new();
        for &name in sets {
            fs::create_dir(root.join(name)).unwrap();
            fs::write(
                root.join(name).join("Configuration.xml"),
                "<Configuration/>",
            )
            .unwrap();
            sources.push(json!({
                "name": name, "path": name,
                "type": if name == "main" { "CONFIGURATION" } else { "EXTENSION" }
            }));
        }
        fs::write(
            root.join("v8project.yaml"),
            serde_yaml::to_string(&json!({
                "workPath": root.join("work"),
                "format": "DESIGNER",
                "providers": {"push": "ibcmd", "pull": "ibcmd"},
                "source-set": sources,
                "tools": {"platform": {
                    "path": ibcmd(), "strict": true, "version": "8.3.27.2074"
                }}
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("v8project.local.yaml"),
            serde_yaml::to_string(&json!({"infobases": {"origin": {
                "connection": format!("File={}", root.join("ib").display())
            }}}))
            .unwrap(),
        )
        .unwrap();
        for name in sets {
            let output = project
                .command()
                .args(["--json-message", "pull", name, "--force"])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "seed {name}: {}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(root.join(name).join("Module.bsl").is_file());
        }
        project
    }

    fn command(&self) -> Command {
        let mut command = support::v8_runner_command();
        command
            .current_dir(self.root.path())
            .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", &self.generation)
            .env(
                "V8_RUNNER_FAKE_PLATFORM_CALLS",
                self.root.path().join("calls.log"),
            )
            .args(["--config", "v8project.yaml"]);
        command
    }

    fn snapshot(&self, directory: &str) -> BTreeMap<PathBuf, Vec<u8>> {
        let root = self.root.path().join(directory);
        assert!(root.is_dir());
        WalkDir::new(root)
            .into_iter()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| (entry.path().to_owned(), fs::read(entry.path()).unwrap()))
            .collect()
    }

    fn edit(&self) {
        fs::write(
            self.root.path().join("main/Module.bsl"),
            "Procedure Edited()\nEndProcedure\n",
        )
        .unwrap();
    }

    fn exchange(
        &self,
        args: &[&str],
        expected_requests: usize,
        success: bool,
        reply: impl FnMut(&Value) -> String,
    ) -> Value {
        let (terminal, progress) = Self::stream(
            self.command().arg("--json-message").args(args).arg(PROJECT),
            expected_requests,
            success,
            reply,
        );
        assert!(progress.is_empty(), "unsolicited events: {progress:?}");
        terminal
    }

    fn stream(
        command: &mut Command,
        expected_requests: usize,
        success: bool,
        mut reply: impl FnMut(&Value) -> String,
    ) -> (Value, Vec<Value>) {
        let mut guard = support::RunnerGuard(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let child = &mut guard.0;
        let mut stdin = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut progress = Vec::new();
        let mut requests = 0;
        let terminal = loop {
            let line = lines.next().expect("history or progress frame").unwrap();
            let frame: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(frame["version"], 2, "{frame}");
            if frame.get("event").is_some() {
                support::command_data::assert_progress_event_contract(&frame);
                progress.push(frame);
                continue;
            }
            if frame["phase"] == "terminal" {
                break frame;
            }
            assert_eq!(frame["phase"], "request", "{frame}");
            requests += 1;
            assert!(requests <= expected_requests, "unexpected request: {frame}");
            assert!(frame["nonce"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(frame["binding"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(frame.get("position").is_some());
            assert_eq!(frame["scope"], "Push");
            let root = frame["root"].as_str().unwrap();
            assert!(
                Path::new(root).is_absolute() && !root.contains('\\') && !root.starts_with("//?/")
            );
            writeln!(stdin, "{}", reply(&frame)).unwrap();
            stdin.flush().unwrap();
        };
        drop(stdin);
        assert_eq!(requests, expected_requests, "{terminal}");
        let analyses = terminal["analyses"].as_array().unwrap();
        assert_eq!(analyses.len(), requests, "{terminal}");
        for analysis in analyses {
            assert_eq!(analysis.as_object().unwrap().len(), 7);
            for key in [
                "binding",
                "source_set",
                "mode",
                "checked",
                "stored",
                "hashed",
                "reused",
            ] {
                assert!(analysis.get(key).is_some(), "{analysis}");
            }
        }
        assert_eq!(terminal["result"]["ok"], success, "{terminal}");
        assert!(lines.next().is_none(), "extra stdout after terminal");
        let code = child.wait().unwrap().code().unwrap();
        assert_eq!(code == 0, success, "{terminal}");
        if !success {
            match terminal["result"]["error"]["code"].as_str().unwrap() {
                "invalid_argument" => assert_eq!(code, 2),
                "runtime_failure" | "workspace_busy" => assert_eq!(code, 3),
                "timed_out" | "cancelled" => assert_eq!(code, 4),
                _ => {}
            }
        }
        (terminal, progress)
    }

    fn seed_index(&self) {
        let cold = self.exchange(&["status"], 1, true, |request| {
            assert_eq!(request["source_set"], "main");
            assert!(request["position"].is_null());
            baseline_reply(request)
        });
        assert_eq!(changed(&cold, "main"), 0);
        assert_eq!(analysis(&cold, "main")["stored"], position(0));
    }
}

fn position(number: u64) -> Value {
    json!({"epoch": "one", "number": number})
}

fn raw(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", bytes.len()));
    hash.update(bytes);
    format!("{:x}", hash.finalize())
}

fn answer(request: &Value, base: Value, number: u64, entries: Value) -> String {
    // Value maps sort keys. The wire requires entries after the entire header
    // and count as the last field, even when the sender buffers one small case.
    #[derive(serde::Serialize)]
    struct Response<'a> {
        version: u32,
        phase: &'static str,
        nonce: &'a Value,
        binding: &'a Value,
        base: Value,
        position: Value,
        entries: &'a Value,
        count: usize,
    }
    serde_json::to_string(&Response {
        version: 2,
        phase: "project",
        nonce: &request["nonce"],
        binding: &request["binding"],
        base,
        position: position(number),
        entries: &entries,
        count: entries.as_array().unwrap().len(),
    })
    .unwrap()
}

fn baseline_reply(request: &Value) -> String {
    answer(
        request,
        Value::Null,
        0,
        json!([
            ["Configuration.xml", raw(b"<Configuration/>\n")],
            ["Module.bsl", raw(b"Procedure Published()\nEndProcedure\n")]
        ]),
    )
}

fn unavailable(request: &Value) -> String {
    json!({"version":2,"phase":"unavailable","nonce":request["nonce"],"binding":request["binding"]})
        .to_string()
}

fn delta(request: &Value, from: u64, to: u64, entries: Value) -> String {
    assert_eq!(request["position"], position(from));
    answer(request, position(from), to, entries)
}

fn edit_event(request: &Value) -> String {
    delta(
        request,
        0,
        1,
        json!([["Module.bsl", raw(b"Procedure Edited()\nEndProcedure\n")]]),
    )
}

fn analysis<'a>(terminal: &'a Value, name: &str) -> &'a Value {
    terminal["analyses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["source_set"] == name)
        .expect("analysis for set")
}

fn changed(terminal: &Value, name: &str) -> u64 {
    terminal["result"]["data"]["infobases"][0]["source_sets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap()["changed_files"]
        .as_u64()
        .unwrap()
}

#[derive(Clone, Copy, Debug)]
enum AfterPull {
    Clean,
    Edit,
    Delete,
}

impl AfterPull {
    const CASES: [Self; 3] = [Self::Clean, Self::Edit, Self::Delete];

    fn apply(self, project: &Project) {
        match self {
            Self::Clean => {}
            Self::Edit => project.edit(),
            Self::Delete => fs::remove_file(project.root.path().join("main/Module.bsl")).unwrap(),
        }
    }

    fn assert_push(self, result: &Value) {
        let mode = &result["data"]["steps"][0]["mode"];
        match self {
            Self::Clean => assert_eq!(mode, "skipped", "{result}"),
            Self::Edit => assert_eq!(mode["partial"]["file_count"], 1, "{result}"),
            Self::Delete => assert_eq!(mode, "full", "{result}"),
        }
    }
}

fn watch_position(number: u64) -> Value {
    json!({"epoch": "watch-one", "number": number})
}

fn watch_reply(request: &Value, number: u64, paths: &[&str]) -> String {
    format!(
        r#"{{"version":2,"phase":"watch","nonce":{},"binding":{},"base":{},"position":{},"paths":{},"count":{}}}"#,
        request["nonce"],
        request["binding"],
        request["position"],
        watch_position(number),
        json!(paths),
        paths.len()
    )
}

fn watched_project() -> Project {
    let project = Project::new(&["main"]);
    project.exchange(&["pull", "main", "--force"], 1, true, |request| {
        watch_reply(request, 0, &[])
    });
    project
}

#[test]
fn watch_only_advances_after_import_and_keeps_an_edit_for_retry() {
    let mut project = watched_project();
    project.edit();
    let event = |request: &Value| {
        assert_eq!(request["position"], watch_position(0));
        watch_reply(request, 1, &["Module.bsl"])
    };
    let status = project.exchange(&["status"], 1, true, event);
    assert_eq!(changed(&status, "main"), 1);
    assert_eq!(analysis(&status, "main")["hashed"], 0);
    let preview = project.exchange(&["push", "--dry-run"], 1, true, event);
    AfterPull::Edit.assert_push(&preview["result"]);
    project.generation = "2".repeat(40);
    let refused = project.exchange(&["push"], 1, false, event);
    assert_eq!(refused["result"]["error"]["code"], "non_fast_forward");
    assert!(!fs::read_to_string(project.root.path().join("calls.log"))
        .unwrap()
        .contains("\"import\""));
    for terminal in [&status, &preview, &refused] {
        assert_eq!(analysis(terminal, "main")["checked"], watch_position(1));
        assert_eq!(analysis(terminal, "main")["stored"], watch_position(0));
    }
    project.generation = "1".repeat(40);
    let pushed = project.exchange(&["push"], 1, true, event);
    AfterPull::Edit.assert_push(&pushed["result"]);
    assert_eq!(analysis(&pushed, "main")["stored"], watch_position(1));
}

#[test]
fn watch_requires_the_history_channel_for_an_ordinary_push() {
    let project = watched_project();
    project.edit();
    let standalone = project
        .command()
        .args(["--json-message", "push"])
        .output()
        .unwrap();
    assert_eq!(standalone.status.code(), Some(3), "{standalone:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&standalone.stdout)
            .unwrap_or_else(|e| panic!("{e}: {standalone:?}"))["error"]["code"],
        "runtime_failure"
    );
    assert!(!fs::read_to_string(project.root.path().join("calls.log"))
        .unwrap()
        .contains("\"import\""));
}

#[test]
fn forced_push_replaces_lost_observation_with_standalone_memory() {
    let project = watched_project();
    project.edit();
    let push = |args: &[&str], success| {
        let output = project
            .command()
            .args(["--json-message", "push"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), success, "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(push(&["--full"], false)["error"]["code"], "runtime_failure");
    assert_eq!(
        push(&["--force", "--dry-run"], true)["data"]["steps"][0]["mode"],
        "full"
    );
    assert_eq!(push(&[], false)["error"]["code"], "runtime_failure");
    assert!(!fs::read_to_string(project.root.path().join("calls.log"))
        .unwrap()
        .contains("\"import\""));
    assert_eq!(push(&["--force"], true)["data"]["steps"][0]["mode"], "full");
    AfterPull::Clean.assert_push(&push(&[], true));
}

#[test]
fn watch_rejects_missing_discontinuous_and_invalid_history_before_import() {
    let project = watched_project();
    project.edit();
    project.exchange(&["push"], 1, true, |request| {
        watch_reply(request, 2, &["Module.bsl"])
    });
    fs::write(project.root.path().join("main/Module.bsl"), "newer").unwrap();
    let calls = project.root.path().join("calls.log");
    let imports = || {
        fs::read_to_string(&calls)
            .unwrap()
            .matches("\"import\"")
            .count()
    };
    let before = imports();
    for reply in [
        unavailable as fn(&Value) -> String,
        baseline_reply,
        |r| watch_reply(r, 1, &[]),
        |r| watch_reply(r, 2, &["Module.bsl"]),
        |r| {
            watch_reply(r, 3, &["Module.bsl"]).replace(
                &watch_position(3).to_string(),
                &json!({"epoch":"watch-new","number":3}).to_string(),
            )
        },
        |r| watch_reply(r, 3, &[]).replace(r#""number":2"#, r#""number":1"#),
        |r| watch_reply(r, 3, &["../outside"]),
        |r| watch_reply(r, 3, &["Module.bsl", "Module.bsl"]),
        |r| watch_reply(r, 3, &["Module.bsl", "Configuration.xml"]),
        |r| watch_reply(r, 3, &[]).replace(r#""count":0"#, r#""count":1"#),
    ] {
        let refused = project.exchange(&["push"], 1, false, |request| {
            assert_eq!(request["position"], watch_position(2));
            reply(request)
        });
        let report = analysis(&refused, "main");
        assert_eq!(report["stored"], watch_position(2));
        assert_eq!(report["hashed"], 0);
    }
    assert_eq!(imports(), before);
    let retry = project.exchange(&["push"], 1, true, |request| {
        assert_eq!(request["position"], watch_position(2));
        watch_reply(request, 3, &["Module.bsl"])
    });
    AfterPull::Edit.assert_push(&retry["result"]);
    assert_eq!(imports(), before + 1);
}

#[test]
fn watch_eof_does_not_advance_a_pending_edit() {
    let project = watched_project();
    project.edit();
    let result = raw_exchange_for(
        &project,
        "push",
        |request, input, _| {
            let response = watch_reply(request, 1, &["Module.bsl"]);
            input
                .take()
                .unwrap()
                .write_all(response.as_bytes())
                .unwrap();
        },
        3,
    );
    assert_eq!(analysis(&result, "main")["stored"], watch_position(0));
    let retry = project.exchange(&["push"], 1, true, |request| {
        assert_eq!(request["position"], watch_position(0));
        watch_reply(request, 1, &["Module.bsl"])
    });
    AfterPull::Edit.assert_push(&retry["result"]);
}

#[test]
fn watch_edit_while_platform_applies_the_import_remains_pending() {
    use std::io::Read;

    let project = Project::new(&["main", "Tests"]);
    project.exchange(&["pull", "Tests", "--force"], 1, true, |request| {
        // The fake dump uses a nameless descriptor for all source sets.
        fs::write(Path::new(request["root"].as_str().unwrap()).join("Configuration.xml"),
            "<MetaDataObject><Configuration><Properties><Name>Tests</Name></Properties></Configuration></MetaDataObject>"
        ).unwrap();
        watch_reply(request, 0, &[])
    });
    let module = project.root.path().join("Tests/Module.bsl");
    fs::write(&module, "selected").unwrap();
    // The existing fake platform waits on this gate inside 'apply' for Tests.
    // Do not race a file edit against process scheduling or a timer.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let edit = std::thread::spawn(move || {
        let mut socket = None;
        assert!(
            support::wait_until(Duration::from_secs(20), Duration::from_millis(10), || {
                socket = listener.accept().ok();
                socket.is_some()
            }),
            "expected platform apply"
        );
        let (mut gate, _) = socket.unwrap();
        gate.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut ready = [0];
        gate.read_exact(&mut ready).unwrap();
        assert_eq!(ready, [1]);
        fs::write(module, "edited during apply").unwrap();
        gate.write_all(&[1]).unwrap();
    });
    let (pushed, _) = Project::stream(
        project
            .command()
            .args(["--json-message", "push", "Tests", PROJECT])
            .env("V8_RUNNER_FAKE_COLD", "1")
            .env("V8_RUNNER_FAKE_COLD_COLLISION_GATE", address.to_string()),
        1,
        true,
        |request| {
            assert_eq!(request["position"], watch_position(0));
            watch_reply(request, 1, &["Module.bsl"])
        },
    );
    edit.join().unwrap();
    assert_eq!(analysis(&pushed, "Tests")["stored"], watch_position(1));
    let (next, _) = Project::stream(
        project
            .command()
            .args(["--json-message", "push", "Tests", "--dry-run", PROJECT])
            .env("V8_RUNNER_FAKE_COLD", "1"),
        1,
        true,
        |request| {
            assert_eq!(request["position"], watch_position(1));
            watch_reply(request, 2, &["Module.bsl"])
        },
    );
    AfterPull::Edit.assert_push(&next["result"]);
    assert_eq!(analysis(&next, "Tests")["stored"], watch_position(1));
}

#[test]
fn watch_module_with_unknown_origin_includes_the_existing_descriptor() {
    let project = Project::new(&["main"]);
    project.exchange(&["pull", "main", "--force"], 1, true, |request| {
        let stage = Path::new(request["root"].as_str().unwrap());
        fs::create_dir_all(stage.join("Catalogs/Items/Ext")).unwrap();
        fs::write(stage.join("Catalogs/Items.xml"), "<Catalog/>").unwrap();
        watch_reply(request, 0, &[])
    });
    let module = "Catalogs/Items/Ext/ObjectModule.bsl";
    fs::write(project.root.path().join("main").join(module), "new").unwrap();
    let preview = project.exchange(&["push", "--dry-run"], 1, true, |request| {
        watch_reply(request, 1, &[module])
    });
    assert_eq!(
        preview["result"]["data"]["steps"][0]["mode"]["partial"]["file_count"], 2,
        "{preview}"
    );
    assert_eq!(analysis(&preview, "main")["stored"], watch_position(0));
}

#[test]
fn watch_repairs_corrupt_memory_only_after_publishing() {
    let project = Project::new(&["main"]);
    let path = project
        .root
        .path()
        .join(".local/infobases/origin/hashes/main.redb");
    assert!(path.exists());
    fs::write(&path, "broken").unwrap();
    project.exchange(&["pull", "main", "--force"], 1, false, unavailable);
    assert_eq!(fs::read(&path).unwrap(), b"broken");
    project.exchange(&["pull", "main", "--force"], 1, true, |query| {
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        watch_reply(query, 0, &[])
    });
    project.exchange(&["push"], 1, true, |query| {
        assert_eq!(query["position"], watch_position(0));
        watch_reply(query, 0, &[])
    });
}

#[test]
fn watch_full_push_counts_only_reused_rows_from_the_current_scan() {
    let project = watched_project();
    project.edit();
    let pushed = project.exchange(&["push", "--full"], 1, true, |request| {
        watch_reply(request, 1, &["Module.bsl"])
    });
    let report = analysis(&pushed, "main");
    assert_eq!(report["stored"], watch_position(1));
    assert_eq!(report["reused"], 0);
    assert_eq!(pushed["result"]["data"]["steps"][0]["mode"], "full");
}

#[test]
fn watch_new_descriptor_alone_requires_full_import_of_an_existing_subtree() {
    let project = Project::new(&["main"]);
    project.exchange(&["pull", "main", "--force"], 1, true, |request| {
        // An orphaned directory already exists when observation begins.
        let ext = Path::new(request["root"].as_str().unwrap()).join("Catalogs/New/Ext");
        fs::create_dir_all(&ext).unwrap();
        fs::write(ext.join("ObjectModule.bsl"), "existing module").unwrap();
        watch_reply(request, 0, &[])
    });
    fs::write(
        project.root.path().join("main/Catalogs/New.xml"),
        "<Catalog/>",
    )
    .unwrap();
    let preview = project.exchange(&["push", "--dry-run"], 1, true, |request| {
        assert_eq!(request["position"], watch_position(0));
        watch_reply(request, 1, &["Catalogs/New.xml"])
    });
    assert_eq!(preview["result"]["data"]["steps"][0]["mode"], "full");
    let report = analysis(&preview, "main");
    assert_eq!(report["checked"], watch_position(1));
    assert_eq!(report["stored"], watch_position(0));
    assert_eq!(report["hashed"], 0);
}

#[test]
fn staged_history_confirms_the_dump_before_replacement_and_preserves_late_edits() {
    for change in AfterPull::CASES {
        let project = Project::new(&["main"]);
        project.edit();
        // The previous memory must not happen to match the new export.
        let seeded = project
            .command()
            .args(["--json-message", "push"])
            .output()
            .unwrap();
        assert!(
            seeded.status.success(),
            "{}",
            String::from_utf8_lossy(&seeded.stdout)
        );
        let root = project.root.path();
        let old = root.join("main/old");
        fs::write(&old, "original").unwrap();
        let pull = project.exchange(&["pull", "main", "--force"], 1, true, |request| {
            assert_eq!(request["source_set"], "main");
            assert!(request["position"].is_null());
            let stage = Path::new(request["root"].as_str().unwrap());
            assert_eq!(
                stage.parent().unwrap().canonicalize().unwrap(),
                root.join("work/stage").canonicalize().unwrap()
            );
            assert!(old.is_file());
            watch_reply(request, 0, &[])
        });
        let report = analysis(&pull, "main");
        assert_eq!(report["mode"], "project");
        assert_eq!(report["hashed"], 0);
        assert_eq!(report["checked"], watch_position(0));
        assert_eq!(report["stored"], watch_position(0));
        assert!(!old.exists());
        change.apply(&project);
        let push = project.exchange(&["push"], 1, true, |request| {
            assert_eq!(request["position"], watch_position(0));
            assert_ne!(request["binding"], report["binding"]);
            assert_eq!(
                Path::new(request["root"].as_str().unwrap())
                    .canonicalize()
                    .unwrap(),
                root.join("main").canonicalize().unwrap()
            );
            match change {
                AfterPull::Clean => watch_reply(request, 0, &[]),
                _ => watch_reply(request, 1, &["Module.bsl"]),
            }
        });
        change.assert_push(&push["result"]);
        let next = if matches!(change, AfterPull::Clean) {
            0
        } else {
            1
        };
        assert_eq!(analysis(&push, "main")["stored"], watch_position(next));
        if next == 0 {
            assert_eq!(analysis(&push, "main")["hashed"], 0);
        }
        project.exchange(&["push"], 1, true, |request| {
            assert_eq!(request["position"], watch_position(next));
            watch_reply(request, next, &[])
        });
    }
}

#[test]
fn unconfirmed_stage_never_replaces_sources_or_memory() {
    let project = Project::new(&["main"]);
    project.edit();
    let before = project.snapshot("main");
    let memory = project.snapshot(".local/infobases/origin");
    for reply in [
        unavailable as fn(&Value) -> String,
        baseline_reply,
        edit_event_without_anchor,
        wrong_stage_nonce,
    ] {
        let refused = project.exchange(&["pull", "main", "--force"], 1, false, reply);
        let report = analysis(&refused, "main");
        assert_eq!(report["hashed"], 0);
        assert_eq!(report["mode"], "unavailable");
        assert!(report["stored"].is_null());
        assert!(project.snapshot("main") == before);
        assert!(project.snapshot(".local/infobases/origin") == memory);
    }

    fn edit_event_without_anchor(request: &Value) -> String {
        answer(request, position(0), 1, json!([]))
    }
    fn wrong_stage_nonce(request: &Value) -> String {
        let mut wrong = request.clone();
        wrong["nonce"] = json!("another");
        baseline_reply(&wrong)
    }
}

#[test]
fn replacing_the_stage_during_confirmation_stops_publication() {
    let project = Project::new(&["main"]);
    project.edit();
    let before = project.snapshot("main");
    let memory = project.snapshot(".local/infobases/origin");
    let mut replaced = PathBuf::new();
    project.exchange(&["pull", "main", "--force"], 1, false, |request| {
        let stage = Path::new(request["root"].as_str().unwrap());
        replaced = stage.to_owned();
        fs::rename(stage, project.root.path().join("moved")).unwrap();
        fs::create_dir(stage).unwrap();
        fs::write(stage.join("Module.bsl"), "another stage").unwrap();
        assert!(stage.with_extension("meta.json").is_file());
        watch_reply(request, 0, &[])
    });
    assert_eq!(
        fs::read_to_string(replaced.join("Module.bsl")).unwrap(),
        "another stage"
    );
    assert!(!replaced.with_extension("meta.json").exists());
    assert!(project.snapshot("main") == before);
    assert!(project.snapshot(".local/infobases/origin") == memory);
}

#[test]
fn full_pull_preview_never_requests_a_staged_version() {
    let project = Project::new(&["main"]);
    let calls = project.root.path().join("calls.log");
    let before = fs::read(&calls).unwrap();
    project.exchange(
        &["pull", "main", "--force", "--dry-run"],
        0,
        true,
        |_| unreachable!(),
    );
    assert_eq!(fs::read(calls).unwrap(), before);
}

#[test]
fn first_standalone_push_detects_changes_after_a_full_pull_without_arguments() {
    for change in AfterPull::CASES {
        let project = Project::new(&["main"]);
        let root = project.root.path();
        change.apply(&project);
        let calls = root.join("calls.log");
        let before = fs::read_to_string(&calls).unwrap();
        let output = project
            .command()
            .args(["--json-message", "push"])
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success(), "{result}");
        change.assert_push(&result);
        let after = fs::read_to_string(calls).unwrap();
        if matches!(change, AfterPull::Clean) {
            assert_eq!(before, after);
        } else {
            assert!(after[before.len()..].contains("\"import\""), "{after}");
        }
    }
}

#[test]
fn confirmed_history_reuses_unchanged_files_and_preserves_unpushed_edits() {
    let project = Project::new(&["main"]);
    let baseline = project.snapshot(".local/infobases/origin");
    project.seed_index();
    project.edit();
    let edited = project.exchange(&["status"], 1, true, edit_event);
    let report = analysis(&edited, "main");
    assert_eq!(report["mode"], "project");
    assert_eq!(report["hashed"], 0);
    assert_eq!(report["checked"], position(1));
    assert_eq!(report["stored"], position(1));
    assert_eq!(changed(&edited, "main"), 1);

    let warm = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        delta(request, 1, 1, json!([]))
    });
    let report = analysis(&warm, "main");
    assert_eq!(report["mode"], "project");
    assert_eq!(report["hashed"], 0);
    assert!(report["reused"].as_u64().unwrap() >= 2);
    assert_eq!(changed(&warm, "main"), 1);
    assert!(project.snapshot(".local/infobases/origin") == baseline);
}

#[test]
fn repeated_push_preview_checks_the_event_without_advancing_the_index() {
    let project = Project::new(&["main"]);
    project.seed_index();
    project.edit();
    let work = project.snapshot("work");
    let baseline = project.snapshot(".local/infobases/origin");
    for _ in 0..2 {
        let plan = project.exchange(&["push", "main", "--dry-run"], 1, true, edit_event);
        assert!(plan["result"]["data"]["steps"]
            .as_array()
            .expect("push plan")
            .iter()
            .any(|step| step["mode"] != "skipped"));
        let report = analysis(&plan, "main");
        assert_eq!(report["mode"], "project");
        assert_eq!(report["hashed"], 0);
        assert_eq!(report["checked"], position(1));
        assert_eq!(report["stored"], position(0));
        assert!(project.snapshot("work") == work);
        assert!(project.snapshot(".local/infobases/origin") == baseline);
    }
}

#[test]
fn root_replaced_during_request_cannot_reuse_the_previous_cursor() {
    let project = Project::new(&["main"]);
    project.seed_index();
    let result = project.exchange(&["status"], 1, false, |request| {
        let src = project.root.path().join("main");
        fs::rename(&src, project.root.path().join("old")).unwrap();
        fs::create_dir(&src).unwrap();
        project.edit();
        delta(request, 0, 0, json!([]))
    });
    let report = analysis(&result, "main");
    assert_eq!(report["mode"], "unavailable");
    assert!(report["checked"].is_null());
}

#[test]
fn explicit_unavailable_forces_independent_detection() {
    let project = Project::new(&["main"]);
    // Allow a reliable stamp on the FIRST read, not only on the second.
    std::thread::sleep(Duration::from_millis(2100));
    let first = project.exchange(&["status"], 1, true, unavailable);
    let first = analysis(&first, "main");
    assert!(first["stored"].is_null() && first["checked"].is_null());
    assert!(first["hashed"].as_u64().unwrap() >= 2);
    let check = project.exchange(&["push", "main", "--dry-run"], 1, true, unavailable);
    let clean = analysis(&check, "main");
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    assert!(
        clean["mode"] == "metadata" && clean["reused"].as_u64().unwrap() > 0,
        "{clean}"
    );
    let path = project.root.path().join("main/Module.bsl");
    let before = fs::metadata(&path).unwrap();
    let mut file = fs::File::create(&path).unwrap();
    file.write_all(b"Procedure Rewritten()\nEndProcedure\n")
        .unwrap();
    file.set_modified(before.modified().unwrap()).unwrap();
    drop(file);
    assert_eq!(fs::metadata(&path).unwrap().len(), before.len());
    let gap = project.exchange(&["status"], 1, true, unavailable);
    assert!(matches!(
        analysis(&gap, "main")["mode"].as_str(),
        Some("scan" | "metadata")
    ));
    assert!(analysis(&gap, "main")["hashed"].as_u64().unwrap() >= 1);
    assert_eq!(changed(&gap, "main"), 1);
    assert_eq!(
        gap["result"]["data"]["infobases"][0]["source_sets"][0]["detection"],
        json!({"path":"scan","reason":"project_unavailable"})
    );
}

#[test]
fn wrong_nonce_and_unsafe_path_are_refused_without_advancing_history() {
    let project = Project::new(&["main"]);
    project.seed_index();
    for case in [
        "nonce",
        "binding",
        "path",
        "unknown",
        "count",
        "version",
        "base",
        "order",
        "collision",
        "repeat",
        "duplicate",
        "malformed",
        "epoch",
        "same",
    ] {
        let terminal = project.exchange(&["status"], 1, false, |request| {
            let hash = raw(b"");
            match case {
                "nonce" | "binding" => {
                    edit_event(request).replace(request[case].as_str().unwrap(), "foreign")
                }
                "path" => delta(request, 0, 1, json!([["../v8project.yaml", hash]])),
                "unknown" => delta(request, 0, 1, json!([["unknown.bsl", null]])),
                "order" => delta(request, 0, 1, json!([["b", hash], ["a", hash]])),
                "collision" => delta(
                    request,
                    0,
                    1,
                    json!([["Other.bsl", hash], ["other.bsl", hash]]),
                ),
                "repeat" => delta(request, 0, 1, json!([["a", hash], ["a", hash]])),
                "count" => edit_event(request).replace("\"count\":1", "\"count\":2"),
                "version" => unavailable(request).replace("\"version\":2", "\"version\":1"),
                "base" => answer(request, position(7), 8, json!([])),
                "same" => delta(request, 0, 0, json!([["Module.bsl", hash]])),
                "epoch" => edit_event(request).replacen("\"one\"", "\"wrong\"", 1),
                "duplicate" => {
                    unavailable(request).replace("\"nonce\":", "\"nonce\":\"duplicate\",\"nonce\":")
                }
                "malformed" => "{".to_owned(),
                _ => unreachable!(),
            }
        });
        assert_eq!(
            terminal["result"]["error"]["code"], "invalid_argument",
            "{case}: {terminal}"
        );
        let report = analysis(&terminal, "main");
        assert_eq!(report["mode"], "unavailable");
        assert!(report["checked"].is_null());
    }
    project.exchange(&["status"], 1, true, |request| {
        delta(request, 0, 0, json!([]))
    });
}

#[test]
fn source_sets_keep_independent_bindings_and_positions() {
    let project = Project::new(&["main", "ext"]);
    let cold = project.exchange(&["status"], 2, true, |request| {
        assert!(request["position"].is_null());
        baseline_reply(request)
    });
    assert_ne!(
        analysis(&cold, "main")["binding"],
        analysis(&cold, "ext")["binding"]
    );
    project.edit();
    let next = project.exchange(&["status"], 2, true, |request| {
        let name = request["source_set"].as_str().unwrap();
        assert_eq!(request["binding"], analysis(&cold, name)["binding"]);
        assert_eq!(request["position"], position(0));
        match name {
            "main" => edit_event(request),
            "ext" => delta(request, 0, 0, json!([])),
            _ => panic!("unexpected source set {name}"),
        }
    });
    assert_eq!(changed(&next, "main"), 1);
    assert_eq!(changed(&next, "ext"), 0);
    assert_eq!(analysis(&next, "main")["stored"], position(1));
    assert_eq!(analysis(&next, "ext")["stored"], position(0));
}

#[test]
fn push_confirms_the_infobase_only_after_a_successful_import() {
    let mut project = Project::new(&["main"]);
    project.seed_index();
    project.edit();
    let calls = project.root.path().join("calls.log");
    let baseline = project.snapshot(".local/infobases/origin");
    project.generation = "2".repeat(40);
    let refused = project.exchange(&["push", "main"], 1, false, edit_event);
    assert_eq!(
        refused["result"]["error"]["code"], "non_fast_forward",
        "{refused}"
    );
    assert!(!fs::read_to_string(&calls).unwrap().contains("\"import\""));
    assert!(project.snapshot(".local/infobases/origin") == baseline);

    // The index can already name the edit. Only the infobase still needs it.
    project.generation = "1".repeat(40);
    let pushed = project.exchange(&["push", "main"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        delta(request, 1, 1, json!([]))
    });
    assert_eq!(analysis(&pushed, "main")["mode"], "project");
    assert!(fs::read_to_string(calls).unwrap().contains("\"import\""));
    assert!(project.snapshot(".local/infobases/origin") != baseline);
    let clean = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        delta(request, 1, 1, json!([]))
    });
    assert_eq!(changed(&clean, "main"), 0);
}

#[test]
fn cold_preview_leaves_no_index_for_the_next_process() {
    let project = Project::new(&["main"]);
    fs::create_dir_all(project.root.path().join("work")).unwrap();
    let work = project.snapshot("work");
    let preview = project.exchange(&["push", "main", "--dry-run"], 1, true, |request| {
        assert!(request["position"].is_null());
        baseline_reply(request)
    });
    let report = analysis(&preview, "main");
    assert_eq!(report["mode"], "project");
    assert_eq!(report["checked"], position(0));
    assert!(report["stored"].is_null());
    assert!(project.snapshot("work") == work);
    project.seed_index();
}

#[test]
fn moving_and_removing_a_directory_replaces_its_whole_subtree() {
    let project = Project::new(&["main"]);
    project.seed_index();
    let root = project.root.path().join("main");
    let old = root.join("Old");
    let new = root.join("New");
    fs::create_dir_all(old.join("Nested")).unwrap();
    fs::write(old.join("First.bsl"), "// first").unwrap();
    fs::write(old.join("Nested/Second.bsl"), "// second").unwrap();
    let added = project.exchange(&["status"], 1, true, |request| {
        delta(
            request,
            0,
            1,
            json!([
                ["Old/First.bsl", raw(b"// first")],
                ["Old/Nested/Second.bsl", raw(b"// second")]
            ]),
        )
    });
    assert_eq!(changed(&added, "main"), 2);

    fs::rename(old, &new).unwrap();
    let moved = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        delta(
            request,
            1,
            3,
            json!([
                ["New/First.bsl", raw(b"// first")],
                ["New/Nested/Second.bsl", raw(b"// second")],
                ["Old/First.bsl", null],
                ["Old/Nested/Second.bsl", null]
            ]),
        )
    });
    assert_eq!(analysis(&moved, "main")["mode"], "project");
    assert_eq!(analysis(&moved, "main")["hashed"], 0);
    assert_eq!(changed(&moved, "main"), 2);

    fs::remove_dir_all(new).unwrap();
    let removed = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(3));
        delta(
            request,
            3,
            4,
            json!([["New/First.bsl", null], ["New/Nested/Second.bsl", null]]),
        )
    });
    assert_eq!(analysis(&removed, "main")["mode"], "project");
    assert_eq!(analysis(&removed, "main")["hashed"], 0);
    assert_eq!(changed(&removed, "main"), 0);
}

const GIT_IGNORE: &str = "/.local/\n/work/\n/ib/\n/calls.log\n/v8project.local.yaml\n";

fn git_project() -> Project {
    let project = Project::new(&["main"]);
    let root = project.root.path();
    fs::write(root.join(".gitignore"), GIT_IGNORE).unwrap();
    support::commit_sources(root);
    // Repeat the pull inside a worktree to exercise both paths.
    let pull = project
        .command()
        .args(["--json-message", "pull", "main", "--force"])
        .output()
        .unwrap();
    assert!(
        pull.status.success(),
        "{}",
        String::from_utf8_lossy(&pull.stdout)
    );
    support::commit_sources(root);
    project
}

#[test]
fn project_and_disk_include_sources_hidden_by_git() {
    let project = git_project();
    let root = project.root.path();
    project.seed_index();
    project.edit();
    fs::write(root.join(".gitignore"), format!("{GIT_IGNORE}*.bsl\n")).unwrap();
    let accepted = project.exchange(&["status"], 1, true, edit_event);
    assert_eq!(changed(&accepted, "main"), 1);
    assert_eq!(analysis(&accepted, "main")["mode"], "project");
    assert_eq!(
        accepted["result"]["data"]["infobases"][0]["source_sets"][0]["detection"],
        json!({"path":"project"})
    );
    let scan = project.exchange(&["status"], 1, true, unavailable);
    assert_eq!(changed(&scan, "main"), 1);
    assert!(matches!(
        analysis(&scan, "main")["mode"].as_str(),
        Some("scan" | "metadata")
    ));
}

const PROJECT: &str = "--source-history-stdio";
const EVENTS: [&str; 3] = ["--json-message", "--events", "-"];

#[test]
fn status_with_source_history_refuses_a_busy_workspace_before_requesting_sources() {
    let project = Project::new(&["main"]);
    let _workspace = support::hold_workspace_lock(&project.root.path().join("work"));
    for args in [&["status"][..], &["status", "--infobase", "origin"]] {
        let terminal = project.exchange(args, 0, false, |_| unreachable!());
        assert_eq!(
            terminal["result"]["error"]["code"], "workspace_busy",
            "{terminal}"
        );
    }
}

#[test]
fn project_history_shares_a_cursor_across_bases_with_independent_memory() {
    let project = Project::new(&["main"]);
    let root = project.root.path();
    fs::create_dir(root.join("qa")).unwrap();
    fs::write(root.join("qa/1Cv8.1CD"), "qa").unwrap();
    fs::write(
        root.join("v8project.local.yaml"),
        serde_yaml::to_string(&json!({"infobases": {
            "origin": {"connection": format!("File={}", root.join("ib").display())},
            "qa": {"connection": format!("File={}", root.join("qa").display())}
        }}))
        .unwrap(),
    )
    .unwrap();
    assert!(project
        .command()
        .args([
            "--infobase",
            "qa",
            "--json-message",
            "pull",
            "main",
            "--force"
        ])
        .output()
        .unwrap()
        .status
        .success());
    let seed = project.exchange(&["--infobase", "origin", "status"], 1, true, baseline_reply);
    assert_eq!(
        seed["result"]["data"]["infobases"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let binding = &analysis(&seed, "main")["binding"];
    project.edit();
    let pushed = project.exchange(
        &["--infobase", "origin", "push", "main"],
        1,
        true,
        |request| {
            assert_eq!(request["binding"], *binding);
            edit_event(request)
        },
    );
    assert_eq!(analysis(&pushed, "main")["stored"], position(1));
    let both = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["binding"], *binding);
        delta(request, 1, 1, json!([]))
    });
    let bases = both["result"]["data"]["infobases"].as_array().unwrap();
    assert_eq!(bases.len(), 2);
    for base in bases {
        let expected = match base["name"].as_str().unwrap() {
            "origin" => 0,
            "qa" => 1,
            name => panic!("unexpected base {name}"),
        };
        assert_eq!(base["source_sets"][0]["changed_files"], expected, "{base}");
    }
}

#[test]
fn project_history_observes_late_edits_only_in_the_next_publication() {
    let project = Project::new(&["main"]);
    project.seed_index();
    project.edit();
    let previous = project.exchange(&["status"], 1, true, |request| {
        delta(request, 0, 0, json!([]))
    });
    assert_eq!(changed(&previous, "main"), 0);
    assert_eq!(analysis(&previous, "main")["hashed"], 0);
    let edited = project.exchange(&["status"], 1, true, edit_event);
    assert_eq!(changed(&edited, "main"), 1);
}

#[test]
fn project_accepts_empty_snapshot_zero_length_and_eviction() {
    let project = Project::new(&["main"]);
    let empty = project.exchange(&["status"], 1, true, |request| {
        answer(request, Value::Null, 0, json!([]))
    });
    assert_eq!(changed(&empty, "main"), 2);
    let file = project.exchange(&["status"], 1, true, |request| {
        delta(request, 0, 1, json!([["empty.bsl", raw(b"")]]))
    });
    assert_eq!(changed(&file, "main"), 3);
    let removed = project.exchange(&["status"], 1, true, |request| {
        delta(request, 1, 2, json!([["empty.bsl", null]]))
    });
    assert_eq!(changed(&removed, "main"), 2);
    let backward = project.exchange(&["status"], 1, false, baseline_reply);
    assert_eq!(backward["result"]["error"]["code"], "invalid_argument");
    let reset = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(2));
        baseline_reply(request).replace("\"one\"", "\"new\"")
    });
    assert_eq!(changed(&reset, "main"), 0);
    assert_eq!(analysis(&reset, "main")["reused"], 0);
}

#[test]
fn source_history_rejects_a_value_on_the_flag() {
    let invalid = "--source-history-stdio=project";
    for command in [&["status", invalid][..], &["push", invalid, "main"]] {
        let output = support::v8_runner_command().args(command).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            diagnostic.contains("unexpected value"),
            "{command:?} {diagnostic}"
        );
    }
}

#[test]
fn combined_push_stream_emits_v2_steps_and_one_terminal() {
    let project = Project::new(&["main"]);
    project.seed_index();
    project.edit();
    let (terminal, events) = Project::stream(
        project
            .command()
            .args(EVENTS)
            .args(["push", PROJECT, "main"]),
        1,
        true,
        edit_event,
    );
    assert_eq!(terminal["result"]["command"], "push");
    assert!(
        events
            .iter()
            .any(|e| e["event"] == "step" && e["phase"] == "load" && e["set"] == "main"),
        "{events:?}"
    );
    assert!(events.iter().all(|e| e["command"] == "push"));
    assert_eq!(
        terminal["result"]["data"]["detection"]["main"],
        json!({"path":"project"})
    );
}

#[test]
fn combined_project_push_rejects_a_foreign_nonce_before_import() {
    let project = Project::new(&["main"]);
    project.edit();
    let baseline = project.snapshot(".local/infobases/origin");
    let (error, _) = Project::stream(
        project
            .command()
            .args(EVENTS)
            .args(["push", "main", PROJECT]),
        1,
        false,
        |request| baseline_reply(request).replace(request["nonce"].as_str().unwrap(), "foreign"),
    );
    assert_eq!(
        error["result"]["error"]["code"], "invalid_argument",
        "{error}"
    );
    assert!(!fs::read_to_string(project.root.path().join("calls.log"))
        .unwrap()
        .contains("\"import\""));
    assert!(project.snapshot(".local/infobases/origin") == baseline);
    Project::stream(
        project.command().args(["status", PROJECT]),
        1,
        true,
        |request| {
            assert!(request["position"].is_null());
            baseline_reply(request)
        },
    );
}

#[test]
fn test_emits_progress_and_a_plain_report_without_source_history() {
    let project = Project::new(&["main"]);
    let report = project.root.path().join("fixture.xml");
    fs::write(
        &report,
        r#"<testsuite name="Spec"><testcase name="pass"/></testsuite>"#,
    )
    .unwrap();
    let output = project
        .command()
        .env("V8_RUNNER_FAKE_PLATFORM_JUNIT", report)
        .args(EVENTS)
        .args(["test", "yaxunit", "all"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut events: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let terminal = events.pop().expect("plain report");
    assert_eq!(terminal["command"], "test");
    assert_eq!(
        terminal["data"]["report"]["summary"]["passed"], 1,
        "{terminal}"
    );
    for event in &events {
        support::command_data::assert_progress_event_contract(event);
        assert_ne!(event["phase"], "build");
    }
    assert!(terminal["steps"]
        .as_array()
        .unwrap()
        .iter()
        .all(|step| step["name"] != "build"));
    assert!(
        events
            .iter()
            .any(|e| e["event"] == "step" && e["phase"] == "test"),
        "{events:?}"
    );
}

fn raw_exchange(
    write: impl FnOnce(&Value, &mut Option<std::process::ChildStdin>, &mut std::process::Child),
    exit: i32,
) -> Value {
    raw_exchange_for(&Project::new(&["main"]), "status", write, exit)
}

fn raw_exchange_for(
    project: &Project,
    command: &str,
    write: impl FnOnce(&Value, &mut Option<std::process::ChildStdin>, &mut std::process::Child),
    exit: i32,
) -> Value {
    let mut guard = support::RunnerGuard(
        project
            .command()
            .args(["--json-message", command, PROJECT])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut guard.0;
    let mut input = child.stdin.take();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let request: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
    assert_eq!(request["phase"], "request");
    write(&request, &mut input, child);
    assert!(
        support::wait_until(Duration::from_secs(20), Duration::from_millis(20), || child
            .try_wait()
            .unwrap()
            .is_some()),
        "no terminal within deadline"
    );
    let terminal: Value = serde_json::from_str(&output.next().unwrap().unwrap()).unwrap();
    assert_eq!(terminal["version"], 2);
    assert_eq!(terminal["phase"], "terminal");
    assert!(output.next().is_none());
    assert_eq!(child.wait().unwrap().code(), Some(exit), "{terminal}");
    assert_eq!(terminal["result"]["ok"], exit == 0);
    if exit != 0 {
        assert_eq!(
            terminal["result"]["error"]["kind"],
            if exit == 3 { "runtime" } else { "interruption" }
        );
        let report = analysis(&terminal, "main");
        assert_eq!(report["mode"], "unavailable");
        assert!(report["checked"].is_null());
    }
    terminal
}

#[test]
fn eof_before_lf_is_a_runtime_failure_even_after_a_complete_object() {
    for reply in ["", "{", "complete"] {
        let result = raw_exchange(
            |request, input, _| {
                let bytes = if reply == "complete" {
                    baseline_reply(request)
                } else {
                    reply.to_owned()
                };
                input.take().unwrap().write_all(bytes.as_bytes()).unwrap();
            },
            3,
        );
        assert_eq!(result["result"]["error"]["code"], "runtime_failure");
    }
}

#[test]
fn silent_history_client_times_out_without_scanning() {
    let result = raw_exchange(|_, _, _| {}, 4);
    assert_eq!(result["result"]["error"]["code"], "timed_out");
}

#[test]
fn stalled_project_frame_times_out_without_scanning() {
    let result = raw_exchange(
        |_, input, _| {
            input.as_mut().unwrap().write_all(b"{").unwrap();
        },
        4,
    );
    assert_eq!(result["result"]["error"]["code"], "timed_out");
}

#[cfg(unix)]
#[test]
fn interruption_aborts_the_partial_project_response() {
    let result = raw_exchange(
        |_, input, child| {
            input.as_mut().unwrap().write_all(b"{").unwrap();
            assert!(support::terminate_and_wait(child, Duration::from_secs(4)));
        },
        4,
    );
    assert_eq!(result["result"]["error"]["code"], "cancelled");
}

#[test]
fn large_reply_can_cross_utf8_and_the_total_idle_interval() {
    let result = raw_exchange(
        |request, input, _| {
            let input = input.as_mut().unwrap();
            let line = answer(request, Value::Null, 0, json!([["Модуль.bsl", raw(b"")]]));
            let split = line.find('М').unwrap() + 1;
            let spaces = [b' '; 8192];
            for _ in 0..512 {
                input.write_all(&spaces).unwrap();
            }
            input.write_all(&line.as_bytes()[..split]).unwrap();
            std::thread::sleep(Duration::from_millis(2600));
            input.write_all(&line.as_bytes()[split..]).unwrap();
            std::thread::sleep(Duration::from_millis(2600));
            input.write_all(b"\n").unwrap();
        },
        0,
    );
    assert_eq!(analysis(&result, "main")["checked"], position(0));
}

#[test]
fn push_validates_the_whole_project_group_before_import() {
    let project = Project::new(&["main", "ext"]);
    project.edit();
    let baseline = project.snapshot(".local/infobases/origin");
    let mut seen = std::collections::BTreeSet::new();
    let (failure, events) = Project::stream(
        project.command().args(EVENTS).args(["push", PROJECT]),
        2,
        false,
        |request| {
            assert!(seen.insert(request["nonce"].as_str().unwrap().to_owned()));
            if seen.len() == 2 {
                return unavailable(request)
                    .replace(request["binding"].as_str().unwrap(), "another");
            }
            assert_eq!(request["source_set"], "main");
            baseline_reply(request).replace(
                &raw(b"Procedure Published()\nEndProcedure\n"),
                &raw(b"Procedure Edited()\nEndProcedure\n"),
            )
        },
    );
    assert_eq!(
        failure["result"]["error"]["code"], "invalid_argument",
        "{failure}"
    );
    assert!(events.iter().all(|event| event["phase"] != "load"));
    assert!(!fs::read_to_string(project.root.path().join("calls.log"))
        .unwrap()
        .contains("\"import\""));
    assert!(project.snapshot(".local/infobases/origin") == baseline);
}
