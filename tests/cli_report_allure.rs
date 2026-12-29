use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn read(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn run(dir: &Path, out: &str, history: Option<&str>, success: bool) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
    command.current_dir(dir).args([
        "report",
        "allure",
        "--results",
        "results",
        "--out",
        out,
        "--json-message",
    ]);
    if dir.join("plan.json").exists() {
        command.args(["--plan", "plan.json"]);
    }
    if let Some(h) = history {
        command.args(["--history", h]);
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["command"], "report allure");
    assert_eq!(data["ok"], success);
    data
}

fn plan(dir: &Path, tests: u64) {
    let input = json!({"run_id":"r","profile":"ci","duration_ms":20,"started_at":"2026-12-01T00:00:00Z",
        "steps":[{"id":"report-allure","name":"Unit","group":"CI","required":true}],
        "results":[{"step_id":"report-allure","run_id":"r","duration_ms":20,"status":"completed","metrics":{"tests":tests}}]});
    fs::write(dir.join("plan.json"), input.to_string()).unwrap();
}

#[test]
fn empty_plan_and_missing_required_results_are_distinct() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    plan(dir, 0);
    assert_eq!(run(dir, "empty", None, true)["data"]["status"], "skipped");
    assert_eq!(read(dir.join("empty/plan.json"))["allure"], false);
    assert!(!dir.join("empty/allure").exists());
    fs::write(
        dir.join("manifest.json"),
        json!({"kind":"site","run_id":"r","files":[{"path":"allure-results/x-result.json"}]})
            .to_string(),
    )
    .unwrap();
    run(dir, "missing-batch", None, false);
    assert_eq!(
        read(dir.join("missing-batch/plan.json"))["results"][1]["status"],
        "unfinished"
    );
    fs::remove_file(dir.join("manifest.json")).unwrap();
    plan(dir, 1);
    run(dir, "missing", None, false);
    let failed = read(dir.join("missing/plan.json"));
    assert_eq!(failed["allure"], false);
    assert_eq!(failed["steps"][1]["required"], true);
    assert_eq!(failed["steps"][1]["id"], "report-allure-2");
    assert_eq!(failed["results"][1]["status"], "unfinished");
    assert_eq!(
        failed["results"][0],
        read(dir.join("plan.json"))["results"][0]
    );
    assert!(!dir.join("missing/allure").exists());
    run(dir, "empty", None, false);
    assert_eq!(
        read(dir.join("empty/plan.json"))["steps"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn rejects_broken_inputs_without_publishing() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir(dir.join("results")).unwrap();
    fs::write(dir.join("outside"), "private").unwrap();
    for source in ["../outside", "missing.txt"] {
        fs::write(
            dir.join("results/a-result.json"),
            json!({"name":"x","steps":[{"attachments":[{"source":source}]}]}).to_string(),
        )
        .unwrap();
        run(dir, "out", None, false);
        assert!(!dir.join("out").exists());
    }
    fs::write(dir.join("results/a-result.json"), r#"{"name":"x"}"#).unwrap();
    fs::write(dir.join("history.json"), "{").unwrap();
    run(dir, "out", Some("."), false);
    assert_eq!(fs::read_to_string(dir.join("history.json")).unwrap(), "{");
    assert!(!dir.join("out").exists());
}

#[test]
#[ignore = "requires Allure 2 and Java on PATH"]
fn real_allure_keeps_retries_steps_attachments_and_history() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let results = dir.join("results");
    fs::create_dir(&results).unwrap();
    fs::write(results.join("log.txt"), "proof").unwrap();
    for (i, status) in ["failed", "passed"].iter().enumerate() {
        let result = json!({"uuid":format!("u{i}"),"historyId":"stable","testCaseId":"case",
            "name":"Покупка","status":status,"start":1000+i*1000,"stop":1500+i*1000,
            "steps":[{"name":"Открыть","status":status,"attachments":[{"source":"log.txt","name":"Чек","type":"text/plain"}]}]});
        fs::write(results.join(format!("{i}-result.json")), result.to_string()).unwrap();
    }
    for (i, out) in ["one", "two", "three"].iter().enumerate() {
        if i == 1 {
            plan(dir, 1);
        }
        let history = [None, Some("one/allure/history"), Some("two/allure/history")][i];
        assert_eq!(run(dir, out, history, true)["data"]["status"], "generated");
        let site = dir.join(out).join("allure");
        assert_eq!(
            read(site.join("history/history.json"))["stable"]["items"]
                .as_array()
                .unwrap()
                .len(),
            i + 1
        );
        assert_eq!(
            read(site.join("history/retry-trend.json"))[0]["data"]["retry"],
            1
        );
    }
    // A malformed nested time can make the generator silently restart every counter.
    let mut broken = read(dir.join("three/allure/history/history.json"));
    broken["stable"]["items"][0]["time"] = json!("bad");
    fs::create_dir(dir.join("broken")).unwrap();
    // No overlap with this launch. Losing an earlier test must still prevent publication.
    broken["earlier"] = broken.as_object_mut().unwrap().remove("stable").unwrap();
    fs::write(dir.join("broken/history.json"), broken.to_string()).unwrap();
    let error = run(dir, "restart", Some("broken"), false);
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("history"));
    assert!(!dir.join("restart/allure").exists());
    assert!(!results.join("history").exists());
    assert_eq!(read(dir.join("three/plan.json"))["allure"], true);
    let site = dir.join("moved");
    fs::rename(dir.join("three/allure"), &site).unwrap();
    let case = fs::read_dir(site.join("data/test-cases"))
        .unwrap()
        .map(|e| read(e.unwrap().path()))
        .find(|c| c["status"] == "passed")
        .unwrap();
    assert_eq!(case["historyId"], "stable");
    assert_eq!(case["name"], "Покупка");
    assert_eq!(case["retriesCount"], 1);
    let step = &case["testStage"]["steps"][0];
    assert_eq!(step["name"], "Открыть");
    assert_eq!(
        fs::read_to_string(
            site.join("data/attachments")
                .join(step["attachments"][0]["source"].as_str().unwrap())
        )
        .unwrap(),
        "proof"
    );
}

// The site package removes parameters. Only historyId distinguishes platform versions.
fn platform_results(dir: &Path) {
    fs::create_dir(dir.join("results")).unwrap();
    for (i, (version, status)) in [("8.3", "failed"), ("8.5", "passed")]
        .into_iter()
        .enumerate()
    {
        let row = json!({"uuid":format!("u{i}"),"name":"Покупка","fullName":"Suite.Покупка",
            "testCaseId":"case","historyId":format!("version-{version}"),
            "status":status,"start":1000+i*1000,"stop":1500+i*1000});
        fs::write(
            dir.join(format!("results/{i}-result.json")),
            row.to_string(),
        )
        .unwrap();
    }
    plan(dir, 2);
}

#[test]
fn damaged_history_cannot_replace_a_successful_run() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    platform_results(dir);
    let mut previous = json!({});
    for id in ["version-8.3", "version-8.5"] {
        previous[id] = json!({"statistic":{"passed":1,"failed":0,"skipped":0,"broken":0,"unknown":0,"total":1},
            "items":[{"uid":"previous","status":"passed","time":{"start":1,"stop":2,"duration":1}}]});
    }
    previous["version-8.5"]["items"] = json!("bad");
    fs::write(dir.join("history.json"), previous.to_string()).unwrap();
    let result = run(dir, "out", Some("."), false);
    assert!(result["error"]["message"]
        .as_str()
        .unwrap()
        .contains("history"));
    assert_eq!(read(dir.join("history.json")), previous);
    assert!(!dir.join("out/allure").exists());
    let failed = read(dir.join("out/plan.json"));
    assert_eq!(failed["allure"], false);
    assert_eq!(failed["results"][1]["status"], "unfinished");
    assert!(failed["results"][1]["reason"]
        .as_str()
        .unwrap()
        .contains("history"));
}

#[test]
#[ignore = "requires Allure 2 and Java on PATH"]
fn platform_versions_remain_distinct_without_parameters() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    platform_results(dir);
    let result = run(dir, "out", None, true);
    assert_eq!(result["warnings"], json!([]));
    let site = dir.join("out/allure");
    let stats = &read(site.join("widgets/summary.json"))["statistic"];
    assert_eq!(stats["total"], 2);
    assert_eq!(stats["failed"], 1);
    assert_eq!(stats["passed"], 1);
    let history = read(site.join("history/history.json"));
    assert_eq!(history["version-8.3"]["items"][0]["status"], "failed");
    assert_eq!(history["version-8.5"]["items"][0]["status"], "passed");
    assert_eq!(
        read(site.join("history/retry-trend.json"))[0]["data"]["retry"],
        0
    );
}

#[test]
#[ignore = "requires Allure 2 and Java on PATH"]
fn native_results_without_history_id_warn_once() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir(dir.join("results")).unwrap();
    for i in 0..2 {
        let row = json!({"uuid":format!("native-{i}"),"name":"native","testCaseId":"case","status":"passed"});
        fs::write(
            dir.join(format!("results/{i}-result.json")),
            row.to_string(),
        )
        .unwrap();
    }
    let result = run(dir, "out", None, true);
    assert_eq!(result["data"]["status"], "generated");
    let warnings = result["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].as_str().unwrap().contains("historyId"));
    assert!(dir.join("out/allure/index.html").is_file());
    let text = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .current_dir(dir)
        .args([
            "report",
            "allure",
            "--results",
            "results",
            "--out",
            "text",
            "--no-color",
        ])
        .output()
        .unwrap();
    assert!(text.status.success(), "{text:?}");
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("historyId")
            || String::from_utf8_lossy(&text.stderr).contains("historyId")
    );
}
