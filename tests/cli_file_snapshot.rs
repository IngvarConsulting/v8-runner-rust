mod support;
use std::{fs, path::Path, process::Output};

fn run(root: &Path, base: &str, args: &[&str]) -> Output {
    support::v8_runner_command()
        .current_dir(root)
        .args([
            "--json-message",
            "--infobase",
            &format!("File={base}"),
            "infobase",
        ])
        .args(args)
        .output()
        .unwrap()
}

fn project() -> tempfile::TempDir {
    let dir = support::temp_workspace();
    fs::write(
        dir.path().join("v8project.yaml"),
        "workPath: work\nformat: DESIGNER\n",
    )
    .unwrap();
    fs::create_dir(dir.path().join("base")).unwrap();
    fs::write(dir.path().join("base/1Cv8.1CD"), b"abc").unwrap();
    dir
}

#[test]
fn missing_configuration_reports_the_snapshot_command() {
    let dir = support::temp_workspace();
    let result = support::v8_runner_command()
        .current_dir(dir.path())
        .args(["--json-message", "--config", "missing.yaml", "infobase"])
        .args(CAPTURE)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let reply: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reply["command"], "infobase.snapshot");
    assert_eq!(reply["ok"], false);
}

const CAPTURE: &[&str] = &["snapshot", "--output", "image"];
const CREATE: &[&str] = &["create", "--from-snapshot", "image"];

#[test]
fn one_snapshot_seeds_independent_new_bases() {
    let dir = project();
    let root = dir.path();
    let result = run(root, "base", CAPTURE);
    assert!(result.status.success(), "{result:?}");
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("image/snapshot.json")).unwrap()).unwrap();
    assert_eq!(manifest["size"], 3);
    assert_eq!(
        manifest["sha256"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert!(!run(root, "base", CAPTURE).status.success());
    for name in ["first", "second"] {
        let result = run(root, name, CREATE);
        assert!(result.status.success(), "{result:?}");
    }
    fs::write(root.join("first/1Cv8.1CD"), b"edited").unwrap();
    assert!(!run(root, "first", CREATE).status.success());
    assert_eq!(fs::read(root.join("first/1Cv8.1CD")).unwrap(), b"edited");
    for file in ["base/1Cv8.1CD", "second/1Cv8.1CD", "image/database.bin"] {
        assert_eq!(fs::read(root.join(file)).unwrap(), b"abc");
    }
    fs::write(root.join("image/database.bin"), b"abd").unwrap();
    let refused = run(root, "third", CREATE);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("SHA-256"),
        "{refused:?}"
    );
    assert!(!root.join("third").exists());
}

#[test]
fn an_open_database_prevents_capture() {
    let dir = project();
    let root = dir.path();
    let file = root.join("base/1Cv8.1CD");
    let held = fs::File::open(&file).unwrap();
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the zero range represents the whole file, held through the CLI call.
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = libc::F_RDLCK as _;
        lock.l_whence = libc::SEEK_SET as _;
        // SAFETY: the descriptor and initialized lock live through fcntl.
        assert_eq!(
            unsafe { libc::fcntl(held.as_raw_fd(), libc::F_SETLK, &lock) },
            0
        );
    }
    let result = run(root, "base", CAPTURE);
    drop(held);
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("infobase_busy"),
        "{result:?}"
    );
    assert_eq!(fs::read(file).unwrap(), b"abc");
    assert!(!root.join("image").exists());
}

#[test]
fn snapshot_creation_respects_unfinished_recreation() {
    let dir = project();
    let root = dir.path();
    assert!(run(root, "base", CAPTURE).status.success());
    let aside = root.join(".copy.v8-runner.recreate");
    fs::create_dir(&aside).unwrap();
    fs::write(aside.join("1Cv8.1CD"), b"old").unwrap();
    for args in [
        &["create", "--from-snapshot", "image", "--dry-run"][..],
        CREATE,
    ] {
        let result = run(root, "copy", args);
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stdout).contains(".copy.v8-runner.recreate"),
            "{result:?}"
        );
        assert!(!root.join("copy").exists());
        assert_eq!(fs::read(aside.join("1Cv8.1CD")).unwrap(), b"old");
    }
}

#[test]
fn truncated_image_is_rejected_even_during_preview() {
    let dir = project();
    let root = dir.path();
    assert!(run(root, "base", CAPTURE).status.success());
    fs::write(root.join("image/database.bin"), b"ab").unwrap();
    for args in [
        &["create", "--from-snapshot", "image", "--dry-run"][..],
        CREATE,
    ] {
        let result = run(root, "copy", args);
        assert!(!result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("size"),
            "{result:?}"
        );
        assert!(!root.join("copy").exists());
    }
}
