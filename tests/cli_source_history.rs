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
    assert_eq!(refused["result"]["error"]["code"], "non_fast_forward");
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
    let project = Project::new(&["main"]);
    let mut guard = support::RunnerGuard(
        project
            .command()
            .args(["--json-message", "status", PROJECT])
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
