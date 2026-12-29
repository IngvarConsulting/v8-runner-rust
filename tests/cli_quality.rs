mod support;
use serde_json::{json, Value};
use std::{fs, path::Path};
use support::v8_runner_command;

fn step(id: &str) -> Value {
    json!({"id":id,"name":id,"group":"CI","required":true})
}
fn result(id: &str) -> Value {
    json!({"run_id":"r1","step_id":id,"status":"completed","duration_ms":10})
}
fn plan(steps: Vec<Value>, results: Vec<Value>) -> Value {
    json!({"run_id":"r1","profile":"CI","revision":"abc","started_at":"2026-01-01T00:00:00Z","duration_ms":123,"steps":steps,"results":results})
}
fn run(root: &Path, input: &Value, out: &str, args: &[&str], code: i32) -> Vec<u8> {
    fs::write(root.join("plan.json"), input.to_string()).unwrap();
    let o = v8_runner_command()
        .current_dir(root)
        .args(["quality", "report", "--plan", "plan.json", "--out", out])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(code), "{o:?}");
    o.stdout
}
fn read(root: &Path, file: &str) -> String {
    fs::read_to_string(root.join(file)).unwrap()
}
fn verify(root: &Path, out: &str, decision: &str) -> Value {
    let dir = root.join(out);
    let data: Value = serde_json::from_str(&read(&dir, "report.json")).unwrap();
    let html = read(&dir, "index.html");
    let embedded = html
        .split_once("id=\"report\">")
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    assert_eq!(data, serde_json::from_str::<Value>(embedded).unwrap());
    assert_eq!(data["decision"], decision);
    let md = read(&dir, "summary.md");
    for key in ["tests", "findings", "unavailable"] {
        let title = match key {
            "tests" => "Тесты",
            "findings" => "Замечания",
            _ => "Без результата",
        };
        assert!(md.contains(&format!("{title} {}", data[key])));
    }
    let mut n = 0;
    for (k, v) in data["statuses"].as_object().unwrap() {
        assert!(md.contains(&format!("{k} {v}")));
        n += v.as_u64().unwrap();
    }
    assert_eq!(n as usize, data["steps"].as_array().unwrap().len());
    assert!(md.contains(decision));
    data
}

#[test]
fn reports_every_step_and_keeps_partial_decisions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let ids = ["ok", "limit", "tool", "blocked", "skip"];
    let mut p = plan(
        ids.iter().map(|s| step(s)).collect(),
        ids.iter().map(|s| result(s)).collect(),
    );
    p["steps"][1]["limits"] = json!({"errors":0});
    p["results"][1]["metrics"] = json!({"errors":3,"tests":4});
    for (i, status) in [(2, "failed"), (3, "blocked"), (4, "skipped")] {
        p["results"][i]["status"] = json!(status);
        p["results"][i]["reason"] = json!("условие *x*\nнет");
    }
    p["results"][3]["dependency"] = json!("tool");
    p["results"][2]["attachments"] = json!([
        "/P hunter2\nok",
        "-----BEGIN PRIVATE KEY-----\nabc123\n-----END PRIVATE KEY-----"
    ]);
    let out = run(root, &p, "full", &["--json-message"], 4);
    let response: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(response["ok"], false);
    let data = verify(root, "full", "incomplete");
    assert_eq!(response["data"]["statuses"], data["statuses"]);
    assert_eq!(data["steps"][1]["violations"][0], "errors = 3 > 0");
    assert_eq!(data["steps"][3]["dependency"], "tool");
    assert_eq!(data["steps"].as_array().unwrap().len(), 5);
    assert!(read(root, "full/summary.md").contains(r"условие \*x\* нет"));
    fs::rename(root.join("full"), root.join("moved")).unwrap();
    for link in data["steps"][2]["attachments"].as_array().unwrap() {
        let txt = read(&root.join("moved"), link.as_str().unwrap());
        assert!(!txt.contains("hunter2") && !txt.contains("abc123"));
    }
    p["results"].as_array_mut().unwrap().truncate(3);
    p["results"][2]["status"] = json!("cancelled");
    let md = run(root, &p, "partial", &["--markdown"], 4);
    assert_eq!(md, fs::read(root.join("partial/summary.md")).unwrap());
    assert_eq!(
        verify(root, "partial", "incomplete")["statuses"]["unfinished"],
        2
    );
    run(root, &p, "partial", &[], 2);
    let short = run(
        root,
        &p,
        "small",
        &["--markdown", "--markdown-bytes", "89"],
        4,
    );
    assert!(
        short.len() <= 89
            && String::from_utf8(short)
                .unwrap()
                .contains("Скрыто строк — 5")
    );
    p["results"][0]["run_id"] = json!("previous");
    run(root, &p, "foreign", &[], 2);
    assert!(!root.join("foreign").exists());
}

#[test]
fn imports_native_and_filtered_results_without_double_counting() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let native = v8_runner_command()
        .args(["version", "--json-message"])
        .output()
        .unwrap();
    fs::write(root.join("native.json"), native.stdout).unwrap();
    let mut p = plan(
        vec![
            step("version"),
            step("run"),
            step("convert"),
            step("filter"),
        ],
        vec![result("run"), result("convert")],
    );
    for i in 1..4 {
        p["steps"][i]["analyzer"] = json!("A");
        p["steps"][i]["source_set"] = json!("main");
    }
    p["steps"][3]["limits"] = json!({"findings":0});
    p["results"][0]["metrics"] = json!({"findings":7});
    p["modules"] =
        json!([{"revision":"wrong","source_set":"main","object":"Module.bsl","text":"old"}]);
    let sarif_run = |name: &str| json!({"tool":{"driver":{"name":name}},"properties":{"v8SourceSet":"main"},"results":[{"ruleId":"R1","message":{"text":"</script><b>bad</b>"}}]});
    fs::write(
        root.join("f.json"),
        json!({"version":"2.1.0","runs":[sarif_run("A"),sarif_run("B")]}).to_string(),
    )
    .unwrap();
    let args = [
        "--cli",
        "r1/version=native.json",
        "--sarif",
        "r1/filter=f.json",
    ];
    run(root, &p, "red", &args, 1);
    let data = verify(root, "red", "fail");
    assert_eq!(data["analyzers"][0]["duration_ms"], 20);
    assert_eq!(data["findings"], 1);
    assert_eq!(data["modules"], json!([]));
    assert!(!read(root, "red/index.html").contains("</script><b>bad"));
    p["steps"][3]["limits"]["findings"] = json!(1);
    run(root, &p, "green", &args, 0);
    verify(root, "green", "pass");
    p["results"].as_array_mut().unwrap().push(result("filter"));
    run(root, &p, "missing", &args[..2], 4);
    let missing = verify(root, "missing", "incomplete");
    assert!(missing["analyzers"][0]["findings"].is_null());
    assert_eq!(missing["steps"][3]["status"], "unfinished");
}

#[test]
fn native_checks_distinguish_preview_issues_and_tool_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = plan(vec![step("check")], vec![]);
    p["steps"][0]["limits"] = json!({"errors":0});
    for (status, code) in [
        ("clean", 1),
        ("planned", 4),
        ("issues_found", 1),
        ("tool_failed", 4),
    ] {
        let mut data = json!({"status":status,"exit_code":1,"check_name":"designer-config","provider_dispatched":true,
            "issues":[{"kind":"object","object":"Документ.Счёт","message":"Ошибка","severity":"ERROR","occurrences":[]}],
            "summary":{"errors":1,"warnings":0,"info":0,"unique_issues":1,"raw_messages":1},"duration_ms":2});
        if status == "clean" {
            data["exit_code"] = json!(0);
            data["issues"][0]["severity"] = json!("WARNING");
            data["summary"]["errors"] = json!(0);
            data["summary"]["warnings"] = json!(1);
            p["steps"][0]["limits"] = json!({"warnings":0,"errors":0});
        }
        fs::write(root.join("check.json"),json!({"command":"check","ok":status=="planned" || status=="clean","duration_ms":2,"warnings":[],"steps":[],"data":data}).to_string()).unwrap();
        run(root, &p, status, &["--cli", "r1/check=check.json"], code);
        let report = verify(root, status, if code == 1 { "fail" } else { "incomplete" });
        assert_eq!(report["findings"], u64::from(code == 1));
    }
}

#[test]
fn native_test_failures_are_quality_failures_and_links_require_a_site() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = plan(vec![step("unit")], vec![]);
    p["allure"] = json!(true);
    let args = ["--cli", "r1/unit=test.json"];
    let native = json!({"command":"test","duration_ms":11,"ok":false,"steps":[],"warnings":[],
        "data":{"error_kind":"test_failures","report":{
            "summary":{"total":1,"failed":1,"passed":0,"skipped":0,"errors":0},
            "suites":[{"cases":[{"name":"Итог","status":"FAILED","stack_trace":"sensitive-trace"}]}]}}});
    fs::write(root.join("test.json"), native.to_string()).unwrap();
    run(root, &p, "red", &args, 1);
    let data = verify(root, "red", "fail");
    assert_eq!(data["tests"], 1);
    assert_eq!(data["steps"][0]["cases"][0]["name"], "Итог");
    assert!(!data.to_string().contains("sensitive-trace"));
    assert!(data["allure"].is_null());
    fs::create_dir(root.join("allure")).unwrap();
    fs::write(root.join("allure/index.html"), "<title>Allure</title>").unwrap();
    fs::write(
        root.join("test.json"),
        r#"{"ok":true,"command":"test","duration_ms":0}"#,
    )
    .unwrap();
    run(root, &p, "broken", &args, 4);
    let partial = verify(root, "broken", "incomplete");
    assert_eq!(partial["allure"], "../allure/index.html");
    assert_eq!(partial["tests"], 0);
    assert!(read(root, "broken/summary.md").contains("[Allure](../allure/index.html)"));
}

#[test]
fn saved_report_does_not_wait_for_the_project_workspace_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(
        root.join("v8project.yaml"),
        "workPath: work\nformat: DESIGNER\nsource-set: []\n",
    )
    .unwrap();
    let _lock = support::hold_workspace_lock(&root.join("work"));
    let input = plan(vec![step("external")], vec![result("external")]);
    run(root, &input, "gate", &[], 0);
    verify(root, "gate", "pass");
}

#[test]
fn portable_partial_plan_rebuilds_and_rejects_tampering() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut check = step("lint");
    check["analyzer"] = json!("lint");
    check["source_set"] = json!("main");
    let mut outcome = result("lint");
    outcome["findings"] = json!([{"rule":"r","object":"Module.bsl","message":"unsafe C:\\private\\test","severity":"warning","line":1}]);
    outcome["attachments"] = json!(["private content"]);
    outcome["cases"] = json!([{"name":"test","status":"passed"}]);
    let mut p = plan(
        vec![check, step("test"), step("lost")],
        vec![
            outcome,
            json!({"run_id":"r1","step_id":"test","duration_ms":0,"status":"cancelled","reason":"token=invalid"}),
        ],
    );
    p["modules"] = json!([{"revision":"abc","source_set":"main","object":"Module.bsl","text":"module content"}]);
    run(root, &p, "report", &[], 4);
    let cmd = |args: &[&str]| {
        v8_runner_command()
            .current_dir(root)
            .arg("quality")
            .args(args)
            .arg("--json-message")
            .output()
            .unwrap()
    };
    let export = [
        "export",
        "--report",
        "report",
        "--out",
        "packet",
        "--kind",
        "diagnostics",
        "--attempt",
        "2",
    ];
    let mut site = export;
    site[6] = "site";
    assert!(!cmd(&site).status.success());
    let o = cmd(&export);
    assert!(o.status.success(), "{o:?}");
    let data: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(!cmd(&export).status.success());
    let mut with = export.to_vec();
    with[4] = "allowed";
    with.push("--include-sources");
    assert!(cmd(&with).status.success());
    assert!(read(root, "allowed/plan.json").contains("module content"));
    let packet = root.join("packet");
    assert!(packet.join("final-0.sarif").exists());
    for path in fs::read_dir(&packet).unwrap() {
        let text = fs::read_to_string(path.unwrap().path()).unwrap();
        for hidden in ["module content", "private", "token=invalid"] {
            assert!(!text.contains(hidden));
        }
    }
    fs::rename(packet, root.join("moved")).unwrap();
    let verify = [
        "verify",
        "--package",
        "moved",
        "--run-id",
        "r1",
        "--attempt",
        "2",
        "--revision",
        "abc",
    ];
    assert!(cmd(&verify).status.success());
    for i in [4, 6, 8] {
        let mut bad = verify;
        bad[i] = "3";
        assert!(!cmd(&bad).status.success());
    }
    let mut pinned = verify.to_vec();
    pinned.extend([
        "--manifest-sha256",
        data["data"]["manifest_sha256"].as_str().unwrap(),
    ]);
    assert!(cmd(&pinned).status.success());
    *pinned.last_mut().unwrap() = "bad";
    assert!(!cmd(&pinned).status.success());
    let rebuilt = cmd(&["report", "--plan", "moved/plan.json", "--out", "rebuilt"]);
    assert_eq!(rebuilt.status.code(), Some(4), "{rebuilt:?}");
    let r: Value = serde_json::from_str(&read(root, "rebuilt/report.json")).unwrap();
    assert_eq!(
        r["statuses"],
        json!({"completed":1,"cancelled":1,"unfinished":1})
    );
    let manifest_path = root.join("moved/manifest.json");
    let original = fs::read(&manifest_path).unwrap();
    for path in ["../other", "/tmp/other", "C:\\other"] {
        let mut altered: Value = serde_json::from_slice(&original).unwrap();
        altered["files"][0]["path"] = json!(path);
        fs::write(&manifest_path, altered.to_string()).unwrap();
        assert!(!cmd(&verify).status.success());
    }
    fs::write(&manifest_path, original).unwrap();
    let target = root.join("moved/extra");
    fs::write(&target, "").unwrap();
    assert!(!cmd(&verify).status.success());
    fs::remove_file(target).unwrap();
    let summary = root.join("moved/summary.json");
    let bytes = fs::read(&summary).unwrap();
    fs::write(&summary, vec![b'a'; bytes.len()]).unwrap();
    assert!(!cmd(&verify).status.success());
    fs::remove_file(&summary).unwrap();
    assert!(!cmd(&verify).status.success());
    #[cfg(unix)]
    {
        let outside = root.join("other");
        fs::write(&outside, bytes).unwrap();
        std::os::unix::fs::symlink(outside, summary).unwrap();
        assert!(!cmd(&verify).status.success());
    }
}

#[test]
fn saved_plan_preserves_analyzer_identity_and_source_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut p = plan(vec![], vec![]);
    for (id, set, count) in [
        ("tokenizer", "C:/a", 2),
        ("b", "C:/b", 1),
        ("c", "redacted-1", 0),
    ] {
        let mut s = step(id);
        s["analyzer"] = json!("lint");
        s["source_set"] = json!(set);
        p["steps"].as_array_mut().unwrap().push(s);
        let mut o = result(id);
        o["dependency"] = json!("password=EXAMPLE");
        o["findings"] = json!(vec![
            json!({"rule":"r","object":"C:/src/M.bsl","severity":"warning","message":"<path>/home/build/app</path>"});
            count
        ]);
        p["results"].as_array_mut().unwrap().push(o);
    }
    p["modules"] = json!([{"revision":"abc","source_set":"C:/a","object":"C:/src/M.bsl","text":"// Описание\nСумма = А / Б;\nCookie: session=EXAMPLE\n-----BEGIN RSA PRIVATE KEY-----\nEXAMPLE\n-----END RSA PRIVATE KEY-----\nВозврат Сумма;"}]);
    run(root, &p, "gate", &[], 0);
    let original = verify(root, "gate", "pass");
    // Presentation files are not the authoritative input.
    fs::remove_file(root.join("gate/report.json")).unwrap();
    let export = |out: &str| {
        v8_runner_command()
            .current_dir(root)
            .args([
                "quality",
                "export",
                "--report",
                "gate",
                "--attempt",
                "1",
                "--kind",
                "diagnostics",
                "--include-sources",
                "--out",
                out,
            ])
            .output()
            .unwrap()
    };
    let o = export("packet");
    assert!(o.status.success(), "{o:?}");
    let text = read(root, "packet/plan.json");
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        saved["modules"][0]["text"],
        "// Описание\nСумма = А / Б;\n[скрыто]\n[скрыто]\n[скрыто]\n[скрыто]\nВозврат Сумма;"
    );
    assert_eq!(
        saved["modules"][0]["source_set"],
        saved["steps"][0]["source_set"]
    );
    assert_eq!(
        saved["modules"][0]["object"],
        saved["results"][0]["findings"][0]["object"]
    );
    assert!(saved["modules"][0]["object"]
        .as_str()
        .unwrap()
        .ends_with(".bsl"));
    for hidden in ["EXAMPLE", "/home/build", "C:/"] {
        assert!(!text.contains(hidden));
    }
    for i in 0..3 {
        assert!(root.join(format!("packet/final-{i}.sarif")).is_file());
    }
    run(root, &saved, "rebuilt", &[], 0);
    let rebuilt = verify(root, "rebuilt", "pass");
    assert_eq!(rebuilt["findings"], 3);
    assert_eq!(rebuilt["analyzers"].as_array().unwrap().len(), 3);
    for key in ["findings", "statuses", "tests", "decision", "unavailable"] {
        assert_eq!(original[key], rebuilt[key]);
    }
    let mut local: Value = serde_json::from_str(&read(root, "gate/results.json")).unwrap();
    local["summary"]["findings"] = json!(1);
    fs::write(root.join("gate/results.json"), local.to_string()).unwrap();
    assert!(!export("bad").status.success());
    local["summary"]["findings"] = json!(3);
    local["schema_version"] = json!(999);
    fs::write(root.join("gate/results.json"), local.to_string()).unwrap();
    assert!(!export("unknown").status.success());
}
