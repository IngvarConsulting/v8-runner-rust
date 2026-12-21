//! Direct push and launch, per-base memory and working-copy projections.
mod support;

use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;

const APPLIED: &str = "Procedure Version1()\nEndProcedure\n";

fn platform() -> PathBuf {
    static INSTALL: OnceLock<TempDir> = OnceLock::new();
    let install = INSTALL.get_or_init(|| {
        let dir = support::temp_workspace();
        let bin = dir.path().join("8.3.27.2074/bin");
        fs::create_dir_all(&bin).unwrap();
        let ibcmd = bin.join(format!("ibcmd{EXE_SUFFIX}"));
        assert!(Command::new("rustc")
            .arg("--edition=2021")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/fake_platform.rs"))
            .arg("-o")
            .arg(&ibcmd)
            .status()
            .unwrap()
            .success());
        for name in ["1cv8", "1cv8c"] {
            fs::copy(&ibcmd, bin.join(format!("{name}{EXE_SUFFIX}"))).unwrap();
        }
        dir
    });
    install
        .path()
        .join(format!("8.3.27.2074/bin/ibcmd{EXE_SUFFIX}"))
}

struct Project(TempDir);

impl Project {
    fn new() -> Self {
        Self::with_name("dev")
    }
    fn with_name(primary: &str) -> Self {
        let project = Self(support::temp_workspace());
        let root = project.0.path();
        fs::create_dir(root.join("main")).unwrap();
        fs::write(root.join("main/Configuration.xml"), "<Configuration/>").unwrap();
        fs::write(
            root.join("v8project.yaml"),
            json!({
                "workPath": root.join("work"), "format": "DESIGNER",
                "providers": {"push":"ibcmd","pull":"ibcmd","extensions":"ibcmd"},
                "source-set": [{"name":"main", "path":"main","type":"CONFIGURATION"}],
                "tools": {"platform":{"path":platform(),"strict":true,"version":"8.3.27.2074"}}
            })
            .to_string(),
        )
        .unwrap();
        let mut bases = json!({});
        for name in ["dev", "qa"] {
            let dir = root.join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("1Cv8.1CD"), "database").unwrap();
            bases[if name == "dev" { primary } else { name }] =
                json!({"connection":format!("File={}",dir.display())});
        }
        fs::write(
            root.join("v8project.local.yaml"),
            json!({"infobases":bases}).to_string(),
        )
        .unwrap();
        for name in if primary == "origin" {
            ["qa", primary]
        } else {
            [primary, "qa"]
        } {
            let pull = project.run(name, &["pull", "main", "--force"]);
            assert_eq!(pull["ok"], true, "{pull}");
            let prime = project.run(name, &["push", "main", "--full"]);
            assert_eq!(prime["ok"], true, "{prime}");
            assert!(prime["data"].get("launch_receipt").is_none());
        }
        fs::write(root.join("main/Module.bsl"), APPLIED).unwrap();
        fs::write(root.join("calls.log"), "").unwrap();
        project
    }

    fn command(&self) -> Command {
        let root = self.0.path();
        let mut command = support::v8_runner_command();
        command
            .current_dir(root)
            .env("GIT_CEILING_DIRECTORIES", root.parent().unwrap())
            .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", "1".repeat(40))
            .env("V8_RUNNER_FAKE_F5", root)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", root.join("calls.log"))
            .args(["--config", "v8project.yaml", "--json-message"]);
        command
    }

    fn run(&self, base: &str, args: &[&str]) -> Value {
        let output = self
            .command()
            .args(["--infobase", base])
            .args(args)
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).expect("command envelope");
        assert_eq!(output.status.success(), result["ok"], "{result}");
        result
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.path().join("calls.log")).unwrap()
    }

    fn check_started_client(&self, started: &Value) {
        assert_eq!(started["ok"], true, "{started}");
        let pid = started["data"]["pid"].as_u64().unwrap();
        let ready = self.0.path().join("dev").join(format!("ready-{pid}"));
        assert!(support::wait_for_file(&ready, Duration::from_secs(5)));
        assert_eq!(fs::read_to_string(&ready).unwrap(), APPLIED);
        fs::remove_file(ready).unwrap();
    }
}

#[test]
fn push_includes_external_dependencies_and_skips_the_external_artifact() {
    let project = Project::new();
    let root = project.0.path();
    let file = root.join("v8project.yaml");
    let mut config: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    config["source-set"] = json!([
        {"name":"ext", "path":"ext", "type":"EXTENSION", "dependsOn":["main"]},
        {"name":"main", "path":"main", "type":"CONFIGURATION"},
        {"name":"tools", "path":"tools", "type":"EXTERNAL_DATA_PROCESSORS", "dependsOn":["main"]},
        {"name":"reports", "path":"reports", "type":"EXTERNAL_REPORTS", "dependsOn":["ext"]}
    ]);
    fs::write(file, config.to_string()).unwrap();
    for (dir, name, kind) in [
        ("ext", "Configuration", "Configuration"),
        ("tools", "One", "ExternalDataProcessor"),
        ("reports", "One", "ExternalReport"),
    ] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(
            root.join(dir).join(format!("{name}.xml")),
            format!("<{kind}><Properties><Name>One</Name></Properties></{kind}>"),
        )
        .unwrap();
    }

    for (args, expected) in [
        (
            &["push", "--force", "--dry-run"][..],
            &["main", "ext", "tools", "reports"][..],
        ),
        (
            &["push", "reports", "--force", "--dry-run"],
            &["main", "ext", "reports"],
        ),
        (&["push", "tools", "--force"], &["main", "tools"]),
    ] {
        let result = project.run("dev", args);
        assert_eq!(result["ok"], true, "{result}");
        let steps = result["data"]["steps"].as_array().unwrap();
        assert_eq!(
            steps
                .iter()
                .map(|step| step["source_set"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected,
        );
        for step in steps {
            assert_eq!(step["ok"], true, "{step}");
            if matches!(step["source_set"].as_str(), Some("tools" | "reports")) {
                assert_eq!(step["mode"], "skipped", "{step}");
                assert_eq!(step["applied"], false, "{step}");
            }
        }
    }
}

const LAUNCH_TARGETS: [&str; 6] = ["thin", "thick", "ordinary", "designer", "mcp", "web"];

fn check_launch_targets(project: &Project) {
    for target in LAUNCH_TARGETS {
        let result = project.run("dev", &["launch", target]);
        if target == "web" {
            // No URL in the fixture. Reach address validation without opening a browser.
            assert_eq!(result["error"]["code"], "invalid_argument", "{result}");
            assert!(result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("infobase.web.url"));
        } else {
            project.check_started_client(&result);
        }
    }
}

#[test]
fn launch_skips_workspace_and_memory_but_keeps_the_file_base_lock() {
    let project = Project::new();
    let root = project.0.path();
    let push = project.run("dev", &["push", "main"]);
    assert_eq!(push["ok"], true, "{push}");

    let memory = fs::File::create(root.join(".local/infobases/dev/.lock")).unwrap();
    memory.try_lock().unwrap();
    let result = project.run("dev", &["push", "main"]);
    assert_eq!(result["error"]["code"], "workspace_busy", "{result}");
    let _workspace = support::hold_workspace_lock(&root.join("work"));
    check_launch_targets(&project);
    drop(memory);

    let base = fs::File::create(root.join(".dev.v8-runner.infobase.lock")).unwrap();
    base.try_lock().unwrap();
    for target in LAUNCH_TARGETS {
        let result = project.run("dev", &["launch", target]);
        assert_eq!(
            result["error"]["code"], "infobase_busy",
            "{target}: {result}"
        );
    }
}

fn assert_local_status(base: &Value) {
    let set = &base["source_sets"][0];
    assert_eq!(set["memory"], "remembered", "{base}");
    assert!(set["recorded"]["token"].is_string(), "{base}");
    assert!(set["changed_files"].is_number(), "{base}");
    assert!(set["base"]["token"].is_null(), "{base}");
    assert!(set["base"]["reason"].is_string(), "{base}");
    assert!(base["extensions"]["installed"].is_null(), "{base}");
    assert!(base["extensions"]["reason"].is_string(), "{base}");
}

#[test]
fn status_uses_private_data_for_each_query_in_a_busy_workspace() {
    let project = Project::new();
    let work = project.0.path().join("work");
    let _workspace = support::hold_workspace_lock(&work);
    let output = project
        .command()
        .env("V8_RUNNER_FAKE_COLD", "1")
        .arg("status")
        .output()
        .unwrap();
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{status}");
    let bases = status["data"]["infobases"].as_array().unwrap();
    assert_eq!(bases.len(), 2);
    for base in bases {
        let installed = base["extensions"]["installed"]
            .as_array()
            .expect("extensions");
        assert!(
            installed.iter().any(|item| item["name"] == "Tests"),
            "{status}"
        );
        assert_eq!(
            base["source_sets"][0]["base"]["comparison"], "unchanged",
            "{status}"
        );
    }
    let calls = project.calls();
    let lines = calls.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 4, "{calls}");
    let mut dirs = Vec::new();
    for lines in lines.as_chunks::<2>().0 {
        assert!(lines[0].contains("generation-id"), "{calls}");
        assert!(lines[1].contains(r#""extension", "list""#), "{calls}");
        let data = lines
            .iter()
            .map(|line| {
                let args: Vec<String> = serde_json::from_str(line).unwrap();
                let at = args.iter().position(|arg| arg == "--data").unwrap();
                PathBuf::from(&args[at + 1])
            })
            .collect::<Vec<_>>();
        assert_eq!(data[0], data[1]);
        assert!(data[0].starts_with(work.join("temp")), "{data:?}");
        assert!(!data[0].exists());
        dirs.push(data[0].clone());
    }
    assert_ne!(dirs[0], dirs[1]);
}

#[test]
fn status_returns_local_memory_when_a_shared_agent_needs_the_busy_workspace() {
    let project = Project::new();
    let root = project.0.path();
    let path = root.join("v8project.yaml");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["tools"]["designer_agent"] = json!({"port": 1543});
    let _workspace = support::hold_workspace_lock(&root.join("work"));
    for (push, extensions) in [("agent", "ibcmd"), ("ibcmd", "agent")] {
        config["providers"]["push"] = json!(push);
        config["providers"]["extensions"] = json!(extensions);
        fs::write(&path, config.to_string()).unwrap();
        let selected = project.run("dev", &["status"]);
        assert_eq!(selected["ok"], true, "{selected}");
        let bases = selected["data"]["infobases"].as_array().unwrap();
        assert_eq!(bases.len(), 1);
        assert_eq!(bases[0]["name"], "dev");
        assert_local_status(&bases[0]);
        assert!(project.calls().is_empty());
    }
}

#[test]
fn status_skips_a_busy_file_base_and_queries_the_next_one() {
    let project = Project::new();
    let root = project.0.path();
    let _workspace = support::hold_workspace_lock(&root.join("work"));
    let lock = fs::File::create(root.join(".dev.v8-runner.infobase.lock")).unwrap();
    lock.try_lock().unwrap();

    let output = project.command().arg("status").output().unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{result}");
    let bases = result["data"]["infobases"].as_array().unwrap();
    assert_eq!(bases.len(), 2);
    assert_eq!(bases[0]["name"], "dev");
    assert_local_status(&bases[0]);
    assert_eq!(bases[1]["name"], "qa");
    assert_eq!(
        bases[1]["source_sets"][0]["base"]["comparison"], "unchanged",
        "{result}"
    );
    assert_eq!(project.calls().matches("generation-id").count(), 1);
}

#[test]
fn status_checks_provider_support_per_base() {
    let project = Project::with_name("origin");
    let root = project.0.path();
    fs::write(
        root.join("v8project.local.yaml"),
        json!({"infobases":{
            "origin":{"connection":"Srvr=test;Ref=sample"},
            "qa":{"connection": format!("File={}", root.join("qa").display())}
        }})
        .to_string(),
    )
    .unwrap();
    let output = project.command().arg("status").output().unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{result}");
    let bases = result["data"]["infobases"].as_array().unwrap();
    assert_eq!(bases.len(), 2);
    assert_eq!(bases[0]["name"], "origin");
    assert!(
        bases[0]["source_sets"][0]["base"]["reason"].is_string(),
        "{result}"
    );
    assert_eq!(bases[1]["name"], "qa");
    assert_eq!(
        bases[1]["source_sets"][0]["base"]["comparison"], "unchanged",
        "{result}"
    );
    assert_eq!(project.calls().matches("generation-id").count(), 1);
}

#[test]
fn status_limits_the_query_to_an_explicit_name_or_connection() {
    let project = Project::with_name("origin");
    let root = project.0.path();
    let connection = format!("File={}", root.join("qa").display());
    for (selector, name) in [
        ("origin", json!("origin")),
        ("qa", json!("qa")),
        (connection.as_str(), Value::Null),
    ] {
        fs::write(root.join("calls.log"), "").unwrap();
        let status = project.run(selector, &["status"]);
        assert_eq!(status["ok"], true, "{status}");
        let bases = status["data"]["infobases"].as_array().unwrap();
        assert_eq!(bases.len(), 1, "{status}");
        assert_eq!(bases[0]["name"], name);
        assert_eq!(bases[0]["selected"], true);
        assert!(
            bases[0]["source_sets"][0]["base"]["token"].is_string(),
            "{status}"
        );
        let calls = project.calls();
        assert_eq!(calls.matches("generation-id").count(), 1, "{calls}");
        assert!(!calls.contains("\"save\""), "{calls}");
    }
}

#[test]
fn launch_including_thin_with_wait_skips_workspace_and_server_memory() {
    let project = Project::new();
    let root = project.0.path();
    let push = project.run("dev", &["push", "main"]);
    assert_eq!(push["ok"], true, "{push}");
    fs::write(
        root.join("v8project.local.yaml"),
        json!({"infobases":{"dev":{"connection":"Srvr=test;Ref=sample"}}}).to_string(),
    )
    .unwrap();
    let memory = fs::File::create(root.join(".local/infobases/dev/.lock")).unwrap();
    memory.try_lock().unwrap();
    let _workspace = support::hold_workspace_lock(&root.join("work"));
    check_launch_targets(&project);
    let result = project.run(
        "dev",
        &[
            "launch",
            "thin",
            "--c=DoWork",
            "--wait-for-exit",
            "--wait-timeout-ms",
            "10000",
            "--stderr-output",
            "client.err",
            "--output",
            "client.log",
        ],
    );
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["data"]["client_wait"]["exit_code"], 0, "{result}");
    assert!(project.calls().contains("ENTERPRISE"));
}

#[cfg(windows)]
#[test]
fn nonempty_git_blob_requires_a_full_plan_without_granting_force() {
    use redb::{Database, TableDefinition};
    const META: TableDefinition<&str, u64> = TableDefinition::new("meta");
    let p = Project::with_name("origin");
    let memory = p.0.path().join(".local/infobases/origin/hashes/main.redb");
    let kind = || {
        let db = Database::open(&memory).unwrap();
        let read = db.begin_read().unwrap();
        let meta = read.open_table(META).unwrap();
        let value = meta.get("hash_kind").unwrap().unwrap().value();
        value
    };
    assert_eq!(kind(), 2);
    {
        let db = Database::open(&memory).unwrap();
        let tx = db.begin_write().unwrap();
        tx.open_table(META).unwrap().insert("hash_kind", 1).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(kind(), 1);
    let preview = p.run("origin", &["push", "main", "--dry-run"]);
    assert_eq!(preview["data"]["steps"][0]["mode"], "full", "{preview}");
    assert_eq!(kind(), 1);
    let other = p.run("qa", &["push", "main", "--dry-run"]);
    assert!(
        other["data"]["steps"][0]["mode"].get("partial").is_some(),
        "{other}"
    );
    let migrated = p.run("origin", &["push", "main"]);
    assert_eq!(migrated["ok"], true, "{migrated}");
    assert_eq!(migrated["data"]["steps"][0]["mode"], "full");
    assert!(p.calls().contains("generation-id"));
    assert_eq!(kind(), 2);
    let next = p.run("origin", &["push", "main", "--dry-run"]);
    assert_eq!(next["data"]["steps"][0]["mode"], "skipped", "{next}");
}

#[test]
fn a_second_copy_can_write_without_a_marker_and_the_first_detects_the_change() {
    let first = Project::new();
    let second = Project::new();
    let root = first.0.path();
    let marker = root.join(".dev.v8-runner.owners.json");
    assert!(!marker.exists());
    fs::write(&marker, b"obsolete").unwrap();
    fs::copy(
        root.join("v8project.local.yaml"),
        second.0.path().join("v8project.local.yaml"),
    )
    .unwrap();
    let push = |args: &[&str]| {
        let output = second
            .command()
            .args(["--infobase", "dev"])
            .args(args)
            .env("V8_RUNNER_FAKE_F5", root)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let unknown = push(&["push", "main"]);
    assert_eq!(unknown["error"]["code"], "untracked_base", "{unknown}");
    let pushed = push(&["push", "main", "--force"]);
    assert_eq!(pushed["ok"], true, "{pushed}");
    assert!(
        pushed["warnings"].as_array().unwrap().is_empty(),
        "{pushed}"
    );
    let refused = first.run("dev", &["push", "main"]);
    assert_eq!(refused["error"]["code"], "non_fast_forward", "{refused}");
    assert_eq!(
        refused["error"]["base_generation"],
        format!("{:040}", 3),
        "{refused}"
    );
    assert_eq!(
        refused["error"]["local_generation"],
        format!("{:040}", 2),
        "{refused}"
    );
    let status = first.run("dev", &["status"]);
    let base = &status["data"]["infobases"][0];
    assert_eq!(base["name"], "dev", "{status}");
    assert!(base.get("holders").is_none() && base.get("new_owner_since").is_none());
    assert_eq!(fs::read(marker).unwrap(), b"obsolete");
}

fn set_working_copy(file: &Path, copy: &Path) {
    let mut config: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    config["working-copy"] = json!(copy);
    fs::write(file, config.to_string()).unwrap();
}

#[test]
fn a_working_copy_that_does_not_declare_the_base_is_refused() {
    let project = Project::new();
    let other = Project::new();
    let local = project.0.path().join("v8project.local.yaml");
    for (path, reason) in [
        (other.0.path().to_owned(), "does not declare"),
        (other.0.path().join("missing"), "does not exist"),
    ] {
        set_working_copy(&local, &path);
        let refused = project.run("dev", &["push", "main"]);
        assert_eq!(refused["error"]["kind"], "validation", "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .is_some_and(|s| s.contains("working-copy") && s.contains(reason)),
            "{refused}"
        );
    }
    assert!(project.calls().is_empty());
}

#[test]
fn a_working_copy_in_the_project_file_is_refused() {
    let project = Project::new();
    let root = project.0.path();
    set_working_copy(&root.join("v8project.yaml"), root);
    let refused = project.run("dev", &["push", "main"]);
    assert!(
        refused
            .to_string()
            .contains("`working-copy` is declared only in v8project.local.yaml"),
        "{refused}"
    );
}

#[test]
fn a_relative_working_copy_is_resolved_from_the_local_layer() {
    let project = Project::new();
    let root = project.0.path();
    let local = root.join("v8project.local.yaml");
    let original = root.join("original");
    fs::create_dir(&original).unwrap();
    for file in ["v8project.yaml", "v8project.local.yaml"] {
        fs::copy(root.join(file), original.join(file)).unwrap();
    }
    set_working_copy(&local, Path::new("original"));
    let pushed = project.run("dev", &["push", "main"]);
    assert_eq!(pushed["ok"], true, "{pushed}");
}
