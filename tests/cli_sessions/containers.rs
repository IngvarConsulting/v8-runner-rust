use std::collections::BTreeSet;
use std::fs;
use std::io::Seek;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use uuid::Uuid;

struct LocalImage(String);

impl Drop for LocalImage {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["image", "rm", &self.0])
            .output();
    }
}

// The RAC fixture needs /bin/sh and cat. Use the host loader and libraries for
// both tools and the mounted runner so the test never needs a registry.
fn local_image(runner: &Path) -> LocalImage {
    let tools = ["/bin/sh", "/usr/bin/cat"];
    let dependencies = Command::new("ldd")
        .args(tools)
        .arg(runner)
        .output()
        .unwrap();
    assert!(
        dependencies.status.success(),
        "reading runtime dependencies"
    );
    let listing = std::str::from_utf8(&dependencies.stdout).expect("ldd output");
    let libraries: BTreeSet<_> = listing
        .split_whitespace()
        .filter(|word| word.starts_with('/') && !word.ends_with(':'))
        .collect();
    let mut archive = tempfile::tempfile().unwrap();
    let tar = Command::new("tar")
        .args(["--create", "--dereference", "--file=-"])
        .args(tools)
        .args(libraries)
        .stdout(archive.try_clone().unwrap())
        .output()
        .unwrap();
    assert!(tar.status.success(), "packing the local runtime");
    archive.rewind().unwrap();
    let image = LocalImage(format!("v8-runner-maintenance:{}", Uuid::new_v4().simple()));
    let import = Command::new("docker")
        .args(["image", "import", "-", &image.0])
        .stdin(archive)
        .output()
        .unwrap();
    assert!(import.status.success(), "importing the local runtime");
    image
}

#[test]
fn two_containers_restore_the_original_permission_code() {
    let actions = std::env::var_os("GITHUB_ACTIONS").is_some();
    if actions && std::env::var("V8_RUNNER_CI_SCOPE").as_deref() != Ok("contract") {
        return;
    }
    if !Command::new("docker")
        .arg("info")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        assert!(!actions, "Docker is required for the Linux contract test");
        return;
    }

    let project = super::maintenance_with_credentials("");
    let root = project.config.parent().unwrap();
    let bin = root.join("bin");
    let original = Uuid::new_v4().simple().to_string();
    let temporary = Uuid::new_v4().simple().to_string();
    fs::write(
        bin.join("rac.versioned"),
        include_str!("../fixtures/rac/854.txt"),
    )
    .unwrap();
    for (field, value) in [
        ("denied", "off"),
        ("jobs", "on"),
        ("marker", ""),
        ("code", original.as_str()),
    ] {
        fs::write(bin.join(format!("rac.{field}")), format!("{value}\n")).unwrap();
    }

    let runner = crate::support::v8_runner_binary();
    let image = local_image(&runner);
    let owner = root.metadata().unwrap();
    let check_hidden = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(&original) && !text.contains(&temporary));
    };
    // Bind the project at its original path: both YAML and the RAC fixture use
    // absolute paths. Each run has its own writable home and account state.
    let run = |action: &str, options: &[&str]| {
        let home = format!("/home/{action}");
        let output = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--pull=never",
                "--network=none",
                "--read-only",
            ])
            .args(["--user", &format!("{}:{}", owner.uid(), owner.gid())])
            .args(["--tmpfs", &format!("{home}:rw,mode=1777")])
            .args([
                "-e",
                &format!("HOME={home}"),
                "-e",
                &format!("TMPDIR={home}"),
            ])
            .args(["-e", &format!("V8_RUNNER_STATE_DIR={home}/state")])
            .env("V8TR_MAINTENANCE_CODE", &temporary)
            .args(["-e", "V8TR_MAINTENANCE_CODE", "-e", "PATH=/usr/bin:/bin"])
            .args(["-v", &format!("{}:{}:rw", root.display(), root.display())])
            .args(["-v", &format!("{}:/runner:ro", runner.display())])
            .arg("--workdir")
            .arg(root)
            .args([image.0.as_str(), "/runner", "--config"])
            .arg(&project.config)
            .args(["--json-message", "sessions", action])
            .args(options)
            .output()
            .unwrap();
        check_hidden(&output.stdout);
        check_hidden(&output.stderr);
        assert!(output.status.success(), "container sessions {action}");
        let receipt: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(receipt["data"]["changed"] == true);
    };

    run("deny", &["--jobs"]);
    let read = |field: &str| fs::read_to_string(bin.join(format!("rac.{field}"))).unwrap();
    assert!(read("code").trim_end() == temporary);
    assert!(read("denied") == "on\n" && read("jobs") == "on\n");
    let record = fs::read_dir(root.join(".local/maintenance"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .expect("shared maintenance record");
    check_hidden(&fs::read(&record).unwrap());

    run("allow", &[]);
    assert!(read("code").trim_end() == original);
    assert!(read("denied") == "off\n" && read("jobs") == "on\n");
    assert!(read("marker").trim().is_empty());
    assert!(!record.try_exists().unwrap());
}
