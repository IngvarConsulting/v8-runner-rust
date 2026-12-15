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
        reply: impl FnMut(&Value) -> Value,
    ) -> Value {
        let (terminal, progress) = Self::stream(
            self.command().args(args).arg("--source-history-stdio"),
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
        mut reply: impl FnMut(&Value) -> Value,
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
            if frame["version"] == 2 {
                support::command_data::assert_progress_event_contract(&frame);
                progress.push(frame);
                continue;
            }
            assert_eq!(frame["version"], 1, "{frame}");
            if frame["phase"] == "terminal" {
                break frame;
            }
            assert_eq!(frame["phase"], "request", "{frame}");
            requests += 1;
            assert!(requests <= expected_requests, "unexpected request: {frame}");
            assert!(frame["nonce"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(frame["binding"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(frame.get("position").is_some());
            writeln!(stdin, "{}", reply(&frame)).unwrap();
            stdin.flush().unwrap();
        };
        drop(stdin);
        assert_eq!(requests, expected_requests, "{terminal}");
        assert!(terminal["analyses"].is_array(), "{terminal}");
        assert_eq!(terminal["result"]["ok"], success, "{terminal}");
        assert!(lines.next().is_none(), "extra stdout after terminal");
        assert_eq!(child.wait().unwrap().success(), success, "{terminal}");
        (terminal, progress)
    }

    fn seed_index(&self) {
        let cold = self.exchange(&["status"], 1, true, |request| {
            assert_eq!(request["source_set"], "main");
            assert!(request["position"].is_null());
            history(request, 0, 0, json!([]))
        });
        assert_eq!(changed(&cold, "main"), 0);
        assert_eq!(analysis(&cold, "main")["stored"], position(0));
    }
}

fn position(number: u64) -> Value {
    json!({"epoch": "one", "number": number})
}

fn history(request: &Value, from: u64, to: u64, events: Value) -> Value {
    json!({
        "phase": "history", "version": 1,
        "nonce": request["nonce"], "binding": request["binding"],
        "epoch": "one", "from": from, "to": to, "complete": true, "events": events
    })
}

fn edit_event(request: &Value) -> Value {
    assert_eq!(request["position"], position(0));
    history(request, 0, 1, json!([{"number": 1, "path": "Module.bsl"}]))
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

#[test]
fn confirmed_history_reuses_unchanged_files_and_preserves_unpushed_edits() {
    let project = Project::new(&["main"]);
    let baseline = project.snapshot(".local/infobases/origin");
    project.seed_index();
    project.edit();
    let edited = project.exchange(&["status"], 1, true, edit_event);
    let report = analysis(&edited, "main");
    assert_eq!(report["mode"], "history");
    assert_eq!(report["hashed"], 1);
    assert_eq!(report["checked"], position(1));
    assert_eq!(report["stored"], position(1));
    assert_eq!(changed(&edited, "main"), 1);

    let warm = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        history(request, 1, 1, json!([]))
    });
    let report = analysis(&warm, "main");
    assert_eq!(report["mode"], "history");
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
        assert_eq!(report["mode"], "history");
        assert_eq!(report["hashed"], 1);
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
    let result = project.exchange(&["status"], 1, true, |request| {
        let src = project.root.path().join("main");
        fs::rename(&src, project.root.path().join("old")).unwrap();
        fs::create_dir(&src).unwrap();
        project.edit();
        history(request, 0, 0, json!([]))
    });
    let report = analysis(&result, "main");
    assert_eq!(report["mode"], "scan");
    assert!(report["stored"].is_null());
    assert!(changed(&result, "main") > 0);
}

#[test]
fn missing_event_forces_independent_detection() {
    let project = Project::new(&["main"]);
    // Allow a reliable stamp on the FIRST read, not only on the second.
    std::thread::sleep(Duration::from_millis(2100));
    project.seed_index();
    let check = project.exchange(&["push", "main", "--dry-run"], 1, true, |request| {
        history(request, 0, 1, json!([]))
    });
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
    let gap = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(0));
        history(request, 0, 1, json!([]))
    });
    assert!(matches!(
        analysis(&gap, "main")["mode"].as_str(),
        Some("scan" | "metadata")
    ));
    assert!(analysis(&gap, "main")["hashed"].as_u64().unwrap() >= 1);
    assert_eq!(changed(&gap, "main"), 1);
}

#[test]
fn wrong_nonce_and_unsafe_path_are_refused_without_advancing_history() {
    let project = Project::new(&["main"]);
    project.seed_index();
    for field in ["nonce", "path"] {
        project.exchange(&["status"], 1, false, |request| {
            let mut reply = edit_event(request);
            if field == "nonce" {
                reply["nonce"] = json!("foreign");
            } else {
                reply["events"][0]["path"] = json!("../v8project.yaml");
            }
            reply
        });
    }
    project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(0));
        history(request, 0, 0, json!([]))
    });
}

#[test]
fn source_sets_keep_independent_bindings_and_positions() {
    let project = Project::new(&["main", "ext"]);
    let cold = project.exchange(&["status"], 2, true, |request| {
        assert!(request["position"].is_null());
        history(request, 0, 0, json!([]))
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
            "ext" => history(request, 0, 0, json!([])),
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
    assert_eq!(refused["result"]["error"]["code"], "non_fast_forward");
    assert!(!fs::read_to_string(&calls).unwrap().contains("\"import\""));
    assert!(project.snapshot(".local/infobases/origin") == baseline);

    // The index can already name the edit. Only the infobase still needs it.
    project.generation = "1".repeat(40);
    let pushed = project.exchange(&["push", "main"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        history(request, 1, 1, json!([]))
    });
    assert_eq!(analysis(&pushed, "main")["mode"], "history");
    assert!(fs::read_to_string(calls).unwrap().contains("\"import\""));
    assert!(project.snapshot(".local/infobases/origin") != baseline);
    let clean = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        history(request, 1, 1, json!([]))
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
        history(request, 0, 0, json!([]))
    });
    let report = analysis(&preview, "main");
    assert_eq!(report["mode"], "scan");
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
        history(request, 0, 1, json!([{"number": 1, "path": "Old"}]))
    });
    assert_eq!(changed(&added, "main"), 2);

    fs::rename(old, &new).unwrap();
    let moved = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(1));
        history(
            request,
            1,
            3,
            json!([
                {"number": 2, "path": "Old"}, {"number": 3, "path": "New"}
            ]),
        )
    });
    assert_eq!(analysis(&moved, "main")["mode"], "history");
    assert_eq!(analysis(&moved, "main")["hashed"], 2);
    assert_eq!(changed(&moved, "main"), 2);

    fs::remove_dir_all(new).unwrap();
    let removed = project.exchange(&["status"], 1, true, |request| {
        assert_eq!(request["position"], position(3));
        history(request, 3, 4, json!([{"number": 4, "path": "New"}]))
    });
    assert_eq!(analysis(&removed, "main")["mode"], "history");
    assert_eq!(analysis(&removed, "main")["hashed"], 0);
    assert_eq!(changed(&removed, "main"), 0);
}

const GIT_IGNORE: &str = "/.local/\n/work/\n/ib/\n/calls.log\n/v8project.local.yaml\n";

fn git_project() -> Project {
    let project = Project::new(&["main"]);
    let root = project.root.path();
    fs::write(root.join(".gitignore"), GIT_IGNORE).unwrap();
    support::commit_sources(root);
    // The first pull used byte hashes. Establish the normal Git baseline.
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
fn history_does_not_replace_git_or_hide_its_refusals() {
    let project = git_project();
    let root = project.root.path();
    let empty = |request: &Value| history(request, 0, 0, json!([]));
    let git = project.exchange(&["status"], 1, true, |request| {
        project.edit();
        history(request, 0, 1, json!([{"number":1,"path":"Module.bsl"}]))
    });
    assert_eq!(analysis(&git, "main")["mode"], "git");
    assert_eq!(changed(&git, "main"), 1);
    fs::write(root.join(".gitignore"), format!("{GIT_IGNORE}*.bsl\n")).unwrap();
    let hidden = project.exchange(&["status"], 1, false, empty);
    assert_eq!(
        hidden["result"]["error"]["code"],
        "source_set_ignored_by_git"
    );
}

const PROJECT: &str = "--source-history-stdio=project";
const EVENTS: [&str; 3] = ["--json-message", "--events", "-"];

#[test]
fn project_history_shares_a_cursor_across_bases_but_never_reuses_the_v1_binding() {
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
    let legacy = project.exchange(&["--infobase", "origin", "status"], 1, true, |request| {
        assert!(request["position"].is_null());
        history(request, 0, 0, json!([]))
    });
    let old_binding = &analysis(&legacy, "main")["binding"];
    let (seed, events) = Project::stream(
        project
            .command()
            .args(["--infobase", "origin", "status", PROJECT]),
        1,
        true,
        |request| {
            assert_ne!(request["binding"], *old_binding);
            assert!(request["position"].is_null());
            history(request, 0, 0, json!([]))
        },
    );
    assert!(events.is_empty());
    let binding = &analysis(&seed, "main")["binding"];
    assert_eq!(analysis(&seed, "main")["stored"], position(0));
    project.edit();
    let (qa, _) = Project::stream(
        project
            .command()
            .args(["--infobase", "qa", "status", PROJECT]),
        1,
        true,
        |request| {
            assert_eq!(request["binding"], *binding);
            edit_event(request)
        },
    );
    assert_eq!(changed(&qa, "main"), 1);
    assert_eq!(analysis(&qa, "main")["stored"], position(1));
    project.exchange(&["--infobase", "origin", "status"], 1, true, |request| {
        assert_eq!(request["binding"], *old_binding);
        edit_event(request)
    });
}

#[test]
fn project_history_empty_interval_cannot_hide_a_disk_edit() {
    let project = Project::new(&["main"]);
    let (cold, _) = Project::stream(
        project.command().args(["status", PROJECT]),
        1,
        true,
        |request| {
            assert!(request["position"].is_null());
            history(request, 0, 0, json!([]))
        },
    );
    assert_eq!(changed(&cold, "main"), 0);
    project.edit();
    let (edited, _) = Project::stream(
        project.command().args(["status", PROJECT]),
        1,
        true,
        |request| {
            assert_eq!(request["position"], position(0));
            history(request, 0, 0, json!([]))
        },
    );
    assert_eq!(changed(&edited, "main"), 1);
    let report = analysis(&edited, "main");
    assert!(
        matches!(report["mode"].as_str(), Some("scan" | "metadata")),
        "{report}"
    );
    assert!(report["hashed"].as_u64().unwrap() >= 1);
}

#[test]
fn project_history_keeps_git_detection_and_ignore_refusals() {
    let project = git_project();
    let status = |success| {
        Project::stream(
            project.command().args(EVENTS).args(["status", PROJECT]),
            1,
            success,
            |request| {
                assert!(request["position"].is_null());
                history(request, 0, 0, json!([]))
            },
        )
        .0
    };
    let clean = status(true);
    assert_eq!(changed(&clean, "main"), 0);
    assert!(analysis(&clean, "main")["stored"].is_null());
    project.edit();
    let edited = status(true);
    assert_eq!(analysis(&edited, "main")["mode"], "git");
    assert_eq!(changed(&edited, "main"), 1);
    fs::write(
        project.root.path().join(".gitignore"),
        format!("{GIT_IGNORE}*.bsl\n"),
    )
    .unwrap();
    let hidden = status(false);
    assert_eq!(
        hidden["result"]["error"]["code"],
        "source_set_ignored_by_git"
    );
}

#[test]
fn combined_push_stream_emits_v2_steps_and_one_v1_terminal_for_both_bindings() {
    for flag in ["--source-history-stdio", PROJECT] {
        let project = Project::new(&["main"]);
        project.edit();
        let (terminal, events) = Project::stream(
            project.command().args(EVENTS).args(["push", flag, "main"]),
            1,
            true,
            |request| {
                assert_eq!(request["source_set"], "main");
                history(request, 0, 0, json!([]))
            },
        );
        assert_eq!(terminal["result"]["command"], "push");
        assert!(
            events
                .iter()
                .any(|e| e["event"] == "step" && e["phase"] == "load" && e["set"] == "main"),
            "{events:?}"
        );
        assert!(events.iter().all(|e| e["command"] == "push"));
        assert_eq!(terminal["analyses"].as_array().unwrap().len(), 1);
    }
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
        |request| {
            let mut reply = history(request, 0, 0, json!([]));
            reply["nonce"] = json!("foreign");
            reply
        },
    );
    assert!(error["result"]["error"]["code"].is_string(), "{error}");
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
            history(request, 0, 0, json!([]))
        },
    );
}

#[test]
fn combined_test_without_push_has_progress_but_no_history_exchange() {
    let project = Project::new(&["main"]);
    let report = project.root.path().join("fixture.xml");
    fs::write(
        &report,
        r#"<testsuite name="Spec"><testcase name="pass"/></testsuite>"#,
    )
    .unwrap();
    let (terminal, events) = Project::stream(
        project
            .command()
            .env("V8_RUNNER_FAKE_PLATFORM_JUNIT", report)
            .args(EVENTS)
            .args(["test", PROJECT, "--no-push", "yaxunit", "all"]),
        0,
        true,
        |_| panic!("--no-push must not ask for history"),
    );
    assert_eq!(terminal["analyses"], json!([]));
    assert_eq!(
        terminal["result"]["data"]["report"]["summary"]["passed"], 1,
        "{terminal}"
    );
    assert!(
        events
            .iter()
            .any(|e| e["event"] == "step" && e["phase"] == "test"),
        "{events:?}"
    );
}

fn unavailable_history(stdin: Stdio) {
    let project = Project::new(&["main"]);
    project.seed_index();
    project.edit();
    let mut guard = support::RunnerGuard(
        project
            .command()
            .args(["status", "--source-history-stdio"])
            .stdin(stdin)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let child = &mut guard.0;
    // Keep a piped input open until the runner exits. Child::wait closes it.
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        BufReader::new(stdout)
            .lines()
            .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
            .collect::<Vec<_>>()
    });
    assert!(
        support::wait_until(Duration::from_secs(20), Duration::from_millis(20), || {
            child.try_wait().unwrap().is_some()
        }),
        "runner did not finish without a history response"
    );
    let frames = reader.join().unwrap();
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert_eq!(frames[0]["phase"], "request");
    assert_eq!(frames[0]["position"], position(0));
    let terminal = &frames[1];
    assert_eq!(terminal["phase"], "terminal");
    assert!(child.wait().unwrap().success(), "{terminal}");
    let report = analysis(terminal, "main");
    assert!(matches!(report["mode"].as_str(), Some("scan" | "metadata")));
    assert!(report["checked"].is_null());
    assert_eq!(changed(terminal, "main"), 1);
}

#[test]
fn eof_falls_back_to_independent_detection() {
    unavailable_history(Stdio::null());
}

#[test]
fn silent_history_client_times_out_and_falls_back_to_independent_detection() {
    unavailable_history(Stdio::piped());
}
