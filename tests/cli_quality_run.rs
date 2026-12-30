mod support;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use support::v8_runner_command;

fn plan(actions: Value) -> Value {
    let steps: Vec<_> = actions
        .as_object()
        .unwrap()
        .keys()
        .map(|id| json!({"id":id,"group":"CI","name":id,"required":true}))
        .collect();
    json!({"profile":"ci","actions":actions,"steps":steps})
}
fn native() -> Value {
    json!({"tool":"runner","args":["version"],"timeout_ms":20000})
}
fn command(root: &Path, out: &str) -> Command {
    let mut cmd = v8_runner_command();
    cmd.current_dir(root).args([
        "quality",
        "run",
        "--plan",
        "plan.json",
        "--out",
        out,
        "--json-message",
    ]);
    cmd
}
fn invoke(cmd: &mut Command, code: i32) -> Value {
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}
fn report(response: &Value) -> Value {
    let dir = Path::new(response["data"]["report"].as_str().unwrap());
    serde_json::from_slice(&fs::read(dir.join("report.json")).unwrap()).unwrap()
}
fn write(root: &Path, p: &Value) {
    fs::write(root.join("plan.json"), p.to_string()).unwrap()
}
fn row<'a>(r: &'a Value, id: &str) -> &'a Value {
    r["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap()
}

#[test]
fn preview_validates_the_whole_graph_without_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = plan(json!({"a":native(),"b":native(),"c":native()}));
    p["actions"]["b"]["needs"] = json!(["a"]);
    write(root, &p);
    assert_eq!(
        invoke(command(root, "out").arg("--dry-run"), 0)["data"]["levels"],
        json!([["a", "c"], ["b"]])
    );
    for dep in ["b", "unknown"] {
        p["actions"]["a"]["needs"] = json!([dep]);
        write(root, &p);
        invoke(&mut command(root, "out"), 2);
    }
    assert!(!root.join("out").exists());
}

fn epf_plan() -> Value {
    plan(json!({
        "prepare":{"tool":"runner","timeout_ms":30000,
            "args":["launch","thin","--execute","prepare.epf","--c={run}/prepare.txt",
                "--output","{run}/client.out","--stderr-output","{run}/client.err",
                "--wait-for-exit","--wait-timeout-ms","15000"],
            "epf_result":{"file":"prepare.txt","success":"OK"}},
        "copy":{"tool":"runner","args":["version"],"timeout_ms":15000,"needs":["prepare"]},
        "finish":{"tool":"runner","args":["version"],"timeout_ms":15000,"needs":["copy"],"when":"always"}
    }))
}

#[test]
fn epf_requires_a_result_contract_before_execution() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut input = epf_plan();
    write(root, &input);
    invoke(command(root, "out").arg("--dry-run"), 0);
    for invalid in [
        Value::Null,
        json!({"file":"../x","success":"OK"}),
        json!({"file":"x","success":" "}),
        json!({"file":"report","success":"OK"}),
        json!({"file":"Sources-1","success":"OK"}),
        json!({"file":"snapshot","success":"OK"}),
    ] {
        input["actions"]["prepare"]["epf_result"] = invalid;
        write(root, &input);
        assert!(invoke(&mut command(root, "out"), 2)
            .to_string()
            .contains("epf_result"));
    }
    let mut other = epf_plan();
    other["actions"]["prepare"]["args"] = json!(["version"]);
    write(root, &other);
    invoke(&mut command(root, "out"), 2);
    assert!(!root.join("out").exists());
}

#[test]
fn a_zero_client_exit_needs_explicit_epf_success_before_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let probe = fixture(root);
    let bin = root.join("platform/bin");
    fs::create_dir_all(&bin).unwrap();
    for name in ["1cv8", "1cv8c"] {
        fs::copy(
            &probe,
            bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
        )
        .unwrap();
    }
    fs::create_dir(root.join("ib")).unwrap();
    fs::write(root.join("ib/1Cv8.1CD"), "test").unwrap();
    fs::write(root.join("prepare.epf"), "test").unwrap();
    fs::write(root.join("v8project.yaml"),format!(
        "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: 'File=ib'\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n",
        root.join("platform").display())).unwrap();
    write(root, &epf_plan());
    for (marker, code) in [(Some("OK"), 0), (Some("caught failure"), 4), (None, 4)] {
        let mut cmd = command(root, "out");
        cmd.env_remove("QUALITY_TEST_EPF");
        if let Some(text) = marker {
            cmd.env("QUALITY_TEST_EPF", text);
        }
        let r = report(&invoke(&mut cmd, code));
        assert_eq!(row(&r, "finish")["status"], "completed");
        if code == 0 {
            assert_eq!(row(&r, "copy")["status"], "completed");
        } else {
            assert_eq!(row(&r, "prepare")["status"], "failed");
            assert!(row(&r, "prepare")["reason"]
                .as_str()
                .unwrap()
                .contains("EPF result"));
            assert_eq!(row(&r, "copy")["status"], "blocked");
            assert_eq!(row(&r, "copy")["dependency"], "prepare");
            assert!(!r.to_string().contains("caught failure"));
        }
    }
}

#[test]
fn dependent_steps_require_a_complete_analyzer_result() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut input = plan(json!({"a":native(),"b":native(),"c":native()}));
    input["steps"][0]["analyzer"] = json!("Lint");
    input["steps"][0]["source_set"] = json!("main");
    input["actions"]["b"]["needs"] = json!(["a"]);
    input["actions"]["c"]["args"] = json!(["--workdir", "{sources}", "version"]);
    input["sources"] = json!("absent");
    write(root, &input);
    let r = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(row(&r, "a")["status"], "unfinished");
    assert_eq!(row(&r, "b")["status"], "blocked");
    assert_eq!(row(&r, "c")["status"], "failed");
    input["actions"]["a"]["args"] = json!(["launch", "thin", "--execute", "prepare.epf"]);
    write(root, &input);
    assert!(invoke(command(root, "preview").arg("--dry-run"), 2)
        .to_string()
        .contains("wait-for-exit"));
}

#[test]
fn unavailable_dependencies_only_block_their_branches() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = plan(json!({"a":native(),"b":native(),"c":native(),"d":native()}));
    p["tools"] = json!({"missing":{"path":"absent","version":"2"},"wrong":{"path":env!("CARGO_BIN_EXE_v8-runner"),"version":"9.9","version_args":["version"]},"unused":{"path":"unused","version":"1"}});
    p["actions"]["a"]["requires"] = json!(["missing", "wrong", "unknown"]);
    p["actions"]["b"]["needs"] = json!(["a"]);
    p["actions"]["c"]["needs"] = json!(["a"]);
    p["actions"]["c"]["when"] = json!("always");
    write(root, &p);
    let r = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(r["steps"].as_array().unwrap().len(), 7);
    for id in ["tool.missing", "tool.unknown", "tool.wrong"] {
        assert_eq!(row(&r, id)["status"], "failed")
    }
    assert!(row(&r, "tool.wrong")["reason"]
        .as_str()
        .unwrap()
        .contains(env!("CARGO_PKG_VERSION")));
    for id in ["a", "b"] {
        assert_eq!(row(&r, id)["status"], "blocked")
    }
    for id in ["c", "d"] {
        assert_eq!(row(&r, id)["status"], "completed")
    }
}

fn fixture(root: &Path) -> PathBuf {
    let path = root.join(format!("probe{}", std::env::consts::EXE_SUFFIX));
    fs::write(root.join("probe.rs"),r##"
    fn main(){
        let args:Vec<_>=std::env::args().collect();
        match args[1].as_str(){
            "DESIGNER" if args.iter().any(|s|s=="/RestoreIB")=>{
                let input=std::path::Path::new(&args[args.iter().position(|a|a=="/RestoreIB").unwrap()+1]);
                std::fs::write(input.with_file_name("started"),"").unwrap();
                std::thread::sleep(std::time::Duration::from_millis(3000));
                std::fs::write(input.with_file_name("finished"),"").unwrap();
            }
            "ENTERPRISE" => {
                let output = &args[args.iter().position(|a|a=="/Out").unwrap()+1];
                let marker=std::path::Path::new(output).with_file_name("prepare.txt");
                if let Ok(value)=std::env::var("QUALITY_TEST_EPF") {
                    std::fs::write(marker,value).unwrap();
                }
            }
            "--version"=>println!("probe 1.2"),
            "sarif"=>std::fs::write(&args[2],r#"{"version":"2.1.0","runs":[{"results":[{"message":{"text":"issue"}}]}]}"#).unwrap(),
            "copy" => {
                for pair in args[2..].chunks_exact(2) {
                    std::fs::copy(&pair[0], &pair[1]).unwrap();
                }
            }
            "allure" => {
                let dir=std::path::Path::new(&args[2]);
                std::fs::create_dir(dir).unwrap();
                std::fs::write(dir.join("x-result.json"),r#"{"uuid":"x","name":"case","status":"passed","historyId":null,"statusDetails":{"message":null,"trace":null},"labels":[{"name":"token","value":"sensitive"}],"parameters":[{"name":"password","value":"sensitive"}],"steps":[{"name":"nested","attachments":[{"name":"details","source":"one.txt"}]}]}"#).unwrap();
                std::fs::write(dir.join("suite-container.json"),r#"{"uuid":"suite","name":null,"children":["x"],"befores":[{"steps":[{"name":"setup","attachments":[{"source":"setup.log"}]}]}],"afters":[{"attachments":[{"source":"one.txt"},{"source":"teardown.txt"}]}]}"#).unwrap();
                std::fs::write(dir.join("setup.log"),"before").unwrap();
                std::fs::write(dir.join("teardown.txt"),"after").unwrap();
                if args.get(3).map(String::as_str)==Some("no-status") {
                    std::fs::write(dir.join("x-result.json"),r#"{"uuid":"x","name":"case"}"#).unwrap();
                }
                if args.get(3).map(String::as_str)!=Some("missing"){
                    std::fs::write(dir.join("one.txt"),args.get(3).map(String::as_str).unwrap_or("public")).unwrap();
                }
                std::fs::write(dir.join("1Cv8.1CD"),"sensitive").unwrap();
                std::fs::write(dir.join("history.json"),"sensitive").unwrap();
            }
            "hold" => {
                let lock = std::fs::File::create("probe.lock").unwrap();
                lock.lock().unwrap();
                std::fs::write("started", "").unwrap();
                for _ in 0..600 {
                    if std::path::Path::new("release").exists() {return}
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                std::process::exit(9)
            }
            "read" => {
                let path = std::path::Path::new(&args[2]).join("a");
                assert_eq!(std::fs::read(&path).unwrap(), b"original");
                std::fs::write(path, "changed").unwrap();
            }
            s=>std::process::exit(s.parse().unwrap()),
        }
    }"##).unwrap();
    assert!(Command::new("rustc")
        .current_dir(root)
        .arg("probe.rs")
        .arg("-o")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    path
}
fn external(root: &Path, args: Value) -> Value {
    let mut p = plan(json!({"main":{"tool":"probe","args":args,"timeout_ms":15000}}));
    p["tools"] = json!({"probe":{"path":fixture(root),"version":"1.2"}});
    p
}

#[test]
fn imports_fresh_sarif_even_on_zero_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = external(root, json!(["sarif", "{run}/filtered.sarif"]));
    p["actions"]["main"]["sarif"] = json!("filtered.sarif");
    write(root, &p);
    let r = report(&invoke(&mut command(root, "out"), 1));
    assert_eq!(r["findings"], 1);
    p["actions"]["main"]["args"] = json!(["0"]);
    write(root, &p);
    let r = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(row(&r, "main")["status"], "failed");
}

#[test]
fn analyzer_threshold_applies_after_filtering_unless_explicit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let driver = "ПроверкаВнедренияБСП";
    let object = "Документ.Счёт";
    let issue = json!({"ruleId":"BSP01","message":{"text":"issue"},
        "locations":[{"logicalLocations":[{"fullyQualifiedName":object}]}]});
    let batch = |results: Value| {
        json!({"version":"2.1.0","runs":[{
        "tool":{"driver":{"name":driver}},"properties":{"v8SourceSet":"main"},"results":results}]})
    };
    let save = |name: &str, data: Value| fs::write(root.join(name), data.to_string()).unwrap();
    save("raw.json", batch(json!([issue])));
    save("filtered.json", batch(json!([])));
    save(
        "audit.json",
        json!({"reports":[{"runs":[{"run":0,"filtered_run":0,"analyzer":driver,
        "source_set":"main","execution_successful":true,"remaining":0}]}],
        "sets":{"main":{"audit":[{"report":0,"run":0,"result":0,"rule":"BSP01",
            "reason":"project","logical_object":object}]}}}),
    );
    let mut p = external(root, json!(["copy", "raw.json", "{run}/raw.sarif"]));
    p["actions"]["main"]["sarif"] = json!("raw.sarif");
    p["steps"][0]["analyzer"] = json!(driver);
    p["steps"][0]["source_set"] = json!("main");
    write(root, &p);
    let single = report(&invoke(&mut command(root, "out"), 1));
    assert_eq!(row(&single, "main")["quality"], "fail");

    let mut last = p["steps"][0].clone();
    last["id"] = json!("filter");
    p["steps"].as_array_mut().unwrap().push(last);
    p["actions"]["filter"] = json!({"tool":"probe","timeout_ms":15000,"needs":["main"],
        "args":["copy","filtered.json","{run}/filtered.sarif","audit.json","{run}/summary.json"],
        "sarif":"filtered.sarif"});
    write(root, &p);
    let r = report(&invoke(&mut command(root, "out"), 0));
    assert_eq!(r["findings"], 0);
    assert_eq!(row(&r, "main")["metrics"]["findings"], 1);
    for id in ["main", "filter"] {
        assert_eq!(row(&r, id)["findings"][0]["object"], object);
        assert_eq!(row(&r, id)["findings"][0]["rule"], "BSP01");
    }
    assert_eq!(row(&r, "filter")["findings"][0]["excluded"], "project");

    p["steps"][0]["limits"] = json!({"findings":0});
    write(root, &p);
    let strict = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(row(&strict, "main")["quality"], "fail");
    assert_eq!(row(&strict, "filter")["status"], "blocked");

    p["steps"][0]["limits"] = json!({"findings":1});
    p["actions"]["filter"]["args"] = json!(["copy", "raw.json", "{run}/filtered.sarif"]);
    write(root, &p);
    let remaining = report(&invoke(&mut command(root, "out"), 1));
    assert_eq!(row(&remaining, "filter")["quality"], "fail");
    p["steps"][1]["limits"] = json!({"findings":1});
    write(root, &p);
    invoke(&mut command(root, "out"), 0);

    p["actions"]["main"]["args"] = json!(["8"]);
    write(root, &p);
    let failed = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(row(&failed, "main")["status"], "failed");
    assert_eq!(row(&failed, "filter")["status"], "blocked");
}

#[test]
fn cache_receipt_checks_bytes_without_downloading() {
    use sha2::{Digest, Sha256};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = plan(json!({"run":native()}));
    p["tools"] = json!({"engine":{"receipt":"saved.json","version":"1.2"}});
    p["actions"]["run"]["requires"] = json!(["engine"]);
    fs::write(root.join("engine"), "verified").unwrap();
    let receipt = json!({"ok":true,"command":"tools download","data":{"tag":"1.2","artifact":{"path":"engine","sha256":format!("{:x}",Sha256::digest(b"verified"))}}});
    fs::write(root.join("saved.json"), receipt.to_string()).unwrap();
    write(root, &p);
    invoke(&mut command(root, "out"), 0);
    let mut wrong = receipt.clone();
    wrong["command"] = json!("version");
    fs::write(root.join("saved.json"), wrong.to_string()).unwrap();
    let rejected = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(row(&rejected, "run")["status"], "blocked");
    fs::write(root.join("saved.json"), receipt.to_string()).unwrap();
    fs::write(root.join("engine"), "changed").unwrap();
    let r = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(row(&r, "run")["status"], "blocked");
    assert!(row(&r, "tool.engine")["reason"]
        .as_str()
        .unwrap()
        .contains("checksum"));
}

#[test]
fn separates_findings_timeout_failure_and_finalization() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = external(root, json!(["7"]));
    p["actions"]["main"]["findings"] = json!([7]);
    write(root, &p);
    let r = report(&invoke(&mut command(root, "out"), 1));
    assert_eq!(row(&r, "main")["quality"], "fail");
    let mut multiple = plan(
        json!({"prepare":p["actions"]["main"],"child":native(),"finish":native(),"timeout":p["actions"]["main"]}),
    );
    multiple["tools"] = p["tools"].clone();
    multiple["actions"]["prepare"]["args"] = json!(["8"]);
    multiple["actions"]["child"]["needs"] = json!(["prepare"]);
    multiple["actions"]["finish"]["needs"] = json!(["prepare"]);
    multiple["actions"]["finish"]["when"] = json!("always");
    multiple["actions"]["timeout"]["args"] = json!(["hold"]);
    multiple["actions"]["timeout"]["timeout_ms"] = json!(300);
    write(root, &multiple);
    let r = report(&invoke(&mut command(root, "out"), 4));
    assert_eq!(row(&r, "prepare")["status"], "failed");
    assert_eq!(row(&r, "child")["status"], "blocked");
    assert_eq!(row(&r, "finish")["status"], "completed");
    assert!(row(&r, "timeout")["reason"]
        .as_str()
        .unwrap()
        .contains("timeout"));
}

#[test]
fn snapshot_is_isolated_and_old_results_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/a"), "original").unwrap();
    let p = external(root, json!(["read", "{sources}"]));
    let mut both = plan(json!({"one":p["actions"]["main"],"two":p["actions"]["main"]}));
    both["tools"] = p["tools"].clone();
    both["sources"] = json!("src");
    write(root, &both);
    let first = invoke(&mut command(root, "out"), 0);
    fs::write(root.join("out/user"), "mine").unwrap();
    let next = invoke(&mut command(root, "out"), 0);
    assert_ne!(first["data"]["report"], next["data"]["report"]);
    assert_eq!(report(&first)["decision"], "pass");
    assert_eq!(fs::read(root.join("out/user")).unwrap(), b"mine");
    assert_eq!(fs::read(root.join("src/a")).unwrap(), b"original");
}

#[test]
fn workspace_lock_survives_contenders_and_recovers_after_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let p = external(root, json!(["hold"]));
    write(root, &p);
    let mut child = command(root, "out").stdout(Stdio::piped()).spawn().unwrap();
    assert!(support::wait_for_file(
        &root.join("started"),
        Duration::from_secs(20)
    ));
    write(root, &plan(json!({"version":native()})));
    for _ in 0..2 {
        assert!(invoke(&mut command(root, "out"), 3)
            .to_string()
            .contains("busy"));
    }
    invoke(&mut command(root, "other"), 0);
    fs::write(root.join("release"), "").unwrap();
    assert!(child.wait().unwrap().success());
    invoke(&mut command(root, "out"), 0);
}

#[test]
fn a_crash_does_not_reserve_the_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let p = external(root, json!(["hold"]));
    write(root, &p);
    let mut child = command(root, "out").stdout(Stdio::null()).spawn().unwrap();
    assert!(support::wait_for_file(
        &root.join("started"),
        Duration::from_secs(20)
    ));
    #[cfg(any(windows, target_os = "linux"))]
    let probe = fs::File::options()
        .read(true)
        .write(true)
        .open(root.join("probe.lock"))
        .unwrap();
    #[cfg(any(windows, target_os = "linux"))]
    assert!(matches!(
        probe.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    child.kill().unwrap();
    child.wait().unwrap();
    #[cfg(any(windows, target_os = "linux"))]
    assert!(
        support::wait_until(Duration::from_secs(5), Duration::from_millis(25), || probe
            .try_lock()
            .is_ok()),
        "direct child survived the runner"
    );
    fs::write(root.join("release"), "").unwrap();
    write(root, &plan(json!({"version":native()})));
    invoke(&mut command(root, "out"), 0);
}

#[cfg(unix)]
#[test]
fn cancellation_keeps_completed_rows_and_releases_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let p = external(root, json!(["hold"]));
    let mut input = plan(json!({"a":native(),"b":p["actions"]["main"],"c":native()}));
    input["tools"] = p["tools"].clone();
    input["actions"]["b"]["needs"] = json!(["a"]);
    input["actions"]["c"]["needs"] = json!(["b"]);
    write(root, &input);
    let child = command(root, "out").stdout(Stdio::piped()).spawn().unwrap();
    assert!(support::wait_for_file(
        &root.join("started"),
        Duration::from_secs(20)
    ));
    support::send_sigterm(&child);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(4));
    let r = report(&serde_json::from_slice(&output.stdout).unwrap());
    assert_eq!(row(&r, "a")["status"], "completed");
    for id in ["b", "c"] {
        assert_eq!(row(&r, id)["status"], "cancelled")
    }
    write(root, &plan(json!({"a":native()})));
    invoke(&mut command(root, "out"), 0);
}

#[test]
fn site_exports_only_registered_allure_and_detects_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = external(root, json!(["allure", "{run}/tests"]));
    p["actions"]["main"]["allure_dir"] = json!("tests");
    p["revision"] = json!("abc");
    write(root, &p);
    let response = invoke(&mut command(root, "gate"), 0);
    let report = response["data"]["report"].as_str().unwrap();
    let run = response["data"]["summary"]["run_id"].as_str().unwrap();
    let export = |out: &str, kind: &str| {
        let mut c = v8_runner_command();
        c.current_dir(root).args([
            "quality",
            "export",
            "--report",
            report,
            "--out",
            out,
            "--attempt",
            "1",
            "--kind",
            kind,
            "--json-message",
        ]);
        c
    };
    invoke(&mut export("small", "diagnostics"), 0);
    assert!(!root.join("small/allure-results").exists());
    assert!(!export("denied", "site").output().unwrap().status.success());
    assert!(!root.join("denied").exists());
    let receipt = invoke(export("site", "site").arg("--include-attachments"), 0);
    assert_eq!(receipt["data"]["files"], 7);
    let files = root.join("site/allure-results");
    // Repeated references from a result and a fixture share one transferred file.
    assert_eq!(fs::read_dir(&files).unwrap().count(), 5);
    assert_eq!(
        fs::read_to_string(files.join("setup.log")).unwrap(),
        "before"
    );
    assert_eq!(
        fs::read_to_string(files.join("teardown.txt")).unwrap(),
        "after"
    );
    let container: Value =
        serde_json::from_slice(&fs::read(files.join("suite-container.json")).unwrap()).unwrap();
    assert_eq!(
        container["befores"][0]["steps"][0]["attachments"][0]["source"],
        "setup.log"
    );
    assert_eq!(
        container["afters"][0]["attachments"][0]["source"],
        "one.txt"
    );
    assert_eq!(fs::read_to_string(files.join("one.txt")).unwrap(), "public");
    let result = fs::read_to_string(files.join("x-result.json")).unwrap();
    assert!(result.contains("nested") && !result.contains("sensitive"));
    // Optional nulls were preserved in previously exported packages.
    assert_eq!(container.get("name"), Some(&Value::Null));
    assert_eq!(
        serde_json::from_str::<Value>(&result).unwrap()["statusDetails"],
        json!({})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&result)
            .unwrap()
            .get("historyId"),
        Some(&Value::Null)
    );
    fs::write(
        Path::new(report).parent().unwrap().join("tests/one.txt"),
        "changed",
    )
    .unwrap();
    assert!(!export("bad", "site")
        .arg("--include-attachments")
        .output()
        .unwrap()
        .status
        .success());
    assert!(!root.join("bad").exists());
    let mut verify = v8_runner_command();
    verify.current_dir(root).args([
        "quality",
        "verify",
        "--package",
        "site",
        "--run-id",
        run,
        "--revision",
        "abc",
        "--attempt",
        "1",
        "--json-message",
    ]);
    assert_eq!(invoke(&mut verify, 0)["data"], receipt["data"]);
    #[cfg(windows)]
    {
        let actual = root.join("actual");
        fs::rename(&files, &actual).unwrap();
        junction::create(&actual, &files).unwrap();
        assert!(!verify.output().unwrap().status.success());
        junction::delete(&files).unwrap();
        fs::rename(actual, &files).unwrap();
    }
    fs::write(files.join("setup.log"), "edited").unwrap();
    assert!(!verify.output().unwrap().status.success());
    fs::write(files.join("setup.log"), "before").unwrap();
    fs::remove_file(files.join("one.txt")).unwrap();
    assert!(!verify.output().unwrap().status.success());
}

#[test]
fn incomplete_allure_does_not_replace_a_step_verdict() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = external(root, json!(["allure", "{run}/tests", "missing"]));
    p["actions"]["main"]["allure_dir"] = json!("tests");
    p["revision"] = json!("abc");
    for (i, value) in [
        "missing",
        "no-status",
        "Cookie: session=EXAMPLE",
        "<path>/home/build/app</path>",
        r#"{"password":"EXAMPLE"}"#,
    ]
    .iter()
    .enumerate()
    {
        p["actions"]["main"]["args"][2] = json!(value);
        write(root, &p);
        let response = invoke(&mut command(root, "gate"), 0);
        assert_eq!(row(&report(&response), "main")["status"], "completed");
        let dir = response["data"]["report"].as_str().unwrap();
        for kind in ["diagnostics", "site"] {
            let out = format!("{kind}-{i}");
            let mut cmd = v8_runner_command();
            cmd.current_dir(root).args([
                "quality",
                "export",
                "--report",
                dir,
                "--out",
                &out,
                "--attempt",
                "1",
                "--kind",
                kind,
            ]);
            if kind == "site" {
                cmd.arg("--include-attachments");
            }
            let result = cmd.output().unwrap();
            assert_eq!(result.status.success(), kind == "diagnostics", "{result:?}");
            assert_eq!(root.join(out).exists(), kind == "diagnostics");
        }
    }
}

#[test]
fn unused_snapshot_is_not_created_and_native_results_have_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut input = plan(json!({"first":native(),"second":native()}));
    input["sources"] = json!("unavailable");
    input["steps"][1]["expected_command"] = json!("test");
    write(root, &input);
    let response = invoke(&mut command(root, "gate"), 4);
    let r = report(&response);
    assert_eq!(row(&r, "first")["command"], "version");
    assert_eq!(row(&r, "second")["status"], "unfinished");
    let dir = Path::new(response["data"]["report"].as_str().unwrap())
        .parent()
        .unwrap();
    assert!(!dir.join("snapshot").exists());
}

#[test]
fn deadline_waits_for_critical_restore_and_preserves_success() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let bin = root.join("platform/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::copy(
        fixture(root),
        bin.join(format!("1cv8{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    fs::create_dir(root.join("ib")).unwrap();
    fs::write(root.join("ib/1Cv8.1CD"), "test").unwrap();
    fs::write(root.join("input.dt"), "test").unwrap();
    fs::write(root.join("v8project.yaml"),format!(
        "workPath: work\nformat: DESIGNER\nproviders:\n  infobase.restore: designer\ninfobase:\n  connection: 'File=ib'\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n",
        root.join("platform").display())).unwrap();
    let mut p = plan(
        json!({"restore":{"tool":"runner","args":["infobase","restore","--input",root.join("input.dt"),"--replace"],"timeout_ms":2000},"next":native(),"finish":native()}),
    );
    p["actions"]["next"]["needs"] = json!(["restore"]);
    p["actions"]["finish"]["needs"] = json!(["restore"]);
    p["actions"]["finish"]["when"] = json!("always");
    write(root, &p);
    let r = report(&invoke(&mut command(root, "out"), 0));
    assert!(root.join("started").exists(), "{r}");
    assert!(root.join("finished").exists(), "{r}");
    assert_eq!(row(&r, "restore")["status"], "completed");
    assert!(row(&r, "restore")["reason"]
        .as_str()
        .unwrap()
        .contains("отложена"));
    assert_eq!(row(&r, "next")["status"], "completed");
    assert_eq!(row(&r, "finish")["status"], "completed");
}

#[test]
fn nested_refusal_does_not_print_a_second_envelope() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        &plan(
            json!({"missing":{"tool":"runner","args":["quality","report","--plan","absent","--out","never"],"timeout_ms":5000}}),
        ),
    );
    let r = report(&invoke(&mut command(root, "gate"), 4));
    assert_eq!(row(&r, "missing")["status"], "failed");
}

#[test]
fn runner_rejects_interactive_protocols_before_claiming_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        json!(["pull", "--force", "--source-history-stdio"]),
        json!(["extensions", "delete", "--name", "x"]),
    ] {
        let mut a = native();
        a["args"] = args;
        write(tmp.path(), &plan(json!({"step":a})));
        invoke(command(tmp.path(), "gate").arg("--dry-run"), 2);
        assert!(!tmp.path().join("gate").exists());
    }
}

#[test]
fn project_dependency_is_verified_without_installing_or_repairing() {
    use sha2::{Digest, Sha256};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("input"), "fixture").unwrap();
    fs::write(root.join("custom.yaml"),format!("workPath: work\nformat: DESIGNER\nsource-set: []\ntools:\n  dependencies:\n    - {{tool: yaxunit, tag: v1, name: Test suite.cfe, path: input, sha256: '{}'}}\n",format_args!("{:x}",Sha256::digest(b"fixture")))).unwrap();
    let mut p = plan(json!({"unit":native(),"independent":native()}));
    p["actions"]["unit"]["requires"] = json!(["Test suite.cfe"]);
    write(root, &p);
    let path = root.join("work/tools/Test suite.cfe");
    let first = report(&invoke(
        command(root, "gate").args(["--config", "custom.yaml"]),
        4,
    ));
    assert!(!path.exists());
    assert_eq!(row(&first, "unit")["status"], "blocked");
    assert_eq!(row(&first, "independent")["status"], "completed");
    let install = v8_runner_command()
        .current_dir(root)
        .args([
            "--config",
            "custom.yaml",
            "tools",
            "download",
            "project",
            "--offline",
        ])
        .output()
        .unwrap();
    assert!(install.status.success(), "{install:?}");
    invoke(command(root, "gate").args(["--config", "custom.yaml"]), 0);
    fs::write(&path, "changed").unwrap();
    invoke(command(root, "gate").args(["--config", "custom.yaml"]), 4);
    assert_eq!(fs::read(&path).unwrap(), b"changed");
}

#[test]
fn native_init_respects_plan_directory_and_ignores_config_env() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("Configuration.xml"), "<Configuration/>").unwrap();
    write(
        &project,
        &plan(json!({"init":{"tool":"runner","args":["config","init"],"timeout_ms":10000}})),
    );
    invoke(
        command(root, "gate")
            .args(["--workdir", "project"])
            .env("V8TR_CONFIG", root.join("foreign.yaml")),
        0,
    );
    assert!(project.join("v8project.yaml").is_file());
    assert!(!root.join("foreign.yaml").exists());
    assert!(!root.join("v8project.yaml").exists());
}
