#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{temp_workspace, v8_runner_command, write_shell_script as write_script};

const V8_CONFIGURATION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ConfigurationNature";
const V8_EXTENSION_NATURE: &str = "com._1c.g5.v8.dt.core.V8ExtensionNature";
const V8_EXTERNAL_OBJECTS_NATURE: &str = "com._1c.g5.v8.dt.core.V8ExternalObjectsNature";
const EDT_RUNTIME_VERSION: &str = "8.3.27";

#[derive(Clone, Copy)]
struct SourceSetSpec<'a> {
    name: &'a str,
    kind: &'a str,
    path: &'a str,
}

fn write_edt_script(path: &Path, calls_log: &Path) {
    let body = format!(
        r#"args="$*"
printf '%s\n' "$args" >> "{}"
mode=""
project=""
config_files=""
base_project_name=""
prev=""
write_native_project() {{
  target="$1"
  name="$2"
  nature="$3"
  base_project="$4"
  mkdir -p "$target/DT-INF" "$target/src/Configuration"
  cat > "$target/.project" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<projectDescription>
  <name>$name</name>
  <natures>
    <nature>$nature</nature>
  </natures>
</projectDescription>
EOF
  {{
    if [ -n "$base_project" ]; then printf 'Base-Project: %s\n' "$base_project"; fi
    printf 'Manifest-Version: 1.0\nRuntime-Version: {}\n'
  }} > "$target/DT-INF/PROJECT.PMF"
  printf '<Configuration />\n' > "$target/src/Configuration/Configuration.mdo"
  printf 'Procedure Test()\nEndProcedure\n' > "$target/src/Configuration/Module.bsl"
}}
write_external_project() {{
  target="$1"
  name="$2"
  descriptor="$3"
  mkdir -p "$target/DT-INF" "$target/src"
  cat > "$target/.project" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<projectDescription>
  <name>$name</name>
  <natures>
    <nature>{}</nature>
  </natures>
</projectDescription>
EOF
  printf 'Base-Project: BaseProject\nManifest-Version: 1.0\nRuntime-Version: {}\n' > "$target/DT-INF/PROJECT.PMF"
  cp "$descriptor" "$target/src/root.xml"
}}
read_project_name() {{
  project_file="$1/.project"
  if [ ! -f "$project_file" ]; then
    printf 'Imported'
    return
  fi
  name=$(sed -n 's:.*<name>\([^<][^<]*\)</name>.*:\1:p' "$project_file" | head -n 1)
  if [ -n "$name" ]; then
    printf '%s' "$name"
  else
    printf 'Imported'
  fi
}}
project_is_extension() {{
  project_file="$1/.project"
  [ -f "$project_file" ] && grep -q '{}' "$project_file"
}}
project_is_external() {{
  [ -f "$1/src/root.xml" ]
}}
read_configuration_name() {{
  config_file="$1/Configuration.xml"
  if [ ! -f "$config_file" ]; then
    printf 'Imported'
    return
  fi
  name=$(sed -n 's:.*<Name>\([^<][^<]*\)</Name>.*:\1:p' "$config_file" | head -n 1)
  if [ -n "$name" ]; then
    printf '%s' "$name"
  else
    printf 'Imported'
  fi
}}
configuration_is_extension() {{
  config_file="$1/Configuration.xml"
  [ -f "$config_file" ] && grep -q 'ConfigurationExtensionPurpose\|ObjectBelonging' "$config_file"
}}
for arg in "$@"; do
  if [ "$prev" = "-command" ]; then mode="$arg"; fi
  if [ "$prev" = "--project" ]; then project="$arg"; fi
  if [ "$prev" = "--configuration-files" ]; then config_files="$arg"; fi
  if [ "$prev" = "--base-project-name" ]; then base_project_name="$arg"; fi
  prev="$arg"
done
case "$mode" in
  export)
    mkdir -p "$config_files"
    rm -rf "$config_files"/*
    if project_is_external "$project"; then
      descriptor_name=$(basename "$project")
      cp "$project/src/root.xml" "$config_files/$descriptor_name.xml"
    else
      project_name=$(read_project_name "$project")
      if project_is_extension "$project"; then
        printf '<Configuration><Properties><Name>%s</Name></Properties><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>\n' "$project_name" > "$config_files/Configuration.xml"
      else
        printf '<Configuration><Properties><Name>%s</Name></Properties></Configuration>\n' "$project_name" > "$config_files/Configuration.xml"
      fi
    fi
    ;;
  import)
    if [ -f "$config_files/Configuration.xml" ]; then
      mkdir -p "$project"
      imported_name=$(read_configuration_name "$config_files")
      if configuration_is_extension "$config_files"; then
        if [ "$base_project_name" != "BaseProject" ]; then
          printf 'unexpected base project: %s\n' "$base_project_name" >&2
          exit 23
        fi
        imported_nature="{}"
        imported_base="BaseProject"
      else
        imported_nature="{}"
        imported_base=""
      fi
      write_native_project "$project" "$imported_name" "$imported_nature" "$imported_base"
    else
      mkdir -p "$project"
      for descriptor in "$config_files"/*.xml; do
        if [ ! -f "$descriptor" ]; then continue; fi
        descriptor_name=$(basename "$descriptor" .xml)
        write_external_project "$project/$descriptor_name" "$descriptor_name" "$descriptor"
      done
    fi
    ;;
esac
exit 0"#,
        calls_log.display(),
        EDT_RUNTIME_VERSION,
        V8_EXTERNAL_OBJECTS_NATURE,
        EDT_RUNTIME_VERSION,
        V8_EXTENSION_NATURE,
        V8_EXTENSION_NATURE,
        V8_CONFIGURATION_NATURE
    );
    write_script(path, &body);
}

fn write_path_named_edt_import_script(path: &Path, calls_log: &Path) {
    let body = format!(
        r#"args="$*"
printf '%s\n' "$args" >> "{}"
mode=""
project=""
config_files=""
base_project_name=""
prev=""
write_native_project() {{
  target="$1"
  name="$2"
  nature="$3"
  base_project="$4"
  mkdir -p "$target/DT-INF" "$target/src/Configuration"
  cat > "$target/.project" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<projectDescription>
  <name>$name</name>
  <natures>
    <nature>$nature</nature>
  </natures>
</projectDescription>
EOF
  {{
    if [ -n "$base_project" ]; then printf 'Base-Project: %s\n' "$base_project"; fi
    printf 'Manifest-Version: 1.0\nRuntime-Version: {}\n'
  }} > "$target/DT-INF/PROJECT.PMF"
  printf '<Configuration />\n' > "$target/src/Configuration/Configuration.mdo"
}}
write_external_project() {{
  target="$1"
  name="$2"
  descriptor="$3"
  mkdir -p "$target/DT-INF" "$target/src"
  cat > "$target/.project" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<projectDescription>
  <name>$name</name>
  <natures>
    <nature>{}</nature>
  </natures>
</projectDescription>
EOF
  printf 'Base-Project: BaseProject\nManifest-Version: 1.0\nRuntime-Version: {}\n' > "$target/DT-INF/PROJECT.PMF"
  cp "$descriptor" "$target/src/root.xml"
}}
configuration_is_extension() {{
  config_file="$1/Configuration.xml"
  [ -f "$config_file" ] && grep -q 'ConfigurationExtensionPurpose\|ObjectBelonging' "$config_file"
}}
for arg in "$@"; do
  if [ "$prev" = "-command" ]; then mode="$arg"; fi
  if [ "$prev" = "--project" ]; then project="$arg"; fi
  if [ "$prev" = "--configuration-files" ]; then config_files="$arg"; fi
  if [ "$prev" = "--base-project-name" ]; then base_project_name="$arg"; fi
  prev="$arg"
done
case "$mode" in
  import)
    if [ -f "$config_files/Configuration.xml" ]; then
      mkdir -p "$project"
      imported_name=$(basename "$project")
      if configuration_is_extension "$config_files"; then
        if [ "$base_project_name" != "configuration" ]; then
          printf 'unexpected base project: %s\n' "$base_project_name" >&2
          exit 23
        fi
        write_native_project "$project" "$imported_name" "{}" "$base_project_name"
      else
        write_native_project "$project" "$imported_name" "{}" ""
      fi
    else
      mkdir -p "$project"
      for descriptor in "$config_files"/*.xml; do
        if [ ! -f "$descriptor" ]; then continue; fi
        descriptor_name=$(basename "$descriptor" .xml)
        write_external_project "$project/$descriptor_name" "$descriptor_name" "$descriptor"
      done
    fi
    ;;
esac
exit 0"#,
        calls_log.display(),
        EDT_RUNTIME_VERSION,
        V8_EXTERNAL_OBJECTS_NATURE,
        EDT_RUNTIME_VERSION,
        V8_EXTENSION_NATURE,
        V8_CONFIGURATION_NATURE
    );
    write_script(path, &body);
}

fn write_config(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    edt_path: &Path,
    format: &str,
    source_sets: &[SourceSetSpec<'_>],
    platform_version: Option<&str>,
) {
    let mut config = format!(
        "workPath: '{}'\nformat: {format}\ninfobase:\n  connection: 'File=/tmp/ib'\nsource-set:\n",
        work_path.display(),
    );
    for source_set in source_sets {
        config.push_str(&format!(
            "  - name: {}\n    type: {}\n    path: {}\n",
            source_set.name, source_set.kind, source_set.path
        ));
    }
    config.push_str("tools:\n");
    if let Some(version) = platform_version {
        config.push_str(&format!("  platform:\n    version: '{version}'\n"));
    }
    config.push_str(&format!(
        "  edt_cli:\n    path: '{}'\n    interactive-mode: false\n",
        edt_path.display()
    ));
    fs::write(path, config).expect("config");
}

fn setup_project() -> (
    tempfile::TempDir,
    PathBuf,
    PathBuf,
    PathBuf,
    PathBuf,
    PathBuf,
) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let config_path = base_path.join("v8project.yaml");
    let edt_cli_path = dir.path().join("edt").join("1cedtcli");
    let calls_log = dir.path().join("edt-calls.log");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_edt_script(&edt_cli_path, &calls_log);

    (
        dir,
        config_path,
        base_path,
        work_path,
        edt_cli_path,
        calls_log,
    )
}

fn write_designer_source(path: &Path, project_name: &str, is_extension: bool) {
    fs::create_dir_all(path).expect("designer source");
    let descriptor = if is_extension {
        format!(
            "<Configuration><Properties><Name>{project_name}</Name></Properties><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>\n"
        )
    } else {
        format!(
            "<Configuration><Properties><Name>{project_name}</Name></Properties></Configuration>\n"
        )
    };
    fs::write(path.join("Configuration.xml"), descriptor).expect("xml");
}

fn write_designer_external_source(path: &Path, names: &[&str]) {
    fs::create_dir_all(path).expect("designer external source");
    for name in names {
        fs::write(
            path.join(format!("{name}.xml")),
            format!(
                "<ExternalDataProcessor><Properties><Name>{name}</Name></Properties></ExternalDataProcessor>\n"
            ),
        )
        .expect("xml");
    }
}

fn write_edt_source(path: &Path, name: &str, descriptor_xml: &str) {
    fs::create_dir_all(path).expect("edt source");
    fs::create_dir_all(path.join("DT-INF")).expect("dt-inf");
    fs::create_dir_all(path.join("src").join("Configuration")).expect("src");
    let is_extension = descriptor_xml.contains("ConfigurationExtensionPurpose")
        || descriptor_xml.contains("ObjectBelonging");
    let nature = if is_extension {
        V8_EXTENSION_NATURE
    } else {
        V8_CONFIGURATION_NATURE
    };
    let base_project_line = if is_extension {
        "Base-Project: BaseProject\n"
    } else {
        ""
    };
    fs::write(
        path.join(".project"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>{name}</name>\n  <natures>\n    <nature>{nature}</nature>\n  </natures>\n</projectDescription>\n"
        ),
    )
    .expect("project");
    fs::write(
        path.join("DT-INF").join("PROJECT.PMF"),
        format!(
            "{base_project_line}Manifest-Version: 1.0\nRuntime-Version: {EDT_RUNTIME_VERSION}\n"
        ),
    )
    .expect("manifest");
    fs::write(
        path.join("src")
            .join("Configuration")
            .join("Configuration.mdo"),
        "<Configuration />\n",
    )
    .expect("configuration marker");
    fs::write(
        path.join("src").join("Configuration").join("Module.bsl"),
        "Procedure Test()\nEndProcedure\n",
    )
    .expect("module marker");
}

fn write_edt_external_project(path: &Path, name: &str) {
    fs::create_dir_all(path.join("DT-INF")).expect("dt-inf");
    fs::create_dir_all(path.join("src")).expect("src");
    fs::write(
        path.join(".project"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>{name}</name>\n  <natures>\n    <nature>{V8_EXTERNAL_OBJECTS_NATURE}</nature>\n  </natures>\n</projectDescription>\n"
        ),
    )
    .expect("project");
    fs::write(
        path.join("DT-INF").join("PROJECT.PMF"),
        format!(
            "Base-Project: BaseProject\nManifest-Version: 1.0\nRuntime-Version: {EDT_RUNTIME_VERSION}\n"
        ),
    )
    .expect("manifest");
    fs::write(
        path.join("src").join("root.xml"),
        format!(
            "<ExternalDataProcessor><Properties><Name>{name}</Name></Properties></ExternalDataProcessor>\n"
        ),
    )
    .expect("descriptor");
}

fn assert_native_edt_project(path: &Path) {
    assert!(path.join(".project").exists());
    assert!(path.join("DT-INF").join("PROJECT.PMF").exists());
    assert!(path.join("src/Configuration/Configuration.mdo").exists());
}

fn assert_native_edt_external_project(path: &Path) {
    assert!(path.join(".project").exists());
    assert!(path.join("DT-INF").join("PROJECT.PMF").exists());
    assert!(path.join("src").join("root.xml").exists());
}

#[test]
fn convert_dry_run_plans_every_source_set_without_dispatching_the_edt_cli() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[
            SourceSetSpec {
                name: "main",
                kind: "CONFIGURATION",
                path: "main",
            },
            SourceSetSpec {
                name: "ext-sales",
                kind: "EXTENSION",
                path: "ext-sales",
            },
        ],
        Some("8.3.24"),
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    write_designer_source(&base_path.join("ext-sales"), "SalesExtension", true);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--dry-run",
        ])
        .output()
        .expect("run convert preview");

    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("json envelope");
    let data = &envelope["data"];
    assert_eq!(data["provider_dispatched"], false);
    assert_eq!(data["direction"], "DESIGNER_TO_EDT");
    let planned: Vec<&str> = data["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .map(|output| output["source_set"].as_str().expect("source set"))
        .collect();
    assert_eq!(planned, vec!["main", "ext-sales"]);
    assert!(!calls_log.exists(), "preview must not dispatch the EDT CLI");
    // The preview names the targets; it must not create them.
    for output in data["outputs"].as_array().expect("outputs") {
        let target = Path::new(output["target_path"].as_str().expect("target"));
        assert!(!target.exists(), "{}", target.display());
    }
    assert!(!work_path.join("convert").join("edt-workspace").exists());
}

#[test]
fn convert_without_source_set_processes_all_source_sets_into_work_path_out() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[
            SourceSetSpec {
                name: "main",
                kind: "CONFIGURATION",
                path: "main",
            },
            SourceSetSpec {
                name: "ext-sales",
                kind: "EXTENSION",
                path: "ext-sales",
            },
        ],
        Some("8.3.24"),
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    write_designer_source(&base_path.join("ext-sales"), "SalesExtension", true);
    let stale_output = work_path.join("convert/out/main/edt/stale.txt");
    fs::create_dir_all(stale_output.parent().expect("parent")).expect("stale dir");
    fs::write(&stale_output, "stale").expect("stale file");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
        ])
        .output()
        .expect("run convert");

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["command"], "convert");
    assert_eq!(payload["data"]["direction"], "DESIGNER_TO_EDT");
    assert_eq!(payload["data"]["scope"], "ALL");
    // У перевода между EDT и XML выбора исполнителя нет, и квитанции тоже.
    assert!(payload["data"].get("provider").is_none(), "{payload}");
    assert_eq!(
        payload["data"]["outputs"]
            .as_array()
            .expect("outputs")
            .len(),
        2
    );
    assert_eq!(payload["data"]["outputs"][0]["source_set"], "main");
    assert_eq!(payload["data"]["outputs"][1]["source_set"], "ext-sales");

    let main_target = work_path.join("convert/out/main/edt");
    let extension_target = work_path.join("convert/out/ext-sales/edt");
    assert_native_edt_project(&main_target);
    assert_native_edt_project(&extension_target);
    assert!(!stale_output.exists());

    let calls = fs::read_to_string(calls_log).expect("calls");
    assert_eq!(calls.matches("-command import").count(), 2);
    assert!(calls.contains("--version 8.3.24"));
    assert!(calls.contains("--base-project-name BaseProject"));
    assert!(!calls.contains("--build true"));
}

#[test]
fn convert_single_source_set_uses_inferred_edt_to_designer_direction() {
    let (_dir, config_path, base_path, work_path, _edt_cli_path, calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &_edt_cli_path,
        "EDT",
        &[
            SourceSetSpec {
                name: "main",
                kind: "CONFIGURATION",
                path: "main",
            },
            SourceSetSpec {
                name: "ext-sales",
                kind: "EXTENSION",
                path: "ext-sales",
            },
        ],
        None,
    );
    write_edt_source(
        &base_path.join("main"),
        "MainConfiguration",
        "<Configuration />",
    );
    write_edt_source(
        &base_path.join("ext-sales"),
        "SalesExtension",
        "<Configuration><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>",
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "convert",
            "--source-set",
            "main",
        ])
        .output()
        .expect("run convert");

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Convert completed successfully"));
    assert!(stdout.contains("direction: edt-to-designer"));
    assert!(stdout.contains("scope: source-set main"));
    assert!(stdout.contains(
        work_path
            .join("convert/out/main/designer")
            .display()
            .to_string()
            .as_str()
    ));

    let target = work_path.join("convert/out/main/designer");
    assert!(target.join("Configuration.xml").exists());

    let calls = fs::read_to_string(calls_log).expect("calls");
    assert_eq!(calls.matches("-command export").count(), 1);
    assert!(calls.contains(base_path.join("main").display().to_string().as_str()));
    assert!(!calls.contains(base_path.join("ext-sales").display().to_string().as_str()));
}

#[test]
fn convert_single_extension_source_set_infers_base_project_name_from_configuration_source() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[
            SourceSetSpec {
                name: "main",
                kind: "CONFIGURATION",
                path: "main",
            },
            SourceSetSpec {
                name: "ext-sales",
                kind: "EXTENSION",
                path: "ext-sales",
            },
        ],
        Some("8.3.24"),
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    write_designer_source(&base_path.join("ext-sales"), "SalesExtension", true);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "--log-level",
            "warn",
            "convert",
            "--source-set",
            "ext-sales",
        ])
        .output()
        .expect("run convert");

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("◌ convert: base project import"));
    assert!(!stdout.contains("started_at: "));
    assert!(stdout.contains("[EDT] importing Designer files for base project name"));
    assert!(
        stdout
            .find("convert: base project import")
            .expect("base project stage")
            < stdout
                .find("convert: designer import")
                .expect("extension import stage")
    );
    assert!(stdout.contains("● Convert completed successfully"));

    let target = work_path.join("convert/out/ext-sales/edt");
    assert_native_edt_project(&target);

    let calls = fs::read_to_string(calls_log).expect("calls");
    assert_eq!(calls.matches("-command import").count(), 2);
    assert!(calls.contains(base_path.join("main").display().to_string().as_str()));
    assert!(calls.contains("--base-project-name BaseProject"));
    assert!(calls.contains("--version 8.3.24"));
}

#[test]
fn convert_unknown_source_set_json_keeps_convert_command_identity_before_workspace_lock() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let _workspace_lock = support::hold_workspace_lock(&work_path);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--source-set",
            "missing",
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "convert");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("unknown source-set 'missing'"));
}

#[test]
fn convert_workspace_lock_conflict_answers_workspace_busy_after_valid_preflight() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let _workspace_lock = support::hold_workspace_lock(&work_path);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "convert",
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ERROR: workspace busy: cannot start convert"),
        "stderr:\n{stderr}"
    );
}

/// Утилиты нет — отказ рода `environment` с кодом `environment_unavailable` и выходом 2:
/// поставьте её, и заработает. Род `platform` оставлен за сбоем самой платформы.
#[test]
fn convert_without_the_edt_cli_answers_an_environment_failure() {
    let (dir, config_path, base_path, work_path, _edt_cli_path, calls_log) = setup_project();
    let missing_edt_cli = dir.path().join("absent").join("1cedtcli");
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &missing_edt_cli,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let empty_path = dir.path().join("no-tools");
    fs::create_dir_all(&empty_path).expect("empty PATH dir");

    let output = v8_runner_command()
        .env("PATH", &empty_path)
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
        ])
        .output()
        .expect("run convert");

    let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "no json envelope: {error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.code(), Some(2), "{payload}");
    assert_eq!(payload["ok"], false, "{payload}");
    assert_eq!(payload["command"], "convert", "{payload}");
    assert_eq!(payload["error"]["kind"], "environment", "{payload}");
    assert_eq!(
        payload["error"]["code"], "environment_unavailable",
        "{payload}"
    );
    // Утилиты нет — слой `platform` (`INV.WIRE.AN-ENVIRONMENT-REFUSAL-NAMES-ITS-LAYER`).
    assert_eq!(payload["error"]["layer"], "platform", "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("was not found")),
        "the refusal must name the missing utility: {payload}"
    );
    assert!(!calls_log.exists(), "no EDT CLI ran");
}

#[test]
fn convert_external_edt_source_set_preserves_all_exported_descriptors() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "EDT",
        &[SourceSetSpec {
            name: "processors",
            kind: "EXTERNAL_DATA_PROCESSORS",
            path: "processors",
        }],
        None,
    );
    write_edt_external_project(&base_path.join("processors/processor-a"), "ProcessorA");
    write_edt_external_project(&base_path.join("processors/processor-b"), "ProcessorB");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--source-set",
            "processors",
        ])
        .output()
        .expect("run convert");

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["command"], "convert");
    assert_eq!(payload["data"]["direction"], "EDT_TO_DESIGNER");
    assert_eq!(payload["data"]["scope"], "SINGLE");

    let target = work_path.join("convert/out/processors/designer");
    assert!(target.join("processor-a.xml").exists());
    assert!(target.join("processor-b.xml").exists());

    let calls = fs::read_to_string(calls_log).expect("calls");
    assert_eq!(calls.matches("-command export").count(), 2);
}

#[test]
fn convert_leaves_a_replaced_external_export_directory_alone() {
    let (_dir, config, base, work, edt, _) = setup_project();
    write_config(
        &config,
        &base,
        &work,
        &edt,
        "EDT",
        &[SourceSetSpec {
            name: "processors",
            kind: "EXTERNAL_DATA_PROCESSORS",
            path: "processors",
        }],
        None,
    );
    write_edt_external_project(&base.join("processors/processor-a"), "ProcessorA");
    fs::rename(&edt, edt.with_extension("real")).unwrap();
    write_script(
        &edt,
        r#"
set -eu
"$0.real" "$@"
while [ "$1" != --configuration-files ]; do shift; done
mv "$2" "$2.saved"
mkdir "$2"
echo keep > "$2/foreign"
"#,
    );
    let output = v8_runner_command()
        .arg("--config")
        .arg(&config)
        .args(["--json-message", "convert", "--source-set", "processors"])
        .output()
        .unwrap();
    let reply = String::from_utf8_lossy(&output.stdout);
    assert!(
        !output.status.success() && reply.contains("convert staging path changed"),
        "{reply}"
    );
    let root = work.join("convert/out/processors");
    let stage = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.join(".external-export-0").is_dir())
        .unwrap();
    assert_eq!(
        fs::read_to_string(stage.join(".external-export-0/foreign"))
            .unwrap()
            .trim(),
        "keep"
    );
    assert!(!root.join("designer").exists());
}

#[test]
fn convert_external_designer_source_set_does_not_require_configuration_source_set() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "processors",
            kind: "EXTERNAL_DATA_PROCESSORS",
            path: "processors",
        }],
        None,
    );
    write_designer_external_source(
        &base_path.join("processors"),
        &["processor-a", "processor-b"],
    );

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
        ])
        .output()
        .expect("run convert");

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["command"], "convert");
    assert_eq!(payload["data"]["direction"], "DESIGNER_TO_EDT");
    assert_eq!(payload["data"]["scope"], "ALL");

    let target = work_path.join("convert/out/processors/edt");
    assert_native_edt_external_project(&target.join("processor-a"));
    assert_native_edt_external_project(&target.join("processor-b"));

    let calls = fs::read_to_string(calls_log).expect("calls");
    assert_eq!(calls.matches("-command import").count(), 1);
    assert!(!calls.contains("--base-project-name"));
}

#[test]
fn convert_rechecks_the_xml_destination_after_edt_export() {
    check_convert_destination("EDT", "Configuration.xml");
}

#[test]
fn convert_rechecks_the_edt_destination_after_xml_import() {
    check_convert_destination("DESIGNER", ".project");
}

fn check_convert_destination(format: &str, marker: &str) {
    for force in [true, false] {
        for swap in [
            "target",
            "directory",
            "parent",
            "parent-directory",
            "unchanged",
            "empty",
        ] {
            let (dir, config, base, work, edt, _) = setup_project();
            write_config(
                &config,
                &base,
                &work,
                &edt,
                format,
                &[SourceSetSpec {
                    name: "main",
                    kind: "CONFIGURATION",
                    path: "main",
                }],
                None,
            );
            if format == "EDT" {
                write_edt_source(&base.join("main"), "MainConfiguration", "<Configuration />");
            } else {
                write_designer_source(&base.join("main"), "MainConfiguration", false);
            }

            let root = dir.path().join("out");
            let target = root.join("main");
            let other = dir.path().join("other");
            for path in [&target, &other.join("main")] {
                fs::create_dir_all(path).unwrap();
                if swap != "empty" {
                    fs::write(path.join("keep"), "original").unwrap();
                }
            }
            let mut command = v8_runner_command();
            command
                .arg("--config")
                .arg(&config)
                .args(["--json-message", "convert", "--output"])
                .arg(&root);
            if force {
                command.arg("--force");
            }
            if !matches!(swap, "unchanged" | "empty") {
                fs::rename(&edt, edt.with_extension("real")).unwrap();
                let redirect = r#"
set -eu
"$0.real" "$@"
if [ "$SWAP" = parent ] || [ "$SWAP" = parent-directory ]; then
    for stage in "$ROOT"/.convert-stage-*; do
        [ -d "$stage" ] || continue
        mkdir "$OTHER/$(basename "$stage")"
        echo keep > "$OTHER/$(basename "$stage")/foreign"
        echo keep > "$OTHER/$(basename "$stage").meta.json"
    done
    mv "$ROOT" "$ROOT.saved"
    if [ "$SWAP" = parent-directory ]; then mv "$OTHER" "$ROOT"; else ln -s "$OTHER" "$ROOT"; fi
else
    mv "$ROOT/main" "$ROOT/saved"
    if [ "$SWAP" = directory ]; then mv "$OTHER/main" "$ROOT/main"; else ln -s "$OTHER/main" "$ROOT/main"; fi
fi
"#;
                write_script(&edt, redirect);
                command
                    .env("SWAP", swap)
                    .env("ROOT", &root)
                    .env("OTHER", &other);
            }
            let output = command.output().unwrap();
            let reply = String::from_utf8_lossy(&output.stdout);
            if swap == "unchanged" && !force {
                assert!(
                    !output.status.success() && reply.contains("--force"),
                    "{reply}"
                );
                assert_eq!(fs::read_to_string(target.join("keep")).unwrap(), "original");
                assert!(!fs::read_dir(&root).unwrap().any(|entry| entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".convert-stage-")));
                continue;
            }
            if matches!(swap, "unchanged" | "empty") {
                assert!(output.status.success(), "{reply}");
                assert!(target.join(marker).is_file());
                continue;
            }
            assert!(!output.status.success(), "{swap}, force={force}: {reply}");
            assert!(
                reply.contains("convert output path changed")
                    && reply.contains(&target.display().to_string()),
                "{reply}"
            );
            let saved = if swap.starts_with("parent") {
                let foreign = fs::read_dir(&root)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|p| p.join("foreign").is_file())
                    .expect("foreign stage");
                assert_eq!(
                    fs::read_to_string(root.join(format!(
                        "{}.meta.json",
                        foreign.file_name().unwrap().to_string_lossy()
                    )))
                    .unwrap()
                    .trim(),
                    "keep"
                );
                dir.path().join("out.saved/main")
            } else {
                assert!(!fs::read_dir(&root).unwrap().any(|e| e
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".convert-stage-")));
                root.join("saved")
            };
            for path in [saved, target] {
                assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "original");
                assert_eq!(fs::read_dir(path).unwrap().count(), 1);
            }
        }
    }
}

#[test]
fn convert_output_root_mirrors_source_set_layout_and_stabilizes_edt_project_names() {
    let dir = temp_workspace();
    let base_path = dir.path().join("designer");
    let work_path = dir.path().join("work");
    let output_root = dir.path().join("edt");
    let config_path = base_path.join("v8project.yaml");
    let edt_cli_path = dir.path().join("edt-cli").join("1cedtcli");
    let calls_log = dir.path().join("edt-calls.log");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_path_named_edt_import_script(&edt_cli_path, &calls_log);
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[
            SourceSetSpec {
                name: "configuration",
                kind: "CONFIGURATION",
                path: "configuration",
            },
            SourceSetSpec {
                name: "extension",
                kind: "EXTENSION",
                path: "extension",
            },
            SourceSetSpec {
                name: "processors",
                kind: "EXTERNAL_DATA_PROCESSORS",
                path: "external/processor",
            },
        ],
        None,
    );
    write_designer_source(&base_path.join("configuration"), "BaseProject", false);
    write_designer_source(&base_path.join("extension"), "SalesExtension", true);
    write_designer_external_source(
        &base_path.join("external/processor"),
        &["processor-a", "processor-b"],
    );
    let stale_file = output_root.join("configuration").join("stale.txt");
    fs::create_dir_all(stale_file.parent().expect("stale parent")).expect("stale dir");
    fs::write(&stale_file, "stale").expect("stale");
    // В явно заданном каталоге уже есть файл. Замену подтверждаем через `--force`.
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--force",
            "--output",
            &output_root.display().to_string(),
        ])
        .output()
        .expect("run convert");

    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], true);
    assert_eq!(payload["command"], "convert");
    assert_eq!(payload["data"]["direction"], "DESIGNER_TO_EDT");
    assert_eq!(payload["data"]["scope"], "ALL");

    let configuration_target = output_root.join("configuration");
    let extension_target = output_root.join("extension");
    let processors_target = output_root.join("external").join("processor");
    assert_native_edt_project(&configuration_target);
    assert_native_edt_project(&extension_target);
    assert_native_edt_external_project(&processors_target.join("processor-a"));
    assert_native_edt_external_project(&processors_target.join("processor-b"));
    assert!(!stale_file.exists());

    let configuration_project =
        fs::read_to_string(configuration_target.join(".project")).expect("configuration project");
    let extension_project =
        fs::read_to_string(extension_target.join(".project")).expect("extension project");
    let extension_manifest = fs::read_to_string(extension_target.join("DT-INF/PROJECT.PMF"))
        .expect("extension manifest");
    assert!(configuration_project.contains("<name>configuration</name>"));
    assert!(extension_project.contains("<name>extension</name>"));
    assert!(extension_manifest.contains("Base-Project: configuration"));

    assert_eq!(
        payload["data"]["outputs"][0]["target_path"],
        configuration_target.display().to_string()
    );
    assert_eq!(
        payload["data"]["outputs"][1]["target_path"],
        extension_target.display().to_string()
    );
    assert_eq!(
        payload["data"]["outputs"][2]["target_path"],
        processors_target.display().to_string()
    );

    let calls = fs::read_to_string(calls_log).expect("calls");
    assert_eq!(calls.matches("-command import").count(), 3);
    assert!(calls.contains("--base-project-name configuration"));
}

#[test]
fn convert_output_root_rejects_source_overlap_before_workspace_lock() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let _workspace_lock = support::hold_workspace_lock(&work_path);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--output",
            &base_path.display().to_string(),
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "convert");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("overlaps source-set 'main' path"));
}

#[test]
fn convert_single_source_output_rejects_unselected_source_set_overlap() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[
            SourceSetSpec {
                name: "main",
                kind: "CONFIGURATION",
                path: "main",
            },
            SourceSetSpec {
                name: "ext",
                kind: "EXTENSION",
                path: "ext",
            },
        ],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    write_designer_source(&base_path.join("ext"), "SalesExtension", true);
    let _workspace_lock = support::hold_workspace_lock(&work_path);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--source-set",
            "main",
            "--output",
            &base_path.join("ext").display().to_string(),
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "convert");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("overlaps source-set 'ext' path"));
}

#[test]
fn convert_output_root_rejects_base_path_child_before_workspace_lock() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let _workspace_lock = support::hold_workspace_lock(&work_path);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--output",
            &base_path.join("generated").display().to_string(),
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "convert");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("must not be inside project base path"));
}

#[test]
fn convert_output_root_rejects_work_path_child_before_workspace_lock() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let _workspace_lock = support::hold_workspace_lock(&work_path);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--output",
            &work_path
                .join("convert")
                .join("edt-workspace")
                .display()
                .to_string(),
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "convert");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("must not overlap workPath or localPath"));
}

#[test]
fn convert_output_root_rejects_filesystem_root_before_workspace_lock() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let _workspace_lock = support::hold_workspace_lock(&work_path);
    let root_output = std::path::MAIN_SEPARATOR.to_string();

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--output",
            &root_output,
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "convert");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("filesystem root"));
}

#[test]
fn convert_output_root_rejects_overlapping_targets_before_workspace_lock() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[
            SourceSetSpec {
                name: "main",
                kind: "CONFIGURATION",
                path: ".",
            },
            SourceSetSpec {
                name: "nested-ext",
                kind: "EXTENSION",
                path: "nested",
            },
        ],
        None,
    );
    write_designer_source(&base_path, "BaseProject", false);
    write_designer_source(&base_path.join("nested"), "NestedExtension", true);
    let _workspace_lock = support::hold_workspace_lock(&work_path);
    let output_root = base_path.parent().expect("parent").join("converted");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "--output",
            &output_root.display().to_string(),
        ])
        .output()
        .expect("run convert");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "convert");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("output targets overlap"));
}

/// Подсказка для `convert <SET> --output X` сохраняет набор и каталог вывода при добавлении `--force`.
#[test]
fn a_convert_refusal_does_not_offer_a_truncated_command() {
    let (dir, config_path, base_path, work_path, edt_cli_path, _calls_log) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "EDT",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_edt_source(
        &base_path.join("main"),
        "MainConfiguration",
        "<Configuration />",
    );
    let repository = dir.path().join("elsewhere");
    let output_dir = repository.join("designer");
    // Один набор с `--output` кладётся в каталог с именем набора внутри него.
    let target = output_dir.join("main");
    fs::create_dir_all(&target).expect("target dir");
    fs::write(target.join("hand-written.xml"), "mine\n").expect("hand-written");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "main",
            "--output",
            &output_dir.display().to_string(),
        ])
        .output()
        .expect("run convert");

    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(output.status.code(), Some(2), "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("hand-written.xml"), "{message}");
    assert!(!message.contains("`convert --force`"), "{message}");
    assert!(
        message.contains("repeat the same command with `--force` added"),
        "{message}"
    );
    assert!(target.join("hand-written.xml").is_file());

    // Совет, выполненный буквально: `--force` у `convert` ни с чем не спорит, и тот же вызов
    // с ключом заменяет тот же каталог, а не упирается во второй отказ.
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "main",
            "--output",
            &output_dir.display().to_string(),
            "--force",
        ])
        .output()
        .expect("run convert with --force");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!target.join("hand-written.xml").exists());
    // Согласие называет уничтоженное.
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    let message = payload["data"]["message"].as_str().expect("message");
    assert!(message.contains("discarded on request"), "{message}");
    assert!(message.contains("hand-written.xml"), "{message}");
}

// --- Направления с пакетом (#236) -----------------------------------------------------
//
// Поддельный `ibcmd` создаёт базу, пишет пакет командой `config save` и раскладывает XML
// командой `config export --file=`. Файлы `fail` и `cancel` имитируют отказ и отмену.
// Проект базы не объявляет: ни `infobase:` в проектном файле, ни местного слоя.

const IBCMD: &str = r#"root="$(dirname "$0")/.."
printf '%s\n' "$*" >> "$root/ibcmd-calls"
case " $* " in
  *" import "*|*" export "*)
    if [ -f "$root/fail" ]; then exit 17; fi
    if [ -f "$root/cancel" ]; then kill -TERM "$PPID"; sleep 5; fi
    ;;
esac
db=''
previous=''
last=''
for argument in "$@"; do
  if [ "$previous" = --db-path ]; then db="$argument"; fi
  previous="$argument"
  last="$argument"
done
case " $* " in
  *" create "*) mkdir -p "$db"; printf 'database' > "$db/1Cv8.1CD" ;;
  *" import files "*) ;;
  *" config import "*) cp "$last/Configuration.xml" "$root/imported.xml" || exit 17 ;;
  *" save "*) printf 'package' > "$last" ;;
  *" export "*) mkdir -p "$last"; printf '<Configuration />' > "$last/Configuration.xml" ;;
esac
exit 0"#;

struct PackageProject {
    _dir: tempfile::TempDir,
    /// Канонический путь временного каталога: на macOS `/var` — ссылка на `/private/var`, а
    /// раннер отвечает каноническими путями.
    base: PathBuf,
    root: PathBuf,
}

impl PackageProject {
    /// Наборы `main` (конфигурация), `Sales` (расширение) и `tools` (внешние обработки) в
    /// формате Конфигуратора; `ibcmd` лежит в `platform/bin`, база не объявлена.
    fn new() -> Self {
        let dir = temp_workspace();
        let base = fs::canonicalize(dir.path()).expect("canonical temp dir");
        let root = base.join("project");
        write_designer_source(&root.join("src/cf"), "Main", false);
        write_designer_source(&root.join("src/sales"), "Sales", true);
        write_designer_external_source(&root.join("src/tools"), &["Tool"]);
        fs::write(
            root.join("v8project.yaml"),
            "workPath: work\nformat: DESIGNER\nsource-set:\n  - name: tools\n    type: EXTERNAL_DATA_PROCESSORS\n    path: src/tools\n  - name: main\n    type: CONFIGURATION\n    path: src/cf\n  - name: Sales\n    type: EXTENSION\n    path: src/sales\ntools:\n  platform:\n    path: platform\n",
        )
        .expect("project file");
        write_script(&root.join("platform/bin/ibcmd"), IBCMD);
        Self {
            _dir: dir,
            base,
            root,
        }
    }

    fn run(&self, args: &[&str]) -> (std::process::Output, Value) {
        let output = v8_runner_command()
            .current_dir(&self.root)
            .arg("--json-message")
            .args(args)
            .output()
            .expect("run convert");
        let envelope = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "one json document expected ({error}):\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, envelope)
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("platform/ibcmd-calls"))
            .unwrap_or_default()
            .lines()
            .map(ToOwned::to_owned)
            .collect()
    }

    fn build_base(&self) -> PathBuf {
        self.root.join("work/build")
    }

    fn throwaway_root(&self) -> PathBuf {
        self.root.join("work/temp/throwaway-infobases")
    }

    fn bases_left(&self) -> usize {
        fs::read_dir(self.throwaway_root())
            .map(|entries| entries.count())
            .unwrap_or(0)
    }
}

/// `ibcmd` загружает набор в базу сборки со своим каталогом `--data` и выгружает пакет
/// командой `config save` без `--db`. База проекта не нужна.
#[test]
fn convert_a_set_to_a_package_builds_it_with_ibcmd_in_the_build_infobase() {
    let project = PackageProject::new();

    let (output, envelope) = project.run(&["convert", "Sales", "--to", "package"]);

    assert!(output.status.success(), "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["direction"], "DESIGNER_TO_PACKAGE", "{envelope}");
    assert_eq!(data["provider_dispatched"], true, "{envelope}");
    assert_eq!(data["provider"]["selected"], "ibcmd", "{envelope}");
    assert_eq!(data["provider"]["origin"]["kind"], "default", "{envelope}");
    let target = project.root.join("work/convert/out/packages/Sales.cfe");
    assert_eq!(fs::read_to_string(&target).expect("package"), "package");
    assert_eq!(
        data["outputs"][0]["target_path"],
        target.display().to_string()
    );

    let calls = project.calls();
    assert_eq!(calls.len(), 3, "{calls:?}");
    let base = project.build_base();
    for call in &calls {
        assert!(
            call.starts_with(&format!("infobase --data {}", base.display())),
            "every call carries the data directory under the build infobase: {call}"
        );
        assert!(!call.contains("ibcmd-data"), "{call}");
        assert!(!call.contains("--out"), "{call}");
    }
    assert!(calls[0].ends_with(" create"), "{calls:?}");
    assert!(calls[1].contains(" config import "), "{calls:?}");
    assert!(
        calls[1].contains(&project.root.join("work/stage/load-").display().to_string()),
        "{calls:?}"
    );
    assert_eq!(
        fs::read(project.root.join("platform/imported.xml")).unwrap(),
        fs::read(project.root.join("src/sales/Configuration.xml")).unwrap()
    );
    assert!(calls[2].contains(" config save "), "{calls:?}");
    assert!(!calls[2].contains("--db "), "{calls:?}");
    assert!(base.join("ib/1Cv8.1CD").is_file());
    assert!(!project.throwaway_root().exists());
}

/// Без набора `--to package` берёт пакеты конфигурации проекта — основную конфигурацию и
/// расширения — в одной базе сборки. Внешние обработки в обход не входят.
#[test]
fn convert_without_a_set_to_a_package_takes_the_configuration_packages() {
    let project = PackageProject::new();

    let (output, envelope) = project.run(&["convert", "--to", "package"]);

    assert!(output.status.success(), "{envelope}");
    let sets: Vec<&str> = envelope["data"]["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .map(|output| output["source_set"].as_str().expect("set"))
        .collect();
    assert_eq!(sets, ["main", "Sales"], "{envelope}");
    let out = project.root.join("work/convert/out/packages");
    assert!(out.join("main.cf").is_file());
    assert!(out.join("Sales.cfe").is_file());
    assert!(!out.join("tools").exists());
    let calls = project.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.ends_with(" create"))
            .count(),
        1,
        "one build infobase serves the run: {calls:?}"
    );
    assert!(project.build_base().join("ib/1Cv8.1CD").is_file());
    assert!(!project.throwaway_root().exists());
}

#[test]
fn make_and_convert_share_the_build_infobase() {
    let project = PackageProject::new();
    let path = project.root.join("v8project.yaml");
    let config = fs::read_to_string(&path).expect("config");
    fs::write(
        &path,
        config.replace("path: platform\n", "path: platform/8.3.27.2074\n"),
    )
    .expect("versioned platform config");
    let platform = project.root.join("platform/8.3.27.2074");
    let bin = platform.join("bin");
    write_script(&bin.join("ibcmd"), IBCMD);
    write_script(
        &bin.join("1cv8"),
        r#"root="$(dirname "$0")/.."
printf '%s\n' "$*" >> "$root/designer-calls"
if [ "$1" = CREATEINFOBASE ]; then
  db=$(printf '%s' "${2#File=}" | tr -d "'")
  mkdir -p "$db"
  printf 'database' > "$db/1Cv8.1CD"
fi
previous=''
for argument in "$@"; do
  if [ "$previous" = /DumpCfg ]; then printf 'package' > "$argument"; fi
  previous="$argument"
done
exit 0"#,
    );

    let (output, answer) = project.run(&["make", "main", "--output", "out/main.cf"]);
    assert!(output.status.success(), "{answer}");
    assert_eq!(
        answer["data"]["provider"]["selected"], "designer",
        "{answer}"
    );
    let designer_calls =
        fs::read_to_string(platform.join("designer-calls")).expect("Designer calls");
    assert_eq!(designer_calls.lines().count(), 3, "{designer_calls}");
    assert!(!platform.join("ibcmd-calls").exists());

    let (output, answer) = project.run(&["convert", "main", "--to", "package"]);
    assert!(output.status.success(), "{answer}");
    assert_eq!(answer["data"]["provider"]["selected"], "ibcmd", "{answer}");
    let ibcmd_calls = fs::read_to_string(platform.join("ibcmd-calls")).expect("ibcmd calls");
    assert_eq!(ibcmd_calls.lines().count(), 1, "{ibcmd_calls}");
    assert!(ibcmd_calls.contains(" config save "), "{ibcmd_calls}");
    assert!(project.build_base().join("ib/1Cv8.1CD").is_file());
}

#[test]
fn convert_loads_a_changed_module_with_ibcmd_files_partial() {
    let project = PackageProject::new();
    let source = project.root.join("src/cf");
    let module = source.join("CommonModules/Demo/Ext/Module.bsl");
    fs::create_dir_all(module.parent().expect("module parent")).expect("module dir");
    fs::write(source.join("CommonModules/Demo.xml"), "<CommonModule/>").expect("descriptor");
    fs::write(&module, "// initial").expect("module");
    let args = ["convert", "main", "--to", "package"];
    let (status, answer) = project.run(&args);
    assert!(status.status.success(), "{answer}");
    let before = project.calls();

    fs::write(&module, "// changed").expect("modified module");
    let (status, answer) = project.run(&args);
    assert!(status.status.success(), "{answer}");
    let after = project.calls();
    let commands = after.strip_prefix(before.as_slice()).expect("second run");
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(
        commands[0].contains(" config import files --partial --base-dir "),
        "{commands:?}"
    );
    assert!(
        commands[0].contains(" CommonModules/Demo/Ext/Module.bsl"),
        "{commands:?}"
    );
    assert!(commands[1].contains(" config save "), "{commands:?}");
    assert!(
        commands
            .iter()
            .all(|call| !call.contains("--out") && !call.contains("--db ")),
        "{commands:?}"
    );
}

#[test]
fn convert_cleans_stale_throwaway_bases_and_keeps_the_build_infobase() {
    let project = PackageProject::new();
    let args = ["convert", "main", "--to", "package"];
    let (status, answer) = project.run(&args);
    assert!(status.status.success(), "{answer}");
    let db = project.build_base().join("ib/1Cv8.1CD");
    assert!(db.is_file());

    let throwaway = project.throwaway_root();
    let orphan = throwaway.join("base-old-run");
    fs::create_dir_all(&orphan).expect("orphan");
    fs::write(
        throwaway.join("base-old-run.meta.json"),
        serde_json::json!({
            "tool": "v8-runner",
            "kind": "throwaway_infobase",
            "run_id": "old-run",
            "target_path": orphan,
            "target_identity": "v8-runner throwaway infobase",
            "created_at": "2000-01-01T00:00:00Z",
        })
        .to_string(),
    )
    .expect("orphan metadata");

    let package = project.base.join("external.cf");
    fs::write(&package, "package").expect("input package");
    let target = project.base.join("xml");
    let (status, answer) = project.run(&[
        "convert",
        &package.display().to_string(),
        "--to",
        "xml",
        "--output",
        &target.display().to_string(),
    ]);
    assert!(status.status.success(), "{answer}");
    assert!(target.join("Configuration.xml").is_file());
    assert_eq!(project.bases_left(), 0);
    assert!(db.is_file());

    let before = project.calls();
    let (status, answer) = project.run(&args);
    assert!(status.status.success(), "{answer}");
    let after = project.calls();
    let commands = after
        .strip_prefix(before.as_slice())
        .expect("after cleanup");
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(commands[0].contains(" config save "), "{commands:?}");
}

/// Набор внешних файлов пакета конфигурации не называет: отказ до замка и до платформы.
#[test]
fn convert_an_external_set_to_a_package_is_refused() {
    let project = PackageProject::new();

    let (output, envelope) = project.run(&["convert", "tools", "--to", "package"]);

    assert_eq!(output.status.code(), Some(2), "{envelope}");
    assert_eq!(envelope["error"]["kind"], "validation", "{envelope}");
    assert!(
        envelope["error"]["next"].to_string().contains("make"),
        "the refusal names make as the way out: {envelope}"
    );
    assert!(project.calls().is_empty());
}

/// Файл пакета в XML: `ibcmd` разбирает его `config export --file` во временной базе
/// раннера со своим `--data`, каталог `--output` получает XML, база убирается.
#[test]
fn convert_a_package_file_to_xml_exports_it_in_a_throwaway_base() {
    let project = PackageProject::new();
    let package = project.base.join("main.cf");
    fs::write(&package, "package").expect("package file");
    let target = project.base.join("xml");

    let (output, envelope) = project.run(&[
        "convert",
        &package.display().to_string(),
        "--to",
        "xml",
        "--output",
        &target.display().to_string(),
    ]);

    assert!(output.status.success(), "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["direction"], "PACKAGE_TO_DESIGNER", "{envelope}");
    assert_eq!(data["scope"], "PACKAGE", "{envelope}");
    assert_eq!(data["provider"]["selected"], "ibcmd", "{envelope}");
    assert!(data["outputs"][0].get("source_set").is_none(), "{envelope}");
    assert!(target.join("Configuration.xml").is_file(), "{envelope}");

    let calls = project.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    let throwaway = project.throwaway_root().display().to_string();
    assert!(calls[0].ends_with(" create"), "{calls:?}");
    assert!(
        calls[1].starts_with(&format!("config --data {throwaway}")),
        "{calls:?}"
    );
    assert!(
        calls[1].contains(&format!(" export --threads=1 --file={}", package.display())),
        "{calls:?}"
    );
    assert_eq!(project.bases_left(), 0);
}

/// Без `--to` файл пакета идёт в XML и по умолчанию ложится под `workPath`.
#[test]
fn convert_a_package_file_without_to_goes_to_xml_under_work_path() {
    let project = PackageProject::new();
    let package = project.base.join("ext.cfe");
    fs::write(&package, "package").expect("package file");

    let (output, envelope) = project.run(&["convert", &package.display().to_string()]);

    assert!(output.status.success(), "{envelope}");
    assert_eq!(envelope["data"]["direction"], "PACKAGE_TO_DESIGNER");
    // Каталог назван файлом целиком: `ext.cf` и `ext.cfe` его не делят, а каталог набора
    // `ext` под `convert/out` с ним не совпадает.
    assert!(project
        .root
        .join("work/convert/out/from-package/ext.cfe/Configuration.xml")
        .is_file());
}

/// Без `ibcmd` направлению с пакетом исполнить некому: отказ рода `environment`, квитанция
/// называет пропущенного.
#[test]
fn convert_a_package_direction_without_ibcmd_answers_an_environment_failure() {
    let project = PackageProject::new();
    fs::remove_file(project.root.join("platform/bin/ibcmd")).expect("remove ibcmd");
    let empty_path = project.base.join("no-tools");
    fs::create_dir_all(&empty_path).expect("empty PATH");

    let output = v8_runner_command()
        .current_dir(&project.root)
        .env("PATH", &empty_path)
        .args(["--json-message", "convert", "main", "--to", "package"])
        .output()
        .expect("run convert");
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("json");

    assert_eq!(output.status.code(), Some(2), "{envelope}");
    assert_eq!(envelope["error"]["kind"], "environment", "{envelope}");
    assert_eq!(
        envelope["error"]["code"], "environment_unavailable",
        "{envelope}"
    );
    let receipt = &envelope["data"]["provider"];
    assert!(receipt["selected"].is_null(), "{envelope}");
    let skipped: Vec<&str> = receipt["skipped"]
        .as_array()
        .expect("skipped")
        .iter()
        .map(|entry| entry["provider"].as_str().expect("provider"))
        .collect();
    assert_eq!(skipped, ["ibcmd"], "{envelope}");
    assert_eq!(envelope["data"]["provider_dispatched"], false, "{envelope}");
}

/// Превью находит `ibcmd` и называет цели. Платформу не запускает, базу сборки не создаёт.
#[test]
fn convert_a_package_preview_dispatches_nothing() {
    let project = PackageProject::new();

    let (output, envelope) = project.run(&["convert", "--to", "package", "--dry-run"]);

    assert!(output.status.success(), "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["provider_dispatched"], false, "{envelope}");
    assert_eq!(data["provider"]["selected"], "ibcmd", "{envelope}");
    assert_eq!(data["outputs"].as_array().expect("outputs").len(), 2);
    assert!(project.calls().is_empty());
    assert!(!project.build_base().exists());
    assert!(!project.root.join("work/temp").exists());
    assert!(!project.root.join("work/convert").exists());
}

/// `--to` в тот формат, в котором исходники уже лежат, и файл пакета не в XML — отказ
/// валидации до замка и до платформы, с выходом в тексте.
#[test]
fn convert_refuses_a_direction_that_is_not_a_conversion() {
    let project = PackageProject::new();
    let package = project.base.join("main.cf");
    fs::write(&package, "package").expect("package file");
    let package = package.display().to_string();

    for (args, way_out) in [
        (vec!["convert", "--to", "xml"], "--to edt or --to package"),
        (vec!["convert", &package, "--to", "edt"], "--to xml"),
        (vec!["convert", &package, "--to", "package"], "--to xml"),
    ] {
        let (output, envelope) = project.run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {envelope}");
        assert_eq!(envelope["error"]["kind"], "validation", "{envelope}");
        assert!(
            envelope["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains(way_out)),
            "{args:?}: {envelope}"
        );
    }
    assert!(project.calls().is_empty());
    assert!(!project.build_base().exists());
    assert!(!project.root.join("work/temp").exists());
    assert!(!project.root.join("work/convert").exists());
}

/// `convert` базу проекта не выбирает: проект без базы переводит, а `--infobase` у него —
/// отказ валидации.
#[test]
fn convert_needs_no_infobase_and_refuses_the_infobase_key() {
    let project = PackageProject::new();

    let (output, envelope) = project.run(&["convert", "main", "--to", "package", "--dry-run"]);
    assert!(output.status.success(), "{envelope}");

    let (output, envelope) =
        project.run(&["convert", "main", "--to", "package", "--infobase", "origin"]);
    assert_eq!(output.status.code(), Some(2), "{envelope}");
    assert_eq!(envelope["error"]["kind"], "validation", "{envelope}");
    assert!(project.calls().is_empty());
}

/// `1cedtcli` переводит набор EDT в XML внутри базы сборки. Затем `ibcmd` загружает этот XML
/// и выгружает пакет.
#[test]
fn convert_an_edt_set_to_a_package_goes_through_xml_in_the_build_infobase() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, calls_log) = setup_project();
    write_edt_source(
        &base_path.join("main"),
        "MainConfiguration",
        "<Configuration />",
    );
    write_script(&base_path.join("platform/bin/ibcmd"), IBCMD);
    fs::write(
        &config_path,
        format!(
            "workPath: '{}'\nformat: EDT\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: main\ntools:\n  platform:\n    path: platform\n  edt_cli:\n    path: '{}'\n    interactive-mode: false\n",
            work_path.display(),
            edt_cli_path.display()
        ),
    )
    .expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "convert",
            "main",
            "--to",
            "package",
        ])
        .output()
        .expect("run convert");

    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "json ({error}): {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert!(output.status.success(), "{envelope}");
    assert_eq!(
        envelope["data"]["direction"], "EDT_TO_PACKAGE",
        "{envelope}"
    );
    assert!(work_path.join("convert/out/packages/main.cf").is_file());
    let edt_calls = fs::read_to_string(&calls_log).expect("edt calls");
    assert!(edt_calls.contains("-command export"), "{edt_calls}");
    let ibcmd_calls = fs::read_to_string(base_path.join("platform/ibcmd-calls")).expect("calls");
    let import = ibcmd_calls
        .lines()
        .find(|call| call.contains(" config import "))
        .expect("import call");
    let xml = fs::canonicalize(work_path.join("build/xml")).expect("XML cache");
    let imported = import.split_whitespace().last().expect("imported XML");
    let stage = fs::canonicalize(work_path.join("stage")).expect("load stage");
    assert_eq!(
        fs::canonicalize(Path::new(imported).parent().unwrap()).unwrap(),
        stage,
        "{import}"
    );
    assert!(!Path::new(imported).exists());
    let cached = fs::read_dir(xml)
        .unwrap()
        .flatten()
        .map(|e| e.path().join("Configuration.xml"))
        .find(|path| path.is_file())
        .expect("XML cache entry");
    assert_eq!(
        fs::read(base_path.join("platform/imported.xml")).unwrap(),
        fs::read(cached).unwrap()
    );
}

impl PackageProject {
    fn marker(&self, name: &str) {
        fs::write(self.root.join("platform").join(name), "").expect("marker");
    }
}

/// `ibcmd` выбран и упал: отказ рода `platform` несёт квитанцию, временная база убрана,
/// цель не тронута.
#[test]
fn convert_a_failed_ibcmd_step_removes_the_base_and_keeps_the_receipt() {
    let project = PackageProject::new();
    project.marker("fail");

    let package = project.base.join("main.cf");
    fs::write(&package, "package").expect("input package");
    let target = project.base.join("xml");
    let (output, envelope) = project.run(&[
        "convert",
        &package.display().to_string(),
        "--to",
        "xml",
        "--output",
        &target.display().to_string(),
    ]);

    assert!(!output.status.success(), "{envelope}");
    assert_eq!(envelope["error"]["kind"], "platform", "{envelope}");
    assert_eq!(
        envelope["data"]["provider"]["selected"], "ibcmd",
        "{envelope}"
    );
    assert_eq!(envelope["data"]["provider_dispatched"], true, "{envelope}");
    assert!(
        project
            .calls()
            .iter()
            .any(|call| call.starts_with("infobase ") && call.ends_with(" create")),
        "the throwaway base was created before the step: {:?}",
        project.calls()
    );
    assert_eq!(project.bases_left(), 0, "the throwaway base is removed");
    assert!(!target.exists());
}

/// Отмена во время работы `ibcmd` останавливает прогон, и временная база убирается.
#[test]
fn convert_a_cancelled_run_removes_the_throwaway_base() {
    let project = PackageProject::new();
    project.marker("cancel");

    let package = project.base.join("main.cf");
    fs::write(&package, "package").expect("input package");
    let target = project.base.join("xml");
    let (output, envelope) = project.run(&[
        "convert",
        &package.display().to_string(),
        "--to",
        "xml",
        "--output",
        &target.display().to_string(),
    ]);

    assert!(!output.status.success(), "{envelope}");
    assert_eq!(envelope["error"]["code"], "cancelled", "{envelope}");
    assert!(
        project
            .calls()
            .iter()
            .any(|call| call.starts_with("infobase ") && call.ends_with(" create")),
        "the throwaway base was created before the step: {:?}",
        project.calls()
    );
    assert_eq!(project.bases_left(), 0, "the throwaway base is removed");
    assert!(!target.exists());
}

/// `--output` файла пакета, лежащий в каталоге набора, под `basePath` или под `workPath`, —
/// отказ до замка и до платформы.
#[test]
fn convert_a_package_file_output_inside_the_project_is_refused() {
    let project = PackageProject::new();
    let package = project.base.join("main.cf");
    fs::write(&package, "package").expect("package file");
    for output in [
        project.root.join("src/cf/xml"),
        project.root.join("xml"),
        project.root.join("work/xml"),
    ] {
        let (status, envelope) = project.run(&[
            "convert",
            &package.display().to_string(),
            "--output",
            &output.display().to_string(),
        ]);
        assert_eq!(status.status.code(), Some(2), "{envelope}");
        assert_eq!(envelope["error"]["kind"], "validation", "{envelope}");
        assert!(!output.exists(), "{}", output.display());
    }
    assert!(project.calls().is_empty());
}

/// `--output` у `--to package` читается как у `make`: без набора путь файла — отказ с
/// выходом `next`, с набором — сам файл пакета или каталог для него.
#[test]
fn convert_to_package_reads_the_output_as_make_does() {
    let project = PackageProject::new();
    let out = project.base.join("out");

    let (output, envelope) = project.run(&[
        "convert",
        "--to",
        "package",
        "--output",
        &out.join("all.cf").display().to_string(),
    ]);
    assert_eq!(output.status.code(), Some(2), "{envelope}");
    assert_eq!(envelope["error"]["kind"], "validation", "{envelope}");
    assert!(
        envelope["error"]["next"].to_string().contains("main"),
        "{envelope}"
    );

    let file = out.join("sales.cfe");
    let (output, envelope) = project.run(&[
        "convert",
        "Sales",
        "--to",
        "package",
        "--output",
        &file.display().to_string(),
    ]);
    assert!(output.status.success(), "{envelope}");
    assert!(file.is_file(), "{envelope}");

    let (output, envelope) = project.run(&[
        "convert",
        "Sales",
        "--to",
        "package",
        "--output",
        &out.join("sales.cf").display().to_string(),
    ]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "a .cf for an extension: {envelope}"
    );

    let (output, envelope) = project.run(&[
        "convert",
        "main",
        "--to",
        "package",
        "--output",
        &out.join("dir").display().to_string(),
    ]);
    assert!(output.status.success(), "{envelope}");
    assert!(out.join("dir/main.cf").is_file(), "{envelope}");
}

/// Таблица направлений без файла пакета: `--to` с направлением по умолчанию даёт его же, а
/// `--to edt` у наборов формата EDT — отказ.
#[test]
fn convert_to_names_the_default_direction_explicitly() {
    let (_dir, config_path, base_path, work_path, edt_cli_path, _calls) = setup_project();
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "DESIGNER",
        &[SourceSetSpec {
            name: "main",
            kind: "CONFIGURATION",
            path: "main",
        }],
        None,
    );
    write_designer_source(&base_path.join("main"), "BaseProject", false);
    let run = |args: &[&str]| -> (std::process::Output, Value) {
        let output = v8_runner_command()
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
            ])
            .args(args)
            .output()
            .expect("run convert");
        let envelope = serde_json::from_slice(&output.stdout).expect("json");
        (output, envelope)
    };
    let (output, envelope) = run(&["convert", "--to", "edt", "--dry-run"]);
    assert!(output.status.success(), "{envelope}");
    assert_eq!(
        envelope["data"]["direction"], "DESIGNER_TO_EDT",
        "{envelope}"
    );

    write_config(
        &config_path,
        &base_path,
        &work_path,
        &edt_cli_path,
        "EDT",
        &[SourceSetSpec {
            name: "edt-main",
            kind: "CONFIGURATION",
            path: "edt-main",
        }],
        None,
    );
    write_edt_source(
        &base_path.join("edt-main"),
        "MainConfiguration",
        "<Configuration />",
    );
    let (output, envelope) = run(&["convert", "--to", "xml", "--dry-run"]);
    assert!(output.status.success(), "{envelope}");
    assert_eq!(
        envelope["data"]["direction"], "EDT_TO_DESIGNER",
        "{envelope}"
    );
    let (output, envelope) = run(&["convert", "--to", "edt"]);
    assert_eq!(output.status.code(), Some(2), "{envelope}");
    assert_eq!(envelope["error"]["kind"], "validation", "{envelope}");
    assert!(
        envelope["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--to xml or --to package")),
        "{envelope}"
    );
}

// The external conversion receives only this private input snapshot and runs against
// a throwaway base. No application module is executed by this Designer stand-in.
const EXTERNAL_DESIGNER: &str = r#"set -eu
project="$(cd "$(dirname "$0")/../.." && pwd)"
printf '%s\n' "$*" >> "$project/designer-calls"
if [ "$1" = CREATEINFOBASE ]; then
  db=$(printf %s "$2" | sed "s/^File='//; s/'$//")
  mkdir -p "$db"
  printf 'temporary database' > "$db/1Cv8.1CD"
  exit 0
fi
[ "$1" = DESIGNER ]
while [ "$#" -gt 0 ] && [ "$1" != /DumpExternalDataProcessorOrReportToFiles ]; do shift; done
[ "$#" -ge 3 ]
descriptor=$2
input=$3
# Simulate another process replacing the input after the request was prepared.
mv "$project/renamed.epf" "$project/original"
printf 'changed concurrently' > "$project/renamed.epf"
cp "$input" "$project/dispatched-input"
mv "$project/original" "$project/renamed.epf"
if [ -f "$project/fail-dump" ]; then exit 17; fi
if [ -f "$project/cancel-dump" ]; then kill -TERM "$PPID"; sleep 3; fi
if [ -f "$project/race-dump" ]; then mkdir "$project/../xml"; printf mine > "$project/../xml/keep"; fi
mkdir -p "$(dirname "$descriptor")"
printf '%s' '<MetaDataObject xmlns="http://v8.1c.ru/8.3/MDClasses"><ExternalDataProcessor><Properties><Name>InternalTool</Name></Properties><ChildObjects/></ExternalDataProcessor></MetaDataObject>' > "$descriptor"
if [ -f "$project/bad-dump" ]; then printf '<MetaDataObject>' > "$descriptor"; fi
module="${descriptor%.xml}/Ext/ObjectModule.bsl"
mkdir -p "$(dirname "$module")"
printf 'abc' > "$module"
"#;

const EXTERNAL_REFERENCE_WARNING: &str = "external_reference_types_may_change";

fn assert_external_reference_warning(envelope: &Value) {
    let warnings = envelope["warning_details"]
        .as_array()
        .expect("coded warnings");
    let mut matching = warnings
        .iter()
        .filter(|warning| warning["code"] == EXTERNAL_REFERENCE_WARNING);
    let warning = matching.next().expect("reference-type warning");
    assert!(
        matching.next().is_none(),
        "duplicate reference-type warning"
    );
    let message = warning["message"].as_str().expect("warning text");
    assert!(message.contains("xs:string"), "{message}");
    assert!(
        envelope["warnings"]
            .as_array()
            .unwrap()
            .contains(&warning["message"]),
        "{envelope}"
    );
}

fn external_project() -> PackageProject {
    let project = PackageProject::new();
    write_script(&project.root.join("platform/bin/1cv8"), EXTERNAL_DESIGNER);
    fs::write(project.root.join("renamed.epf"), b"abc").expect("input");
    project
}

#[test]
fn convert_external_preview_and_live_receipts_describe_dispatched_bytes() {
    use sha2::{Digest, Sha256};

    let project = external_project();
    let target = project.base.join("xml");
    let input = project.root.join("renamed.epf");
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let target_arg = target.to_str().unwrap();
    let mut args = vec![
        "convert",
        "renamed.epf",
        "--to",
        "xml",
        "--output",
        target_arg,
        "--dry-run",
    ];
    let (status, preview) = project.run(&args);
    assert!(status.status.success(), "{preview}");
    assert_external_reference_warning(&preview);
    let data = &preview["data"];
    assert_eq!(data["direction"], "EXTERNAL_TO_DESIGNER");
    assert_eq!(data["scope"], "EXTERNAL");
    assert_eq!(data["provider"]["selected"], "designer");
    assert_eq!(data["provider_dispatched"], false);
    assert_eq!(data["outputs"][0]["source_path"], input.to_str().unwrap());
    assert_eq!(data["outputs"][0]["target_path"], target_arg);
    assert_eq!(data["outputs"][0]["input_sha256"], digest);
    assert!(data["outputs"][0].get("dump").is_none());
    assert!(!project.root.join("designer-calls").exists());
    assert!(!target.exists());

    args.pop();
    let (status, live) = project.run(&args);
    assert!(status.status.success(), "{live}");
    assert_external_reference_warning(&live);
    assert_eq!(live["data"]["provider_dispatched"], true);
    let receipt = &live["data"]["outputs"][0];
    assert_eq!(receipt["input_sha256"], digest);
    assert_eq!(
        fs::read(project.root.join("dispatched-input")).unwrap(),
        b"abc"
    );
    assert_eq!(fs::read(&input).unwrap(), b"abc");
    let dump = &receipt["dump"];
    assert_eq!(dump["object_type"], "ExternalDataProcessor");
    assert_eq!(dump["object_name"], "InternalTool");
    assert_eq!(dump["descriptor"], "External.xml");
    let files = dump["files"].as_array().expect("sorted inventory");
    let paths: Vec<_> = files
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["External.xml", "External/Ext/ObjectModule.bsl"]);
    for file in files {
        let content = fs::read(target.join(file["path"].as_str().unwrap())).unwrap();
        assert_eq!(file["size"], content.len());
        assert_eq!(file["sha256"], format!("{:x}", Sha256::digest(content)));
    }
    assert_eq!(project.bases_left(), 0);
}

#[test]
fn external_export_preserves_inputs_in_the_platform_logs() {
    let project = external_project();
    let logs = project.root.join("work/logs/platform");
    fs::create_dir_all(&logs).unwrap();
    let input = logs.join("measured.epf");
    fs::write(&input, b"preserve").unwrap();
    let alias = project.root.join("alias.epf");
    std::os::unix::fs::symlink(&input, &alias).unwrap();
    let inside_link = logs.join("linked-outside.epf");
    std::os::unix::fs::symlink(project.root.join("renamed.epf"), &inside_link).unwrap();
    let chained = project.root.join("chained.epf");
    std::os::unix::fs::symlink("work/logs/platform/linked-outside.epf", &chained).unwrap();
    for (file, expected) in [
        (&chained, b"abc".as_slice()),
        (&input, b"preserve".as_slice()),
        (&alias, b"preserve".as_slice()),
        (&inside_link, b"abc".as_slice()),
    ] {
        let target = project.base.join(file.file_stem().unwrap());
        let (status, result) = project.run(&[
            "convert",
            file.to_str().unwrap(),
            "--output",
            target.to_str().unwrap(),
        ]);
        assert!(status.status.success(), "{result}");
        assert_eq!(fs::read(file).unwrap(), expected);
        assert_eq!(
            fs::read(project.root.join("dispatched-input")).unwrap(),
            expected
        );
    }
}

#[test]
fn external_output_checks_and_reports_the_resolved_destination() {
    let project = external_project();
    let target = project.base.join("xml");
    let spelling = project.base.join("missing/../xml");
    let command = [
        "convert",
        "renamed.epf",
        "--output",
        spelling.to_str().unwrap(),
    ];

    fs::create_dir(&target).unwrap();
    let mut preview = command.to_vec();
    preview.push("--dry-run");
    let (status, refused) = project.run(&preview);
    assert!(!status.status.success(), "{refused}");
    assert_eq!(refused["error"]["code"], "target_exists");
    fs::remove_dir(&target).unwrap();

    let (status, live) = project.run(&command);
    assert!(status.status.success(), "{live}");
    let receipt = &live["data"]["outputs"][0];
    assert_eq!(Path::new(receipt["target_path"].as_str().unwrap()), target);
    assert!(target
        .join(receipt["dump"]["descriptor"].as_str().unwrap())
        .is_file());
}

#[test]
fn convert_external_failures_leave_input_and_publication_target_intact() {
    for (scenario, expected) in [
        ("occupied", "target_exists"),
        ("race-dump", "target_exists"),
        ("fail-dump", "platform_failure"),
        ("bad-dump", "invalid_output"),
        ("cancel-dump", "cancelled"),
    ] {
        let project = external_project();
        let target = project.base.join("xml");
        if scenario == "occupied" {
            fs::create_dir(&target).unwrap();
            fs::write(target.join("keep"), "mine").unwrap();
        } else {
            fs::write(project.root.join(scenario), "").unwrap();
        }
        let (status, response) = project.run(&[
            "convert",
            "renamed.epf",
            "--to",
            "xml",
            "--output",
            target.to_str().unwrap(),
        ]);
        assert!(!status.status.success(), "{scenario}: {response}");
        assert_external_reference_warning(&response);
        assert_eq!(
            response["error"]["code"], expected,
            "{scenario}: {response}"
        );
        assert_eq!(fs::read(project.root.join("renamed.epf")).unwrap(), b"abc");
        if scenario == "occupied" || scenario == "race-dump" {
            assert_eq!(fs::read(target.join("keep")).unwrap(), b"mine");
            assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
        } else {
            assert!(
                !target.exists(),
                "{scenario} published an incomplete directory"
            );
        }
        assert_eq!(project.bases_left(), 0, "{scenario}");
    }
}

#[test]
fn convert_external_bare_name_prefers_the_configured_set_and_a_path_selects_the_file() {
    let project = external_project();
    let edt = project.root.join("platform/bin/1cedtcli");
    write_edt_script(&edt, &project.base.join("edt-calls"));
    write_edt_source(
        &project.root.join("src/Report"),
        "Report",
        "<Configuration />",
    );
    let config = format!(
        "workPath: work\nformat: EDT\nsource-set:\n  - name: Report.erf\n    type: CONFIGURATION\n    path: src/Report\ntools:\n  platform:\n    path: platform\n  edt_cli:\n    path: '{}'\n    interactive-mode: false\n",
        edt.display()
    );
    fs::write(project.root.join("v8project.yaml"), config).unwrap();
    fs::write(project.root.join("Report.erf"), "report file").unwrap();
    let target = project.base.join("xml");
    for (arg, direction, scope) in [
        ("Report.erf", "EDT_TO_DESIGNER", "SINGLE"),
        ("./Report.erf", "EXTERNAL_TO_DESIGNER", "EXTERNAL"),
    ] {
        let (status, response) = project.run(&[
            "convert",
            arg,
            "--to",
            "xml",
            "--output",
            target.to_str().unwrap(),
            "--dry-run",
        ]);
        assert!(status.status.success(), "{arg}: {response}");
        assert_eq!(response["data"]["scope"], scope);
        assert_eq!(response["data"]["direction"], direction);
        let receipt = &response["data"]["outputs"][0];
        if scope == "SINGLE" {
            assert!(!response["warning_details"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|detail| detail["code"] == EXTERNAL_REFERENCE_WARNING));
            assert!(!response["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|text| text.as_str().unwrap().contains("xs:string")));
            assert_eq!(receipt["source_set"], "Report.erf");
            assert_eq!(
                receipt["source_path"],
                project.root.join("src/Report").to_str().unwrap()
            );
            assert!(response["data"].get("provider").is_none());
        } else {
            assert_external_reference_warning(&response);
            assert_eq!(
                receipt["source_path"],
                project.root.join("Report.erf").to_str().unwrap()
            );
            assert_eq!(response["data"]["provider"]["selected"], "designer");
        }
    }
}

// Authentic 8.3.27.2490 envelopes can be consumed without a local Designer.
// The control form is a second export of the same EPF in its referenced configuration.
#[test]
fn live_external_receipts_match_the_inputs_and_record_the_empty_base_type_loss() {
    use sha2::{Digest, Sha256};

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/convert-external");
    let empty_form = fs::read(fixtures.join("epf-form-in-empty-base.xml")).unwrap();
    let control_form =
        fs::read_to_string(fixtures.join("epf-form-with-referenced-configuration.xml")).unwrap();
    let referenced_type = "<v8:Type>cfg:CatalogRef.Пользователи</v8:Type>";
    assert!(control_form.contains(referenced_type));
    let empty_xml = std::str::from_utf8(&empty_form).unwrap();
    assert!(!empty_xml.contains(referenced_type));
    assert!(empty_xml.contains("<v8:Type>xs:string</v8:Type>"));
    for (extension, kind, name) in [
        ("epf", "ExternalDataProcessor", "ВнешняяОбработка1"),
        ("erf", "ExternalReport", "ВнешнийОтчет1"),
    ] {
        let input = fs::read(fixtures.join(format!("inputs/renamed.{extension}"))).unwrap();
        let digest = format!("{:x}", Sha256::digest(input));
        for mode in ["preview", "live"] {
            let filename = format!("{extension}-{mode}.json");
            let receipt: Value =
                serde_json::from_slice(&fs::read(fixtures.join(&filename)).unwrap()).unwrap();
            support::command_data::assert_data_matches_its_command_form(&receipt, &filename);
            assert_external_reference_warning(&receipt);
            let data = &receipt["data"];
            assert_eq!(data["provider"]["selected"], "designer");
            assert_eq!(data["provider_dispatched"], mode == "live");
            let output = &data["outputs"][0];
            assert_eq!(output["input_sha256"], digest);
            if mode == "live" {
                let dump = &output["dump"];
                assert_eq!(dump["object_name"], name);
                assert_eq!(dump["object_type"], kind);
                if extension == "epf" {
                    let form = dump["files"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|entry| entry["path"] == "External/Forms/Форма/Ext/Form.xml")
                        .expect("live form in receipt");
                    assert_eq!(form["size"], empty_form.len());
                    assert_eq!(form["sha256"], format!("{:x}", Sha256::digest(&empty_form)));
                }
            } else {
                assert!(output.get("dump").is_none());
            }
        }
    }
}
