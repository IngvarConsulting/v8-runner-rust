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
    for (out, files) in [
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
        assert_eq!(summary["sets"]["main"]["original"], usize::from(mixed));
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
        assert_eq!(main["original"], 9);
        assert_eq!(main["excluded"], if out == "both" { 3 } else { 1 });
        assert_eq!(main["remaining"], if out == "both" { 6 } else { 8 });
        assert_eq!(main["unresolved"], 3);
        assert_eq!(summary["sets"]["ext"]["remaining"], 9);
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
