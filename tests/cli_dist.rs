#![cfg(unix)]

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};
use support::command_data::assert_data_matches_its_command_form;
use support::{temp_workspace, v8_runner_command, write_shell_script};

fn project(action: &str) -> tempfile::TempDir {
    let dir = temp_workspace();
    let root = dir.path();
    let designer = root.join("1cv8");
    write_shell_script(
        &designer,
        &format!(
            r#"set -eu
printf '%s\n' CALL "$@" >> "$0.args"
prev=''
for arg in "$@"; do
  case "$prev" in
    -cffile|-cfufile) package="$arg" ;;
    /Out) : > "$arg" ;;
  esac
  prev="$arg"
done
{action}"#
        ),
    );
    let base = root.join("ib");
    fs::create_dir(&base).expect("file base");
    fs::write(base.join("1Cv8.1CD"), "database").expect("database");
    fs::write(
        root.join("v8project.yaml"),
        format!(
            "workPath: work\nformat: DESIGNER\nsource-set: []\ninfobase:\n  connection: 'File={}'\ntools:\n  platform:\n    path: '{}'\n",
            base.display(),
            designer.display()
        ),
    )
    .expect("config");
    dir
}

fn dist(root: &Path) -> Command {
    let mut command = v8_runner_command();
    command
        .arg("--config")
        .arg(root.join("v8project.yaml"))
        .args(["--json-message", "dist"]);
    command
}

fn reply(command: &mut Command, success: bool) -> Value {
    let output = command.output().expect("dist");
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("dist JSON");
    assert_eq!(output.status.success(), success, "{envelope}");
    assert_eq!(envelope["ok"], success);
    assert_eq!(envelope["command"], "dist");
    assert_data_matches_its_command_form(&envelope, "dist");
    envelope
}

fn single_distribution_call(root: &Path) -> String {
    let log = fs::read_to_string(root.join("1cv8.args")).expect("designer arguments");
    let args: Vec<_> = log.lines().collect();
    assert_eq!(
        args.iter().filter(|&&arg| arg == "CALL").count(),
        1,
        "{log}"
    );
    assert!(!args.contains(&"/DumpCfg"), "{log}");
    assert!(!args.contains(&"/UpdateDBCfg"), "{log}");
    assert!(args.contains(&"/CreateDistributionFiles"), "{log}");
    log
}

#[test]
fn dist_creates_one_package_with_each_previous_distribution_in_order() {
    for (name, flag, count) in [
        ("new version.cf", "-cffile", 0),
        ("one previous.cfu", "-cfufile", 1),
        ("two previous.cfu", "-cfufile", 2),
    ] {
        let dir = project(r#"printf 'created' > "$package""#);
        let root = dir.path().canonicalize().expect("root");
        let packages = root.join("release files");
        fs::create_dir(&packages).expect("output directory");
        let output = packages.join(name);
        fs::write(&output, "old").expect("previous output");
        let previous = [root.join("version 2.cf"), root.join("version 1.cf")];
        let sources = &previous[..count];
        let mut command = dist(&root);
        for source in sources {
            fs::write(source, "source").expect("distribution");
            command.arg("--from").arg(source);
        }
        let answer = reply(command.arg("--output").arg(&output), true);
        let data = &answer["data"];
        assert_eq!(data["provider_dispatched"], true);
        assert_eq!(data["published"], true);
        assert_eq!(data["execution"]["status"], "succeeded");
        assert_eq!(data["output"], json!(output));
        assert_eq!(data["from"], json!(sources));
        assert_eq!(fs::read_to_string(&output).expect("package"), "created");

        let calls = single_distribution_call(&root);
        let mut args = calls
            .lines()
            .skip_while(|&arg| arg != "/CreateDistributionFiles");
        assert_eq!(args.next(), Some("/CreateDistributionFiles"));
        assert_eq!(args.next(), Some(flag));
        let stage = Path::new(args.next().expect("package path"));
        assert_eq!(stage.extension(), output.extension());
        for source in sources {
            assert_eq!(args.next(), Some("-f"));
            assert_eq!(args.next(), source.to_str());
        }
        assert_eq!(args.next(), None, "{calls}");
    }
}

#[test]
fn dist_rejects_invalid_output_and_from_before_starting_designer() {
    let dir = project("exit 1");
    let root = dir.path();
    fs::write(root.join("old.cf"), "distribution").expect("distribution");
    for args in [
        &[][..],
        &["--output", "new.cfe"],
        &["--output", "new.cfu"],
        &["--output", "new.cf", "--from", "old.cf"],
    ] {
        let output = dist(root).args(args).output().expect("dist");
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(!root.join("1cv8.args").exists(), "{args:?}");
    }
}

#[test]
fn dist_does_not_replace_a_previous_distribution_through_an_output_link() {
    let dir = project(r#"printf 'update' > "$package""#);
    let root = dir.path();
    let source = root.join("previous.cf");
    let output = root.join("new.cfu");
    fs::write(&source, "previous").expect("previous distribution");
    std::os::unix::fs::symlink(&source, &output).expect("output link");
    let response = dist(root)
        .arg("--from")
        .arg(&source)
        .arg("--output")
        .arg(&output)
        .output()
        .expect("dist");
    assert_eq!(response.status.code(), Some(2));
    assert!(!root.join("1cv8.args").exists());
    assert_eq!(fs::read_to_string(source).expect("input"), "previous");
}

#[test]
fn dist_uses_the_selected_server_without_reading_sources() {
    let dir = project(r#"printf 'release' > "$package""#);
    let root = dir.path().canonicalize().expect("root");
    let answer = reply(
        dist(&root).args([
            "--infobase",
            "Srvr=localhost;Ref=Sales",
            "--output",
            "new.cf",
        ]),
        true,
    );
    assert_eq!(answer["data"]["published"], true);
    let calls = single_distribution_call(&root);
    assert!(calls.contains("/S\nlocalhost\\Sales\n"), "{calls}");
}

#[test]
fn dist_preview_names_the_update_and_sources_without_creating_files() {
    let dir = project("exit 1");
    let root = dir.path().canonicalize().expect("root");
    let source = root.join("old.cf");
    fs::write(&source, "distribution").expect("distribution");
    let answer = reply(
        dist(&root).args(["--dry-run", "--from", "old.cf", "--output", "new.cfu"]),
        true,
    );
    let data = &answer["data"];
    assert_eq!(data["output"], json!(root.join("new.cfu")));
    assert_eq!(data["from"], json!([source]));
    assert_eq!(data["provider_dispatched"], false);
    assert_eq!(data["published"], false);
    assert!(!root.join("1cv8.args").exists());
    assert!(!root.join("new.cfu").exists());
    assert!(!root.join("work").exists());
}

#[test]
fn dist_preserves_previous_output_on_refusal_or_missing_artifact() {
    for (action, status) in [
        (
            r#"printf 'partial' > "$package"
echo 'database configuration update required' >&2
exit 1"#,
            "failed",
        ),
        ("exit 0", "invalid_output"),
    ] {
        let dir = project(action);
        let root = dir.path();
        let output = root.join("release.cf");
        fs::write(&output, "previous").expect("previous output");
        let answer = reply(dist(root).arg("--output").arg(&output), false);
        let data = &answer["data"];
        assert_eq!(data["provider_dispatched"], true);
        assert_eq!(data["published"], false);
        assert_eq!(data["execution"]["status"], status);
        if status == "failed" {
            assert!(answer["error"]["message"]
                .as_str()
                .expect("platform diagnostic")
                .contains("database configuration update required"));
        }
        single_distribution_call(root);
        assert_eq!(fs::read_to_string(output).expect("package"), "previous");
    }
}
