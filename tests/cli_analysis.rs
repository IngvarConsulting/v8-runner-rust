//! End-to-end checks with no infobase or installed analyzers.
mod support;
use assert_cmd::assert::OutputAssertExt;
use serde_json::{json, Value};
use std::{fs, path::Path};
use support::v8_runner_command;

fn report(root: &Path, findings: Value) {
    let doc =
        json!({"version":"2.1.0","runs":[{"tool":{"driver":{"name":"check"}},"results":findings}]});
    fs::write(root.join("raw.sarif"), doc.to_string()).unwrap();
}
fn read(root: &Path, file: &str) -> Value {
    serde_json::from_slice(&fs::read(root.join(file)).unwrap()).unwrap()
}

#[test]
fn streaming_keeps_complete_inputs_only_and_preserves_the_wire_format() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("main")).unwrap();
    fs::write(root.join("v8project.yaml"), "workPath: work\nformat: DESIGNER\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\n").unwrap();
    let mut first = check_run(Some("main"), "main/missing.bsl");
    first["properties"]["extra"] = json!({"vendor": [1, true, "кириллица"]});
    let mut second = check_run(None, "");
    second["results"] = json!([]);
    let valid = json!({"version":"2.1.0","runs":[first, second]});
    let expected = serde_json::to_vec_pretty(&valid).unwrap();
    fs::write(root.join("valid.sarif"), &expected).unwrap();
    let mut broken = valid.clone();
    broken["runs"][1]["results"] = json!([{"message":false}]);
    fs::write(root.join("broken.sarif"), broken.to_string()).unwrap();
    broken["runs"][1].as_object_mut().unwrap().remove("results");
    fs::write(root.join("missing.sarif"), broken.to_string()).unwrap();
    for (out, files) in [
        ("missing", vec!["missing.sarif"]),
        ("mixed", vec!["valid.sarif", "broken.sarif"]),
        ("empty", vec!["broken.sarif"]),
    ] {
        let mut cmd = v8_runner_command();
        cmd.current_dir(root)
            .args(["analysis", "filter", "--out", out]);
        for file in files {
            cmd.args(["--input", file]);
        }
        cmd.assert().failure();
        let dir = root.join(out);
        let summary = read(&dir, "summary.json");
        assert_eq!(summary["failed"], true);
        let mixed = out == "mixed";
        let rejected = summary["reports"].as_array().unwrap().last().unwrap();
        assert_eq!(
            rejected["error_targets"],
            json!([
                {"analyzer":"v8-runner check","source_set":"main"},
                {"analyzer":"v8-runner check","source_set":null}
            ])
        );
        assert_eq!(summary["sets"].get("main").is_some(), mixed);
        if mixed {
            assert_eq!(summary["sets"]["main"]["original"], 1);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |name: &str| fs::metadata(dir.join(name)).unwrap().permissions().mode();
            assert_eq!(mode("filtered.sarif"), mode("summary.json"));
        }
        let bytes = fs::read(dir.join("filtered.sarif")).unwrap();
        if mixed {
            assert_eq!(bytes, expected);
        } else {
            assert_eq!(
                bytes,
                serde_json::to_vec_pretty(&json!({"version":"2.1.0","runs":[]})).unwrap()
            );
        }
    }
}

#[test]
fn late_error_restores_audit_and_allows_the_next_report() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    fs::write(root.join("v8project.yaml"),"workPath: work\nformat: DESIGNER\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\n  - {name: ext, type: EXTENSION, path: ext}\ntools:\n  analysis:\n    exclude-locked: true\n    exclusions: [{id: exact, analyzer: 'v8-runner check', code: designer-config, text: exact, source-set: main, reason: accepted}]\n").unwrap();
    let mut locked = check_run(Some("main"), "main/CommonModules/Locked/Ext/Module.bsl");
    let mut exact = locked["results"][0].clone();
    exact["message"]["text"] = json!("exact");
    locked["results"].as_array_mut().unwrap().push(exact);
    let valid = json!({"version":"2.1.0","runs":[locked]});
    fs::write(root.join("valid.sarif"), valid.to_string()).unwrap();
    let mut large = check_run(None, "");
    large["results"][0]["message"]["text"] = json!("x".repeat(65536));
    let broken = json!({"version":"2.1.0","runs":[
        locked, large, check_run(Some("ext"),"ext/missing.bsl"), locked,
        {"tool":{"driver":{"name":"broken"}},"results":[{"message":false}]}
    ]});
    fs::write(root.join("broken.sarif"), broken.to_string()).unwrap();
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "valid.sarif",
            "--input",
            "broken.sarif",
            "--input",
            "valid.sarif",
            "--out",
            "out",
        ])
        .assert()
        .failure();
    let mut kept = locked;
    kept["results"] = json!([]);
    let expected = json!({"version":"2.1.0","runs":[kept,kept]});
    assert_eq!(
        fs::read(root.join("out/filtered.sarif")).unwrap(),
        serde_json::to_vec_pretty(&expected).unwrap()
    );
    let summary = read(root, "out/summary.json");
    assert_eq!(summary["reports"][1]["error"], "invalid results");
    let reports = &summary["reports"];
    assert_eq!(reports[1]["runs"], json!([]));
    assert_eq!(
        reports[1]["error_targets"][2],
        json!({"analyzer":"v8-runner check","source_set":"ext"})
    );
    assert_eq!(
        reports[2]["runs"],
        json!([{"analyzer":"v8-runner check","source_set":"main","execution_successful":true,"run":0,"filtered_run":1,"original":2,"remaining":0,"unresolved":0,"project_excluded":1,"support_excluded":1}])
    );
    let sets = &summary["sets"];
    assert!(sets.get("").is_none());
    assert!(sets.get("ext").is_none());
    let main = &sets["main"];
    assert_eq!(main["original"], 4);
    assert_eq!(main["project_excluded"], 2);
    assert_eq!(main["support_excluded"], 2);
    assert_eq!(main["reasons"]["locked"], 2);
    assert_eq!(main["audit"][3]["id"], "exact");
    assert_eq!(main["excluded"], 4);
    assert_eq!(main["audit"].as_array().unwrap().len(), 4);
    assert_eq!(main["audit"][0]["report"], 0);
    assert_eq!(main["audit"][2]["report"], 2);
    assert_eq!(main["audit"][3]["index"], 3);
}

fn write_source_sets(root: &Path) {
    let id = "00000000-0000-4000-8000-000000000001";
    for dir in ["main", "ext"] {
        let set = root.join(dir);
        fs::create_dir_all(set.join("Ext")).unwrap();
        fs::write(
            set.join("Configuration.xml"),
            format!("<MetaDataObject><Configuration uuid='{id}'/></MetaDataObject>"),
        )
        .unwrap();
        let mut records = format!("1,0,{id},{id}");
        for (i, name) in ["Locked", "Editable", "HooksApi", "Own", "Removed"]
            .iter()
            .enumerate()
        {
            let uid = format!("00000000-0000-4000-8000-00000000000{}", i + 2);
            let path = set.join("CommonModules").join(name);
            fs::create_dir_all(path.join("Ext")).unwrap();
            fs::write(path.join("Ext/Module.bsl"), "").unwrap();
            fs::write(
                path.with_extension("xml"),
                format!("<MetaDataObject><CommonModule uuid='{uid}'/></MetaDataObject>"),
            )
            .unwrap();
            if *name != "Own" {
                let mode = match *name {
                    "Removed" => 0,
                    "Editable" => 1,
                    _ => 2,
                };
                records.push_str(&format!(",{mode},0,{uid},{uid}"));
            }
        }
        if dir == "main" {
            fs::write(
                set.join("Ext/ParentConfigurations.bin"),
                format!("{{6,0,1,{id},0,{id},\"1\",\"A,B\",\"C\",5,{records},0,1,0}}"),
            )
            .unwrap();
        }
    }
}

fn check_run(set: Option<&str>, path: &str) -> Value {
    json!({
        "tool":{"driver":{"name":"v8-runner check"}},
        "properties":{"v8SourceSet":set,"status":"issues_found"},
        "invocations":[{"executionSuccessful":true}],
        "results":[{
            "ruleId":"designer-config","message":{"text":"Ошибка"},
            "properties":{"source_set":set,"occurrences":[{"context":null,"count":2}]},
            "locations":[{"physicalLocation":{"artifactLocation":{"uri":path},"region":{"startLine":2}}}]
        }]
    })
}

#[test]
fn check_report_routes_each_run_without_losing_unassigned_findings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    fs::write(root.join("v8project.yaml"),"workPath: work\nformat: DESIGNER\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\n  - {name: ext, type: EXTENSION, path: ext}\ntools:\n  analysis:\n    exclude-locked: true\n").unwrap();
    let mut unknown = check_run(None, "main/CommonModules/Locked/Ext/Module.bsl");
    unknown["results"][0]
        .as_object_mut()
        .unwrap()
        .remove("locations");
    let runs = json!([
        check_run(Some("ext"), "ext/CommonModules/Locked/Ext/Module.bsl"),
        unknown,
        check_run(Some("main"), "main/CommonModules/Locked/Ext/Module.bsl"),
        check_run(Some("main"), "main/CommonModules/Editable/Ext/Module.bsl")
    ]);
    let original = json!({"version":"2.1.0","runs":runs});
    fs::write(root.join("check.sarif"), original.to_string()).unwrap();
    let filter = |input: &str, out: &str| {
        v8_runner_command()
            .current_dir(root)
            .args(["analysis", "filter", "--input", input, "--out", out])
            .assert()
    };
    filter("check.sarif", "out").success();
    assert_eq!(read(root, "check.sarif"), original);
    let output = read(root, "out/filtered.sarif");
    let mut expected = runs.clone();
    expected[2]["results"] = json!([]);
    assert_eq!(output["runs"], expected);
    let summary = read(root, "out/summary.json");
    let sets = &summary["sets"];
    assert_eq!(sets["main"]["original"], 2);
    assert_eq!(sets["main"]["excluded"], 1);
    assert_eq!(sets["main"]["remaining"], 1);
    assert_eq!(sets["main"]["audit"][0]["report"], 0);
    assert_eq!(sets["ext"]["remaining"], 1);
    assert_eq!(sets[""]["unresolved"], 1);
    filter("main=check.sarif", "strict").failure();
    assert_eq!(read(root, "strict/filtered.sarif")["runs"], json!([]));
    let mixed = json!({"version":"2.1.0","runs":[runs[1],runs[3]]});
    fs::write(root.join("mixed.sarif"), mixed.to_string()).unwrap();
    filter("main=mixed.sarif", "mixed").success();
    assert_eq!(read(root, "mixed/filtered.sarif"), mixed);
    assert_eq!(
        read(root, "mixed/summary.json")["sets"][""]["unresolved"],
        1
    );
    let mut empty = check_run(None, "");
    empty["results"] = json!([]);
    for (out, success) in [("clean", true), ("failed", false)] {
        empty["invocations"][0]["executionSuccessful"] = json!(success);
        let doc = json!({"version":"2.1.0","runs":[empty]});
        fs::write(root.join("empty.sarif"), doc.to_string()).unwrap();
        let result = filter("empty.sarif", out);
        if success {
            result.success();
        } else {
            result.failure();
        }
        assert_eq!(read(root, &format!("{out}/filtered.sarif")), doc);
        assert_eq!(
            read(root, &format!("{out}/summary.json"))["failed"],
            !success
        );
    }
}

#[test]
fn check_uris_start_at_the_project_and_stay_in_the_reported_set() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    fs::write(root.join("v8project.yaml"),"workPath: work\nformat: DESIGNER\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\ntools:\n  analysis:\n    exclude-locked: true\n").unwrap();
    let mut runs = vec![
        check_run(Some("main"), "main/CommonModules/%4Cocked/Ext/Module.bsl"),
        check_run(Some("main"), "ext/CommonModules/Locked/Ext/Module.bsl"),
        check_run(Some("main"), "CommonModules/Locked/Ext/Module.bsl"),
        check_run(
            Some("main"),
            "main/%2e%2e/main/CommonModules/Locked/Ext/Module.bsl",
        ),
    ];
    let mut analyzer = runs[2].clone();
    analyzer["tool"]["driver"]["name"] = json!("BSL Analyzer");
    runs.push(analyzer);
    fs::write(
        root.join("check.sarif"),
        json!({"version":"2.1.0","runs":runs}).to_string(),
    )
    .unwrap();
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "main=check.sarif",
            "--out",
            "out",
        ])
        .assert()
        .success();
    let output = read(root, "out/filtered.sarif");
    let filtered = output["runs"].as_array().unwrap();
    assert_eq!(filtered.len(), 5);
    assert_eq!(filtered[0]["results"], json!([]));
    assert_eq!(filtered[1..4], runs[1..4]);
    assert_eq!(filtered[4]["results"], json!([]));
    let summary = read(root, "out/summary.json");
    assert_eq!(summary["sets"]["main"]["excluded"], 2);
    assert_eq!(summary["sets"]["main"]["unresolved"], 3);
}

#[test]
fn analysis_filters_only_unambiguous_modules_in_the_selected_set() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let config="workPath: work\nformat: DESIGNER\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\n  - {name: ext, type: EXTENSION, path: ext}\ntools:\n  analysis:\n    exclude-locked: true\n    keep-common: ['*API']\n";
    fs::write(root.join("v8project.yaml"), config).unwrap();
    write_source_sets(root);
    let place = |name: &str| json!({"physicalLocation":{"artifactLocation":{"uri":format!("CommonModules/{name}/Ext/Module.bsl")}}});
    let mut results: Vec<_> = ["Locked", "Editable", "HooksApi", "Own", "Removed", "Absent"]
        .iter()
        .map(|n| json!({"message":{"text":n},"locations":[place(n)]}))
        .collect();
    results
        .push(json!({"message":{"text":"mixed"},"locations":[place("Locked"),place("Editable")]}));
    results.push(json!({"message":{"text":"BSP"},"relatedLocations":[place("Locked")]}));
    results.push(json!({"message":{"text":"unknown"},"locations":[place("Locked")],"relatedLocations":[place("Absent")]}));
    results.push(json!({"ruleId":"R","message":{"text":"Locked"},"locations":[place("Locked")],"properties":{"v8SourceSet":"unknown"}}));
    report(root, json!(results));
    let original = fs::read(root.join("raw.sarif")).unwrap();
    for out in ["first", "again", "both"] {
        if out == "both" {
            fs::write(
                root.join("v8project.yaml"),
                format!("{config}    exclude-editable: true\n"),
            )
            .unwrap();
        }
        v8_runner_command()
            .current_dir(root)
            .args([
                "analysis",
                "filter",
                "--input",
                "main=raw.sarif",
                "--input",
                "ext=raw.sarif",
                "--out",
                out,
            ])
            .assert()
            .success();
        let summary = read(root, &format!("{out}/summary.json"));
        let main = &summary["sets"]["main"];
        assert_eq!(main["original"], 10);
        assert_eq!(main["excluded"], if out == "both" { 3 } else { 1 });
        assert_eq!(main["remaining"], if out == "both" { 7 } else { 9 });
        assert_eq!(main["unresolved"], 4);
        assert_eq!(summary["sets"]["ext"]["remaining"], 10);
        assert_eq!(main["audit"][0]["reason"], "locked");
        assert_eq!(
            read(root, &format!("{out}/filtered.sarif"))["runs"][1]["properties"]["v8SourceSet"],
            "ext"
        );
    }
    assert_eq!(
        read(root, "first/filtered.sarif"),
        read(root, "again/filtered.sarif")
    );
    assert_eq!(original, fs::read(root.join("raw.sarif")).unwrap());
    fs::write(root.join("v8project.yaml"),format!("{config}    exclusions: [{{id: a, analyzer: check, code: R, text: Locked, source-set: main, reason: why}}]\n")).unwrap();
    let mut doc = read(root, "raw.sarif");
    doc["runs"][0]["results"][0]["ruleId"] = json!("R");
    fs::write(root.join("other.sarif"), doc.to_string()).unwrap();
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "main=other.sarif",
            "--out",
            "project",
        ])
        .assert()
        .success();
    let stats = &read(root, "project/summary.json")["sets"]["main"];
    assert_eq!(stats["project_excluded"], 1);
    assert_eq!(stats["support_excluded"], 0);
    assert_eq!(stats["remaining"], 9);
}

#[test]
fn analysis_retains_success_when_another_input_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("main")).unwrap();
    fs::write(root.join("v8project.yaml"),"workPath: work\nformat: DESIGNER\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\n").unwrap();
    report(root, json!([{"message":{"text":"unresolved"}}]));
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "main=missing",
            "--input",
            "main=raw.sarif",
            "--out",
            "out",
        ])
        .assert()
        .failure();
    assert_eq!(read(root, "out/summary.json")["failed"], true);
    assert_eq!(
        read(root, "out/filtered.sarif")["runs"][0]["results"][0]["message"]["text"],
        "unresolved"
    );
}

#[test]
fn edt_support_requires_the_configuration_uuid_and_preserves_failed_invocations() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("main/DT-INF")).unwrap();
    fs::write(
        root.join("main/DT-INF/PROJECT.PMF"),
        "Manifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("main/src/Configuration")).unwrap();
    fs::create_dir_all(root.join("main/src/CommonModules/Api")).unwrap();
    fs::write(root.join("main/.project"),"<projectDescription><name>main</name><natures><nature>com._1c.g5.v8.dt.core.V8ConfigurationNature</nature></natures></projectDescription>").unwrap();
    fs::write(root.join("v8project.yaml"),"workPath: work\nformat: EDT\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\ntools:\n  analysis: {exclude-locked: true}\n").unwrap();
    let id = "00000000-0000-4000-8000-000000000001";
    let module = "00000000-0000-4000-8000-000000000002";
    fs::write(
        root.join("main/src/CommonModules/Api/Api.mdo"),
        format!("<CommonModule uuid='{module}'/>"),
    )
    .unwrap();
    fs::write(root.join("main/src/CommonModules/Api/Module.bsl"), "").unwrap();
    fs::write(root.join("main/src/Configuration/Configuration.distr"),format!("<DistributionSupport><parentConfigurationInfos><items userId='{id}'/><items userId='{module}'/></parentConfigurationInfos></DistributionSupport>")).unwrap();
    report(
        root,
        json!([{"message":{"text":"test"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":"src/CommonModules/Api/Module.bsl"}}}]}]),
    );
    let mut doc = read(root, "raw.sarif");
    doc["runs"][0]["invocations"] = json!([{"executionSuccessful":false}]);
    fs::write(root.join("raw.sarif"), doc.to_string()).unwrap();
    for (out, owner, remaining) in [
        ("same", id, 0),
        ("foreign", "00000000-0000-4000-8000-000000000003", 1),
    ] {
        fs::write(
            root.join("main/src/Configuration/Configuration.mdo"),
            format!("<Configuration uuid='{owner}'/>"),
        )
        .unwrap();
        v8_runner_command()
            .current_dir(root)
            .args([
                "analysis",
                "filter",
                "--input",
                "main=raw.sarif",
                "--out",
                out,
            ])
            .assert()
            .failure();
        let summary = read(root, &format!("{out}/summary.json"));
        assert_eq!(summary["failed"], true);
        assert_eq!(summary["sets"]["main"]["remaining"], remaining);
    }
}

fn project(root: &Path, rules: &str) {
    fs::write(root.join("v8project.yaml"), format!("workPath: work\nformat: DESIGNER\nsource-set:\n  - {{name: main, type: CONFIGURATION, path: main}}\n  - {{name: ext, type: EXTENSION, path: ext}}\ntools:\n  analysis:\n    exclusions: {rules}\n")).unwrap();
}

#[test]
fn explicit_input_does_not_assign_unscoped_check_findings_to_a_project_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    project(root, "[{id: main-only, analyzer: 'v8-runner check', code: designer-config, text: Ошибка, source-set: main, reason: accepted}]");
    let path = "main/CommonModules/Locked/Ext/Module.bsl";
    let unknown = check_run(None, path);
    let known = check_run(Some("main"), path);
    let doc = json!({"version":"2.1.0","runs":[unknown, known]});
    fs::write(root.join("check.sarif"), doc.to_string()).unwrap();

    for (input, out) in [
        ("main=check.sarif", "first"),
        ("first/filtered.sarif", "again"),
    ] {
        v8_runner_command()
            .current_dir(root)
            .args(["analysis", "filter", "--input", input, "--out", out])
            .assert()
            .success();
        let runs = &read(root, &format!("{out}/filtered.sarif"))["runs"];
        assert_eq!(runs[0], unknown);
        assert_eq!(runs[1]["results"], json!([]));
        let sets = &read(root, &format!("{out}/summary.json"))["sets"];
        assert_eq!(sets[""]["remaining"], 1);
        assert_eq!(sets[""]["unresolved"], 1);
        assert_eq!(sets[""]["excluded"], 0);
        assert_eq!(sets[""]["audit"], json!([]));
        if out == "first" {
            assert_eq!(sets["main"]["project_excluded"], 1);
            assert_eq!(sets["main"]["audit"][0]["run"], 1);
        }
    }
    assert_eq!(read(root, "check.sarif"), doc);
}

#[test]
fn project_exclusions_match_exactly_and_replay_originals() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["main", "ext"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    let guid = "00000000-0000-4000-8000-000000000001";
    let mut runs = vec![];
    let mut rules = vec![];
    for driver in [
        "BSL Language Server",
        "BSL Analyzer",
        "ПроверкаВнедренияБСП",
        "CheckConfig",
    ] {
        rules.push(json!({"id":driver,"source-set":"main","analyzer":driver,"code":"R","text":"Текст","reason":"Принято"}));
        let mut finding = json!({"message":{"text":"Текст"},"ruleId":"R"});
        if driver == "ПроверкаВнедренияБСП" {
            finding = json!({"message":{"text":"Текст"},"properties":{"check":"R"}});
        }
        runs.push(json!({"tool":{"driver":{"name":driver}},"results":[finding]}));
    }
    runs[3]["results"][0]["guid"] = json!(guid);
    let line = json!({"message":{"text":"X();"},"properties":{"v8CodeFor":guid}});
    runs[3]["results"].as_array_mut().unwrap().extend([
        line.clone(),
        json!({"message":{"text":"X();"}}),
        json!({"ruleId":"R","message":{"text":"Текст "}}),
        json!({"ruleId":"Z","message":{"text":"Текст"}}),
        json!({"ruleId":"R","message":{"text":"Текст"},"properties":{"v8SourceSet":"unknown"}}),
        json!({"message":{"text":"Текст"}}),
        json!({"message":{"text":"Текст"},"properties":{"check":"R"}}),
    ]);
    runs.push(json!({"tool":{"driver":{"name":"Other"}},"results":[{"ruleId":"R","message":{"text":"Текст"}}]}));
    runs.push(json!({"tool":{"driver":{"name":"CheckConfig"}},"results":[line,{"guid":guid,"ruleId":"R","message":{"text":"Текст"}},{"guid":guid,"message":{"text":"other"}}]}));
    let original = json!({"version":"2.1.0","runs":runs}).to_string();
    fs::write(root.join("raw.sarif"), &original).unwrap();
    for (out, policy) in [("filtered", json!(rules)), ("again", json!([]))] {
        project(root, &policy.to_string());
        v8_runner_command()
            .current_dir(root)
            .args([
                "analysis",
                "filter",
                "--input",
                "main=raw.sarif",
                "--input",
                "ext=raw.sarif",
                "--out",
                out,
            ])
            .assert()
            .success();
    }
    let summary = read(root, "filtered/summary.json");
    let main = &summary["sets"]["main"];
    assert_eq!(main["original"], 15);
    assert_eq!(main["project_excluded"], 6);
    assert_eq!(main["support_excluded"], 0);
    assert_eq!(main["remaining"], 9);
    assert_eq!(main["audit"][4]["id"], "CheckConfig");
    assert_eq!(main["audit"][4]["reason"], "Принято");
    assert_eq!(main["audit"][4]["run"], 3);
    assert_eq!(main["audit"][4]["result"], 1);
    assert_eq!(summary["sets"]["ext"]["remaining"], 15);
    let filtered = read(root, "filtered/filtered.sarif");
    assert_eq!(
        filtered["runs"][3]["results"],
        json!(&runs[3]["results"].as_array().unwrap()[2..])
    );
    assert_eq!(filtered["runs"][5]["results"][0], line);
    assert_eq!(
        read(root, "again/summary.json")["sets"]["main"]["remaining"],
        15
    );
    assert_eq!(
        fs::read_to_string(root.join("raw.sarif")).unwrap(),
        original
    );
}

#[test]
fn invalid_project_exclusions_fail_before_output() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["main", "ext"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    report(root, json!([]));
    let rule = "{id: a, analyzer: check, code: R, text: x, source-set: main, reason: why}";
    for (rules, detail) in [
        (format!("{rule}, {rule}"), "duplicate id"),
        (rule.replace("code: R, ", ""), "code"),
        (rule.replace("why", "''"), "reason"),
        (rule.replace("why", "why, extra: true"), "extra"),
        (rule.replace("main", "missing"), "unknown source-set"),
    ] {
        project(root, &format!("[{rules}]"));
        let output = v8_runner_command()
            .current_dir(root)
            .args([
                "analysis",
                "filter",
                "--input",
                "main=raw.sarif",
                "--out",
                "out",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stderr),
                String::from_utf8_lossy(&output.stdout)
            )
            .contains(detail),
            "{output:?}"
        );
        assert!(!root.join("out").exists());
    }
}

#[test]
fn project_exclusions_cannot_hide_failed_invocations_or_malformed_reports() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for dir in ["main", "ext"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    project(
        root,
        "[{id: a, analyzer: check, code: R, text: x, source-set: main, reason: why}]",
    );
    report(root, json!([{"ruleId":"R","message":{"text":"x"}}]));
    let mut doc = read(root, "raw.sarif");
    doc["runs"][0]["invocations"] = json!([{"executionSuccessful":false}]);
    fs::write(root.join("failed.sarif"), doc.to_string()).unwrap();
    fs::write(root.join("broken.sarif"), "{").unwrap();
    for (out, inputs) in [
        ("invocation", vec!["main=failed.sarif"]),
        ("parse", vec!["main=raw.sarif", "main=broken.sarif"]),
    ] {
        let mut command = v8_runner_command();
        command
            .current_dir(root)
            .args(["analysis", "filter", "--out", out]);
        for input in inputs {
            command.args(["--input", input]);
        }
        command.assert().code(3);
        let summary = read(root, &format!("{out}/summary.json"));
        assert_eq!(summary["failed"], true);
        assert_eq!(summary["sets"]["main"]["project_excluded"], 1);
        assert_eq!(summary["sets"]["main"]["remaining"], 0);
        assert!(summary["reports"].as_array().unwrap().last().unwrap()["error"].is_string());
        assert_eq!(
            read(root, &format!("{out}/filtered.sarif"))["runs"][0]["results"],
            json!([])
        );
    }
}

#[test]
fn conflicting_check_result_scope_prevents_both_exclusions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    project(root, "[{id: exact, analyzer: 'v8-runner check', code: designer-config, text: Ошибка, source-set: main, reason: accepted}]");
    let config = root.join("v8project.yaml");
    fs::write(
        &config,
        fs::read_to_string(&config).unwrap() + "    exclude-locked: true\n",
    )
    .unwrap();
    let mut run = check_run(Some("main"), "main/CommonModules/Locked/Ext/Module.bsl");
    run["results"][0]["properties"]["source_set"] = json!("ext");
    let mut other = run["results"][0].clone();
    other["properties"]["source_set"] = Value::Null;
    run["results"].as_array_mut().unwrap().push(other);
    let doc = json!({"version":"2.1.0","runs":[run]});
    fs::write(root.join("check.sarif"), doc.to_string()).unwrap();
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "check.sarif",
            "--out",
            "out",
        ])
        .assert()
        .success();
    assert_eq!(read(root, "out/filtered.sarif"), doc);
    let summary = read(root, "out/summary.json");
    assert_eq!(summary["sets"]["main"]["unresolved"], 2);
    assert_eq!(summary["reports"][0]["runs"][0]["remaining"], 2);
}

#[test]
fn strict_input_failure_targets_requested_set_and_preserves_independent_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    project(root, "[]");
    for name in ["main", "ext"] {
        let run =
            json!({"tool":{"driver":{"name":"X"}},"properties":{"v8SourceSet":name},"results":[]});
        fs::write(
            root.join(format!("{name}.sarif")),
            json!({"version":"2.1.0","runs":[run]}).to_string(),
        )
        .unwrap();
    }
    let mut broken = read(root, "ext.sarif");
    broken["runs"][0].as_object_mut().unwrap().remove("results");
    fs::write(root.join("broken.sarif"), broken.to_string()).unwrap();
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "main=main.sarif",
            "--input",
            "main=ext.sarif",
            "--input",
            "ext=ext.sarif",
            "--input",
            "main=broken.sarif",
            "--out",
            "out",
        ])
        .assert()
        .code(3);
    let summary = read(root, "out/summary.json");
    assert_eq!(summary["failed"], true);
    let reports = &summary["reports"];
    for index in [1, 3] {
        assert_eq!(
            reports[index]["error_targets"],
            json!([{"analyzer":"X","source_set":"main"}])
        );
        let error = reports[index]["error"].as_str().unwrap();
        assert!(error.contains("main") && error.contains("ext"), "{error}");
        assert_eq!(reports[index]["runs"], json!([]));
    }
    assert!(reports[3]["error"]
        .as_str()
        .unwrap()
        .contains("missing results"));
    for (index, name) in [(0, "main"), (2, "ext")] {
        assert!(reports[index]["error"].is_null());
        assert_eq!(reports[index]["runs"][0]["source_set"], name);
        assert_eq!(reports[index]["runs"][0]["filtered_run"], index / 2);
    }
    let filtered = read(root, "out/filtered.sarif");
    assert_eq!(filtered["runs"].as_array().unwrap().len(), 2);
}

#[cfg(any(unix, windows))]
#[test]
fn support_does_not_hide_a_module_linked_outside_the_set() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    fs::write(root.join("v8project.yaml"),"workPath: work\nformat: DESIGNER\nsource-set:\n  - {name: main, type: CONFIGURATION, path: main}\ntools:\n  analysis: {exclude-locked: true}\n").unwrap();
    let uri = "main/CommonModules/Locked/Ext/Module.bsl";
    let path = root.join(uri);
    let external = root.join("ext/CommonModules/Locked/Ext/Module.bsl");
    fs::remove_file(&path).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&external, &path).unwrap();
    #[cfg(windows)]
    {
        let dir = path.parent().unwrap();
        fs::remove_dir(dir).unwrap();
        junction::create(external.parent().unwrap(), dir).unwrap();
    }
    let doc = json!({"version":"2.1.0","runs":[check_run(Some("main"),uri)]});
    fs::write(root.join("link.sarif"), doc.to_string()).unwrap();
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "link.sarif",
            "--out",
            "out",
        ])
        .assert()
        .success();
    assert_eq!(read(root, "out/filtered.sarif"), doc);
    let summary = read(root, "out/summary.json");
    assert_eq!(summary["sets"]["main"]["unresolved"], 1);
    assert_eq!(summary["sets"]["main"]["support_excluded"], 0);
}

#[test]
fn project_audit_keeps_only_unambiguous_logical_objects() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_source_sets(root);
    let bsp = "ПроверкаВнедренияБСП";
    let rules=[bsp,"X"].map(|driver|json!({"analyzer":driver,"id":driver,"source-set":"main","text":"T","code":"R","reason":"accepted"}));
    project(root, &json!(rules).to_string());
    let a = json!({"fullyQualifiedName":"Документ.Заказ"});
    let b = json!({"fullyQualifiedName":"Справочник.Товары"});
    let location = |names: Value| json!({"logicalLocations":names});
    let finding = |places: Value| json!({"ruleId":"R","message":{"text":"T"},"locations":places,"properties":{"object":"legacy"}});
    let modern = json!({"tool":{"driver":{"name":bsp}},"properties":{"v8SourceSet":"main"},"results":[
        finding(json!([location(json!([a])),location(json!([a]))])),
        finding(json!([location(json!([a,b]))])),
        finding(json!([location(json!([a])),location(json!([b]))])),
    ]});
    let legacy = json!({"tool":{"driver":{"name":bsp}},"results":[
        {"message":{"text":"T"},"properties":{"check":"R","object":"Документ.Заказ"}},
        {"message":{"text":"T"},"properties":{"check":"R","object":"  "}}
    ]});
    let other = json!({"tool":{"driver":{"name":"X"}},"results":[
        finding(json!([location(json!([b]))])),finding(json!([]))
    ]});
    for (file, runs) in [
        ("modern.sarif", json!([modern])),
        ("old.sarif", json!([legacy, other])),
    ] {
        fs::write(
            root.join(file),
            json!({"version":"2.1.0","runs":runs}).to_string(),
        )
        .unwrap();
    }
    v8_runner_command()
        .current_dir(root)
        .args([
            "analysis",
            "filter",
            "--input",
            "modern.sarif",
            "--input",
            "main=old.sarif",
            "--out",
            "out",
        ])
        .assert()
        .success();
    let summary = read(root, "out/summary.json");
    let stats = &summary["sets"]["main"];
    assert_eq!(stats["project_excluded"], 7);
    assert_eq!(stats["remaining"], 0);
    let audit = stats["audit"].as_array().unwrap();
    assert_eq!(audit.len(), 7);
    assert!(audit.iter().all(|entry| entry["modules"] == json!([])));
    for index in [0, 3] {
        assert_eq!(audit[index]["logical_object"], "Документ.Заказ");
    }
    assert_eq!(audit[5]["logical_object"], "Справочник.Товары");
    for index in [1, 2, 4, 6] {
        assert!(audit[index].get("logical_object").is_none());
    }
}
