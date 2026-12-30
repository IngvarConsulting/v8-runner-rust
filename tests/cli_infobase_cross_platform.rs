mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::tempdir;

use support::compile_fake_designer;

fn write_config(root: &Path, platform: &Path) -> PathBuf {
    let project = root.join("project");
    let work = root.join("work");
    let infobase = root.join("ib");
    fs::create_dir_all(&project).expect("project");
    fs::create_dir_all(&work).expect("work");
    fs::create_dir_all(&infobase).expect("infobase");
    fs::write(infobase.join("1Cv8.1CD"), "database").expect("infobase file");
    let config = root.join("v8project.yaml");
    fs::write(
        &config,
        format!(
            "workPath: '{}'\nformat: DESIGNER\nproviders:\n  push: designer\n  pull: designer\n  download: designer\n  infobase.dump: designer\n  infobase.restore: designer\ninfobase:\n  connection: 'File={}'\nsource-set: []\ntools:\n  platform:\n    path: '{}'\n",
            work.display(),
            infobase.display(),
            platform.display(),
),
    )
    .expect("config");
    config
}

fn run_json(config: &Path, arguments: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(config)
        .arg("--json-message")
        .args(arguments)
        .output()
        .expect("run v8-runner");
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON envelope")
}

#[cfg(windows)]
#[test]
fn cold_yaxunit_creation_will_not_publish_over_a_late_target() {
    use std::io::{Read, Write};

    let sandbox = tempdir().expect("workspace");
    let root = sandbox.path();
    let platform = compile_fake_designer(&root.join("platform"));
    fs::copy(&platform, platform.with_file_name("ibcmd.exe")).expect("ibcmd");
    fs::copy(&platform, platform.with_file_name("1cv8c.exe")).expect("thin client");
    let config = root.join("v8project.yaml");
    fs::write(&config, format!(
        "workPath: work\nformat: DESIGNER\nsource-set:\n  - {{ name: Tests, type: EXTENSION, path: Tests, dependsOn: [YaXUnit] }}\n  - {{ name: Main, type: CONFIGURATION, path: Main }}\n  - {{ name: YaXUnit, type: EXTENSION, path: YaXUnit, dependsOn: [Main] }}\n  - {{ name: Plain, type: EXTENSION, path: Plain, dependsOn: [Main] }}\nproviders:\n  push: ibcmd\ntools:\n  platform:\n    path: '{}'\n",
        platform.parent().expect("platform directory").display()
    )).expect("project");
    fs::write(
        root.join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: File=./.local/infobases/origin/db\n",
    )
    .expect("local profile");
    let target = root.join(".local/infobases/origin/db");
    fs::create_dir_all(target.parent().expect("target parent")).expect("parent");
    for name in ["Main", "YaXUnit", "Tests", "Plain"] {
        let directory = root.join(name);
        fs::create_dir(&directory).expect("source directory");
        fs::write(directory.join("Configuration.xml"), format!(
            "<MetaDataObject><Configuration><Properties><Name>{name}</Name></Properties></Configuration></MetaDataObject>"
        )).expect("source descriptor");
    }
    let arguments = [
        "--infobase",
        "origin",
        "--json-message",
        "infobase",
        "create",
        "--source-set",
        "Tests",
    ];
    let local = root.join("v8project.local.yaml");
    let profile = fs::read_to_string(&local).unwrap();
    fs::write(&local, format!("{profile}working-copy: missing\n")).unwrap();
    for extra in [&["--dry-run"][..], &[]] {
        let output = support::v8_runner_command()
            .arg("--config")
            .arg(&config)
            .args(arguments)
            .args(extra)
            .output()
            .unwrap();
        let refused: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(2), "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .is_some_and(
                    |reason| reason.contains("working-copy") && reason.contains("does not exist")
                ),
            "{refused}"
        );
        assert!(!target.exists());
    }
    fs::write(&local, profile).unwrap();
    let planned = run_json(
        &config,
        &[
            "--infobase",
            "origin",
            "infobase",
            "create",
            "--source-set",
            "Tests",
            "--dry-run",
        ],
    );
    assert_eq!(planned["data"]["preparation"]["publication"], "planned");
    assert_eq!(planned["data"]["provider_dispatched"], false);
    assert_eq!(
        planned["data"]["steps"]
            .as_array()
            .expect("plan")
            .iter()
            .filter(|step| step["action"] == "prepare_source_set")
            .map(|step| step["target"].as_str().expect("name"))
            .collect::<Vec<_>>(),
        ["Main", "YaXUnit", "Tests"]
    );
    assert!(!target.exists());
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("collision gate");
    listener.set_nonblocking(true).expect("nonblocking accept");
    let mut runner = support::v8_runner_command()
        .arg("--config")
        .arg(&config)
        .args(arguments)
        .args(["--trust-extension", "YaXUnit"])
        .env("V8_RUNNER_FAKE_COLD", "1")
        .env(
            "V8_RUNNER_FAKE_COLD_COLLISION_GATE",
            listener.local_addr().expect("address").to_string(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start first creation");
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut gate = loop {
        match listener.accept() {
            Ok((gate, _)) => break gate,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                if runner.try_wait().expect("child state").is_some() {
                    let output = runner.wait_with_output().expect("child output");
                    panic!(
                        "runner stopped before publish: {}",
                        String::from_utf8_lossy(&output.stdout)
                    );
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                let _ = runner.kill();
                let _ = runner.wait();
                panic!("stage did not reach collision gate: {error}");
            }
        }
    };
    gate.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("bounded gate");
    let mut ready = [0];
    gate.read_exact(&mut ready).expect("staging ready");
    assert_eq!(ready, [1]);
    fs::create_dir(&target).expect("independent target");
    let foreign = target.join("1Cv8.1CD");
    fs::write(&foreign, b"independent file").expect("foreign contents");
    gate.write_all(&[1]).expect("release stage");
    let output = runner.wait_with_output().expect("runner answer");
    let result: Value = serde_json::from_slice(&output.stdout).expect("JSON result");
    assert_eq!(output.status.code(), Some(2), "{result}");
    assert_eq!(result["error"]["code"], "target_exists", "{result}");
    assert_eq!(
        result["data"]["preparation"]["publication"], "not_published",
        "{result}"
    );
    assert_eq!(result["data"]["provider_dispatched"], true);
    assert!(result["data"]["preparation"]
        .get("trusted_extensions")
        .is_none());
    assert_eq!(
        fs::read(&foreign).expect("foreign 1CD"),
        b"independent file"
    );
    assert!(!target.with_file_name("generation.json").exists());
    assert!(fs::read_dir(target.parent().expect("target parent"))
        .expect("target entries")
        .flatten()
        .all(|entry| !entry
            .file_name()
            .to_string_lossy()
            .starts_with(".v8-runner-test-seed-")));

    let output = support::v8_runner_command()
        .arg("--config")
        .arg(&config)
        .args(arguments)
        .output()
        .expect("early refusal");
    let result: Value = serde_json::from_slice(&output.stdout).expect("JSON result");
    assert_eq!(output.status.code(), Some(2), "{result}");
    assert_eq!(result["error"]["code"], "target_exists", "{result}");
    assert_eq!(result["data"]["provider_dispatched"], false);
    assert_eq!(
        fs::read(&foreign).expect("foreign 1CD"),
        b"independent file"
    );

    let published = target.with_file_name("published");
    fs::write(
        root.join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: File=./.local/infobases/origin/published\n",
    )
    .expect("new declared file target");
    let successful = |args: &[&str]| {
        let output = support::v8_runner_command()
            .arg("--config")
            .arg(&config)
            .args(args)
            .env("V8_RUNNER_FAKE_COLD", "1")
            .env("V8_RUNNER_FAKE_PLATFORM_JUNIT", root.join("junit.xml"))
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", root.join("native-calls"))
            .output()
            .expect("runner answer");
        let answer: Value = serde_json::from_slice(&output.stdout).expect("JSON result");
        assert!(output.status.success(), "{answer}");
        answer
    };
    let invalid = support::v8_runner_command()
        .arg("--config")
        .arg(&config)
        .args(arguments)
        .args(["--dry-run", "--trust-extension", "Main"])
        .output()
        .expect("scope refusal");
    let refused: Value = serde_json::from_slice(&invalid.stdout).expect("JSON refusal");
    assert!(!invalid.status.success() && refused["data"]["provider_dispatched"] == false);
    assert!(!published.exists());
    let created = successful(
        &[
            arguments.as_slice(),
            &["--trust-extension", "YaXUnit", "--trust-extension", "Tests"],
        ]
        .concat(),
    );
    assert_eq!(
        created["data"]["preparation"]["trusted_extensions"],
        serde_json::json!(["YaXUnit", "Tests"])
    );
    assert!(published.join("fake-trusted-YAXUNIT").is_file());
    assert!(published.join("fake-trusted-Tests").is_file());
    assert!(created["data"]["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .any(|step| step["target"] == "YaXUnit"
            && step["action"] == "configure_extension"
            && step["status"] == "ok"));
    assert_eq!(created["data"]["preparation"]["publication"], "published");
    assert_eq!(
        fs::read(published.join("1Cv8.1CD")).expect("our 1CD"),
        b"staged database"
    );
    let ledger: Value = serde_json::from_slice(
        &fs::read(published.with_file_name("generation.json")).expect("saved generations"),
    )
    .expect("ledger");
    for set in ["Main", "YaXUnit", "Tests"] {
        assert_eq!(ledger[set]["tool"], "ibcmd");
        assert_eq!(ledger[set]["token"], "1".repeat(40));
    }
    fs::write(
        root.join("junit.xml"),
        r#"<testsuite name="Spec"><testcase name="pass" /></testsuite>"#,
    )
    .expect("green JUnit");
    fs::write(root.join("native-calls"), "").expect("clear runner trace");
    let tested = successful(&[
        "--infobase",
        "origin",
        "--json-message",
        "test",
        "yaxunit",
        "--source-set",
        "Tests",
        "all",
    ]);
    assert_eq!(tested["data"]["report"]["summary"]["passed"], 1);
    let calls =
        fs::read_to_string(root.join("native-calls")).expect("native read-only preparation");
    assert!(calls.contains("RunUnitTests="), "{calls}");
    assert!(
        !calls.contains("\"import\"") && !calls.contains("\"apply\""),
        "{calls}"
    );
    assert_eq!(fs::read(foreign).expect("foreign 1CD"), b"independent file");

    fs::write(
        root.join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: File=./.local/infobases/origin/plain-db\n",
    )
    .expect("new independent file target");
    let plain = successful(&[
        "--infobase",
        "origin",
        "--json-message",
        "infobase",
        "create",
        "--source-set",
        "Plain",
        "--trust-extension",
        "Plain",
    ]);
    assert_eq!(
        plain["data"]["preparation"]["trusted_extensions"],
        serde_json::json!(["Plain"])
    );
    let steps = plain["data"]["steps"].as_array().expect("steps");
    assert!(steps
        .iter()
        .all(|step| step["target"] != "YaXUnit" && step["target"] != "Tests"));
    assert!(published
        .with_file_name("plain-db")
        .join("fake-trusted-Plain")
        .is_file());
}

#[test]
fn yaxunit_reports_owned_tags_and_reruns_the_exact_case_context() {
    let root = tempdir().expect("test root");
    let project = root.path();
    let platform = compile_fake_designer(&project.join("platform"));
    fs::copy(
        &platform,
        platform.with_file_name(format!("1cv8c{}", std::env::consts::EXE_SUFFIX)),
    )
    .expect("thin client fixture");
    fs::copy(
        &platform,
        platform.with_file_name(format!("ibcmd{}", std::env::consts::EXE_SUFFIX)),
    )
    .expect("ibcmd fixture");
    let ib = project.join("ib");
    fs::create_dir(&ib).expect("infobase");
    fs::write(ib.join("1Cv8.1CD"), "database").expect("infobase file");
    for name in ["Main", "YaXUnit", "Tests"] {
        let sources = project.join(name);
        fs::create_dir(&sources).expect("source set");
        fs::write(
            sources.join("Configuration.xml"),
            format!("<MetaDataObject><Configuration><Properties><Name>{name}</Name></Properties></Configuration></MetaDataObject>"),
        )
        .expect("native source descriptor");
    }
    let config = project.join("v8project.yaml");
    fs::write(
        &config,
        format!(
            "workPath: work\nformat: DESIGNER\nproviders:\n  push: ibcmd\nsource-set:\n  - {{ name: Main, type: CONFIGURATION, path: Main }}\n  - {{ name: YaXUnit, type: EXTENSION, path: YaXUnit, dependsOn: [Main] }}\n  - {{ name: tests, type: EXTENSION, path: Tests, dependsOn: [YaXUnit] }}\ntools:\n  platform:\n    path: '{}'\n",
            platform.parent().expect("platform directory").display(),
        ),
    )
    .expect("project config");
    fs::write(
        project.join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: File=./ib\n",
    )
    .expect("named infobase");
    use support::memory::{Base, Set};
    support::memory::remember_base(
        project,
        "origin",
        Base::File(&ib),
        &[
            Set::configuration("Main", &project.join("Main")),
            Set::extension("YaXUnit", &project.join("YaXUnit")),
            Set::extension("tests", &project.join("Tests")),
        ],
    );

    let ledger = project.join(".local/infobases/origin/generation.json");
    let mut generations: Value =
        serde_json::from_slice(&fs::read(&ledger).expect("generation ledger")).expect("JSON");
    for record in generations
        .as_object_mut()
        .expect("generation records")
        .values_mut()
    {
        record["tool"] = Value::from("ibcmd");
    }
    fs::write(
        &ledger,
        serde_json::to_vec(&generations).expect("generation JSON"),
    )
    .expect("writer evidence");

    let fixture = project.join("fixture.xml");
    let captured = project.join("test-config.json");
    let run = |args: &[&str]| {
        let output = support::v8_runner_command()
            .arg("--config")
            .arg(&config)
            .args([
                "--infobase",
                "origin",
                "--json-message",
                "test",
                "yaxunit",
                "--source-set",
                "tests",
            ])
            .args(args)
            .env("V8_RUNNER_FAKE_PLATFORM_JUNIT", &fixture)
            .env("V8_RUNNER_FAKE_PLATFORM_YAXUNIT_CONFIG", &captured)
            .env("V8_RUNNER_FAKE_PLATFORM_GENERATION", "0".repeat(40))
            .output()
            .expect("run YaXUnit");
        let receipt: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)));
        (output.status.success(), receipt)
    };

    const CLIENT_CASE: &str = r#"<testcase name="display name" classname="Spec.Check" context="ТолстыйКлиент">
        <properties>
            <property name="tag" value="client&amp;smoke"/>
            <property name="tag" value="case-only"/>
            <property name="tag" value="Pwd=fixture-secret"/>
            <property name="tag" value=""/>
            <property name="tag"/>
        </properties>
        <failure message="assertion"/>
    </testcase>"#;
    fs::write(
        &fixture,
        format!(
            r#"<testsuites>
            <properties><property name="tag" value="root-only"/></properties>
            <testsuite name="Spec" context="Сервер">
                <properties>
                    <property name="tag" value="suite&amp;smoke"/>
                    <property name="tag" value="suite-only"/>
                    <property name="category" value="not-a-tag"/>
                    <wrapper><property name="tag" value="nested-only"/></wrapper>
                </properties>
                {CLIENT_CASE}
                <testcase name="same method" classname="Spec.Check" context="Сервер"/>
                <testcase name="legacy entry" classname="Spec.Legacy"/>
                <testcase name="redaction probe" classname="Spec.Probe" context="Pwd=context-secret"/>
            </testsuite>
        </testsuites>"#
        ),
    )
    .expect("mixed native JUnit");
    let (success, first) = run(&["all"]);
    let data = &first["data"];
    assert!(!success && data["error_kind"] == "test_failures", "{first}");
    let suite = &data["report"]["suites"][0];
    assert_eq!(
        suite["tags"],
        serde_json::json!(["suite&smoke", "suite-only"])
    );
    assert_eq!(suite["context"], "Сервер");
    let case = &suite["cases"][0];
    assert_eq!(
        case["tags"],
        serde_json::json!(["client&smoke", "case-only", "Pwd=***"])
    );
    assert_eq!(case["context"], "ТолстыйКлиент");
    assert_eq!(case["status"], "FAILED");
    assert_eq!(suite["cases"][1]["class_name"], case["class_name"]);
    assert_eq!(suite["cases"][1]["context"], "Сервер");
    assert!(suite["cases"][1].get("tags").is_none());
    assert!(suite["cases"][2].get("context").is_none());
    assert_eq!(suite["cases"][3]["context"], "Pwd=***");
    assert!(!first.to_string().contains("context-secret"));
    assert_eq!(data["execution"]["payload"], data["report"]);
    assert!(Path::new(
        data["retained_paths"]["junit_xml"]
            .as_str()
            .expect("red JUnit")
    )
    .is_file());

    let identifier = format!(
        "{}.{}",
        case["class_name"].as_str().expect("native test name"),
        case["context"]
            .as_str()
            .or_else(|| suite["context"].as_str())
            .expect("native context"),
    );
    fs::write(
        &fixture,
        r#"<testsuite name="Spec" context="Сервер"><testcase name="display name" classname="Spec.Check" context="ТолстыйКлиент"/></testsuite>"#,
    )
    .expect("successful rerun JUnit");
    let (success, repeated) = run(&["rerun", "--test", &identifier]);
    assert!(success, "{repeated}");
    let capture: Value = serde_json::from_slice(&fs::read(captured).expect("generated filter"))
        .expect("YaXUnit configuration");
    assert_eq!(
        capture["filter"],
        serde_json::json!({"extensions": ["Tests"], "tests": ["Spec.Check.ТолстыйКлиент"]}),
    );
    let repeated_data = &repeated["data"];
    assert_eq!(repeated_data["report"]["summary"]["total"], 1);
    assert_eq!(repeated_data["report"]["summary"]["passed"], 1);
    assert!(repeated_data["report"]["suites"][0].get("tags").is_none());
    assert!(repeated_data["retained_paths"].is_null());
    assert_eq!(
        fs::read_dir(project.join("work/temp/yaxunit/runs"))
            .expect("runs")
            .count(),
        1
    );
}

#[test]
fn yaxunit_retains_the_native_junit_only_when_requested_on_success() {
    const GREEN: &str = r#"<testsuites><testsuite name="Spec"><testcase name="pass" classname="Spec.Pass"/></testsuite></testsuites>"#;
    const MIXED: &str = r#"<testsuites><testsuite name="Spec"><testcase name="pass"/><testcase name="fail"><failure message="assertion"/></testcase><testcase name="error"><error message="exception"/></testcase></testsuite></testsuites>"#;
    let root = tempdir().expect("test root");
    let platform = compile_fake_designer(&root.path().join("platform"));
    fs::copy(
        &platform,
        platform.with_file_name(format!("1cv8c{}", std::env::consts::EXE_SUFFIX)),
    )
    .expect("thin client fixture");
    let config = write_config(root.path(), &platform);
    let fixture = root.path().join("fixture.xml");
    let run = |args: &[&str], events: bool| {
        let mut command = support::v8_runner_command();
        command.arg("--config").arg(&config).arg("--json-message");
        if events {
            command.args(["--events", "-"]);
        }
        let output = command
            .args(["test", "--full", "yaxunit"])
            .args(args)
            .env("V8_RUNNER_FAKE_PLATFORM_JUNIT", &fixture)
            .output()
            .expect("run YaXUnit");
        let text = String::from_utf8(output.stdout).expect("UTF-8 CLI output");
        let receipt: Value = serde_json::from_str(if events {
            assert!(text.lines().count() > 1, "{text}");
            text.lines().last().expect("terminal envelope")
        } else {
            &text
        })
        .unwrap_or_else(|error| {
            panic!(
                "{error}: {text}, {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.success(), receipt)
    };

    let runs = root.path().join("work/temp/yaxunit/runs");
    fs::write(&fixture, GREEN).expect("green JUnit");
    let (success, cleaned) = run(&["all"], false);
    assert!(
        success && cleaned["data"]["retained_paths"].is_null(),
        "{cleaned}"
    );
    assert_eq!(fs::read_dir(&runs).expect("runs").count(), 0);

    let outside = tempdir().expect("outside the project");
    let rejected = support::v8_runner_command()
        .arg("--config")
        .arg(&config)
        .arg("--workdir")
        .arg(outside.path())
        .args(["--json-message", "test", "yaxunit", "--retain-junit", "all"])
        .env("V8_RUNNER_FAKE_PLATFORM_JUNIT", &fixture)
        .output()
        .expect("reject a run directory outside the project");
    assert!(!rejected.status.success());
    let response = String::from_utf8_lossy(&rejected.stdout);
    assert!(response.contains("--retain-junit requires"), "{response}");
    assert!(!outside.path().join("temp/yaxunit").exists());

    let mut previous = Vec::new();
    for scope in [
        &["all", "--retain-junit"][..],
        &["--retain-junit", "module", "Spec"][..],
    ] {
        let (success, receipt) = run(scope, scope.contains(&"module"));
        assert!(success && receipt["ok"] == true, "{scope:?}: {receipt}");
        assert_eq!(receipt["data"]["report"]["summary"]["total"], 1);
        let paths = &receipt["data"]["retained_paths"];
        let run_dir = PathBuf::from(paths["run_dir"].as_str().expect("retained directory"));
        let report = Path::new(paths["junit_xml"].as_str().expect("retained report"));
        assert!(run_dir.starts_with(&runs), "{run_dir:?}");
        assert!(!previous.contains(&run_dir), "{run_dir:?}");
        assert_eq!(report, run_dir.join("report.xml"));
        assert_eq!(
            fs::read_to_string(report).expect("read retained report"),
            GREEN
        );
        assert!(!run_dir.join("run.inprogress").exists(), "{run_dir:?}");
        previous.push(run_dir);
    }

    fs::write(&fixture, MIXED).expect("mixed JUnit");
    let (success, receipt) = run(&["--retain-junit", "all"], false);
    assert!(!success, "{receipt}");
    let data = &receipt["data"];
    assert_eq!(data["error_kind"], "test_failures", "{receipt}");
    assert_eq!(data["report"]["summary"]["passed"], 1);
    assert_eq!(data["report"]["summary"]["failed"], 1);
    assert_eq!(data["report"]["summary"]["errors"], 1);
    let path = data["retained_paths"]["junit_xml"]
        .as_str()
        .expect("failed JUnit path");
    assert_eq!(
        fs::read_to_string(path).expect("read failure report"),
        MIXED
    );
}

#[test]
fn a_root_designers_push_skips_project_files_and_old_rows_but_keeps_dump_resources() {
    let stand = tempdir().expect("test stand");
    let platform = compile_fake_designer(&stand.path().join("platform"));
    let payloads = [
        "Ext/ManagedApplicationModule.bsl",
        "Ext/ClientApplicationInterface.xml",
        "CommonTemplates/Help/Ext/Template.txt",
        "CommonTemplates/Layout/Ext/Template.xml",
    ];

    for (case, path, git) in [
        ("root-scan", ".", false),
        ("root-git", ".", true),
        ("subdir", "src", false),
    ] {
        let root = stand.path().join(case);
        let project = root.join("project");
        let sources = if path == "." {
            project.clone()
        } else {
            project.join(path)
        };
        let ib = root.join("ib");
        fs::create_dir_all(&sources).expect("sources");
        fs::create_dir_all(&ib).expect("infobase directory");
        fs::write(ib.join("1Cv8.1CD"), "fake database").expect("fake base");

        let config = project.join("v8project.yaml");
        let local = project.join("v8project.local.yaml");
        let yaml = format!(
            "workPath: '{}'
format: DESIGNER
providers:
  push: designer
source-set:
  - name: main
    type: CONFIGURATION
    path: {path}
tools:
  platform:
    path: '{}'
",
            root.join("work").display(),
            platform.display(),
        );
        let local_yaml = format!(
            "infobases:
  origin:
    connection: 'File={}'
",
            ib.display()
        );
        fs::write(&config, &yaml).expect("project config");
        fs::write(&local, &local_yaml).expect("local config");
        fs::write(project.join(".gitignore"), "# initial\n").expect("gitignore");
        fs::write(sources.join("keep-local.txt"), "initial").expect("local note");
        fs::write(sources.join("Configuration.xml"), "<Configuration/>\n").expect("descriptor");
        if path == "." {
            // Module descriptor expansion would otherwise infer this project file from Ext/.
            fs::write(sources.join("Ext.xml"), "<ProjectSettings/>\n").expect("project XML");
        }
        for relative in payloads {
            let file = sources.join(relative);
            fs::create_dir_all(file.parent().expect("payload directory")).expect("directory");
            fs::write(file, b"initial").expect("dump payload");
        }
        let support_settings = sources.join("Ext/ParentConfigurations.bin");
        fs::write(&support_settings, b"initial").expect("initial support settings");
        if git {
            support::commit_sources(&project);
        }

        let calls = root.join("platform.calls");
        let list = root.join("partial-list.txt");
        let run = |mode: &[&str]| {
            let output = support::v8_runner_command()
                .current_dir(&project)
                .arg("--config")
                .arg(&config)
                .args(["--infobase", "origin", "--json-message", "push", "main"])
                .args(mode)
                .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
                .env("V8_RUNNER_FAKE_PLATFORM_LOAD_LIST", &list)
                .output()
                .expect("run push");
            assert!(
                output.status.success(),
                "{case}: stdout={} stderr={}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<Value>(&output.stdout).expect("JSON envelope")
        };

        let seed = run(&["--force"]);
        assert_eq!(seed["data"]["steps"][0]["mode"], "full", "{case}: {seed}");
        let memory = project.join(".local/infobases/origin/hashes/main.redb");
        if path == "." {
            // Simulate old memory, preserving the real set binding, generation and hash kind.
            // The missing row would look like a deletion and force a full load if compared.
            let service = ".BuIlD";
            let service_dir = project.join(service);
            fs::create_dir(&service_dir).expect("mixed-case service folder");
            let stale_service_file = if project.join(".build").is_dir() {
                fs::write(service_dir.join("new.bsl"), b"cache, not a source")
                    .expect("untracked service file");
                Some(".BuIlD/retired.bsl")
            } else {
                fs::remove_dir(service_dir).expect("separate directory on this filesystem");
                None
            };

            let database = redb::Database::open(&memory).expect("memory database");
            let tx = database.begin_write().expect("seed old rows");
            {
                let mut times = tx
                    .open_table(redb::TableDefinition::<&str, u64>::new("files_mtime"))
                    .expect("mtime table");
                let mut hashes = tx
                    .open_table(redb::TableDefinition::<&str, &str>::new("files_hash"))
                    .expect("hash table");
                for sibling in [
                    ".gitignore",
                    "v8project.yaml",
                    "v8project.local.yaml",
                    "keep-local.txt",
                    "retired-project.txt",
                ]
                .into_iter()
                .chain(stale_service_file)
                {
                    times.insert(sibling, 0).expect("old mtime");
                    hashes
                        .insert(sibling, "0123456789abcdef0123456789abcdef01234567")
                        .expect("old hash");
                }
            }
            tx.commit().expect("remember legacy rows");
        }

        fs::write(
            &config,
            format!(
                "{yaml}# edited
"
            ),
        )
        .expect("edit project config");
        fs::write(
            &local,
            format!(
                "{local_yaml}# edited
"
            ),
        )
        .expect("edit local config");
        fs::write(
            project.join(".gitignore"),
            "# edited\n/retired-project.txt\n",
        )
        .expect("edit gitignore");
        fs::write(sources.join("keep-local.txt"), "edited note").expect("edit local note");
        for relative in payloads {
            fs::write(sources.join(relative), b"edited payload").expect("edit dump payload");
        }

        if git {
            let status = Command::new("git")
                .arg("-C")
                .arg(&project)
                .args(["status", "--porcelain=v2", "--", "."])
                .env("GIT_OPTIONAL_LOCKS", "0")
                .output()
                .expect("read fixture Git status");
            assert!(status.status.success(), "{:?}", status.stderr);
            let changed = String::from_utf8(status.stdout).expect("UTF-8 fixture paths");
            for path in payloads {
                assert!(
                    changed.lines().any(|line| line.ends_with(path)),
                    "{path}: {changed}"
                );
            }
        }

        let memory_before_preview = fs::read(&memory).expect("initial memory");
        let calls_before_preview = fs::read(&calls).expect("initial platform calls");
        let mut expected = payloads
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<_>>();
        if path == "src" {
            expected.push("keep-local.txt".to_owned());
        }
        expected.sort_unstable();

        let preview = run(&["--dry-run"]);
        assert_eq!(
            preview["data"]["steps"][0]["mode"]["partial"]["file_count"],
            expected.len(),
            "{case}: {preview}",
        );
        assert_eq!(
            preview["data"]["detection"]["main"]["path"], "scan",
            "{case}: {preview}",
        );
        assert_eq!(
            preview["data"]["provider_dispatched"], false,
            "{case}: {preview}"
        );
        assert_eq!(
            fs::read(&memory).expect("memory after preview"),
            memory_before_preview
        );
        assert_eq!(
            fs::read(&calls).expect("calls after preview"),
            calls_before_preview
        );

        let actual = run(&[]);
        assert_eq!(
            actual["data"]["steps"][0]["mode"]["partial"]["file_count"],
            expected.len(),
            "{case}: {actual}",
        );
        let contents = fs::read_to_string(&list).expect("fake Designer received the load list");
        let mut delivered = contents
            .trim_start_matches('\u{feff}')
            .lines()
            .map(|line| line.replace('\\', "/"))
            .collect::<Vec<_>>();
        delivered.sort_unstable();
        assert_eq!(delivered, expected, "{case}: exact load list");

        // Support settings belong to the dump too, but require the whole source set.
        fs::write(&support_settings, b"edited support").expect("edit support settings");
        let preview = run(&["--dry-run"]);
        assert_eq!(
            preview["data"]["steps"][0]["mode"], "full",
            "{case}: {preview}"
        );
        let actual = run(&[]);
        assert_eq!(
            actual["data"]["steps"][0]["mode"], "full",
            "{case}: {actual}"
        );
        assert_eq!(
            actual["data"]["steps"][0]["applied"], true,
            "{case}: {actual}"
        );
    }
}

#[test]
fn download_state_db_passes_a_dotted_extension_name_to_the_provider() {
    const NAME: &str = "Демо.Документ";
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    fs::create_dir(root.path().join("project/extension")).expect("extension sources");
    let yaml = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        yaml.replace(
            "source-set: []",
            &format!(
                "source-set:\n  - name: {NAME}\n    type: EXTENSION\n    path: project/extension"
            ),
        ),
    )
    .expect("config with extension set");

    for (selector, stem) in [
        (&["--extension", NAME][..], "by-name"),
        (&[NAME][..], "by-set"),
    ] {
        let output = root.path().join(format!("{stem}.cfe"));
        let calls = root.path().join(format!("{stem}.calls"));
        let result = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
            .arg("--config")
            .arg(&config)
            .args(["--json-message", "download"])
            .args(selector)
            .args(["--state", "db", "--output"])
            .arg(&output)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
            .output()
            .expect("run download");
        assert!(
            result.status.success(),
            "{selector:?}: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        let envelope: Value = serde_json::from_slice(&result.stdout).expect("JSON envelope");
        assert_eq!(envelope["data"]["subject"]["name"], NAME, "{envelope}");
        assert_eq!(fs::read(&output).expect("published CFE"), b"payload");
        let argv = fs::read_to_string(&calls).expect("designer arguments");
        assert!(argv.contains("\"/DumpDBCfg\""), "{argv}");
        assert!(
            argv.contains(&format!("\"-Extension\", \"{NAME}\"")),
            "{argv}"
        );
    }
}

#[test]
fn download_rejects_empty_or_malformed_extension_names_before_dispatch() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let calls = root.path().join("platform.calls");
    let output = root.path().join("invalid.cfe");

    for name in ["", "Демо..Документ", "Демо/Документ", r"Демо\Документ"]
    {
        let result = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
            .arg("--config")
            .arg(&config)
            .args(["--json-message", "download", "--extension", name])
            .args(["--state", "db", "--output"])
            .arg(&output)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
            .output()
            .expect("run download");
        let envelope: Value = serde_json::from_slice(&result.stdout).expect("JSON envelope");
        assert_eq!(result.status.code(), Some(2), "{name:?}: {envelope}");
        assert_eq!(envelope["error"]["code"], "invalid_argument", "{envelope}");
        assert!(!calls.exists() && !output.exists(), "{name:?}");
    }
}

#[cfg(windows)]
#[test]
fn workdir_rejects_file_traversal_before_creating_a_directory() {
    let root = tempdir().expect("tempdir");
    fs::create_dir(root.path().join("src")).expect("source directory");
    fs::write(root.path().join("blocker"), "data").expect("blocker");
    let config = root.path().join("v8project.yaml");
    fs::write(
        &config,
        "format: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\ntools:\n  platform:\n    path: empty-platform\n    strict: true\n",
    )
    .expect("config");
    let infobase = format!("File={}", root.path().join("empty-base").display());
    let run = |workdir: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_v8-runner"))
            .arg("--config")
            .arg(&config)
            .args([
                "--infobase",
                &infobase,
                "--workdir",
                workdir,
                "--json-message",
            ])
            .args(args)
            .output()
            .expect("run v8-runner")
    };
    for workdir in ["blocker/../redirected", r"blocker\..\redirected"] {
        for args in [&["push", "main", "--dry-run"][..], &["status"][..]] {
            let output = run(workdir, args);
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                !root.path().join("redirected").exists(),
                "{args:?}: {stdout}"
            );
            assert_eq!(output.status.code(), Some(2), "{args:?}: {stdout}");
            assert!(
                stdout.contains("cannot traverse file") && stdout.contains("blocker"),
                "{stdout}"
            );
        }
    }

    let output = run("missing/../redirected-control", &["status"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(root.path().join("redirected-control/.gitignore").is_file());
    assert!(!root.path().join("missing").exists());
}

/// Проект с набором `main`, который выгружается фальшивым Конфигуратором.
fn with_main_set(config: &Path) {
    let text = fs::read_to_string(config).expect("config");
    let sources = config.parent().expect("config dir").join("project/sources");
    fs::create_dir_all(&sources).expect("sources");
    fs::write(sources.join("Configuration.xml"), "<Configuration/>\n").expect("source");
    fs::write(
        config,
        text.replace(
            "source-set: []",
            "source-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/sources",
        ),
    )
    .expect("config with a set");
}

#[cfg(windows)]
fn ordinary_canonical(path: &Path) -> PathBuf {
    let canonical = fs::canonicalize(path).expect("canonical path");
    let text = canonical.to_str().expect("utf-8 path");
    assert!(text.starts_with(r"\\?\"), "canonical spelling: {text}");
    PathBuf::from(&text[r"\\?\".len()..])
}

/// `download` называет цель обычным путём во всех видах ответа, а файл публикует на месте.
#[cfg(windows)]
#[test]
fn a_download_answers_with_an_ordinary_path() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    with_main_set(&config);
    let expected = ordinary_canonical(root.path()).join(r"out\main.cf");

    let json = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(&config)
        .args([
            "--json-message",
            "download",
            "main",
            "--output",
            "out/main.cf",
        ])
        .output()
        .expect("run v8-runner");
    let stdout = String::from_utf8_lossy(&json.stdout);
    assert!(json.status.success(), "{stdout}");
    assert!(!stdout.contains(r"\\\\?\\"), "{stdout}");
    let envelope: Value = serde_json::from_str(&stdout).expect("JSON envelope");
    assert_eq!(
        envelope["data"]["output"],
        expected.to_str().expect("utf-8")
    );
    assert_eq!(envelope["data"]["published"], true);
    assert_eq!(fs::read(&expected).expect("published CF"), b"payload");
    let key = |name: &str| stdout.find(&format!("\"{name}\":")).expect(name);
    assert!(
        key("ok") < key("command") && key("command") < key("data"),
        "the envelope keeps its key order: {stdout}"
    );

    let text = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(&config)
        .args(["--no-color", "download", "main", "--output", "out/main.cf"])
        .output()
        .expect("run v8-runner");
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(text.status.success(), "{stdout}");
    assert!(!stdout.contains(r"\\?\"), "{stdout}");
    assert!(
        stdout.contains(expected.to_str().expect("utf-8")),
        "{stdout}"
    );
}

#[cfg(windows)]
#[test]
fn a_directory_in_place_of_the_base_lock_refuses_push_and_warns_download() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    with_main_set(&config);
    let lock = root.path().join(".ib.v8-runner.infobase.lock");
    fs::create_dir(&lock).expect("directory at the lock path");
    let calls = root.path().join("platform.calls");

    let push = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(&config)
        .args(["--json-message", "push", "--full"])
        .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
        .output()
        .expect("run push");
    let envelope: Value = serde_json::from_slice(&push.stdout).expect("JSON envelope");
    assert_eq!(push.status.code(), Some(3), "{envelope}");
    assert_eq!(envelope["error"]["code"], "runtime_failure", "{envelope}");
    assert_eq!(envelope["steps"][0]["name"], "infobase lock", "{envelope}");
    let message = envelope["error"]["message"].as_str().expect("message");
    let lock_path = ordinary_canonical(&lock);
    let lock_path = lock_path.to_str().expect("lock path");
    assert!(
        message.contains(lock_path) && message.contains("directory"),
        "{message}"
    );
    assert!(!calls.exists(), "push must stop before Designer");

    let cf = root.path().join("main.cf");
    let download = run_json(
        &config,
        &[
            "download",
            "main",
            "--output",
            cf.to_str().expect("CF path"),
        ],
    );
    let warnings = download["warnings"].as_array().expect("warnings");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.as_str().is_some_and(|message| {
                message.contains("infobase lock")
                    && message.contains(lock_path)
                    && message.contains("directory")
            })),
        "{download}"
    );
    assert_eq!(fs::read(&cf).expect("published CF"), b"payload");
    assert!(lock.is_dir());
}

#[test]
fn an_obsolete_marker_never_blocks_push_preview() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    with_main_set(&config);
    let base = root.path().join("declared");
    fs::create_dir_all(&base).expect("declared base");
    fs::write(base.join("1Cv8.1CD"), "database").expect("infobase file");
    fs::write(
        root.path().join("v8project.local.yaml"),
        format!(
            "infobases:\n  origin:\n    connection: 'File={}'\n",
            base.display()
        ),
    )
    .expect("local layer");
    let marker_path = root.path().join(".declared.v8-runner.owners.json");
    let written = "not valid json";
    fs::write(&marker_path, written).expect("marker");

    let output = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(&config)
        .args(["--json-message", "push", "--force", "--dry-run"])
        .output()
        .expect("run v8-runner");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let envelope: Value = serde_json::from_str(&stdout).expect("JSON envelope");
    assert!(output.status.success(), "{envelope}");
    assert!(!stdout.contains("owners.json"), "{stdout}");
    assert_eq!(
        fs::read_to_string(&marker_path).expect("marker"),
        written,
        "the marker is not rewritten"
    );
}

/// `CTRL_BREAK`, посланный группе раннера (`GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid
/// раннера)`), достаётся только раннеру. Его консольный потомок — здесь подставной
/// Конфигуратор, который переживает любое событие консоли и отмечает его файлом, — события
/// не получает: он в своей группе процессов. Снимает его раннер по своей отмене, и ответ —
/// `cancelled` (`INV.PLATFORM.A-CONSOLE-CHILD-IS-OUTSIDE-THE-RUNNER-PROCESS-GROUP`).
#[cfg(windows)]
#[test]
fn a_ctrl_break_to_the_runner_group_leaves_its_console_child_to_the_runner() {
    use std::io::Read;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Console::{
        AllocConsole, GenerateConsoleCtrlEvent, GetConsoleWindow, CTRL_BREAK_EVENT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, PROCESS_SYNCHRONIZE,
    };

    // Событие доходит только до процессов той же консоли; у теста без консоли её заводят.
    // SAFETY: calls without pointer arguments on this test process's own console.
    unsafe {
        if GetConsoleWindow().is_null() {
            AllocConsole();
        }
    }
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    with_main_set(&config);
    let ready = root.path().join("designer.ready");
    let release = root.path().join("designer.release");
    let pid_file = root.path().join("designer.pid");
    let console_event = root.path().join("designer.console-event");

    let runner = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(&config)
        .args([
            "--json-message",
            "download",
            "main",
            "--output",
            "out/main.cf",
        ])
        .env("V8_RUNNER_FAKE_PLATFORM_READY", &ready)
        .env("V8_RUNNER_FAKE_PLATFORM_RELEASE", &release)
        .env("V8_RUNNER_FAKE_PLATFORM_PID", &pid_file)
        .env("V8_RUNNER_FAKE_PLATFORM_CONSOLE_EVENT", &console_event)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .expect("spawn v8-runner");
    let mut runner = BlockedProcess::new(runner, release.clone());
    let mut stdout = runner
        .child
        .as_mut()
        .and_then(|child| child.stdout.take())
        .expect("piped stdout");
    let reader = thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).map(|_| text)
    });
    wait_for_file(&ready);
    let designer: u32 = fs::read_to_string(&pid_file)
        .expect("designer pid")
        .trim()
        .parse()
        .expect("numeric designer pid");
    // SAFETY: a plain open by PID while the designer is alive and held by the runner; the
    // handle keeps the number from being reused and is owned right below.
    let designer = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, designer) };
    assert!(!designer.is_null(), "open the designer process");
    // SAFETY: the successful open transfers this handle to the guard exactly once.
    let designer = unsafe { OwnedHandle::from_raw_handle(designer) };

    let runner_pid = runner.child.as_ref().expect("runner").id();
    // SAFETY: no pointer arguments; the runner's group is its pid (`CREATE_NEW_PROCESS_GROUP`).
    let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, runner_pid) };
    assert_ne!(sent, 0, "CTRL_BREAK was not delivered");

    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        let child = runner.child.as_mut().expect("runner");
        if let Some(status) = child.try_wait().expect("wait runner") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the runner did not answer the CTRL_BREAK"
        );
        thread::sleep(Duration::from_millis(20));
    };
    let stdout = reader.join().expect("reader").expect("stdout");
    let payload: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("no json envelope: {error}: {stdout}"));
    assert_eq!(payload["error"]["code"], "cancelled", "{payload}");
    assert_eq!(payload["error"]["kind"], "interruption", "{payload}");
    assert_eq!(status.code(), Some(4), "{payload}");
    // SAFETY: the handle is open and owned by `designer`.
    let ended = unsafe { WaitForSingleObject(designer.as_raw_handle(), 10_000) };
    assert_eq!(ended, WAIT_OBJECT_0, "the runner left its designer running");
    assert!(
        !console_event.exists(),
        "the designer received the CTRL_BREAK sent to the runner's group: {}",
        fs::read_to_string(&console_event).unwrap_or_default()
    );
    assert!(
        !root.path().join("out/main.cf").exists(),
        "an interrupted download published its file"
    );
}

fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(25));
    }
}

struct BlockedProcess {
    child: Option<std::process::Child>,
    release: PathBuf,
}

impl BlockedProcess {
    fn new(child: std::process::Child, release: PathBuf) -> Self {
        Self {
            child: Some(child),
            release,
        }
    }

    fn release_and_wait(mut self) -> std::process::Output {
        fs::write(&self.release, b"release").expect("release fake platform");
        self.child
            .take()
            .expect("blocked child")
            .wait_with_output()
            .expect("wait for blocked v8-runner")
    }
}

impl Drop for BlockedProcess {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = fs::write(&self.release, b"release");
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn designer_configuration_and_dt_exports_publish_through_native_cli() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let cfe = root.path().join("project/dist/sales.cfe");
    let dt = root.path().join("project/dist/base.dt");

    let cfe_json = run_json(
        &config,
        &[
            "infobase",
            "configuration",
            "export",
            "--state",
            "database",
            "--extension",
            "Sales",
            "--output",
            cfe.to_str().expect("cfe path"),
        ],
    );
    assert_eq!(cfe_json["data"]["provider"]["selected"], "designer");
    assert_eq!(cfe_json["data"]["artifact_kind"], "cfe");
    assert_eq!(cfe_json["data"]["published"], true);
    assert_eq!(fs::read(&cfe).expect("published CFE"), b"payload");

    let dt_json = run_json(
        &config,
        &[
            "infobase",
            "dump",
            "--output",
            dt.to_str().expect("dt path"),
        ],
    );
    assert_eq!(dt_json["data"]["provider"]["selected"], "designer");
    assert_eq!(dt_json["data"]["artifact_kind"], "dt");
    assert_eq!(dt_json["data"]["published"], true);
    assert_eq!(fs::read(&dt).expect("published DT"), b"payload");
}

fn test_engines_config(root: &Path, version: &str) -> PathBuf {
    let platform = compile_fake_designer(&root.join("platform").join(version).join("bin"));
    fs::copy(
        &platform,
        platform.with_file_name(format!("1cv8c{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    let config = write_config(root, &platform);
    with_main_set(&config);
    fs::write(root.join("va.epf"), "epf").unwrap();
    fs::write(root.join("va.json"), "{}").unwrap();
    fs::write(
        &config,
        fs::read_to_string(&config).unwrap().replace(
            "tools:\n",
            "tests:
  va:
    params_path: ./va.json
    profile: smoke
    profiles:
      smoke:
        feature_path: ./project
tools:
  va:
    epf_path: ./va.epf
",
        ),
    )
    .unwrap();
    config
}

fn run_report_fixture(config: &Path, xml: Option<&str>, exit_code: i32, args: &[&str]) -> Value {
    let root = config.parent().unwrap();
    let fixture = root.join("fixture.xml");
    let calls = root.join("calls");
    let mut command = support::v8_runner_command();
    if root.join("slow").exists() {
        command.env("V8_RUNNER_FAKE_PLATFORM_JUNIT_DELAY", "3");
    }
    if root.join("native").exists() {
        command.env("V8_RUNNER_FAKE_PLATFORM_ALLURE", root.join("native"));
    }
    command.args(["--infobase", "origin"]);
    if let Some(xml) = xml {
        fs::write(&fixture, xml).unwrap();
        command.env("V8_RUNNER_FAKE_PLATFORM_JUNIT", fixture);
    } else {
        command.env_remove("V8_RUNNER_FAKE_PLATFORM_JUNIT");
    }
    fs::write(&calls, []).unwrap();
    let output = command
        .current_dir(root)
        .arg("--config")
        .arg(config)
        .args(["--json-message", "test"])
        .args(args)
        .env("V8_RUNNER_FAKE_PLATFORM_JUNIT_EXIT", exit_code.to_string())
        .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
        .output()
        .expect("run report fixture");
    let mut receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        output.status.success(),
        receipt["ok"],
        "{args:?}: {receipt}"
    );
    if receipt["data"]["report"].is_object() {
        assert_eq!(
            fs::read_to_string(calls).unwrap().lines().count(),
            1,
            "{args:?}"
        );
    }
    receipt["data"].take()
}

const PASSED_XML: &str =
    r#"<testsuite name="Suite"><testcase name="pass" time="0.125"/></testsuite>"#;
const MIXED_XML: &str = r#"<testsuite name="Suite"><testcase name="pass" time="0.125"/><testcase name="fail"><failure message="assertion"/></testcase></testsuite>"#;

#[test]
fn test_exports_full_reports_in_one_run_for_both_engines() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let config = test_engines_config(root, "8.5.4.2028");
    for engine in ["yaxunit", "va"] {
        for (xml, exit) in [(PASSED_XML, 0), (MIXED_XML, 17)] {
            for (junit, allure) in [(false, false), (true, false), (false, true), (true, true)] {
                let out = tempdir().unwrap();
                let junit_dir = out.path().join("junit");
                let allure_dir = out.path().join("allure");
                let mut args = vec![engine];
                if engine == "yaxunit" && !(junit && allure) {
                    args.push("all");
                }
                if junit {
                    args.extend(["--junit-dir", junit_dir.to_str().unwrap()]);
                }
                if allure {
                    args.extend(["--allure-dir", allure_dir.to_str().unwrap()]);
                }
                let data = run_report_fixture(&config, Some(xml), exit, &args);
                assert_eq!(data["ok"], exit == 0, "{args:?}: {data}");
                assert_eq!(data["mode"], "compact");
                if allure {
                    assert_eq!(data["allure_source"], "generated");
                    assert!(data["diagnostics"]
                        .to_string()
                        .contains("Native Allure unavailable"));
                } else {
                    assert!(data.get("allure_source").is_none());
                }
                let report = &data["report"];
                let failures = usize::from(exit != 0);
                assert_eq!(report["summary"]["passed"], 1);
                assert_eq!(report["summary"]["failed"], failures);
                assert_eq!(report["summary"]["total"], 1 + failures);
                assert_eq!(report["suites"].as_array().unwrap().len(), failures);
                let paths = &data["retained_paths"];
                if exit == 0 {
                    if !junit && !allure {
                        assert!(paths.is_null());
                    } else {
                        assert_eq!(
                            paths.as_object().unwrap().len(),
                            usize::from(junit) + usize::from(allure)
                        );
                    }
                } else {
                    assert_eq!(data["error_kind"], "test_failures");
                    assert_eq!(data["execution"]["status"], "failed");
                    assert!(data["diagnostics"].to_string().contains("17"));
                    for key in [
                        "run_dir",
                        "config_json",
                        "platform_log",
                        "yaxunit_log",
                        "sentinel",
                    ] {
                        assert!(paths[key].is_string(), "{key}: {paths}");
                    }
                    assert!(Path::new(paths["run_dir"].as_str().unwrap()).is_dir());
                }
                assert_eq!(junit_dir.exists(), junit);
                if junit {
                    let path = Path::new(paths["junit_xml"].as_str().unwrap());
                    assert_eq!(
                        path.parent().unwrap().canonicalize().unwrap(),
                        junit_dir.canonicalize().unwrap()
                    );
                    assert_eq!(fs::read_to_string(path).unwrap(), xml);
                }
                assert_eq!(allure_dir.exists(), allure);
                assert_eq!(paths.get("allure_results").is_some(), allure);
                if allure {
                    let path = Path::new(paths["allure_results"].as_str().unwrap());
                    assert_eq!(
                        path.canonicalize().unwrap(),
                        allure_dir.canonicalize().unwrap()
                    );
                    assert_allure_cases(path, failures);
                }
            }
        }
    }

    let data = run_report_fixture(
        &config,
        Some(PASSED_XML),
        0,
        &["yaxunit", "all", "--retain-junit", "--junit-dir", "out"],
    );
    assert_eq!(data["ok"], true);
    let paths = &data["retained_paths"];
    let run_dir = Path::new(paths["run_dir"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(run_dir.join("report.xml")).unwrap(),
        PASSED_XML
    );
    let exported = root.join(paths["junit_xml"].as_str().unwrap());
    assert_eq!(
        exported.parent().unwrap().canonicalize().unwrap(),
        root.join("out").canonicalize().unwrap()
    );
    assert_eq!(fs::read_to_string(exported).unwrap(), PASSED_XML);
}

fn assert_allure_cases(dir: &Path, failures: usize) {
    let results: Vec<Value> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().ends_with("-result.json"))
        .map(|path| serde_json::from_slice(&fs::read(path).unwrap()).unwrap())
        .collect();
    assert_eq!(results.len(), 1 + failures);
    let pass = results.iter().find(|case| case["name"] == "pass").unwrap();
    assert_eq!(pass["status"], "passed");
    assert_eq!(
        pass["stop"].as_u64().unwrap() - pass["start"].as_u64().unwrap(),
        125
    );
    if failures > 0 {
        let fail = results.iter().find(|case| case["name"] == "fail").unwrap();
        assert_eq!(fail["status"], "failed");
        assert!(fail["statusDetails"]["message"]
            .as_str()
            .unwrap()
            .contains("assertion"));
    }
}

#[test]
fn test_export_distinguishes_empty_selection_and_timeout() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let config = test_engines_config(root, "8.5.4.2028");
    for engine in ["va", "yaxunit"] {
        let args = [engine, "--junit-dir", "xml", "--allure-dir", "results"];
        let data = run_report_fixture(&config, Some("<testsuites/>"), 0, &args);
        assert_eq!(data["error_kind"], "no_tests_selected", "{engine}: {data}");
        assert_eq!(data["report"]["summary"]["total"], 0);
    }
    let settings = fs::read_to_string(&config)
        .unwrap()
        .replace("tests:\n", "tests:\n  execution_timeout_seconds: 1\n");
    fs::write(&config, settings).unwrap();
    fs::write(root.join("slow"), []).unwrap();
    for engine in ["va", "yaxunit"] {
        let args = [engine, "--junit-dir", "xml", "--allure-dir", "results"];
        let data = run_report_fixture(&config, Some(PASSED_XML), 0, &args);
        assert_eq!(data["execution"]["status"], "timed_out", "{engine}: {data}");
        assert!(data.get("allure_source").is_none());
    }
}

#[test]
fn test_export_rejects_incomplete_native_batches_before_publication() {
    for engine in ["va", "yaxunit"] {
        for suite_error in [false, true] {
            let dir = tempdir().unwrap();
            let root = dir.path();
            let config = test_engines_config(root, "8.5.4.2028");
            let input = root.join("native");
            fs::create_dir(&input).unwrap();
            let mut result = serde_json::json!({"name":"pass","uuid":"original","status":"passed"});
            let xml = if suite_error {
                r#"<testsuite name="Suite"><error message="setup"/><testcase name="pass"/></testsuite>"#
            } else {
                result["steps"] = serde_json::json!([{"attachments":{}}]);
                PASSED_XML
            };
            fs::write(input.join("n-result.json"), result.to_string()).unwrap();
            let data =
                run_report_fixture(&config, Some(xml), 0, &[engine, "--allure-dir", "results"]);
            assert_eq!(data["allure_source"], "generated", "{data}");
            assert_eq!(data["error_kind"].is_string(), suite_error, "{data}");
            let mut fixtures = 0;
            for file in fs::read_dir(root.join("results")).unwrap() {
                let item: Value =
                    serde_json::from_slice(&fs::read(file.unwrap().path()).unwrap()).unwrap();
                assert_ne!(item["uuid"], "original");
                if item["children"].is_array() {
                    assert_eq!(item["befores"][0]["status"], "broken");
                    fixtures += 1;
                }
            }
            assert_eq!(fixtures, usize::from(suite_error));
        }
    }
}

#[test]
fn test_export_native_allure_for_both_engines() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let config = test_engines_config(root, "8.5.4.2028");
    fs::write(root.join("va.json"),r#"{"КаталогOutputAllure":"old","ОтчетAllure":{"КаталогOutputAllureБазовый":"old","КаталогВыгрузкиAllureБазовый":"old","custom":true}}"#).unwrap();
    let input = root.join("native");

    let shot = include_bytes!("../docs/assets/test-yaxunit.png").as_slice();

    let xml = r#"<testsuite name="Suite"><testcase name="retry"><failure/></testcase><testcase name="retry"/><testcase name="skip"><skipped/></testcase><testcase name="err"><error/></testcase></testsuite>"#;
    for engine in ["va", "yaxunit"] {
        for (scenario, body, exit) in [
            ("success", PASSED_XML, 0),
            ("failure", xml, 7),
            ("mismatch", xml, 7),
        ] {
            fs::create_dir(&input).unwrap();
            fs::write(input.join("screen.png"), shot).unwrap();
            let results = root.join(format!("{engine}-{scenario}"));
            let args = [
                engine,
                "--junit-dir",
                "xml",
                "--allure-dir",
                results.to_str().unwrap(),
            ];
            let cases = if exit == 0 {
                vec![("pass", "passed")]
            } else {
                vec![
                    ("retry", "failed"),
                    ("retry", "passed"),
                    ("skip", "skipped"),
                    ("err", "broken"),
                ]
            };
            for (i, (name, status)) in cases.iter().enumerate() {
                let status = if scenario == "mismatch" && i < 2 {
                    cases[1 - i].1
                } else {
                    *status
                };
                let result = serde_json::json!({
                    "uuid":format!("id{i}"),"historyId":format!("history-{name}"),
                    "name":name,"status":status,"start":i+1,"stop":i+2,
                    "labels":[{"name":"suite","value":"Suite"}],
                    "steps":[{"name":"outer","steps":[{"name":"inner","attachments":[
                        {"source":"screen.png","type":"image/png"},{"source":"../config.json"},{"source":"absent.png"}
                    ]}]}]
                });
                fs::write(
                    input.join(format!("{}-result.json", 4 - i)),
                    format!("\u{feff}{result}"),
                )
                .unwrap();
            }
            fs::write(input.join("c-container.json"),r#"{"uuid":"fixture","children":["id0"],"befores":[{"attachments":[{"source":"screen.png"}]}]}"#).unwrap();
            let data = run_report_fixture(&config, Some(body), exit, &args);
            let params: Value =
                serde_json::from_slice(&fs::read(root.join("native.config")).unwrap()).unwrap();
            let path = if engine == "va" {
                assert_eq!(params["ДелатьОтчетВФорматеАллюр"], true);
                for section in [&params, &params["ОтчетAllure"]] {
                    assert_eq!(section["ГруппировкаTestSuites"], "ИмяФичи");
                    assert!(section
                        .get("СоздаватьПодкаталогВКаталогеAllureДляЭтойСборки")
                        .is_none());
                }
                assert_eq!(params["КаталогВыгрузкиAllureБазовый"], "");
                assert_eq!(params["ОтчетAllure"]["КаталогВыгрузкиAllureБазовый"], "");
                assert_eq!(params["ОтчетAllure"]["custom"], true);
                assert!(params.get("КаталогOutputAllure").is_none());
                assert!(params["ОтчетAllure"]
                    .get("КаталогOutputAllureБазовый")
                    .is_none());
                assert_eq!(
                    params["ОтчетAllure"]["КаталогВыгрузкиAllure"],
                    params["КаталогВыгрузкиAllure"]
                );
                &params["КаталогВыгрузкиAllure"]
            } else {
                assert_eq!(params["reports"][0]["path"], params["reportPath"]);
                assert_eq!(params["reports"][1]["format"], "allure");
                &params["reports"][1]["path"]
            };
            let source = Path::new(path.as_str().unwrap());
            assert!(source.ends_with("allure"));
            if exit == 0 {
                assert!(!source.exists());
            } else {
                assert_eq!(data["error_kind"], "test_failures", "{data}");
                assert_eq!(
                    data["report"]["summary"],
                    serde_json::json!({"total":4,"passed":1,"failed":1,"skipped":1,"errors":1})
                );
            }
            assert_eq!(
                fs::read(data["retained_paths"]["junit_xml"].as_str().unwrap()).unwrap(),
                body.as_bytes()
            );
            let diagnostics = data["diagnostics"].to_string();
            let native = scenario != "mismatch";
            assert_eq!(
                data["allure_source"],
                if native { "native" } else { "generated" },
                "{data}"
            );
            assert!(
                diagnostics.contains(if native {
                    "attachment unavailable"
                } else {
                    "attempt 1"
                }),
                "{diagnostics}"
            );
            let mut statuses = Vec::new();
            let mut containers = 0;
            for file in fs::read_dir(&results).unwrap() {
                let path = file.unwrap().path();
                if path.extension().unwrap() != "json" {
                    assert_eq!(fs::read(path).unwrap(), shot);
                    continue;
                }
                let item: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                if item["children"].is_array() {
                    containers += 1;
                    assert_eq!(item["children"][0], "id0");
                    assert_eq!(
                        fs::read(
                            results.join(
                                item["befores"][0]["attachments"][0]["source"]
                                    .as_str()
                                    .unwrap()
                            )
                        )
                        .unwrap(),
                        shot
                    );
                    continue;
                }
                statuses.push(item["status"].as_str().unwrap().to_owned());
                if native {
                    assert_eq!(
                        item["historyId"],
                        format!("history-{}", item["name"].as_str().unwrap())
                    );
                    assert_eq!(item["labels"][0]["value"], "Suite");
                    let links = item["steps"][0]["steps"][0]["attachments"]
                        .as_array()
                        .unwrap();
                    assert_eq!(links.len(), 1);
                    assert_eq!(
                        fs::read(results.join(links[0]["source"].as_str().unwrap())).unwrap(),
                        shot
                    );
                }
            }
            assert_eq!(containers, usize::from(native));
            statuses.sort();
            let mut expected = cases.iter().map(|(_, status)| *status).collect::<Vec<_>>();
            expected.sort();
            assert_eq!(statuses, expected);
            fs::rename(&input, root.join(format!("input-{engine}-{scenario}"))).unwrap();
        }
    }
}

#[test]
fn test_export_rejects_invalid_reports_and_preserves_existing_files() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let config = test_engines_config(root, "8.5.4.2028");
    for engine in ["yaxunit", "va"] {
        let args = [engine, "--junit-dir", "xml", "--allure-dir", "results"];
        for (xml, error) in [
            (None, "junit_not_produced"),
            (Some(""), "junit_empty"),
            (Some("<testsuite"), "junit_malformed"),
        ] {
            let data = run_report_fixture(&config, xml, 1, &args);
            assert_eq!(data["error_kind"], error, "{data}");
            let paths = &data["retained_paths"];
            assert!(paths.get("junit_xml").is_none());
            assert!(paths.get("allure_results").is_none());
            assert!(paths["run_dir"].is_string());
            for name in ["xml", "results"] {
                let path = root.join(name);
                assert!(!path.exists() || fs::read_dir(path).unwrap().next().is_none());
            }
        }
    }
    let blocked = root.join("blocked");
    fs::write(&blocked, "keep").unwrap();
    let args = ["va", "--junit-dir", "xml", "--allure-dir", "blocked"];
    for (xml, code) in [(PASSED_XML, 0), (MIXED_XML, 17)] {
        let data = run_report_fixture(&config, Some(xml), code, &args);
        assert_eq!(data["ok"], false, "{data}");
        if code != 0 {
            assert_eq!(data["error_kind"], "test_failures");
        }
        assert!(data["diagnostics"].to_string().contains("cannot export"));
        assert!(data["retained_paths"]["run_dir"].is_string());
        assert!(data["retained_paths"].get("junit_xml").is_none());
        assert!(data["retained_paths"].get("allure_results").is_none());
    }
    assert_eq!(fs::read_to_string(blocked).unwrap(), "keep");
}

/// The CI jobs collect only this synthetic output, never the project's run directory.
#[test]
fn test_export_parallel_platforms_and_retries() {
    let workspace = tempdir().unwrap();
    let output = std::env::var_os("V8_RUNNER_CI_REPORTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.path().join("reports"));
    let engine = std::env::var("V8_RUNNER_CI_ENGINE").unwrap_or_else(|_| "yaxunit".into());
    let junit = output.join("junit");
    let allure = output.join("allure-results");
    let xml = r#"<testsuite name="Suite"><testcase name="variant" context="A" time="0.1"/>
        <testcase name="variant" context="B" time="0.2"/>
        <testcase name="fail"><failure message="assertion"/></testcase></testsuite>"#;
    let run = |version: &str, count: usize| {
        let config = test_engines_config(&workspace.path().join(version), version);
        for _ in 0..count {
            let args = [
                &engine[..],
                "--junit-dir",
                junit.to_str().unwrap(),
                "--allure-dir",
                allure.to_str().unwrap(),
            ];
            let data = run_report_fixture(&config, Some(xml), 1, &args);
            assert_eq!(data["error_kind"], "test_failures");
            assert_eq!(data["report"]["summary"]["passed"], 2);
        }
    };
    thread::scope(|scope| {
        scope.spawn(|| run("8.3.27.2342", 1));
        run("8.5.4.2028", 2);
    });
    assert_eq!(fs::read_dir(junit).unwrap().count(), 3);
    let mut identities = std::collections::HashMap::new();
    for item in fs::read_dir(allure).unwrap() {
        let result: Value =
            serde_json::from_slice(&fs::read(item.unwrap().path()).unwrap()).unwrap();
        let key = result["historyId"].as_str().unwrap().to_owned();
        *identities.entry(key).or_insert(0) += 1;
    }
    let mut attempts: Vec<_> = identities.into_values().collect();
    attempts.sort();
    assert_eq!(attempts, [1, 1, 1, 2, 2, 2]);
}

#[test]
fn test_skips_workspace_and_memory_but_keeps_the_file_base_lock() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let config = test_engines_config(root, "8.5.4.2028");
    let report = root.join("fixture.xml");
    fs::write(
        &report,
        r#"<testsuites><testsuite name="Spec"><testcase name="pass" classname="Spec.Pass"/></testsuite></testsuites>"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = support::v8_runner_command()
            .arg("--config")
            .arg(&config)
            .args(["--infobase", "dev", "--json-message", "test"])
            .args(args)
            .env("V8TR_ACTION_LOG_FILE", root.join("actions.log"))
            .env("V8_RUNNER_FAKE_PLATFORM_JUNIT", &report)
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), result["ok"], "{result}");
        result
    };

    let memory = root.join(".local/infobases/dev");
    fs::create_dir_all(&memory).unwrap();
    let work = root.join("work");
    let reports = root.join("reports");
    let cases = [
        &["yaxunit", "all"][..],
        &["yaxunit", "--junit-dir", reports.to_str().unwrap()],
        &["va"],
    ];
    for connection in ["Srvr=test;Ref=sample", "File=./ib"] {
        fs::write(
            root.join("v8project.local.yaml"),
            format!("infobases:\n  dev:\n    connection: '{connection}'\n"),
        )
        .unwrap();
        let _workspace = support::hold_workspace_lock(&work);
        let lock = fs::File::create(memory.join(".lock")).unwrap();
        lock.try_lock().unwrap();
        for args in cases {
            let result = run(args);
            assert_eq!(result["ok"], true, "{connection} {args:?}: {result}");
            assert_eq!(fs::read_to_string(work.join(".gitignore")).unwrap(), "*\n");
        }
    }

    let _work = support::hold_workspace_lock(&work);
    let base = fs::File::create(root.join(".ib.v8-runner.infobase.lock")).unwrap();
    base.try_lock().unwrap();
    for args in cases {
        assert_eq!(run(args)["error"]["code"], "infobase_busy");
    }
}

#[test]
fn extensions_delete_asks_before_locks_and_takes_them_only_after_yes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let platform = compile_fake_designer(&root.join("platform"));
    fs::copy(
        &platform,
        platform.with_file_name(format!("ibcmd{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    let config = write_config(root, &platform);
    with_main_set(&config);
    fs::write(
        root.join("v8project.local.yaml"),
        "infobases:\n  dev:\n    connection: 'File=./ib'\n",
    )
    .unwrap();
    let answer = root.join("answer");
    let delete = |input: &str| {
        fs::write(&answer, input).unwrap();
        let output = support::v8_runner_command()
            .arg("--config")
            .arg(&config)
            .args(["--infobase", "dev", "--json-message"])
            .args(["extensions", "delete", "--name", "Sample"])
            .stdin(fs::File::open(&answer).unwrap())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Sample") && stderr.contains("[y/N]"),
            "{stderr} {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!output.status.success(), "{result}");
        result["error"].clone()
    };

    let work = support::hold_workspace_lock(&root.join("work"));
    for input in ["n\n", ""] {
        let error = delete(input);
        assert!(
            error["message"].as_str().unwrap().contains("not confirmed"),
            "{error}"
        );
    }
    assert_eq!(delete("y\n")["code"], "workspace_busy");
    drop(work);

    let memory = root.join(".local/infobases/dev");
    fs::create_dir_all(&memory).unwrap();
    let lock = fs::File::create(memory.join(".lock")).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(delete("y\n")["code"], "workspace_busy");
    drop(lock);

    let base = fs::File::create(root.join(".ib.v8-runner.infobase.lock")).unwrap();
    base.try_lock().unwrap();
    assert_eq!(delete("y\n")["code"], "infobase_busy");
}

#[test]
fn designer_check_skips_workspace_and_memory_but_keeps_the_file_base_lock() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let config = write_config(root, &compile_fake_designer(&root.join("platform")));
    with_main_set(&config);
    let calls = root.join("calls");
    let check = |args: &[&str]| {
        let output = support::v8_runner_command()
            .arg("--config")
            .arg(&config)
            .args(["--infobase", "dev", "--json-message", "check"])
            .args(args)
            .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), result["ok"], "{result}");
        result
    };

    let memory = root.join(".local/infobases/dev");
    fs::create_dir_all(&memory).unwrap();
    let lock = fs::File::create(memory.join(".lock")).unwrap();
    lock.try_lock().unwrap();
    let _work = support::hold_workspace_lock(&root.join("work"));
    for connection in ["Srvr=test;Ref=sample", "File=./ib"] {
        fs::write(
            root.join("v8project.local.yaml"),
            format!("infobases:\n  dev:\n    connection: '{connection}'\n"),
        )
        .unwrap();
        let result = check(&[]);
        assert_eq!(result["ok"], true, "{connection}: {result}");
    }
    for args in [
        &["designer-config"][..],
        &["designer-modules", "--thin-client"],
    ] {
        let result = check(args);
        assert_eq!(result["ok"], true, "{args:?}: {result}");
    }
    drop(lock);

    let path = root.join(".ib.v8-runner.infobase.lock");
    let base = fs::File::create(&path).unwrap();
    base.try_lock().unwrap();
    assert_eq!(check(&[])["error"]["code"], "infobase_busy");
    drop(base);

    // A lock that cannot be opened must also stop the check.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert_eq!(check(&[])["error"]["code"], "runtime_failure");
    assert_eq!(
        fs::read_to_string(calls)
            .unwrap()
            .matches("/CheckConfig")
            .count(),
        4
    );
}

#[test]
fn designer_check_keeps_platform_logs_ignored_in_an_existing_work_path() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let config = write_config(root, &compile_fake_designer(&root.join("platform")));
    with_main_set(&config);
    let work = root.join("work");
    let output = support::v8_runner_command()
        .arg("--config")
        .arg(config)
        .arg("check")
        .env_remove("V8TR_ACTION_LOG_FILE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(work.join("logs/platform").is_dir());
    assert_eq!(fs::read_to_string(work.join(".gitignore")).unwrap(), "*\n");
}

#[test]
fn edt_check_still_requires_the_workspace_lock() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edt/configuration");
    fs::write(
        root.join("v8project.yaml"),
        format!(
            "format: EDT\nworkPath: work\ninfobase: {{connection: File=ib}}\nsource-set:\n  - name: configuration\n    type: CONFIGURATION\n    path: '{}'\n",
            project.display()
        ),
    )
    .unwrap();
    let _work = support::hold_workspace_lock(&root.join("work"));
    for args in [&["check"][..], &["check", "edt"]] {
        let output = support::v8_runner_command()
            .current_dir(root)
            .env_remove("V8TR_CONFIG")
            .arg("--json-message")
            .args(args)
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            result["error"]["code"], "workspace_busy",
            "{args:?}: {result}"
        );
    }
}

fn use_standalone_restore_defaults(config: &Path) {
    // A standalone target has just one restore executor and forbids an override.
    let project = fs::read_to_string(config).unwrap();
    let (header, rest) = project.split_once("providers:\n").unwrap();
    let (_, settings) = rest.split_once("\ninfobase:\n").unwrap();
    fs::write(config, format!("{header}infobase:\n{settings}")).unwrap();
}

fn restore_refusal_before_dispatch(
    root: &Path,
    config: &Path,
    mode: &str,
    expected: Option<bool>,
) -> Value {
    let input = root.join("backup.dt");
    fs::write(&input, b"fixture").expect("DT input");
    let calls = root.join("calls");
    let output = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(config)
        .args(["--json-message", "infobase", "restore", mode, "--input"])
        .arg(&input)
        .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
        .output()
        .expect("restore");
    assert!(!output.status.success(), "{output:?}");
    assert!(!calls.exists(), "refused restore dispatched Designer");
    let reply: Value = serde_json::from_slice(&output.stdout).expect("JSON envelope");
    assert_eq!(reply["error"]["code"], "invalid_argument", "{reply}");
    support::command_data::assert_matches_envelope(&reply, "restore refusal");
    assert_eq!(
        reply["error"].get("target_present"),
        expected.map(Value::Bool).as_ref(),
        "{reply}"
    );
    assert!(reply["data"].get("provider").is_none(), "{reply}");
    assert_eq!(reply["data"]["target_state"], "unchanged", "{reply}");
    assert_eq!(reply["data"]["restored"], false, "{reply}");
    reply
}

#[test]
fn restore_refuses_server_creation_before_dispatch() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    for (connection, section, target) in [
        ("Srvr=fixture;Ref=restore", "", "cluster"),
        (
            "Srvr=fixture:1541;Ref=restore",
            "    standalone: {}\n",
            "standalone server",
        ),
    ] {
        fs::write(
            root.path().join("v8project.local.yaml"),
            format!("infobases:\n  origin:\n    connection: '{connection}'\n{section}"),
        )
        .expect("local config");
        if !section.is_empty() {
            use_standalone_restore_defaults(&config);
        }
        let reply = restore_refusal_before_dispatch(root.path(), &config, "--create", None);
        assert_eq!(
            reply["error"]["message"],
            format!("infobase restore on a {target} supports only --replace")
        );
    }
}

#[test]
fn only_file_restore_mode_conflicts_report_target_presence() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let marker = root.path().join("ib/1Cv8.1CD");
    restore_refusal_before_dispatch(root.path(), &config, "--create", Some(true));
    assert_eq!(fs::read(&marker).unwrap(), b"database");
    fs::remove_file(&marker).unwrap();
    restore_refusal_before_dispatch(root.path(), &config, "--replace", Some(false));
    assert!(!marker.exists());
}

#[test]
fn restore_does_not_report_an_unobservable_file_target_as_present_or_absent() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let marker = root.path().join("ib/1Cv8.1CD");
    fs::remove_file(&marker).expect("remove fixture");
    fs::create_dir(&marker).expect("invalid marker");
    for mode in ["--create", "--replace"] {
        restore_refusal_before_dispatch(root.path(), &config, mode, None);
        assert!(marker.is_dir());
    }
}

#[test]
fn designer_dt_restore_authenticates_only_existing_targets() {
    const USER: &str = "fixture-restore-user";
    const PASSWORD: &str = "fixture-restore-password";
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let input = root.path().join("backup.dt");
    fs::write(&input, b"fixture").expect("DT input");
    let calls = root.path().join("calls");
    let marker = root.path().join("ib/1Cv8.1CD");
    fs::remove_file(&marker).expect("absent target");
    let file_connection = format!("File={}", root.path().join("ib").display());
    let local_config = root.path().join("v8project.local.yaml");

    for (connection, section, mode, state) in [
        (file_connection.as_str(), "", "--create", "created"),
        (file_connection.as_str(), "", "--replace", "replaced"),
        ("Srvr=fixture;Ref=restore", "", "--replace", "replaced"),
        (
            "Srvr=fixture:1541;Ref=restore",
            "    standalone: {}\n",
            "--replace",
            "replaced",
        ),
    ] {
        fs::write(
            &local_config,
            format!(
                "infobases:\n  origin:\n    connection: '{connection}'\n    user: {USER}\n    password: {PASSWORD}\n{section}"
            ),
        )
        .expect("local config");
        let command = || {
            let mut command = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
            command
                .arg("--config")
                .arg(&config)
                .args(["--json-message", "infobase", "restore", mode, "--input"])
                .arg(&input)
                .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls);
            command
        };

        if !section.is_empty() {
            use_standalone_restore_defaults(&config);
        }
        let preview = command().arg("--dry-run").output().expect("preview");
        assert!(preview.status.success(), "{preview:?}");
        let preview_data: Value = serde_json::from_slice(&preview.stdout).expect("JSON envelope");
        assert_eq!(preview_data["data"]["plan"]["provider"], "designer");
        assert_eq!(preview_data["data"]["plan"]["target_mode"], &mode[2..]);
        assert_eq!(preview_data["data"]["target_state"], "unchanged");
        assert_eq!(preview_data["data"]["provider_dispatched"], false);
        assert!(!calls.exists(), "preview must not dispatch Designer");

        let execution = command().output().expect("restore");
        assert!(execution.status.success(), "{execution:?}");
        let data: Value = serde_json::from_slice(&execution.stdout).expect("JSON envelope");
        assert_eq!(data["data"]["provider"]["selected"], "designer");
        assert_eq!(data["data"]["restored"], true);
        assert_eq!(data["data"]["target_state"], state);
        for output in [&preview, &execution] {
            for stream in [&output.stdout, &output.stderr] {
                let text = String::from_utf8_lossy(stream);
                assert!(!text.contains(USER) && !text.contains(PASSWORD), "{text}");
            }
        }
        let argv = fs::read_to_string(&calls).expect("Designer argv");
        assert!(argv.contains("\"/RestoreIB\""), "{argv}");
        for argument in ["\"/N\"", USER, "\"/P\"", PASSWORD] {
            assert_eq!(argv.contains(argument), mode == "--replace", "{argv}");
        }
        fs::remove_file(&calls).expect("clear argv");
        if mode == "--create" {
            fs::write(&marker, b"existing database").expect("existing target");
        }

        if mode == "--replace" {
            let failure = command()
                .env("V8_RUNNER_FAKE_PLATFORM_FAIL_WITH_PASSWORD", "1")
                .output()
                .expect("failed restore");
            assert_eq!(failure.status.code(), Some(4), "{failure:?}");
            let stdout = String::from_utf8_lossy(&failure.stdout);
            let stderr = String::from_utf8_lossy(&failure.stderr);
            for stream in [&stdout, &stderr] {
                assert!(
                    !stream.contains(USER) && !stream.contains(PASSWORD),
                    "{stream}"
                );
            }
            let data: Value = serde_json::from_str(&stdout).expect("JSON envelope");
            assert_eq!(data["error"]["code"], "platform_failure");
            assert!(data["error"].get("target_present").is_none(), "{data}");
            assert!(
                data["error"]["message"]
                    .as_str()
                    .expect("error message")
                    .contains("platform restore failed"),
                "{stdout}"
            );
            assert_eq!(data["data"]["restored"], false);
            assert_eq!(data["data"]["target_state"], "uncertain");
            fs::remove_file(&calls).expect("clear argv");
        }
    }
}

#[test]
fn infobase_dry_run_is_non_executing_on_the_host_platform() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let work = root.path().join("work");
    fs::remove_dir_all(&work).expect("remove setup workPath");
    let output = root.path().join("project/dist/main.cf");

    let preview = run_json(
        &config,
        &[
            "infobase",
            "configuration",
            "export",
            "--state",
            "working",
            "--output",
            output.to_str().expect("CF path"),
            "--dry-run",
        ],
    );

    assert_eq!(preview["data"]["mode"], "preview");
    assert_eq!(preview["data"]["provider_dispatched"], false);
    assert_eq!(preview["data"]["provider"]["selected"], "designer");
    assert!(!work.exists());
    assert!(!output.exists());
    assert!(!output.parent().expect("output parent").exists());
}

#[test]
fn stale_workspace_and_base_records_do_not_block_a_cli_dump() {
    let root = tempdir().expect("workspace");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let work = root.path().join("work/.v8-runner.workspace.lock");
    let base = root.path().join(".ib.v8-runner.infobase.lock");
    let mut record = serde_json::json!({
        "tool":"v8-runner", "owner_id":"previous", "pid":std::process::id(),
        "created_at":"2026-09-02T00:00:00Z"
    });
    fs::write(&work, record.to_string()).unwrap();
    record["system_lock"] = true.into();
    record["host"] = "another-machine".into();
    fs::write(&base, record.to_string()).unwrap();

    run_json(
        &config,
        &["infobase", "dump", "--output", "project/export.dt"],
    );

    assert_eq!(
        fs::read(root.path().join("project/export.dt")).unwrap(),
        b"payload"
    );
    assert!(!work.exists() && !base.exists());
}

#[test]
fn concurrent_native_cli_processes_observe_the_workspace_lock() {
    check_concurrent_dump(false);
}

#[test]
fn a_killed_runner_leaves_one_reusable_file_per_lock() {
    check_concurrent_dump(true);
}

fn check_concurrent_dump(kill_holder: bool) {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    let config = write_config(root.path(), &platform);
    let ready = root.path().join("first-platform.ready");
    let release = root.path().join("first-platform.release");
    let first_dt = root.path().join("project/dist/first.dt");
    let second_dt = root.path().join("project/dist/second.dt");

    let first = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(&config)
        .arg("--json-message")
        .args(["infobase", "dump", "--output"])
        .arg(&first_dt)
        .env("V8_RUNNER_FAKE_PLATFORM_READY", &ready)
        .env("V8_RUNNER_FAKE_PLATFORM_RELEASE", &release)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn first v8-runner");
    let pid = first.id();
    let mut first = BlockedProcess::new(first, release.clone());
    wait_for_file(&ready);

    let locks = [
        root.path().join("work/.v8-runner.workspace.lock"),
        root.path().join(".ib.v8-runner.infobase.lock"),
    ];
    for lock in &locks {
        let name = lock.file_name().unwrap().to_str().unwrap();
        let count = fs::read_dir(lock.parent().unwrap())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(name)
            })
            .count();
        assert!(lock.is_file());
        assert_eq!(count, 1, "{}", lock.display());
    }

    let second = Command::new(env!("CARGO_BIN_EXE_v8-runner"))
        .arg("--config")
        .arg(&config)
        .arg("--json-message")
        .args(["infobase", "dump", "--output"])
        .arg(&second_dt)
        .output()
        .expect("run contending v8-runner");
    assert!(!second.status.success(), "contender unexpectedly succeeded");
    let contender: Value = serde_json::from_slice(&second.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid contender JSON ({error}): stdout={} stderr={}",
            String::from_utf8_lossy(&second.stdout),
            String::from_utf8_lossy(&second.stderr)
        )
    });
    assert_eq!(contender["error"]["code"], "workspace_busy");
    assert_eq!(contender["steps"][0]["name"], "workspace lock");
    assert_eq!(contender["steps"][0]["kind"], "prepare_workspace");
    assert!(!second_dt.exists());
    let message = contender["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("Last recorded command 'infobase.dump'"),
        "{message}"
    );
    assert!(message.contains(&format!("pid {pid},")), "{message}");

    if kill_holder {
        first.child.as_mut().unwrap().kill().unwrap();
        assert!(!first.release_and_wait().status.success());
        assert!(locks.iter().all(|lock| lock.is_file()));
        run_json(
            &config,
            &["infobase", "dump", "--output", "project/dist/second.dt"],
        );
        assert_eq!(fs::read(second_dt).unwrap(), b"payload");
        assert!(locks.iter().all(|lock| !lock.exists()));
        return;
    }
    let first_output = first.release_and_wait();
    assert!(
        first_output.status.success(),
        "first v8-runner failed: stdout={} stderr={}",
        String::from_utf8_lossy(&first_output.stdout),
        String::from_utf8_lossy(&first_output.stderr)
    );
    assert_eq!(fs::read(first_dt).expect("first DT"), b"payload");
    assert!(locks.iter().all(|lock| !lock.exists()));
}

#[cfg(windows)]
#[test]
fn ibcmd_dt_transfers_refuse_windows_during_provider_selection() {
    let root = tempdir().expect("tempdir");
    let platform = compile_fake_designer(&root.path().join("platform"));
    fs::copy(&platform, platform.with_file_name("ibcmd.exe")).expect("native IBCMD fixture");
    let config = write_config(root.path(), &platform);
    let ibcmd_config = fs::read_to_string(&config)
        .expect("config")
        .replace("infobase.dump: designer", "infobase.dump: ibcmd")
        .replace("infobase.restore: designer", "infobase.restore: ibcmd");
    let existing = root.path().join("ib");
    let absent = root.path().join("empty-ib");
    let input = root.path().join("backup.dt");
    let output = root.path().join("result.dt");
    let calls = root.path().join("platform-calls.log");
    let work = root.path().join("work");
    fs::remove_dir(&work).expect("remove empty setup workPath");
    fs::write(&input, b"backup").expect("input DT");
    fs::write(&output, b"previous snapshot").expect("existing output DT");
    let input_arg = input.to_str().expect("input DT path");
    let output_arg = output.to_str().expect("output DT path");

    for (target, arguments) in [
        (&existing, &["dump", "--output", output_arg][..]),
        (
            &existing,
            &["restore", "--input", input_arg, "--replace"][..],
        ),
        (&absent, &["restore", "--input", input_arg, "--create"][..]),
    ] {
        fs::write(
            &config,
            ibcmd_config.replace(
                &format!("File={}", existing.display()),
                &format!("File={}", target.display()),
            ),
        )
        .expect("IBCMD config");
        let mut preview_error = None;
        for dry_run in [true, false] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
            command
                .arg("--config")
                .arg(&config)
                .arg("--json-message")
                .env("V8_RUNNER_FAKE_PLATFORM_CALLS", &calls)
                .arg("infobase")
                .args(arguments);
            if dry_run {
                command.arg("--dry-run");
            }
            let result = command.output().expect("run DT transfer");
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert_eq!(
                result.status.code(),
                Some(2),
                "{arguments:?}, dry_run={dry_run}: {stdout}"
            );
            let envelope: Value = serde_json::from_str(&stdout).expect("envelope");
            let error = &envelope["error"];
            assert_eq!(envelope["ok"], false);
            assert_eq!(error["kind"], "capability", "{stdout}");
            assert_eq!(error["code"], "target", "{stdout}");
            assert_eq!(
                envelope["steps"][0]["name"], "provider selection",
                "{stdout}"
            );
            assert_eq!(envelope["data"]["target_state"], "unchanged", "{stdout}");
            let provider = &envelope["data"]["provider"];
            assert!(provider["selected"].is_null(), "{stdout}");
            assert_eq!(provider["skipped"][0]["provider"], "ibcmd", "{stdout}");
            assert!(
                provider["skipped"][0]["reason"].as_str().is_some_and(
                    |reason| reason.contains("Windows session detection has not been measured")
                ),
                "{stdout}"
            );
            if dry_run {
                assert_eq!(envelope["data"]["provider_dispatched"], false, "{stdout}");
                preview_error = Some(error.clone());
                assert!(!work.exists(), "preview created workPath");
            } else {
                assert_eq!(preview_error.as_ref(), Some(error), "{stdout}");
            }
            assert!(!calls.exists(), "DT refusal started the platform");
            assert!(!absent.exists(), "DT refusal created the target");
            assert_eq!(
                fs::read(existing.join("1Cv8.1CD")).expect("database"),
                b"database"
            );
            assert_eq!(fs::read(&input).expect("input DT"), b"backup");
            assert_eq!(fs::read(&output).expect("output DT"), b"previous snapshot");
        }
    }
}

#[test]
fn test_export_empty_va_selection_keeps_the_report() {
    let dir = tempdir().unwrap();
    let config = test_engines_config(dir.path(), "8.5.4.2028");
    let data = run_report_fixture(
        &config,
        Some("<testsuites/>"),
        0,
        &["va", "--junit-dir", "xml", "--allure-dir", "results"],
    );
    assert_eq!(data["error_kind"], "no_tests_selected", "{data}");
    assert_eq!(data["report"]["summary"]["total"], 0);
}
