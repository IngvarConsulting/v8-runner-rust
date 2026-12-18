#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde_json::Value;
use tempfile::{tempdir, TempDir};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    root: TempDir,
    config: PathBuf,
    base: PathBuf,
    ibsrv: PathBuf,
}

impl Fixture {
    fn with_file_base() -> Self {
        let root = tempdir().expect("temporary project");
        let base = root.path().join("file base");
        fs::create_dir(&base).expect("file base");
        fs::write(base.join("1Cv8.1CD"), "database marker").expect("marker");
        let ibsrv = compile_fixture("fake_ibsrv.rs", "ibsrv", root.path());
        let config = root.path().join("v8project.yaml");
        Self {
            root,
            config,
            base,
            ibsrv,
        }
    }

    fn new() -> Self {
        let fixture = Self::with_file_base();
        let platform = fixture.root.path().join("platform");
        fs::create_dir(&platform).expect("platform dir");
        let ibcmd = compile_fixture("fake_extension_ibcmd.rs", "ibcmd", &platform);
        compile_fixture("fake_platform.rs", "1cv8", &platform);
        let source = fixture.root.path().join("src");
        fs::create_dir(&source).expect("source dir");
        fs::write(source.join("Configuration.xml"), "<Configuration/>").expect("configuration");
        fs::write(
            &fixture.config,
            format!(
                "format: DESIGNER\nproviders:\n  download: ibcmd\n  extensions: ibcmd\n  apply: ibcmd\n  infobase.create: ibcmd\ninfobase:\n  connection: 'File={}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\ntools:\n  platform:\n    path: '{}'\n",
                fixture.base.display(),
                ibcmd.display(),
            ),
        )
        .expect("config");
        fixture
    }

    fn serve(&self, base: &Path) -> Server {
        Server(
            Command::new(&self.ibsrv)
                .arg("--database-path")
                .arg(base)
                .stdin(Stdio::piped())
                .spawn()
                .expect("start fake ibsrv"),
        )
    }

    fn run(&self, args: &[&str]) -> (std::process::ExitStatus, Value) {
        let output = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
            .current_dir(self.root.path())
            .env("V8_RUNNER_STATE_DIR", self.root.path().join("state"))
            .env("V8R_FAKE_DESIGNER_DIR", self.root.path())
            .env(
                "V8_RUNNER_FAKE_PLATFORM_CALLS",
                self.root.path().join("designer.log"),
            )
            .arg("--config")
            .arg(&self.config)
            .arg("--json-message")
            .args(args)
            .output()
            .expect("run v8-runner");
        let envelope = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}: stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status, envelope)
    }

    fn calls(&self) -> PathBuf {
        self.root.path().join("ibcmd-args.log")
    }
}

fn compile_fixture(source: &str, stem: &str, directory: &Path) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/support")
        .join(source);
    let binary = directory.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new("rustc")
        .arg("--edition=2021")
        .arg(source)
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("compile fake tool");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    binary
}

#[test]
fn a_running_ibsrv_blocks_direct_download_and_extension_inventory() {
    let fixture = Fixture::new();
    let alias = fixture.root.path().join("alias with spaces");
    #[cfg(windows)]
    junction::create(&fixture.base, &alias).expect("base junction");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&fixture.base, &alias).expect("base symlink");
    let mut server = fixture.serve(&alias);

    let (status, preview) = fixture.run(&["download", "main", "--output", "probe.cf", "--dry-run"]);
    assert!(status.success(), "{preview}");
    assert_eq!(preview["data"]["provider_dispatched"], false, "{preview}");

    fs::write(fixture.root.path().join("probe.cfe"), b"package").expect("extension package");
    for args in [
        &["download", "main", "--output", "probe.cf"][..],
        &["extensions", "list"][..],
        &["apply", "main", "--sessions", "force"][..],
        &["upload", "probe.cfe", "--ref", "Probe", "--mode", "load"][..],
        &["infobase", "create", "--recreate"][..],
    ] {
        let (status, envelope) = fixture.run(args);
        assert!(
            !fixture.calls().exists(),
            "{args:?} dispatched ibcmd: {envelope}"
        );
        assert_eq!(status.code(), Some(3), "{envelope}");
        assert_eq!(envelope["error"]["code"], "infobase_busy", "{envelope}");
        match args[0] {
            "apply" => {
                assert!(!fixture.base.join("1Cv8.cdn").exists());
            }
            "extensions" => {
                // Inventory uses the common error form before any platform work.
                assert!(envelope["data"]["message"].is_string(), "{envelope}");
            }
            "upload" => {
                assert_eq!(envelope["data"]["provider_dispatched"], false, "{envelope}");
            }
            "download" => {
                assert_eq!(envelope["data"]["target_state"], "unchanged", "{envelope}");
            }
            "infobase" => {
                assert_eq!(
                    envelope["data"]["removed"],
                    serde_json::json!([]),
                    "{envelope}"
                );
                assert_eq!(
                    fs::read(fixture.base.join("1Cv8.1CD")).unwrap(),
                    b"database marker"
                );
            }
            _ => unreachable!(),
        }
        let message = envelope["error"]["message"].as_str().expect("message");
        assert!(
            message.contains(&format!("ibsrv pid {}", server.0.id())),
            "{envelope}"
        );
        assert!(!fixture.root.path().join("probe.cf").exists());
        assert!(!fixture.root.path().join("designer.log").exists());
        assert!(server.0.try_wait().expect("server status").is_none());
    }
}

#[test]
fn a_running_ibsrv_for_another_base_leaves_direct_download_available() {
    let fixture = Fixture::new();
    let other = fixture.root.path().join("other base");
    fs::create_dir(&other).expect("other file base");
    fs::write(other.join("1Cv8.1CD"), "other marker").expect("other base marker");
    let mut server = fixture.serve(&other);

    let (status, envelope) = fixture.run(&["download", "main", "--output", "probe.cf"]);
    assert!(status.success(), "{envelope}");
    assert_eq!(envelope["data"]["published"], true, "{envelope}");
    assert!(fixture.calls().exists());
    assert!(fixture.root.path().join("probe.cf").is_file());
    assert!(server.0.try_wait().expect("server status").is_none());
}

#[test]
fn an_ibsrv_over_the_same_data_file_under_another_directory_blocks_download() {
    let fixture = Fixture::new();
    let alias = fixture.root.path().join("other directory");
    fs::create_dir(&alias).expect("alias directory");
    fs::hard_link(fixture.base.join("1Cv8.1CD"), alias.join("1Cv8.1CD")).expect("data file alias");
    let server = fixture.serve(&alias);

    let (status, envelope) = fixture.run(&["download", "main", "--output", "probe.cf"]);
    assert_eq!(status.code(), Some(3), "{envelope}");
    assert_eq!(envelope["error"]["code"], "infobase_busy", "{envelope}");
    let message = envelope["error"]["message"].as_str().expect("message");
    assert!(
        message.contains(&format!("ibsrv pid {}", server.0.id())),
        "{envelope}"
    );
    assert!(!fixture.calls().exists());
    assert!(!fixture.root.path().join("probe.cf").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn a_standalone_start_respects_an_inode_lock_through_another_directory() {
    let fixture = managed_fixture();
    let alias = fixture.root.path().join("elsewhere");
    fs::create_dir(&alias).unwrap();
    let file = alias.join("1Cv8.1CD");
    fs::hard_link(fixture.base.join("1Cv8.1CD"), &file).unwrap();
    let held = fs::File::open(&file).unwrap();
    held.try_lock().unwrap();
    let (status, plan) = fixture.run(&["standalone", "start", "--dry-run"]);
    assert!(status.success(), "{plan}");
    for op in ["start", "restart"] {
        let (status, answer) = fixture.run(&["standalone", op]);
        assert!(!status.success(), "{answer}");
        assert_eq!(answer["error"]["code"], "infobase_busy", "{answer}");
    }
}

#[cfg(target_os = "macos")]
fn managed_fixture() -> Fixture {
    let fixture = Fixture::with_file_base();
    fs::write(
        &fixture.config,
        format!(
            "workPath: work\nformat: DESIGNER\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n",
            fixture.ibsrv.display()
        ),
    )
    .expect("isolated project");
    fs::write(
        fixture.root.path().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    standalone:\n      managed:\n        name: demo\n        db-path: file base\n",
    )
    .expect("managed file target");

    fixture
}

#[cfg(target_os = "macos")]
#[test]
fn a_foreign_server_blocks_managed_starts_through_file_aliases() {
    // SAFETY: geteuid has no arguments or side effects.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }

    let fixture = managed_fixture();
    let alias = fixture.root.path().join("Ссылка на базу");
    std::os::unix::fs::symlink(&fixture.base, &alias).expect("base symlink");
    let other = fixture.root.path().join("other directory");
    fs::create_dir(&other).expect("alias directory");
    fs::hard_link(fixture.base.join("1Cv8.1CD"), other.join("1Cv8.1CD")).expect("data file alias");

    for path in [&fixture.base, &alias, &other] {
        let mut server = fixture.serve(path);
        let pid = server.0.id();
        let (status, report) = fixture.run(&["standalone", "status"]);
        assert!(status.success(), "{report}");
        assert_eq!(report["data"]["state"], "foreign", "{report}");
        assert_eq!(report["data"]["occupant_pid"], pid, "{report}");

        std::thread::scope(|scope| {
            let start = scope.spawn(|| fixture.run(&["--workdir", "other", "standalone", "start"]));
            let second = fixture.run(&["standalone", "start"]);
            let attempts = [start.join().unwrap(), second];
            for (status, answer) in &attempts {
                assert!(!status.success(), "{answer}");
                assert_eq!(answer["error"]["code"], "workspace_busy", "{answer}");
            }
            // Only the call that got the localPath lock has to inspect the server.
            assert!(
                attempts
                    .iter()
                    .any(|(_, answer)| answer["data"]["occupant_pid"] == pid),
                "{attempts:?}"
            );
        });

        let (status, answer) = fixture.run(&["standalone", "stop"]);
        assert!(status.success(), "{answer}");
        assert_eq!(answer["data"]["action"], "nothing_to_stop", "{answer}");
        assert_eq!(answer["data"]["occupant_pid"], pid, "{answer}");
        assert!(server.0.try_wait().expect("server status").is_none());
    }
}
