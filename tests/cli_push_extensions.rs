//! Explicitly created extension targets are selected by XML Name, with the set as alias.
#![cfg(unix)]
mod support;
use serde_json::Value;
use std::fs;
use std::path::Path;
use support::{temp_workspace, v8_runner_command, write_shell_script};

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
    let record = if installed.is_empty() {
        String::new()
    } else {
        format!(
            "name : \"{installed}\"\nversion :\nactive : yes\npurpose : add-on\nsafe-mode : yes\nsecurity-profile-name :\nunsafe-action-protection : yes\nused-in-distributed-infobase : no\nscope : infobase\nhash-sum : \"AAAAAAAAAAAAAAAAAAAAAAAAAAA=\"\n"
        )
    };
    fs::write(root.join("inventory"), record).unwrap();
    let binary = root.join("ibcmd");
    write_shell_script(
        &binary,
        &format!(
            r#"printf '%s\n' "$*" >> '{root}/calls'
case "$*" in
 *'extension list'*) cat '{root}/inventory' ;;
 *'config import'*) if test -f '{root}/replacement.xml'; then cp '{root}/replacement.xml' '{root}/src/Configuration.xml' || exit 1; fi ;;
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
    let output = v8_runner_command()
        .arg("--config")
        .arg(root.join("v8project.yaml"))
        .args(["--json-message", "push", "--force"])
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
