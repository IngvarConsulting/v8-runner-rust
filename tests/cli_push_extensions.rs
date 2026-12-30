//! Explicitly created extension targets are selected by XML Name, with the set as alias.
#![cfg(unix)]
mod support;
use serde_json::Value;
use std::fs;
use std::path::Path;
use support::{temp_workspace, v8_runner_command, write_shell_script};

fn inventory(root: &Path, installed: &str) {
    let record = if installed.is_empty() {
        String::new()
    } else {
        format!(
            "name : \"{installed}\"\nversion :\nactive : yes\npurpose : add-on\nsafe-mode : yes\nsecurity-profile-name :\nunsafe-action-protection : yes\nused-in-distributed-infobase : no\nscope : infobase\nhash-sum : \"AAAAAAAAAAAAAAAAAAAAAAAAAAA=\"\n"
        )
    };
    fs::write(root.join("inventory"), record).unwrap();
}
fn fixture(root: &Path, installed: &str, answer_generation: bool) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("main")).unwrap();
    fs::write(
        root.join("main/Configuration.xml"),
        "<Configuration><Properties><Name>Main</Name></Properties></Configuration>",
    )
    .unwrap();
    fs::create_dir_all(root.join("ib")).unwrap();
    fs::write(root.join("src/Configuration.xml"), "<MetaDataObject><Configuration uuid=\"11111111-2222-3333-4444-555555555555\"><Properties><Name>SalesNative</Name><NamePrefix>Sale_</NamePrefix><ConfigurationExtensionPurpose>AddOn</ConfigurationExtensionPurpose></Properties></Configuration></MetaDataObject>").unwrap();
    fs::write(
        root.join("src/Module.bsl"),
        "Procedure Test()\nEndProcedure",
    )
    .unwrap();
    inventory(root, installed);
    let binary = root.join("ibcmd");
    write_shell_script(
        &binary,
        &format!(
            r#"printf '%s\n' "$*" >> '{root}/calls'
case "$*" in
 *'extension list'*) cat '{root}/inventory' ;;
 *'config import'*) if test -f '{root}/fail-import'; then exit 1; fi; if test -f '{root}/replacement.xml'; then cp '{root}/replacement.xml' '{root}/src/Configuration.xml' || exit 1; fi ;;
 *'generation-id'*) {generation} ;;
esac
exit 0"#,
            root = root.display(),
            generation = if answer_generation {
                "printf '1111111111111111111111111111111111111111\\n'"
            } else {
                ":"
            }
        ),
    );
    fs::write(root.join("v8project.yaml"), format!("workPath: work\nformat: DESIGNER\nproviders:\n  push: ibcmd\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: main\n  - name: sales\n    type: EXTENSION\n    path: src\ntools:\n  platform:\n    path: '{}'\n", binary.display())).unwrap();
    fs::write(
        root.join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: 'File=ib'\n",
    )
    .unwrap();
}
fn run(root: &Path, sets: &[&str]) -> (bool, Value) {
    let mut flags = vec!["--force"];
    flags.extend_from_slice(sets);
    push(root, &flags)
}

fn push(root: &Path, sets: &[&str]) -> (bool, Value) {
    let output = v8_runner_command()
        .arg("--config")
        .arg(root.join("v8project.yaml"))
        .args(["--json-message", "push"])
        .args(sets)
        .output()
        .unwrap();
    (
        output.status.success(),
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr))),
    )
}
#[test]
fn a_dependency_plan_rejects_two_aliases_of_one_extension_before_any_import() {
    let dir = temp_workspace();
    let root = dir.path();
    fixture(root, "SalesNative", true);
    fs::create_dir(root.join("second")).unwrap();
    let xml = fs::read_to_string(root.join("src/Configuration.xml")).unwrap();
    fs::write(
        root.join("second/Configuration.xml"),
        xml.replace("SalesNative", "salesnative"),
    )
    .unwrap();
    let config = root.join("v8project.yaml");
    let yaml = fs::read_to_string(&config).unwrap().replace(
        "    path: src\n",
        "    path: src\n    dependsOn: [main]\n  - name: other\n    type: EXTENSION\n    path: second\n    dependsOn: [main]\n",
    );
    fs::write(&config, yaml).unwrap();

    for args in [&[][..], &["--dry-run"][..]] {
        let (ok, response) = run(root, args);
        assert!(!ok, "{response}");
        let message = response["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("same infobase extension")
                && message.contains("sales")
                && message.contains("other"),
            "{response}"
        );
        let calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
        assert!(
            !calls.contains("config import") && !calls.contains("config apply"),
            "{calls}"
        );
    }
    // The sibling is outside this selection.
    let (ok, response) = run(root, &["sales"]);
    assert!(ok, "{response}");
}

#[test]
fn a_push_refuses_an_absent_xml_name_without_creating_or_touching_another_extension() {
    let dir = temp_workspace();
    fixture(dir.path(), "sales", true);
    let (ok, response) = run(dir.path(), &[]);
    assert!(!ok, "{response}");
    assert_eq!(
        response["data"]["steps"][0]["source_set"], "sales",
        "{response}"
    );
    let message = response["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("SalesNative") && message.contains("extensions create --source-set sales"),
        "{message}"
    );
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert!(calls.contains("extension list"), "{calls}");
    for forbidden in [
        "config import",
        "config apply",
        "extension create",
        "extension update",
        "extension delete",
    ] {
        assert!(!calls.contains(forbidden), "{calls}");
    }
}
#[test]
fn a_push_uses_the_xml_name_for_import_apply_and_generation_but_keeps_the_set_alias() {
    let dir = temp_workspace();
    fixture(dir.path(), "SalesNative", true);
    let (ok, response) = run(dir.path(), &["sales"]);
    assert!(ok, "{response}");
    assert_eq!(
        response["data"]["steps"][0]["source_set"], "sales",
        "{response}"
    );
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert!(
        calls.contains("config import --extension SalesNative"),
        "{calls}"
    );
    assert!(
        calls.contains("config apply --extension SalesNative"),
        "{calls}"
    );
    assert!(
        calls
            .lines()
            .any(|line| line.contains("generation-id") && line.contains("SalesNative")),
        "{calls}"
    );
    assert!(!calls.contains("--extension sales"), "{calls}");
    let ledger: Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join(".local/infobases/origin/generation.json")).unwrap(),
    )
    .unwrap();
    assert!(ledger.get("sales").is_some(), "{ledger}");
    assert!(ledger.get("SalesNative").is_none(), "{ledger}");
}
#[test]
fn a_push_without_a_generation_answer_reports_work_and_keeps_no_generation_confirmation() {
    let dir = temp_workspace();
    fixture(dir.path(), "SalesNative", false);
    let (ok, response) = run(dir.path(), &["sales"]);
    assert!(ok, "{response}");
    assert_eq!(response["data"]["provider_dispatched"], true, "{response}");
    assert!(response.to_string().contains("generation"), "{response}");
    let ledger = dir.path().join(".local/infobases/origin/generation.json");
    if ledger.exists() {
        let value: Value = serde_json::from_str(&fs::read_to_string(ledger).unwrap()).unwrap();
        assert!(value.get("sales").is_none(), "{value}");
    }
}

#[test]
fn changing_the_descriptor_during_import_cannot_redirect_apply_or_generation() {
    let dir = temp_workspace();
    fixture(dir.path(), "SalesNative", true);
    let descriptor = fs::read_to_string(dir.path().join("src/Configuration.xml")).unwrap();
    fs::write(
        dir.path().join("replacement.xml"),
        descriptor.replace("SalesNative", "OtherNative"),
    )
    .unwrap();
    let (ok, response) = run(dir.path(), &["sales"]);
    assert!(ok, "{response}");
    assert!(fs::read_to_string(dir.path().join("src/Configuration.xml"))
        .unwrap()
        .contains("OtherNative"));
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert!(
        calls.contains("config apply --extension SalesNative"),
        "{calls}"
    );
    assert!(
        calls
            .lines()
            .any(|line| line.contains("generation-id") && line.contains("SalesNative")),
        "{calls}"
    );
    assert!(!calls.contains("OtherNative"), "{calls}");
}

#[test]
fn install_plans_then_creates_only_missing_dependencies_before_import() {
    let dir = temp_workspace();
    let root = dir.path();
    fixture(root, "", true);
    let config = root.join("v8project.yaml");
    let yaml = fs::read_to_string(&config).unwrap().replace(
        "    path: src\n",
        "    path: src\n    dependsOn: [main]\n  - name: unrelated\n    type: EXTENSION\n    path: other\n",
    );
    fs::write(config, yaml).unwrap();
    fs::create_dir(root.join("other")).unwrap();
    let calls = root.join("calls");
    let (ok, preview) = run(root, &["sales", "--install", "--dry-run"]);
    assert!(ok, "{preview}");
    let steps = preview["data"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["source_set"], "main");
    assert_eq!(steps[1]["source_set"], "sales");
    assert!(steps[1]
        .to_string()
        .contains("create extension 'SalesNative'"));
    assert!(!calls.exists());
    let (ok, result) = run(root, &["sales", "--install"]);
    assert!(ok, "{result}");
    let log = fs::read_to_string(&calls).unwrap();
    let create = log.find("extension create").unwrap();
    assert!(log.find("config apply").unwrap() < create, "{log}");
    assert!(
        create < log.find("config import --extension SalesNative").unwrap(),
        "{log}"
    );
    inventory(root, "SalesNative");
    let (ok, result) = run(root, &["sales", "--install"]);
    assert!(ok, "{result}");
    assert_eq!(
        fs::read_to_string(calls)
            .unwrap()
            .matches("extension create")
            .count(),
        1
    );
}

#[test]
fn install_skips_unchanged_sources_unless_full_is_requested() {
    let dir = temp_workspace();
    let root = dir.path();
    fixture(root, "SalesNative", true);
    let calls = root.join("calls");
    let (ok, first) = push(root, &["sales", "--install", "--force"]);
    assert!(ok, "{first}");
    fs::write(&calls, "").unwrap();

    let (ok, repeat) = push(root, &["sales", "--install"]);
    assert!(ok, "{repeat}");
    assert_eq!(repeat["data"]["steps"][0]["mode"], "skipped");
    assert!(!fs::read_to_string(&calls)
        .unwrap()
        .contains("config import"));

    let (ok, full) = push(root, &["sales", "--install", "--full"]);
    assert!(ok, "{full}");
    assert_eq!(full["data"]["steps"][0]["mode"], "full");
    assert!(fs::read_to_string(calls)
        .unwrap()
        .contains("config import --extension SalesNative"));
}

#[test]
fn install_reports_creation_when_import_fails() {
    let dir = temp_workspace();
    let root = dir.path();
    fixture(root, "", true);
    fs::write(root.join("fail-import"), "").unwrap();
    let (ok, response) = run(root, &["sales", "--install"]);
    assert!(!ok, "{response}");
    let step = &response["data"]["steps"][0];
    assert_eq!(step["source_set"], "sales");
    assert_eq!(step["ok"], false);
    assert!(
        step["message"]
            .as_str()
            .unwrap()
            .contains("created extension 'SalesNative'"),
        "{response}"
    );
    assert!(!fs::read_to_string(root.join("calls"))
        .unwrap()
        .contains("config apply"));
}
