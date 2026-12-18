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
        Self::with_name("dev")
    }
    fn with_name(primary: &str) -> Self {
        // Windows TEMP can contain a short name or different casing. A scope
        // frame and the working directory must use the same physical spelling.
        #[cfg(windows)]
        let project = {
            let parent = std::env::temp_dir().canonicalize().expect("physical TEMP");
            let parent = parent.to_str().expect("Unicode TEMP");
            let dir = match parent.strip_prefix(r"\\?\UNC\") {
                Some(share) => PathBuf::from(format!(r"\\{share}")),
                None => PathBuf::from(parent.trim_start_matches(r"\\?\")),
            };
            assert!(dir.is_absolute(), "TEMP must be absolute");
            Self(tempfile::tempdir_in(dir).expect("project"))
        };
        #[cfg(not(windows))]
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

    fn check_started_client(&self, started: &Value) {
        assert_eq!(started["ok"], true, "{started}");
        let pid = started["data"]["pid"].as_u64().unwrap();
        let ready = self.0.path().join("dev").join(format!("ready-{pid}"));
        assert!(support::wait_for_file(&ready, Duration::from_secs(5)));
        assert_eq!(fs::read_to_string(&ready).unwrap(), APPLIED);
        fs::remove_file(ready).unwrap();
    }

    fn refused(&self, base: &str, receipt: &str) {
        let result = self.run(base, &["launch", "thin", "--after-push", receipt]);
        assert_eq!(result["error"]["code"], "non_fast_forward", "{result}");
    }
}

#[test]
fn thin_launch_skips_memory_but_keeps_workspace_and_file_base_locks() {
    let project = Project::new();
    let root = project.0.path();
    let receipt = project.prepare();
    let direct = ["launch", "thin"];
    let linked = ["launch", "thin", "--after-push", &receipt];

    let memory = fs::File::create(root.join(".local/infobases/dev/.lock.system")).unwrap();
    memory.try_lock().unwrap();
    for args in [&linked[..], &["launch", "thick"]] {
        let result = project.run("dev", args);
        assert_eq!(result["error"]["code"], "workspace_busy", "{result}");
    }
    let started = project.run("dev", &direct);
    project.check_started_client(&started);
    drop(memory);

    let base = fs::File::create(root.join(".dev.v8-runner.infobase.lock.system")).unwrap();
    base.try_lock().unwrap();
    for args in [&direct[..], &linked[..]] {
        let result = project.run("dev", args);
        assert_eq!(result["error"]["code"], "infobase_busy", "{result}");
    }
    drop(base);
    let _workspace = support::hold_workspace_lock(&root.join("work"));
    let result = project.run("dev", &direct);
    assert_eq!(result["error"]["code"], "workspace_busy", "{result}");
}

#[test]
fn thin_launch_with_wait_skips_server_memory() {
    let project = Project::new();
    let root = project.0.path();
    fs::write(
        root.join("v8project.local.yaml"),
        json!({"infobases":{"dev":{"connection":"Srvr=test;Ref=sample"}}}).to_string(),
    )
    .unwrap();
    let memory = fs::File::create(root.join(".local/infobases/dev/.lock.system")).unwrap();
    memory.try_lock().unwrap();
    let result = project.run("dev", &["launch", "thick"]);
    assert_eq!(result["error"]["code"], "workspace_busy", "{result}");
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
    project.check_started_client(&started);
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

#[cfg(windows)]
mod scoped {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        io::Write,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        process::Stdio,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, FILE_FLAG_BACKUP_SEMANTICS,
    };

    fn entry(path: &Path) -> Value {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap();
        let mut info = Default::default();
        // SAFETY: file outlives the call and info is a writable output structure.
        assert_ne!(
            unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) },
            0
        );
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        json!({"path":path,"object":[info.dwVolumeSerialNumber.to_string(),index.to_string()]})
    }

    fn layer(path: &Path) -> Value {
        let mut e = entry(path);
        e["sha256"] = json!(format!("{:x}", Sha256::digest(fs::read(path).unwrap())));
        e
    }

    impl Project {
        fn frame(&self) -> Value {
            let r = self.0.path();
            json!({"version":1,"phase":"push_scope","primary":layer(&r.join("v8project.yaml")),
            "local":layer(&r.join("v8project.local.yaml")),"workspace":entry(r),"work":entry(&r.join("work")),
            "memory":entry(&r.join(".local")),"source":entry(&r.join("main")),"database":entry(&r.join("dev")),
            "database_file":entry(&r.join("dev").join("1Cv8.1CD")),"provider":"ibcmd","allowed":["partial"],"max_files":1})
        }

        fn send(&self, frame: &str, flag: &str) -> Value {
            self.send_with_args(frame, flag, &[])
        }
        fn send_with_args(&self, frame: &str, flag: &str, extra: &[&str]) -> Value {
            let mut cmd = self.command(
                "origin",
                &["push", "main", "--prepare-launch", "--require-scope-stdin"],
            );
            cmd.args(extra);
            if !flag.is_empty() {
                cmd.env(flag, "1");
            }
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let _ = writeln!(child.stdin.take().unwrap(), "{frame}");
            let out = child.wait_with_output().unwrap();
            let result: Value = serde_json::from_slice(&out.stdout).expect("exactly one result");
            assert_eq!(result["ok"], out.status.success(), "{result}");
            let slug = if result["data"].get("message").is_some() {
                "refusal"
            } else {
                "push"
            };
            support::command_data::assert_data_matches_one_of(
                &result["data"],
                "push scope",
                &[slug],
            );
            result
        }

        fn denied(&self, frame: &str, reason: &str) {
            let result = self.send(frame, "");
            let data = &result["data"];
            assert_eq!(result["ok"], false, "{result}");
            assert_eq!(data["scope_outcome"], "no_write", "{result}");
            assert_eq!(data["scope_reason"], reason, "{result}");
            assert!(data.get("launch_receipt").is_none());
            assert!(!self.calls().contains("\"import\"") && !self.calls().contains("\"apply\""));
        }
    }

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
        p.denied(&p.frame().to_string(), "mode");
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
    fn guarded_push_pins_the_route_but_allows_exclusive_database_access() {
        let p = Project::with_name("origin");
        let frame = p.frame();
        let j = p.send(&frame.to_string(), "V8_RUNNER_FAKE_SCOPE_PROBE");
        assert_eq!(j["ok"], true, "{j}");
        assert_eq!(j["data"]["scope_outcome"], "known_effect");
        assert!(j["data"]["launch_receipt"].is_string());
        assert!(p.0.path().join("scope-checked").exists());
        let mut skip = frame;
        skip["allowed"] = json!(["skip"]);
        skip["max_files"] = json!(0);
        let j = p.send(&skip.to_string(), "");
        assert_eq!(j["ok"], true, "{j}");
        assert_eq!(j["data"]["scope_reason"], "clean_skip");
    }

    #[test]
    fn guarded_push_rejects_changed_objects_unknown_input_and_preload_warnings() {
        let p = Project::with_name("origin");
        let root = p.0.path();
        let frame = p.frame();
        let valid = frame.to_string();
        // A failed enumeration must not masquerade as an empty registry.
        let registry = support::test_state_dir().join("agents");
        fs::write(&registry, b"not a directory").unwrap();
        p.denied(&valid, "unsupported");
        fs::remove_file(&registry).unwrap();
        let former = registry.join("1234567890abcdef");
        fs::create_dir_all(&former).unwrap();
        fs::write(former.join("agent"), b"not a directory").unwrap();
        p.denied(&valid, "unsupported");
        fs::remove_file(former.join("agent")).unwrap();
        fs::remove_dir(former).unwrap();
        fs::remove_dir(registry).unwrap();
        let startup = p.send_with_args(&valid, "", &["--clean-before-execution", "--dry-run"]);
        assert_eq!(startup["data"]["scope_outcome"], "no_write");
        assert_eq!(startup["data"]["scope_reason"], "mode");
        let work = p.send_with_args(&valid, "", &["--workdir", "unapproved"]);
        assert_eq!(work["data"]["scope_outcome"], "no_write");
        assert!(!root.join("unapproved").exists());
        for bad in [
            valid.replacen('{', r#"{"extra":1,"#, 1),
            valid.replacen('{', r#"{"version":1,"#, 1),
            " ".repeat(65536),
        ] {
            p.denied(&bad, "unsupported");
        }
        for (field, reason) in [
            ("primary", "config_changed"),
            ("local", "config_changed"),
            ("workspace", "target_changed"),
            ("work", "target_changed"),
            ("memory", "target_changed"),
            ("source", "target_changed"),
            ("database", "target_changed"),
            ("database_file", "target_changed"),
        ] {
            let mut bad = frame.clone();
            bad[field]["object"][1] = json!("0");
            p.denied(&bad.to_string(), reason);
        }
        let mut array = frame.clone();
        array["workspace"] = json!([frame["workspace"]["path"], frame["workspace"]["object"]]);
        p.denied(&array.to_string(), "unsupported");
        let mut action = frame.clone();
        action["allowed"] = json!([{"partial":null}]);
        p.denied(&action.to_string(), "unsupported");
        let mut agent = frame.clone();
        agent["provider"] = json!("agent");
        p.denied(&agent.to_string(), "provider");
        let mut absent = frame;
        absent["local"] = Value::Null;
        p.denied(&absent.to_string(), "unsupported");
        let yaml = root.join("v8project.local.yaml");
        let old = fs::read(&yaml).unwrap();
        fs::write(&yaml, [old.as_slice(), b" "].concat()).unwrap();
        p.denied(&valid, "config_changed");
        fs::write(&yaml, old).unwrap();
        let gen = root.join(".local/infobases/origin/generation.json");
        let before = fs::read(&gen).unwrap();
        fs::write(
            root.join(".local/infobases/origin/dump-info/main/ConfigDumpInfo.xml"),
            "<ConfigDumpInfo/>",
        )
        .unwrap();
        p.denied(&valid, "warning");
        assert_eq!(before, fs::read(gen).unwrap());
    }

    #[test]
    fn guarded_push_reports_no_write_when_windows_rejects_the_import_command_line() {
        let p = Project::with_name("origin");
        // Each path is short, but their combined length exceeds CreateProcessW's limit.
        let prefix = "x".repeat(90);
        for i in 0..350 {
            fs::write(p.0.path().join(format!("main/{prefix}{i}.bsl")), APPLIED).unwrap();
        }
        let mut frame = p.frame();
        frame["max_files"] = json!(351);
        p.denied(&frame.to_string(), "provider");
        assert!(p.calls().contains("generation-id"));
    }

    #[test]
    fn guarded_push_requires_specific_permission_for_a_previous_load() {
        let p = Project::with_name("origin");
        assert_eq!(p.run("origin", &["push", "main", "--no-apply"])["ok"], true);
        fs::write(p.0.path().join("calls.log"), "").unwrap();
        let mut frame = p.frame();
        let module = p.0.path().join("main/Module.bsl");
        fs::write(&module, "Procedure Version3()\nEndProcedure\n").unwrap();
        p.denied(&frame.to_string(), "mode");
        fs::write(module, APPLIED).unwrap();
        frame["max_files"] = json!(0);
        frame["allowed"] = json!(["skip"]);
        p.denied(&frame.to_string(), "mode");
        frame["allowed"] = json!(["apply_pending"]);
        let j = p.send(&frame.to_string(), "");
        assert_eq!(j["ok"], true, "{j}");
        assert_eq!(j["data"]["scope_outcome"], "known_effect");
        assert_eq!(p.calls().matches("\"apply\"").count(), 1);
        assert!(!p.calls().contains("\"import\""));
    }

    #[test]
    fn guarded_push_rechecks_the_file_even_when_the_generation_matches() {
        for action in ["partial", "apply_pending", "skip"] {
            let p = Project::with_name("origin");
            let mut frame = p.frame();
            if action != "partial" {
                let mut args = vec!["push", "main"];
                if action == "apply_pending" {
                    args.push("--no-apply");
                }
                assert_eq!(p.run("origin", &args)["ok"], true);
                fs::write(p.0.path().join("calls.log"), "").unwrap();
                frame["allowed"] = json!([action]);
                frame["max_files"] = json!(0);
            }
            let memory = p.0.path().join(".local/infobases/origin/generation.json");
            let before = fs::read(&memory).unwrap();
            let j = p.send(&frame.to_string(), "V8_RUNNER_FAKE_REPLACE_ON_READ");
            assert_eq!(j["ok"], false, "{action}: {j}");
            assert_eq!(j["data"]["scope_outcome"], "no_write", "{action}: {j}");
            assert_eq!(j["data"]["scope_reason"], "target_changed", "{action}: {j}");
            assert!(j["data"].get("launch_receipt").is_none());
            assert!(p.0.path().join("dev/original.1CD").exists());
            assert!(!p.calls().contains("\"import\"") && !p.calls().contains("\"apply\""));
            assert_eq!(fs::read(memory).unwrap(), before);
        }
    }

    #[test]
    fn guarded_push_refuses_a_new_generation_in_the_same_file() {
        let p = Project::with_name("origin");
        let frame = p.frame();
        fs::write(p.0.path().join("dev/version"), "999").unwrap();
        p.denied(&frame.to_string(), "generation");
    }

    #[test]
    fn guarded_push_keeps_the_import_when_the_pre_apply_read_fails() {
        let p = Project::with_name("origin");
        let mut frame = p.frame();
        let j = p.send(
            &frame.to_string(),
            "V8_RUNNER_FAKE_MISS_IMPORTED_GENERATION",
        );
        assert_eq!(j["ok"], false, "{j}");
        assert_eq!(j["data"]["scope_outcome"], "unknown", "{j}");
        assert!(j["data"].get("launch_receipt").is_none());
        assert!(p.calls().contains("\"import\"") && !p.calls().contains("\"apply\""));
        frame["allowed"] = json!(["apply_pending"]);
        frame["max_files"] = json!(0);
        let applied = p.send(&frame.to_string(), "");
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["data"]["scope_outcome"], "known_effect");
        assert_eq!(p.calls().matches("\"import\"").count(), 1);
        assert_eq!(p.calls().matches("\"apply\"").count(), 1);
    }

    #[test]
    fn guarded_push_stops_on_replacement_after_import() {
        let p = Project::with_name("origin");
        let j = p.send(
            &p.frame().to_string(),
            "V8_RUNNER_FAKE_REPLACE_AFTER_IMPORT",
        );
        assert_eq!(j["ok"], false, "{j}");
        assert_eq!(j["data"]["scope_outcome"], "unknown", "{j}");
        assert!(j["data"].get("launch_receipt").is_none());
        assert!(p.calls().contains("\"import\"") && !p.calls().contains("\"apply\""));
        assert!(p.0.path().join("dev/original.1CD").exists());
    }

    #[test]
    fn guarded_push_never_reports_no_write_on_a_late_failure() {
        for (flag, expected) in [
            ("V8_RUNNER_FAKE_NEW_GENERATION_ON_APPLY", "known_effect"),
            ("V8_RUNNER_FAKE_SCOPE_LATE", "known_effect"),
            ("V8_RUNNER_FAKE_SCOPE_LOST", "unknown"),
        ] {
            let p = Project::with_name("origin");
            let j = p.send(&p.frame().to_string(), flag);
            assert_eq!(j["ok"], false, "{j}");
            assert_eq!(j["data"]["scope_outcome"], expected, "{j}");
            assert!(j["data"].get("launch_receipt").is_none());
            assert_eq!(
                fs::read_to_string(p.0.path().join("dev/applied.bsl")).unwrap(),
                APPLIED
            );
        }
    }

    #[test]
    fn guarded_push_checks_the_final_plan_and_even_a_completed_merge() {
        let p = Project::with_name("origin");
        let r = p.0.path();
        let frame = p.frame().to_string();
        fs::write(r.join("main/Other.bsl"), APPLIED).unwrap();
        let preview = p.run("origin", &["push", "main", "--dry-run"]);
        assert_eq!(
            preview["data"]["steps"][0]["mode"]["partial"]["file_count"], 2,
            "{preview}"
        );
        p.denied(&frame, "mode");
        fs::remove_file(r.join("main/Other.bsl")).unwrap();
        let file = r.join(".local/infobases/origin/generation.json");
        let bytes = fs::read(&file).unwrap();
        let mut gen: Value = serde_json::from_slice(&bytes).unwrap();
        gen["main"]["merge_baseline"] = json!({"id":"previous"});
        fs::write(&file, gen.to_string()).unwrap();
        p.denied(&frame, "generation");
        fs::write(&file, bytes).unwrap();
        fs::remove_file(r.join("main/Configuration.xml")).unwrap();
        p.denied(&frame, "mode");
    }

    #[test]
    fn guarded_push_consumes_scope_before_history_and_keeps_the_route_pinned() {
        use std::io::{BufRead, BufReader};
        let p = Project::with_name("origin");
        let mut child = p
            .command(
                "origin",
                &[
                    "push",
                    "main",
                    "--prepare-launch",
                    "--require-scope-stdin",
                    "--source-history-stdio",
                ],
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        writeln!(input, "{}", p.frame()).unwrap();
        let query: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(query["phase"], "request", "{query}");
        let local = p.0.path().join("v8project.local.yaml");
        assert!(fs::write(&local, "{}").is_err());
        writeln!(input,"{}",json!({"version":2,"phase":"unavailable","binding":query["binding"],"nonce":query["nonce"]})).unwrap();
        drop(input);
        let terminal: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(terminal["phase"], "terminal");
        assert_eq!(
            terminal["result"]["data"]["scope_outcome"], "known_effect",
            "{terminal}"
        );
        assert!(lines.next().is_none());
        assert!(child.wait().unwrap().success());
        fs::write(&local, "{}").unwrap();
    }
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
            .command("dev", args)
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
