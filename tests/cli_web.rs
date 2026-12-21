mod support;

fn file_stand(root: &std::path::Path) -> std::path::PathBuf {
    let id = "12df0295-7d2c-4ed0-868e-2c9acb3e6980";
    std::fs::create_dir(root.join("ib")).unwrap();
    std::fs::write(root.join("ib/DoNotCopy.txt"), id).unwrap();
    let stand = root.join(format!(".local/infobases/@bsp-{id}"));
    std::fs::create_dir_all(&stand).unwrap();
    stand
}

#[test]
fn only_managed_web_publish_skips_the_workspace_and_takes_the_stand_lock() {
    use std::fs;

    let project = support::temp_workspace();
    let root = project.path();
    fs::write(
        root.join("v8project.yaml"),
        "format: DESIGNER\nworkPath: work\nsource-set: []\n",
    )
    .unwrap();
    fs::write(
        root.join("v8project.local.yaml"),
        "infobases:
  managed:
    connection: File=ib
    web: {managed: true, wsdir: demo}
  external:
    connection: File=ib
    web: {server: apache24, wsdir: demo, dir: www}
",
    )
    .unwrap();
    let stand = file_stand(root);
    fs::create_dir(root.join("www")).unwrap();
    let _work = support::hold_workspace_lock(&root.join("work"));
    for args in [
        &[][..],
        &["--delete"],
        &["--prepare-debug", "http://localhost:1561"],
    ] {
        let publish = |name: &str| {
            let output = support::v8_runner_command()
                .current_dir(root)
                .env_remove("V8TR_CONFIG")
                .args(["--json-message", "--infobase", name, "web", "publish"])
                .args(args)
                .output()
                .unwrap();
            let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(!output.status.success(), "{name} {args:?} {reply}");
            reply
        };
        // Пустой стенд. Под root в Linux раньше срабатывает проверка прав.
        let reply = publish("managed");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("start the managed Apache")
                || message.contains("run publish as an unprivileged user"),
            "{args:?} {reply}"
        );
        let lock = fs::File::create(stand.join(".stand.lock")).unwrap();
        lock.try_lock().unwrap();
        for (name, reason) in [("managed", "localPath"), ("external", "workspace")] {
            let reply = publish(name);
            assert_eq!(reply["error"]["code"], "workspace_busy", "{reply}");
            assert!(
                reply["error"]["message"].as_str().unwrap().contains(reason),
                "{name} {args:?} {reply}"
            );
        }
    }
}

#[test]
fn web_and_forced_file_updates_share_the_stand_lock() {
    use std::fs;

    let project = support::temp_workspace();
    let root = project.path();
    fs::write(
        root.join("v8project.yaml"),
        "format: DESIGNER\nworkPath: work\nsource-set:\n  - {name: main, type: CONFIGURATION, path: src}\n",
    )
    .unwrap();
    let local = root.join("v8project.local.yaml");
    fs::write(
        &local,
        "infobases:\n  origin:\n    connection: File=ib\n    web:\n      managed: true\n      wsdir: demo\n",
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let stand = file_stand(root);
    let run = |args: &[&str]| {
        let output = support::v8_runner_command()
            .current_dir(root)
            .env_remove("V8TR_CONFIG")
            .arg("--json-message")
            .args(args)
            .output()
            .unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), reply["ok"], "{args:?} {reply}");
        reply
    };
    let work = support::hold_workspace_lock(&root.join("work"));
    assert_eq!(run(&["web", "stop"])["ok"], true);
    drop(work);

    let lock = fs::File::create(stand.join(".stand.lock")).unwrap();
    lock.try_lock().unwrap();
    for action in ["start", "stop", "restart"] {
        let reply = run(&["web", action]);
        assert_eq!(reply["error"]["code"], "workspace_busy", "{reply}");
    }
    assert_eq!(run(&["web", "status"])["ok"], true);
    let base = fs::File::create(root.join(".ib.v8-runner.infobase.lock")).unwrap();
    base.try_lock().unwrap();
    for command in ["apply", "push"] {
        let reply = run(&["--workdir", "other", command, "--sessions", "force"]);
        assert_eq!(reply["error"]["code"], "workspace_busy", "{reply}");
        assert!(reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("localPath"));
        assert_eq!(run(&[command])["error"]["code"], "infobase_busy");
    }
    assert_eq!(run(&["push", "--force"])["error"]["code"], "infobase_busy");

    fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
    for command in ["apply", "push"] {
        let reply = run(&[command, "--sessions", "force"]);
        assert_eq!(reply["error"]["code"], "infobase_busy", "{reply}");
    }
}

#[test]
fn web_status_of_a_declared_cluster_writes_nothing() {
    let project = support::temp_workspace();
    std::fs::write(
        project.path().join("v8project.yaml"),
        "format: DESIGNER\nsource-set: []\n",
    )
    .unwrap();
    std::fs::write(
        project.path().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    cluster:\n      managed: {}\n    web:\n      managed: true\n      wsdir: demo\n",
    )
    .unwrap();
    let _workspace_lock = support::hold_workspace_lock(&project.path().join(".build/v8-runner"));
    let output = support::v8_runner_command()
        .current_dir(project.path())
        .env_remove("V8TR_CONFIG")
        .args(["--json-message", "web", "status"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["command"], "web status");
    assert_eq!(reply["data"]["state"], "not_running");
    assert!(!project.path().join(".local").exists());
}

#[test]
fn web_preview_reports_its_apache_and_private_files_without_writing() {
    let project = support::temp_workspace();
    std::fs::write(project.path().join("httpd"), "").unwrap();
    std::fs::write(
        project.path().join("v8project.yaml"),
        "format: DESIGNER\nsource-set: []\ntools:\n  apache:\n    path: httpd\n",
    )
    .unwrap();
    std::fs::write(project.path().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    cluster:\n      managed: {}\n    web:\n      managed: true\n      wsdir: demo\n").unwrap();
    let output = support::v8_runner_command()
        .current_dir(project.path())
        .env_remove("V8TR_CONFIG")
        .args(["--json-message", "--dry-run", "web", "start"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["data"]["action"], "planned");
    assert!(reply["data"]["program"]
        .as_str()
        .unwrap()
        .ends_with("httpd"));
    assert!(reply["data"]["config_path"]
        .as_str()
        .unwrap()
        .ends_with("httpd.conf"));
    assert!(!project.path().join(".local").exists());
}

#[test]
fn a_named_file_base_can_plan_its_own_apache_without_a_cluster() {
    let project = support::temp_workspace();
    std::fs::write(project.path().join("httpd"), "").unwrap();
    std::fs::write(
        project.path().join("v8project.yaml"),
        "format: DESIGNER\nsource-set: []\ntools:\n  apache:\n    path: httpd\n",
    )
    .unwrap();
    std::fs::write(
        project.path().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: File=base\n    web:\n      managed: true\n      wsdir: demo\n",
    )
    .unwrap();
    let output = support::v8_runner_command()
        .current_dir(project.path())
        .env_remove("V8TR_CONFIG")
        .args(["--json-message", "--dry-run", "web", "start"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["data"]["action"], "planned");
    assert!(!project.path().join(".local").exists());
}

#[test]
#[cfg(windows)]
fn a_named_file_base_can_plan_publication_without_source_sets() {
    let project = support::temp_workspace();
    let root = project.path();
    std::fs::write(root.join("httpd.exe"), "").unwrap();
    std::fs::create_dir(root.join("platform")).unwrap();
    std::fs::write(root.join("platform/webinst.exe"), "").unwrap();
    std::fs::write(
        root.join("v8project.yaml"),
        "format: DESIGNER\nsource-set: []\ntools:\n  apache:\n    path: httpd.exe\n  platform:\n    path: platform\n",
    )
    .unwrap();
    std::fs::write(
        root.join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: 'File=relative base'\n    web:\n      managed: true\n      wsdir: demo\n",
    )
    .unwrap();
    let output = support::v8_runner_command()
        .current_dir(root)
        .env_remove("V8TR_CONFIG")
        .args(["--json-message", "--dry-run", "web", "publish"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["data"]["provider_dispatched"], false);
    assert!(reply["data"]["url"].as_str().unwrap().ends_with("/demo/"));
    assert!(!root.join(".local").exists());
}
