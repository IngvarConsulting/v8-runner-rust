//! `infobase create --recreate` файловой базы на любой ОС: поддельный Конфигуратор создаёт
//! базу, тест держит её или ломает создание.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::tempdir;

const LICENSE_UNAVAILABLE: &str =
    "Не найдена лицензия. Не обнаружен ключ защиты программы или полученная программная лицензия!";

fn compile_fake_creator(target_dir: &Path) -> PathBuf {
    fs::create_dir_all(target_dir).expect("platform dir");
    let target = target_dir.join(format!("1cv8{}", std::env::consts::EXE_SUFFIX));
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/fake_create_platform.rs");
    let compile = Command::new("rustc")
        .arg("--edition=2021")
        .arg(&source)
        .arg("-o")
        .arg(&target)
        .output()
        .expect("run rustc for the fake platform");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    target
}

/// Проект с пустым набором и файловой базой `ib`, в которой лежат прежняя база, её журнал и
/// посторонний файл.
struct Stand {
    root: tempfile::TempDir,
    config: PathBuf,
    base: PathBuf,
}

impl Stand {
    fn new() -> Self {
        let root = tempdir().expect("tempdir");
        let platform = compile_fake_creator(&root.path().join("platform"));
        let project = root.path().join("project");
        let work = root.path().join("work");
        let base = root.path().join("ib");
        fs::create_dir_all(project.join("sources")).expect("project");
        fs::write(
            project.join("sources").join("Configuration.xml"),
            "<Configuration/>\n",
        )
        .expect("source");
        fs::create_dir_all(&work).expect("work");
        fs::create_dir_all(base.join("1Cv8Log")).expect("event log");
        fs::write(base.join("1Cv8.1CD"), "old").expect("old base");
        fs::write(base.join("1Cv8Log").join("1Cv8.lgf"), "log").expect("old log");
        fs::write(base.join("notes.txt"), "mine").expect("foreign file");
        let config = root.path().join("v8project.yaml");
        fs::write(
            &config,
            format!(
                "workPath: '{}'\nformat: DESIGNER\nproviders:\n  infobase.create: designer\ninfobase:\n  connection: 'File={}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/sources\ntools:\n  platform:\n    path: '{}'\n",
                work.display(),
                base.display(),
                platform.display(),
            ),
        )
        .expect("config");
        Self { root, config, base }
    }

    fn without_source_sets() -> Self {
        Self::without_source_sets_at("ib")
    }

    fn without_source_sets_at(base_name: &str) -> Self {
        let root = tempdir().expect("tempdir");
        let platform = compile_fake_creator(&root.path().join("platform"));
        let work = root.path().join("work");
        let base = root.path().join(base_name);
        let config = root.path().join("v8project.yaml");
        fs::write(
            &config,
            format!(
                "workPath: '{}'\nformat: DESIGNER\nproviders:\n  infobase.create: designer\n  infobase.restore: designer\ntools:\n  platform:\n    path: '{}'\n",
                work.display(),
                platform.display(),
            ),
        )
        .expect("config without source sets");
        fs::write(
            root.path().join("v8project.local.yaml"),
            format!(
                "infobases:\n  origin:\n    connection: 'File={}'\n",
                base.display()
            ),
        )
        .expect("named file base");
        Self { root, config, base }
    }

    fn owner_marker(&self) -> PathBuf {
        let name = self
            .base
            .file_name()
            .expect("file base name")
            .to_string_lossy();
        self.root
            .path()
            .join(format!(".{name}.v8-runner.owners.json"))
    }

    fn assert_creation_preview_is_read_only(&self, args: &[&str]) {
        let mut preview_args = args.to_vec();
        preview_args.push("--dry-run");
        let output = self.run(&preview_args, false);
        let plan = envelope(&output);
        assert!(output.status.success(), "{plan}");
        assert_eq!(plan["command"], "infobase create");
        assert_eq!(plan["data"]["provider_dispatched"], false);
        assert_eq!(plan["data"]["steps"][0]["status"], "planned");
        assert!(!self.calls().exists(), "preview starts no platform");
        assert!(!self.root.path().join("work").exists());
        assert!(!self.root.path().join(".local").exists());
        assert!(!self.base.exists());
        assert!(!self.owner_marker().exists());
    }

    fn calls(&self) -> PathBuf {
        self.root.path().join("calls.log")
    }

    fn command(&self, extra: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
        command
            .arg("--config")
            .arg(&self.config)
            .args(["--json-message", "infobase", "create"])
            .args(extra)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", self.calls());
        command
    }

    fn run(&self, extra: &[&str], fail: bool) -> Output {
        let mut command = self.command(extra);
        if fail {
            command.env("V8_RUNNER_FAKE_CREATE_FAIL", "1");
        }
        command.output().expect("run v8-runner")
    }

    fn aside(&self) -> PathBuf {
        self.root.path().join(".ib.v8-runner.recreate")
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.base.join(name)).unwrap_or_default()
    }
}

fn envelope(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "json: {error}; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn a_file_base_can_be_created_empty_without_source_sets() {
    let stand = Stand::without_source_sets();
    stand.assert_creation_preview_is_read_only(&["--empty"]);

    let output = stand.run(&["--empty"], false);
    let result = envelope(&output);
    assert!(output.status.success(), "{result}");
    assert_eq!(result["command"], "infobase create");
    assert_eq!(result["data"]["provider_dispatched"], true);
    assert_eq!(stand.read("1Cv8.1CD"), "new");
    assert!(stand.owner_marker().is_file());
    let calls = fs::read_to_string(stand.calls()).expect("platform calls");
    assert!(calls.contains("\"CREATEINFOBASE\""), "{calls}");
    assert!(
        !calls.contains("/UseTemplate") && !calls.contains("/RestoreIB"),
        "{calls}"
    );
    assert!(!calls.contains("/LoadConfigFromFiles"), "{calls}");
}

#[test]
fn a_cf_creates_a_file_base_without_source_sets() {
    let stand = Stand::without_source_sets();
    let input = stand.root.path().join("configuration input.cf");
    fs::write(&input, b"configuration package").unwrap();
    let args = ["--input", input.to_str().unwrap()];
    stand.assert_creation_preview_is_read_only(&args);

    let output = stand.run(&args, false);
    let result = envelope(&output);
    assert!(output.status.success(), "{result}");
    assert_eq!(result["command"], "infobase create");
    assert_eq!(stand.read("1Cv8.1CD"), "configuration package");
    assert_eq!(fs::read(input).unwrap(), b"configuration package");
    let calls = fs::read_to_string(stand.calls()).expect("platform calls");
    assert!(
        calls.contains("\"CREATEINFOBASE\"") && calls.contains("\"/UseTemplate\""),
        "{calls}"
    );
    assert!(!calls.contains("/LoadConfigFromFiles"), "{calls}");
}

#[test]
fn a_dt_creates_a_file_base_without_source_sets() {
    let stand = Stand::without_source_sets();
    let input = stand.root.path().join("snapshot input.dt");
    fs::write(&input, b"database image").unwrap();
    let args = ["--input", input.to_str().unwrap()];
    stand.assert_creation_preview_is_read_only(&args);

    let output = stand
        .command(&args)
        .env("V8_RUNNER_FAKE_RESTORE_OUT", LICENSE_UNAVAILABLE)
        .output()
        .expect("run v8-runner");
    let result = envelope(&output);
    assert!(output.status.success(), "{result}");
    assert_eq!(result["command"], "infobase create");
    assert!(result["data"].get("platform_cause").is_none(), "{result}");
    assert_eq!(stand.read("1Cv8.1CD"), "database image");
    assert_eq!(fs::read(input).unwrap(), b"database image");
    let calls = fs::read_to_string(stand.calls()).expect("platform calls");
    assert!(calls.contains("\"/RestoreIB\""), "{calls}");
    assert!(!calls.contains("/LoadConfigFromFiles"), "{calls}");
}

#[test]
fn creating_from_dt_reports_only_an_exact_current_designer_license_failure() {
    let license = LICENSE_UNAVAILABLE;
    let stand = Stand::without_source_sets();
    let input = stand
        .root
        .path()
        .join(format!("quote {license} in input.dt"));
    fs::write(&input, b"database image").unwrap();
    let args = ["--input", input.to_str().unwrap()];
    stand.assert_creation_preview_is_read_only(&args);

    let log = stand
        .root
        .path()
        .join("work/logs/platform/infobase-restore.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let exact = format!("\u{feff}{license}\r\n");
    let ambiguous = format!("{license}\r\nНеопределена информационная база\r\n");
    let embedded = format!("Ошибка чтения файла [{license}]\r\n");
    for (name, current_log, code, expected_cause) in [
        ("exact", Some(exact.as_str()), "1", true),
        ("ambiguous", Some(ambiguous.as_str()), "1", false),
        ("embedded", Some(embedded.as_str()), "1", false),
        ("incomplete", Some("Не найдена лицензия."), "1", false),
        ("empty", Some(""), "1", false),
        ("abnormal exit", Some(license), "101", false),
        ("stdio and stale log only", None, "1", false),
    ] {
        fs::write(&log, license).unwrap();
        let mut command = stand.command(&args);
        command
            .env("V8_RUNNER_FAKE_RESTORE_EXIT", code)
            .env("V8_RUNNER_FAKE_RESTORE_STDIO", license);
        if let Some(current_log) = current_log {
            command.env("V8_RUNNER_FAKE_RESTORE_OUT", current_log);
        }
        let output = command.output().expect("run v8-runner");
        let json = envelope(&output);
        assert_eq!(output.status.code(), Some(4), "{name}: {json}");
        assert_eq!(json["error"]["code"], "platform_failure", "{name}: {json}");
        assert_eq!(json["data"]["provider"]["selected"], "designer", "{name}");
        assert_eq!(json["data"]["provider_dispatched"], true, "{name}");
        assert_eq!(json["data"]["steps"][0]["status"], "failed", "{name}");
        if expected_cause {
            assert_eq!(
                json["data"]["platform_cause"], "platform_license_unavailable",
                "{name}: {json}"
            );
            assert!(json["error"]["message"]
                .as_str()
                .unwrap()
                .contains("exit code 1"));
        } else {
            assert!(
                json["data"].get("platform_cause").is_none(),
                "{name}: {json}"
            );
        }
        assert!(!stand.base.join("1Cv8.1CD").exists(), "{name}: {json}");
        assert!(!stand.owner_marker().exists(), "{name}: {json}");
        assert_eq!(fs::read(&input).unwrap(), b"database image");
    }

    let local = stand.root.path().join("v8project.local.yaml");
    let plain_profile = fs::read(&local).unwrap();
    fs::write(
        &local,
        format!(
            "infobases:\n  origin:\n    connection: '/F \"{}\" /DisableStartupMessages'\n",
            stand.base.display()
        ),
    )
    .unwrap();
    let raw = stand
        .command(&args)
        .env("V8_RUNNER_FAKE_RESTORE_EXIT", "1")
        .env("V8_RUNNER_FAKE_RESTORE_OUT", license)
        .output()
        .expect("run with extra raw arguments");
    let json = envelope(&raw);
    assert_eq!(json["error"]["code"], "platform_failure", "{json}");
    assert!(json["data"].get("platform_cause").is_none(), "{json}");
    fs::write(&local, plain_profile).unwrap();

    let output = stand
        .command(&args)
        .env("V8_RUNNER_FAKE_RESTORE_EXIT", "1")
        .env("V8_RUNNER_FAKE_RESTORE_OUT", license)
        .env("V8_RUNNER_FAKE_RESTORE_PARTIAL", "1")
        .output()
        .expect("run v8-runner");
    let json = envelope(&output);
    assert_eq!(output.status.code(), Some(4), "{json}");
    assert_eq!(json["error"]["code"], "platform_failure");
    assert_eq!(
        json["data"]["platform_cause"],
        "platform_license_unavailable"
    );
    assert!(json["error"]["message"]
        .as_str()
        .unwrap()
        .contains("incomplete creation"));
    assert_eq!(stand.read("1Cv8.1CD"), "partial");
    assert!(!stand.owner_marker().exists());
}

#[test]
fn creating_from_dt_passes_a_spaced_file_target_as_one_platform_path() {
    for value in ["Новая ИБ", r#""Новая ИБ""#] {
        let stand = Stand::without_source_sets_at("Новая ИБ");
        fs::write(
            stand.root.path().join("v8project.local.yaml"),
            format!("infobases:\n  origin:\n    connection: 'File={value}'\n    user: restored\n    password: synthetic\n"),
        )
        .unwrap();
        let input = stand.root.path().join("снимок с данными.dt");
        fs::write(&input, b"database image").unwrap();
        let args = ["--input", input.to_str().unwrap()];
        stand.assert_creation_preview_is_read_only(&args);

        let output = stand.run(&args, false);
        assert!(output.status.success(), "{}", envelope(&output));
        let calls = fs::read_to_string(stand.calls()).unwrap();
        let platform_args: Vec<String> = serde_json::from_str(calls.trim()).unwrap();
        let file_arg = platform_args
            .windows(2)
            .find(|pair| pair[0] == "/F")
            .map(|pair| Path::new(&pair[1]))
            .expect("one file path argument must follow /F");
        assert!(file_arg.is_absolute(), "{platform_args:?}");
        // The macOS temporary directory can be spelled /var or /private/var.
        assert_eq!(
            fs::canonicalize(file_arg).expect("platform file path"),
            fs::canonicalize(&stand.base).expect("fixture file path"),
            "{platform_args:?}"
        );
        assert!(!platform_args
            .iter()
            .any(|arg| matches!(arg.as_str(), "/N" | "/P" | "/IBConnectionString")));
        assert_eq!(fs::read(&input).unwrap(), b"database image");
        assert_eq!(stand.read("1Cv8.1CD"), "database image");

        // A distinct image would overwrite the created file if the second call reopened it.
        let owner = fs::read(stand.owner_marker()).unwrap();
        let other_input = stand.root.path().join("other.dt");
        fs::write(&other_input, b"another image").unwrap();
        let refused = stand.run(&["--input", other_input.to_str().unwrap()], false);
        assert_eq!(refused.status.code(), Some(2), "{}", envelope(&refused));
        assert_eq!(envelope(&refused)["error"]["code"], "invalid_argument");
        assert_eq!(fs::read_to_string(stand.calls()).unwrap(), calls);
        assert_eq!(fs::read(stand.owner_marker()).unwrap(), owner);
        assert_eq!(stand.read("1Cv8.1CD"), "database image");
    }
}

#[test]
fn new_file_base_modes_refuse_an_existing_base_and_keep_its_owner() {
    let stand = Stand::without_source_sets();
    fs::create_dir(&stand.base).unwrap();
    fs::write(stand.base.join("1Cv8.1CD"), b"existing base").unwrap();
    let owner = serde_json::json!({
        "version": 2,
        "owners": [{
            "machine": "0".repeat(64),
            "host": "elsewhere",
            "project": stand.root.path().join("another working copy"),
            "since": "2026-01-01T00:00:00Z",
        }],
    });
    let owner = serde_json::to_vec_pretty(&owner).unwrap();
    fs::write(stand.owner_marker(), &owner).unwrap();
    let input = stand.root.path().join("configuration.cf");
    fs::write(&input, b"configuration package").unwrap();
    let input_args = ["--input", input.to_str().unwrap()];

    for args in [&["--empty"][..], &input_args] {
        let output = stand.run(args, false);
        let result = envelope(&output);
        assert!(!output.status.success(), "{result}");
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("already exists"),
            "{result}"
        );
        assert_eq!(stand.read("1Cv8.1CD"), "existing base");
        assert_eq!(fs::read(stand.owner_marker()).unwrap(), owner);
        assert!(!stand.calls().exists(), "refusal starts no platform");
    }
}

#[test]
fn invalid_new_file_base_arguments_are_refused_before_platform() {
    let stand = Stand::without_source_sets();
    let missing = stand.root.path().join("missing.cf");
    let directory = stand.root.path().join("directory.cf");
    let unsupported = stand.root.path().join("configuration.cfe");
    let input = stand.root.path().join("configuration.cf");
    fs::create_dir(&directory).unwrap();
    fs::write(&unsupported, b"extension package").unwrap();
    fs::write(&input, b"configuration package").unwrap();
    let input = input.to_str().unwrap();

    for args in [
        &["--input", missing.to_str().unwrap()][..],
        &["--input", directory.to_str().unwrap()],
        &["--input", unsupported.to_str().unwrap()],
        &["--empty", "--input", input],
        &["--empty", "--from", "other"],
        &["--empty", "--recreate"],
        &["--input", input, "--from", "other"],
        &["--input", input, "--recreate"],
    ] {
        let output = stand.run(args, false);
        assert!(
            !output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(!stand.calls().exists(), "{args:?} started the platform");
        assert!(!stand.base.exists(), "{args:?} created a base");
        assert!(!stand.owner_marker().exists(), "{args:?} changed ownership");
    }
}

#[test]
fn file_creation_refuses_a_target_in_its_own_memory_before_platform() {
    let stand = Stand::without_source_sets();
    let memory = stand.root.path().join(".local/infobases/origin");
    let target = memory.join("hashes/ib");
    fs::write(
        stand.root.path().join("v8project.local.yaml"),
        format!(
            "infobases:\n  origin:\n    connection: 'File={}'\n",
            target.display()
        ),
    )
    .unwrap();
    let output = stand.run(&["--empty"], false);
    let result = envelope(&output);
    assert!(!output.status.success(), "{result}");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("overlaps runner state"),
        "{result}"
    );
    assert!(!target.exists());
    assert!(!stand.calls().exists());
}

#[test]
fn partial_file_creation_clears_old_memory_without_claiming_ownership() {
    let stand = Stand::without_source_sets();
    let hashes = stand.root.path().join(".local/infobases/origin/hashes");
    let generation = stand
        .root
        .path()
        .join(".local/infobases/origin/generation.json");
    fs::create_dir_all(&hashes).unwrap();
    fs::write(hashes.join("main.redb"), b"stale baseline").unwrap();
    fs::write(&generation, b"stale generation").unwrap();
    let input = stand.root.path().join("package.cf");
    fs::write(&input, b"package").unwrap();

    let output = stand.run(&["--input", input.to_str().unwrap()], true);
    let result = envelope(&output);
    assert!(!output.status.success(), "{result}");
    assert_eq!(result["error"]["code"], "platform_failure", "{result}");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("incomplete creation"),
        "{result}"
    );
    assert_eq!(stand.read("1Cv8.1CD"), "partial");
    assert!(!hashes.exists());
    assert!(!generation.exists());
    assert!(!stand.owner_marker().exists());
    assert_eq!(fs::read(input).unwrap(), b"package");
}

fn removed(envelope: &Value) -> Vec<(String, String)> {
    envelope["data"]["removed"]
        .as_array()
        .expect("removed")
        .iter()
        .map(|entry| {
            let name = entry["name"].as_str().expect("name");
            let file = Path::new(name).file_name().map_or_else(
                || name.to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
            (file, entry["state"].as_str().expect("state").to_owned())
        })
        .collect()
}

/// Держит файл базы, как держит его открытый сеанс платформы.
struct Held(#[allow(dead_code, reason = "держит дескриптор")] fs::File);

fn hold(base: &Path) -> Held {
    let path = base.join("1Cv8.1CD");
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Как держит платформа: с разделением чтения и записи, без исключительного доступа.
        Held(
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0x1 | 0x2)
                .open(path)
                .expect("hold the base"),
        )
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .expect("open the base");
        // SAFETY: flock holds only integers; the descriptor lives as long as `Held`.
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = libc::F_RDLCK as _;
        lock.l_whence = libc::SEEK_SET as _;
        lock.l_start = 0x7FFF_FFFF_FFFF_FFFE;
        lock.l_len = 1;
        // SAFETY: the descriptor is open and `lock` is a valid request.
        assert_ne!(
            unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) },
            -1,
            "lock the base"
        );
        Held(file)
    }
}

/// Пересоздание файловой базы убирает только записи `1Cv8*` верхнего уровня: новая база на
/// месте, посторонний файл цел, отложенного каталога не осталось, ответ называет удалённое.
#[test]
fn a_recreated_file_base_is_new_and_keeps_a_foreign_file() {
    let stand = Stand::new();

    let output = stand.run(&["--recreate"], false);

    let envelope = envelope(&output);
    assert!(output.status.success(), "{envelope}");
    assert_eq!(stand.read("1Cv8.1CD"), "new");
    assert_eq!(stand.read("notes.txt"), "mine");
    assert!(!stand.base.join("1Cv8Log").exists());
    assert!(!stand.aside().exists());
    assert_eq!(envelope["data"]["steps"][0]["action"], "recreate");
    assert_eq!(envelope["data"]["steps"][0]["status"], "ok");
    let removed = removed(&envelope);
    assert!(
        removed.contains(&("1Cv8.1CD".to_owned(), "removed".to_owned()))
            && removed.contains(&("1Cv8Log".to_owned(), "removed".to_owned()))
            && !removed.iter().any(|(name, _)| name == "notes.txt"),
        "{removed:?}"
    );
}

/// Превью ничего не пишет и называет, чья база и что было бы удалено.
#[test]
fn a_recreate_preview_names_what_it_would_remove_and_touches_nothing() {
    let stand = Stand::new();

    let output = stand.run(&["--recreate", "--dry-run"], false);

    let envelope = envelope(&output);
    assert!(output.status.success(), "{envelope}");
    let step = &envelope["data"]["steps"][0];
    assert_eq!(step["status"], "planned");
    assert!(
        step["message"]
            .as_str()
            .expect("message")
            .contains("this working copy's own"),
        "{step}"
    );
    assert!(removed(&envelope)
        .iter()
        .all(|(_, state)| state == "planned"));
    assert_eq!(removed(&envelope).len(), 2, "{envelope}");
    assert_eq!(envelope["data"]["steps"][1]["status"], "planned");
    assert_eq!(stand.read("1Cv8.1CD"), "old");
    assert!(stand.base.join("1Cv8Log").exists());
    assert!(!stand.aside().exists());
    assert!(!stand.calls().exists(), "the preview starts no platform");
}

/// Базу держит сеанс: отказ `infobase_sessions` до любых изменений, платформа не запускалась.
#[test]
fn a_recreate_of_a_held_base_is_refused_with_its_sessions_and_removes_nothing() {
    let stand = Stand::new();
    let held = hold(&stand.base);

    let output = stand.run(&["--recreate"], false);

    drop(held);
    let envelope = envelope(&output);
    assert_eq!(output.status.code(), Some(3), "{envelope}");
    assert_eq!(envelope["error"]["code"], "infobase_sessions", "{envelope}");
    assert_eq!(envelope["error"]["kind"], "workspace");
    let sessions = &envelope["error"]["sessions"];
    assert!(sessions["list"].is_null(), "{sessions}");
    assert_eq!(sessions["terminable"], false);
    assert_eq!(sessions["lock"]["state"], "none");
    assert_eq!(stand.read("1Cv8.1CD"), "old");
    assert!(stand.base.join("1Cv8Log").exists());
    assert!(!stand.aside().exists());
    assert!(!stand.calls().exists());
}

/// Базу держит другая команда раннера: отказ `infobase_busy`, файлы целы.
#[test]
fn a_recreate_of_a_base_held_by_another_command_is_refused_as_busy() {
    let stand = Stand::new();
    let parent = fs::canonicalize(stand.root.path()).expect("canonical root");
    fs::write(
        parent.join(".ib.v8-runner.infobase.lock"),
        format!(
            "{{\"tool\":\"v8-runner\",\"pid\":{},\"owner_id\":\"other\",\"created_at\":\"2026-09-02T00:00:00Z\"}}",
            std::process::id()
        ),
    )
    .expect("held lock");

    let output = stand.run(&["--recreate"], false);

    let envelope = envelope(&output);
    assert_eq!(envelope["error"]["code"], "infobase_busy", "{envelope}");
    assert_eq!(stand.read("1Cv8.1CD"), "old");
    assert!(!stand.calls().exists());
}

/// Неудачное создание возвращает прежнюю базу и убирает то, что оставило само.
#[test]
fn a_failed_recreation_puts_the_old_base_back() {
    let stand = Stand::new();

    let output = stand.run(&["--recreate"], true);

    let envelope = envelope(&output);
    assert!(!output.status.success(), "{envelope}");
    assert_eq!(stand.read("1Cv8.1CD"), "old");
    assert!(stand.base.join("1Cv8Log").join("1Cv8.lgf").exists());
    assert_eq!(stand.read("notes.txt"), "mine");
    assert!(!stand.aside().exists());
    assert!(
        removed(&envelope)
            .iter()
            .all(|(_, state)| state == "restored"),
        "{envelope}"
    );
    let message = envelope["data"]["steps"][0]["message"]
        .as_str()
        .expect("message");
    assert!(message.contains("put back"), "{message}");
}

/// Остаток пересоздания, оборванного аварийным выходом, называют и `create`, и `--recreate`.
#[test]
fn a_leftover_of_an_interrupted_recreation_is_named() {
    let stand = Stand::new();
    fs::remove_file(stand.base.join("1Cv8.1CD")).expect("moved away");
    fs::create_dir_all(stand.aside()).expect("leftover");
    fs::write(stand.aside().join("1Cv8.1CD"), "old").expect("old base aside");

    for extra in [&["--recreate"][..], &[][..]] {
        let output = stand.run(extra, false);
        let envelope = envelope(&output);
        assert!(!output.status.success(), "{extra:?}: {envelope}");
        let message = envelope["error"]["message"].as_str().expect("message");
        assert!(message.contains(".ib.v8-runner.recreate"), "{message}");
    }
    assert!(!stand.calls().exists());
    assert_eq!(
        fs::read_to_string(stand.aside().join("1Cv8.1CD")).expect("aside"),
        "old"
    );
}

/// Без ключа существующая база — отказ, и он советует `--recreate`; без базы `--recreate`
/// просто создаёт её, и удалять было нечего.
#[test]
fn create_refuses_an_existing_base_with_the_recreate_advice_and_recreate_creates_a_missing_one() {
    let stand = Stand::new();
    let output = stand.run(&[], false);
    let envelope = envelope(&output);
    assert!(
        envelope["error"]["message"]
            .as_str()
            .expect("message")
            .contains("--recreate"),
        "{envelope}"
    );

    fs::remove_dir_all(&stand.base).expect("no base");
    let output = stand.run(&["--recreate"], false);
    let envelope = self::envelope(&output);
    assert!(output.status.success(), "{envelope}");
    assert_eq!(envelope["data"]["removed"], serde_json::json!([]));
    assert_eq!(stand.read("1Cv8.1CD"), "new");
}

/// База другой рабочей копии пересоздаётся с предупреждением, которое называет владельца.
#[test]
fn a_base_of_another_copy_is_recreated_with_a_warning() {
    let stand = Stand::new();
    let other = stand.root.path().join("other");
    fs::create_dir_all(&other).expect("other copy");
    let marker = serde_json::json!({
        "version": 2,
        "owners": [{
            "machine": "0".repeat(64),
            "host": "elsewhere",
            "project": fs::canonicalize(&other).expect("canonical other"),
            "since": "2026-01-01T00:00:00Z",
        }],
    });
    fs::write(
        stand.root.path().join(".ib.v8-runner.owners.json"),
        serde_json::to_string_pretty(&marker).expect("marker"),
    )
    .expect("marker");

    for extra in [&["--recreate", "--dry-run"][..], &["--recreate"][..]] {
        let output = stand.run(extra, false);
        let envelope = envelope(&output);
        assert!(output.status.success(), "{extra:?}: {envelope}");
        let warned = envelope["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .filter_map(Value::as_str)
            .any(|warning| warning.contains("elsewhere"));
        assert!(warned, "{extra:?}: {envelope}");
    }
    assert_eq!(stand.read("1Cv8.1CD"), "new");
}
