//! A linked launch consumes exactly one confirmed push, even across CLI processes.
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
        let project = Self(support::temp_workspace());
        let root = project.0.path();
        fs::create_dir(root.join("main")).unwrap();
        fs::write(root.join("main/Configuration.xml"), "<Configuration/>").unwrap();
        fs::write(
            root.join("v8project.yaml"),
            json!({
                "workPath": root.join("work"), "format": "DESIGNER",
                "providers": {"push":"ibcmd","pull":"ibcmd"},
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
            bases[name] = json!({"connection":format!("File={}",dir.display())});
        }
        fs::write(
            root.join("v8project.local.yaml"),
            json!({"infobases":bases}).to_string(),
        )
        .unwrap();
        for name in ["dev", "qa"] {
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

    fn command(&self, base: &str, args: &[&str]) -> Command {
        let root = self.0.path();
        let mut command = support::v8_runner_command();
        command
            .current_dir(root)
            .env("GIT_CEILING_DIRECTORIES", root.parent().unwrap())
            .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", "1".repeat(40))
            .env("V8_RUNNER_FAKE_F5", root)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", root.join("calls.log"))
            .args([
                "--config",
                "v8project.yaml",
                "--infobase",
                base,
                "--json-message",
            ])
            .args(args);
        command
    }

    fn run(&self, base: &str, args: &[&str]) -> Value {
        let output = self.command(base, args).output().unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).expect("command envelope");
        assert_eq!(output.status.success(), result["ok"], "{result}");
        result
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.0.path().join("calls.log")).unwrap()
    }

    fn prepare(&self) -> String {
        let result = self.run("dev", &["push", "main", "--prepare-launch"]);
        assert_eq!(result["ok"], true, "{result}");
        let receipt = result["data"]["launch_receipt"]
            .as_str()
            .expect("launch receipt");
        assert!(!receipt.is_empty());
        receipt.to_owned()
    }

    fn refused(&self, base: &str, receipt: &str) {
        let result = self.run(base, &["launch", "thin", "--after-push", receipt]);
        assert_eq!(result["error"]["code"], "non_fast_forward", "{result}");
    }
}

#[test]
fn preview_and_later_source_edits_preserve_one_launch_of_the_applied_version() {
    let project = Project::new();
    let receipt = project.prepare();
    let preview = project.run(
        "dev",
        &["launch", "thin", "--dry-run", "--after-push", &receipt],
    );
    assert_eq!(preview["ok"], true, "{preview}");
    assert!(!project.calls().contains("ENTERPRISE"));
    fs::write(
        project.0.path().join("main/Module.bsl"),
        "Procedure Version2()\nEndProcedure\n",
    )
    .unwrap();
    let started = project.run("dev", &["launch", "thin", "--after-push", &receipt]);
    assert_eq!(started["ok"], true, "{started}");
    let pid = started["data"]["pid"].as_u64().unwrap();
    let ready = project.0.path().join("dev").join(format!("ready-{pid}"));
    assert!(support::wait_for_file(&ready, Duration::from_secs(5)));
    assert_eq!(fs::read_to_string(&ready).unwrap(), APPLIED);
    fs::remove_file(ready).unwrap();
    project.refused("dev", &receipt);
    let calls = project.calls();
    assert_eq!(calls.matches("ENTERPRISE").count(), 1);
    assert!(!calls.contains(&receipt));
}

#[cfg(unix)]
#[test]
fn cancelling_an_active_save_stops_the_launch_before_client_dispatch() {
    use std::process::Stdio;
    let project = Project::new();
    let receipt = project.prepare();
    let saving = project.0.path().join("saving");
    let mut runner = support::RunnerGuard(
        project
            .command("dev", &["launch", "thin", "--after-push", &receipt])
            .env("V8_RUNNER_FAKE_HOLD_SAVE", &saving)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let timeout = Duration::from_secs(30);
    assert!(support::wait_for_file(&saving, timeout));
    assert!(support::terminate_and_wait(&mut runner.0, timeout));
    assert_eq!(runner.0.wait().unwrap().code(), Some(4));
    let answer: Value = serde_json::from_reader(runner.0.stdout.take().unwrap()).unwrap();
    assert_eq!(answer["error"]["kind"], "interruption", "{answer}");
    assert_eq!(answer["error"]["code"], "cancelled", "{answer}");
    assert!(answer["data"].get("pid").is_none());
    project.refused("dev", &receipt);
    assert!(!project.calls().contains("ENTERPRISE"));
}

#[test]
fn another_base_or_a_changed_generation_invalidates_the_receipt() {
    let project = Project::new();
    let foreign = project.prepare();
    project.refused("qa", &foreign);
    project.refused("dev", &foreign);
    let stale = project.prepare();
    fs::write(project.0.path().join("dev/version"), "99999").unwrap();
    project.refused("dev", &stale);
    assert!(!project.calls().contains("ENTERPRISE"));
}

#[test]
fn incompatible_preparation_is_refused_before_import() {
    let project = Project::new();
    for flag in ["--full", "--no-apply", "--force", "--dry-run"] {
        let refusal = project.run("dev", &["push", "main", "--prepare-launch", flag]);
        assert_eq!(refusal["error"]["kind"], "validation", "{flag}: {refusal}");
        assert!(refusal["data"].get("launch_receipt").is_none());
    }
    let extension = project.0.path().join("extension");
    fs::create_dir(&extension).unwrap();
    fs::write(extension.join("Configuration.xml"),
       "<Configuration><Properties><Name>client_mcp</Name><ConfigurationExtensionPurpose kind=\"Customization\">Customization</ConfigurationExtensionPurpose></Properties></Configuration>").unwrap();
    let path = project.0.path().join("v8project.yaml");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["tools"]["client_mcp"] =
        json!({"extension":{"name":"client_mcp","source":{"path":extension}}});
    fs::write(path, config.to_string()).unwrap();
    let refusal = project.run("dev", &["push", "main", "--prepare-launch"]);
    assert_eq!(refusal["error"]["code"], "non_fast_forward", "{refusal}");
    let calls = project.calls();
    assert!(
        !calls.contains("\"import\"") && !calls.contains("\"apply\""),
        "{calls}"
    );
}

#[test]
fn moving_a_receipt_to_another_attempt_cannot_authorize_launch() {
    let project = Project::new();
    let receipt = project.prepare();
    let work = project.0.path().join("work");
    let key = receipt.strip_prefix("r_").unwrap();
    let other = "0".repeat(32);
    fs::copy(
        work.join(format!("launch-{key}.json")),
        work.join(format!("launch-{other}.json")),
    )
    .unwrap();
    project.refused("dev", &format!("r_{other}"));
    assert!(!project.calls().contains("ENTERPRISE"));
}

#[test]
fn simultaneous_attempts_with_one_receipt_start_one_client() {
    let project = Project::new();
    let receipt = project.prepare();
    let barrier = std::sync::Barrier::new(2);
    let launch = || {
        barrier.wait();
        project.run("dev", &["launch", "thin", "--after-push", &receipt])
    };
    let results = std::thread::scope(|scope| {
        let first = scope.spawn(launch);
        let second = launch();
        [first.join().unwrap(), second]
    });
    let mut successful = results.iter().filter(|r| r["ok"] == true);
    let started = successful.next().expect("one successful launch");
    assert!(successful.next().is_none());
    let pid = started["data"]["pid"].as_u64().unwrap();
    let ready = project.0.path().join("dev").join(format!("ready-{pid}"));
    assert!(support::wait_for_file(&ready, Duration::from_secs(5)));
    assert_eq!(fs::read_to_string(&ready).unwrap(), APPLIED);
    fs::remove_file(ready).unwrap();
    assert_eq!(project.calls().matches("ENTERPRISE").count(), 1);
}
