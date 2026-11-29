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
        let root = if cfg!(windows) && base_name.contains(' ') {
            tempfile::Builder::new()
                .prefix("runner DT fixture ")
                .tempdir()
        } else {
            tempdir()
        }
        .expect("tempdir");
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

#[cfg(windows)]
fn restore_targets(stand: &Stand) -> Vec<PathBuf> {
    fs::read_to_string(stand.calls())
        .expect("platform calls")
        .lines()
        .map(|line| serde_json::from_str::<Vec<String>>(line).expect("recorded platform argv"))
        .map(|args| {
            assert!(args.iter().any(|arg| arg == "/RestoreIB"), "{args:?}");
            let file = args
                .windows(2)
                .find(|pair| {
                    pair[0].eq_ignore_ascii_case("/F") || pair[0].eq_ignore_ascii_case("-F")
                })
                .map(|pair| pair[1].as_str())
                .or_else(|| {
                    args.windows(2)
                        .find(|pair| pair[0] == "/IBConnectionString")
                        .and_then(|pair| pair[1].strip_prefix("File="))
                })
                .map(PathBuf::from)
                .expect("private file restore address");
            assert_private_restore_target(stand, &file);
            file
        })
        .collect()
}

#[cfg(windows)]
fn assert_private_restore_target(stand: &Stand, file: &Path) {
    assert!(file.is_absolute(), "{file:?}");
    assert_ne!(file, stand.base, "{file:?}");
    assert_eq!(file.file_name().and_then(|name| name.to_str()), Some("ib"));
    let stage = file.parent().expect("private stage");
    assert!(
        stage
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".v8-runner-dt-"),
        "{stage:?}"
    );
    assert_eq!(
        fs::canonicalize(stage.parent().expect("stage parent")).unwrap(),
        fs::canonicalize(stand.base.parent().expect("target parent")).unwrap()
    );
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
    for empty_directory_exists in [false, true] {
        let stand = Stand::without_source_sets();
        let input = stand.root.path().join("snapshot input.dt");
        fs::write(&input, b"database image").unwrap();
        let args = ["--input", input.to_str().unwrap()];
        stand.assert_creation_preview_is_read_only(&args);
        if empty_directory_exists {
            fs::create_dir(&stand.base).unwrap();
        }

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
    #[cfg(windows)]
    let extra = "/Out foreign.log";
    #[cfg(not(windows))]
    let extra = "/DisableStartupMessages";
    fs::write(
        &local,
        format!(
            "infobases:\n  origin:\n    connection: '/F \"{}\" {extra}'\n",
            stand.base.display()
        ),
    )
    .unwrap();
    #[cfg(windows)]
    let calls_before = fs::read(stand.calls()).unwrap();
    let raw = stand
        .command(&args)
        .env("V8_RUNNER_FAKE_RESTORE_EXIT", "1")
        .env("V8_RUNNER_FAKE_RESTORE_OUT", license)
        .output()
        .expect("run with extra raw arguments");
    let json = envelope(&raw);
    #[cfg(windows)]
    {
        assert_eq!(raw.status.code(), Some(2), "{json}");
        assert_eq!(json["error"]["code"], "invalid_argument", "{json}");
        assert_eq!(json["data"]["provider_dispatched"], false, "{json}");
        assert_eq!(fs::read(stand.calls()).unwrap(), calls_before);
    }
    #[cfg(not(windows))]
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
    #[cfg(windows)]
    {
        assert!(!stand.base.join("1Cv8.1CD").exists(), "{json}");
        let targets = restore_targets(&stand);
        let stage = targets.last().expect("private restore path");
        assert!(
            !stage.parent().unwrap().exists(),
            "completed failure left its private stage: {json}"
        );
    }
    #[cfg(not(windows))]
    {
        assert!(json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("incomplete creation"));
        assert_eq!(stand.read("1Cv8.1CD"), "partial");
    }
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
        #[cfg(windows)]
        {
            assert_private_restore_target(&stand, file_arg);
            assert!(
                file_arg.to_string_lossy().contains(' '),
                "{platform_args:?}"
            );
        }
        // The macOS temporary directory can be spelled /var or /private/var.
        #[cfg(not(windows))]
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

#[cfg(windows)]
#[test]
fn a_dt_restore_replaces_only_the_file_address_and_preserves_platform_options() {
    for (connection, declared) in [
        (
            r#"Locale=ru_RU; File="Новая ИБ"; DBFormat=8.3.8; DBPageSize=8k;"#,
            true,
        ),
        (
            r#"/L en /F "Новая ИБ" /VL ru_RU /WA- /N "synthetic user" /P "test secret""#,
            false,
        ),
        (r#"/Len /F "Новая ИБ" /VLru_RU /ONormal"#, false),
    ] {
        let stand = Stand::without_source_sets_at("Новая ИБ");
        fs::write(
            stand.root.path().join("v8project.local.yaml"),
            format!("infobases:\n  origin:\n    connection: '{connection}'\n"),
        )
        .unwrap();
        let input = stand.root.path().join("снимок с данными.dt");
        fs::write(&input, b"database image").unwrap();
        let args = ["--input", input.to_str().unwrap()];
        stand.assert_creation_preview_is_read_only(&args);
        let output = stand.run(&args, false);
        assert!(output.status.success(), "{}", envelope(&output));

        let calls = fs::read_to_string(stand.calls()).unwrap();
        let argv: Vec<String> = serde_json::from_str(calls.trim()).unwrap();
        let path = restore_targets(&stand).pop().unwrap();
        assert!(!path.parent().unwrap().exists());
        fn value_after<'a>(argv: &'a [String], key: &str) -> Option<&'a str> {
            argv.windows(2)
                .find(|pair| pair[0] == key)
                .map(|pair| pair[1].as_str())
        }
        assert_eq!(value_after(&argv, "/F"), path.to_str());
        if declared {
            let expected = format!(
                r#"File="{}";Locale=ru_RU;DBFormat=8.3.8;DBPageSize=8k"#,
                path.display()
            );
            let connection_index = argv
                .iter()
                .position(|arg| arg == "/IBConnectionString")
                .unwrap();
            let file_index = argv.iter().position(|arg| arg == "/F").unwrap();
            assert!(connection_index < file_index);
            assert_eq!(
                value_after(&argv, "/IBConnectionString"),
                Some(expected.as_str())
            );
        } else if connection.starts_with("/Len") {
            assert_eq!(value_after(&argv, "/IBConnectionString"), None);
            for option in ["/Len", "/VLru_RU", "/ONormal"] {
                assert!(argv.iter().any(|arg| arg == option), "{argv:?}");
            }
        } else {
            assert_eq!(value_after(&argv, "/IBConnectionString"), None);
            assert_eq!(value_after(&argv, "/L"), Some("en"));
            assert_eq!(value_after(&argv, "/VL"), Some("ru_RU"));
            assert_eq!(value_after(&argv, "/N"), Some("synthetic user"));
            assert_eq!(value_after(&argv, "/P"), Some("test secret"));
            assert!(argv.iter().any(|arg| arg == "/WA-"));
        }
        assert_eq!(argv.iter().filter(|arg| arg.as_str() == "/Out").count(), 1);
        assert_eq!(fs::read(&input).unwrap(), b"database image");
        assert_eq!(stand.read("1Cv8.1CD"), "database image");
        assert!(stand.owner_marker().is_file());
    }
}

#[cfg(windows)]
#[test]
fn a_dt_restore_accepts_quoted_file_addresses_with_semicolons() {
    for (folder, connection, tail) in [
        ("База;повтор", r#"File="База;повтор""#, None),
        (
            r"Родитель;часть\База",
            r#"File="Родитель;часть\База";Locale=ru;"#,
            Some("Locale=ru"),
        ),
    ] {
        let stand = Stand::without_source_sets_at(folder);
        let parent = stand.base.parent().unwrap();
        fs::create_dir_all(parent).unwrap();
        let neighbour = parent.join("keep.txt");
        fs::write(&neighbour, b"neighbour").unwrap();
        fs::write(
            stand.root.path().join("v8project.local.yaml"),
            format!("infobases:\n  origin:\n    connection: '{connection}'\n"),
        )
        .unwrap();
        let input = stand.root.path().join("snapshot.dt");
        fs::write(&input, b"database image").unwrap();
        let args = ["--input", input.to_str().unwrap()];

        stand.assert_creation_preview_is_read_only(&args);
        let output = stand.run(&args, false);
        assert!(output.status.success(), "{}", envelope(&output));
        assert_eq!(envelope(&output)["data"]["provider_dispatched"], true);
        assert_eq!(stand.read("1Cv8.1CD"), "database image");
        assert_eq!(fs::read(&neighbour).unwrap(), b"neighbour");
        assert_eq!(fs::read(&input).unwrap(), b"database image");

        let calls = fs::read_to_string(stand.calls()).unwrap();
        let argv: Vec<String> = serde_json::from_str(calls.trim()).unwrap();
        if let Some(tail) = tail {
            let address = argv
                .windows(2)
                .find(|pair| pair[0] == "/IBConnectionString")
                .map(|pair| pair[1].as_str())
                .unwrap();
            let (stage, options) = address
                .strip_prefix("File=\"")
                .and_then(|value| value.split_once("\";"))
                .expect("quoted File followed by the original options");
            assert_eq!(options, tail);
            assert!(stage.contains("Родитель;часть"));
            assert_private_restore_target(&stand, Path::new(stage));
            assert!(!Path::new(stage).parent().unwrap().exists());
        }

        let occupied = stand.run(&args, false);
        let refused = envelope(&occupied);
        assert_eq!(occupied.status.code(), Some(2), "{refused}");
        assert_eq!(refused["error"]["code"], "invalid_argument", "{refused}");
        assert_eq!(fs::read_to_string(stand.calls()).unwrap(), calls);
        assert_eq!(stand.read("1Cv8.1CD"), "database image");
    }
}

#[cfg(windows)]
#[test]
fn a_dt_restore_refuses_ambiguous_or_redirected_addresses_before_the_platform() {
    let stand = Stand::without_source_sets_at("Новая ИБ");
    let input = stand.root.path().join("test.dt");
    let local = stand.root.path().join("v8project.local.yaml");
    fs::write(&input, b"database image").unwrap();

    let invalid_addresses = [
        r#"File="Новая ИБ";File=other"#,
        r#"File="Новая ИБ";Srvr=other;Ref=work"#,
        r#"File="Новая;ИБ";fIlE=other;Locale=ru"#,
        r#"File="Новая;ИБ";Srvr=other;Ref=work"#,
        r#"/F "Новая ИБ" /F other"#,
        r#"/F "Новая ИБ" /P /F other"#,
        r#"/F "Новая ИБ" /RestoreIB other.dt"#,
        r#"/F "Новая ИБ" /Out other.log"#,
        r#"/F "Новая ИБ" /L"#,
        r#"/F "Новая ИБ" /LoadCfg other.cf"#,
        r#"/F "Новая ИБ" /NoTruncate"#,
        r#"/F "Новая ИБ" /Nuser"#,
        r#"/F "Новая ИБ" /Psecret"#,
        r#"/F "Новая ИБ" /UCcode"#,
        r#"/F "Новая ИБ" /P " /Out""#,
    ];
    let invalid_config = [
        r#"File="Новая;ИБ;Locale=ru"#,
        r#"File="Новая;ИБ"tail;Locale=ru"#,
    ];
    for (connection, provider_dispatched) in invalid_addresses
        .into_iter()
        .map(|address| (address, Some(false)))
        .chain(invalid_config.into_iter().map(|address| (address, None)))
    {
        fs::write(
            &local,
            format!("infobases:\n  origin:\n    connection: '{connection}'\n"),
        )
        .unwrap();
        let args = ["--input", input.to_str().unwrap()];
        for preview in [false, true] {
            let mut args = args.to_vec();
            if preview {
                args.push("--dry-run");
            }
            let output = stand.run(&args, false);
            let json = envelope(&output);
            assert_eq!(output.status.code(), Some(2), "{connection}: {json}");
            assert_eq!(json["error"]["code"], "invalid_argument", "{json}");
            assert_eq!(
                json["data"]["provider_dispatched"].as_bool(),
                provider_dispatched,
                "{json}"
            );
            assert!(!stand.calls().exists(), "{connection}");
            assert!(!stand.base.exists(), "{connection}");
            assert!(!stand.owner_marker().exists(), "{connection}");
        }
    }
}

#[cfg(windows)]
#[test]
fn a_dt_restore_with_safe_raw_options_uses_only_its_own_license_log_and_masks_credentials() {
    let stand = Stand::without_source_sets();
    fs::write(
        stand.root.path().join("v8project.local.yaml"),
        r#"infobases:
  origin:
    connection: '/F ib /N "synthetic user" /P "test secret"'
"#,
    )
    .unwrap();
    let input = stand.root.path().join("test.dt");
    fs::write(&input, b"database image").unwrap();
    let output = stand
        .command(&["--input", input.to_str().unwrap()])
        .env("V8_RUNNER_FAKE_RESTORE_EXIT", "1")
        .env("V8_RUNNER_FAKE_RESTORE_OUT", LICENSE_UNAVAILABLE)
        .env(
            "V8_RUNNER_FAKE_RESTORE_STDIO",
            "synthetic user: test secret",
        )
        .output()
        .unwrap();
    let json = envelope(&output);
    assert_eq!(output.status.code(), Some(4), "{json}");
    assert_eq!(json["error"]["code"], "platform_failure", "{json}");
    assert_eq!(
        json["data"]["platform_cause"], "platform_license_unavailable",
        "{json}"
    );
    assert!(!json.to_string().contains("synthetic user"), "{json}");
    assert!(!json.to_string().contains("test secret"), "{json}");
    assert!(!stand.base.exists());
    assert!(!stand.owner_marker().exists());
}

#[cfg(windows)]
#[test]
fn a_failed_dt_restore_can_be_retried_at_the_same_target_without_publishing_partial_files() {
    let stand = Stand::without_source_sets_at("Новая ИБ");
    fs::create_dir(&stand.base).unwrap();
    fs::write(stand.base.join("notes.txt"), b"operator notes").unwrap();
    let neighbor = stand.root.path().join("neighbor.txt");
    fs::write(&neighbor, b"neighbor data").unwrap();
    let input = stand.root.path().join("снимок с данными.dt");
    fs::write(&input, b"original image").unwrap();
    let args = ["--input", input.to_str().unwrap()];
    let unchanged_outside = || {
        assert_eq!(fs::read(&input).unwrap(), b"original image");
        assert_eq!(fs::read(&neighbor).unwrap(), b"neighbor data");
        assert_eq!(stand.read("notes.txt"), "operator notes");
    };

    for attempt in 1..=3 {
        let output = stand
            .command(&args)
            .env("V8_RUNNER_FAKE_RESTORE_EXIT", "1")
            .env("V8_RUNNER_FAKE_RESTORE_OUT", LICENSE_UNAVAILABLE)
            .env("V8_RUNNER_FAKE_RESTORE_PARTIAL", "1")
            .env("V8_RUNNER_FAKE_RESTORE_COMPANIONS", "1")
            .output()
            .expect("run v8-runner");
        let result = envelope(&output);
        assert_eq!(output.status.code(), Some(4), "{result}");
        assert_eq!(result["error"]["code"], "platform_failure");
        assert_eq!(result["data"]["provider_dispatched"], true);
        assert_eq!(
            result["data"]["platform_cause"], "platform_license_unavailable",
            "attempt {attempt}: {result}"
        );
        assert!(!stand.owner_marker().exists());
        let names: Vec<_> = fs::read_dir(&stand.base)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["notes.txt"], "{result}");
        unchanged_outside();
    }

    let output = stand
        .command(&args)
        .env("V8_RUNNER_FAKE_RESTORE_COMPANIONS", "1")
        .output()
        .expect("retry v8-runner");
    let result = envelope(&output);
    assert!(output.status.success(), "{result}");
    for (path, bytes) in [
        ("1Cv8.1CD", "original image"),
        ("1Cv8.1CL", "restore lock"),
        ("1Cv8snc.1CD", "restore sessions"),
        ("1Cv8tmp.1CD.cfl", "restore temporary state"),
        ("1Cv8Log/1Cv8.lgf", "restore event log"),
        ("1Cv8FTxt/1Cv8.dat", "restore full text index"),
    ] {
        assert_eq!(stand.read(path), bytes, "{path}");
    }
    assert!(stand.owner_marker().is_file());
    unchanged_outside();
    let targets = restore_targets(&stand);
    assert_eq!(targets.len(), 4);
    let unique_targets: std::collections::HashSet<_> = targets.iter().collect();
    assert_eq!(unique_targets.len(), targets.len(), "{targets:?}");
}

#[cfg(windows)]
fn change_target_after_fake_restore(command: &mut Command, change: impl FnOnce() + Send) -> Output {
    use std::io::{ErrorKind, Write as _};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("loopback rendezvous");
    command.env(
        "V8_RUNNER_FAKE_RESTORE_RENDEZVOUS",
        listener.local_addr().unwrap().to_string(),
    );
    listener.set_nonblocking(true).unwrap();
    std::thread::scope(|scope| {
        let competitor = scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _peer)) => break stream,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "fake restore never finished populating the stage"
                        );
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("restore rendezvous failed: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            change();
            stream.write_all(b"1").expect("release fake platform");
        });
        let output = command.output();
        competitor.join().expect("concurrent target change");
        output.expect("run v8-runner")
    })
}

#[cfg(windows)]
#[test]
fn a_dt_restore_never_overwrites_a_late_foreign_base_or_a_conflicting_sidecar() {
    for (collision, late) in [("1Cv8.1CD", true), ("1Cv8.1CL", false), ("1Cv8.1CL", true)] {
        let stand = Stand::without_source_sets_at("Новая ИБ");
        fs::create_dir(&stand.base).unwrap();
        fs::write(stand.base.join("notes.txt"), b"operator notes").unwrap();
        let conflict_path = stand.base.join(collision);
        if !late {
            fs::write(&conflict_path, b"foreign contents").unwrap();
        }
        let input = stand.root.path().join("снимок с данными.dt");
        fs::write(&input, b"original image").unwrap();
        let mut command = stand.command(&["--input", input.to_str().unwrap()]);
        command.env("V8_RUNNER_FAKE_RESTORE_COMPANIONS", "1");
        let output = if late {
            change_target_after_fake_restore(&mut command, || {
                use std::io::Write as _;

                let mut foreign = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&conflict_path)
                    .expect("final target stays free while the stage is populated");
                foreign.write_all(b"foreign contents").unwrap();
            })
        } else {
            command.output().expect("run v8-runner")
        };
        let result = envelope(&output);
        assert!(
            !output.status.success(),
            "{collision}, late={late}: {result}"
        );
        assert_eq!(fs::read(conflict_path).unwrap(), b"foreign contents");
        assert_eq!(stand.read("notes.txt"), "operator notes");
        assert_eq!(fs::read(input).unwrap(), b"original image");
        assert!(!stand.owner_marker().exists(), "{result}");
        let mut remaining: Vec<_> = fs::read_dir(&stand.base)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        remaining.sort_unstable();
        assert_eq!(remaining, [collision, "notes.txt"], "{result}");
        if late {
            assert_eq!(restore_targets(&stand).len(), 1, "{result}");
        }
    }
}

#[cfg(windows)]
#[test]
fn a_dt_restore_refuses_publication_if_the_selected_path_junction_changes() {
    let mut stand = Stand::without_source_sets();
    let original_parent = stand.root.path().join("original parent");
    let foreign_parent = stand.root.path().join("foreign parent");
    let alias = stand.root.path().join("selected parent");
    stand.base = original_parent.join("ib");
    let foreign_base = foreign_parent.join("ib");
    let logical_base = alias.join("ib");
    fs::create_dir_all(&stand.base).unwrap();
    fs::create_dir_all(&foreign_base).unwrap();
    fs::write(stand.base.join("notes.txt"), b"original notes").unwrap();
    fs::write(foreign_base.join("1Cv8.1CD"), b"foreign base").unwrap();
    fs::write(foreign_base.join("notes.txt"), b"foreign notes").unwrap();
    let owner_file = ".ib.v8-runner.owners.json";
    let foreign_owner = foreign_parent.join(owner_file);
    let owner_contents = br#"{"version":2,"owners":[]}"#;
    fs::write(&foreign_owner, owner_contents).unwrap();
    junction::create(&original_parent, &alias).expect("junction to original parent");

    let profile = stand.root.path().join("v8project.local.yaml");
    let recipe = format!(
        "infobases:\n  origin:\n    connection: 'File={}'\n",
        logical_base.display()
    );
    fs::write(&profile, &recipe).unwrap();
    let input = stand.root.path().join("snapshot input.dt");
    fs::write(&input, b"staged image").unwrap();
    let mut command = stand.command(&["--input", input.to_str().unwrap()]);
    command.env("V8_RUNNER_FAKE_RESTORE_COMPANIONS", "1");
    let output = change_target_after_fake_restore(&mut command, || {
        fs::remove_dir(&alias).expect("remove only the old junction");
        junction::create(&foreign_parent, &alias).expect("junction to foreign parent");
    });

    let result = envelope(&output);
    assert_eq!(output.status.code(), Some(3), "{result}");
    assert_eq!(result["error"]["code"], "runtime_failure", "{result}");
    assert_eq!(result["data"]["provider_dispatched"], true, "{result}");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("the configured file address changed during DT publication"),
        "{result}"
    );
    assert_eq!(
        fs::canonicalize(&logical_base).unwrap(),
        fs::canonicalize(&foreign_base).unwrap()
    );
    assert_eq!(stand.read("notes.txt"), "original notes");
    assert_eq!(
        fs::read(foreign_base.join("1Cv8.1CD")).unwrap(),
        b"foreign base"
    );
    assert_eq!(
        fs::read(foreign_base.join("notes.txt")).unwrap(),
        b"foreign notes"
    );
    assert_eq!(
        fs::read(logical_base.join("1Cv8.1CD")).unwrap(),
        b"foreign base"
    );
    assert!(!original_parent.join(owner_file).exists());
    assert_eq!(fs::read(&foreign_owner).unwrap(), owner_contents);
    assert_eq!(fs::read(alias.join(owner_file)).unwrap(), owner_contents);
    assert_eq!(fs::read(&profile).unwrap(), recipe.as_bytes());
    assert_eq!(fs::read(&input).unwrap(), b"staged image");

    let names_in = |path: &Path| {
        let mut names: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_unstable();
        names
    };
    assert_eq!(names_in(&stand.base), ["notes.txt"]);
    assert_eq!(names_in(&foreign_base), ["1Cv8.1CD", "notes.txt"]);
    let targets = restore_targets(&stand);
    assert_eq!(targets.len(), 1);
    let stage = targets[0].parent().unwrap();
    assert!(!stage.exists(), "confirmed refusal left '{stage:?}'");
    junction::delete(&alias).expect("remove test junction");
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
    let image = stand.root.path().join("snapshot input.dt");
    fs::write(&image, b"database image").unwrap();
    let image_args = ["--input", image.to_str().unwrap()];

    for args in [&["--empty"][..], &input_args, &image_args] {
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
