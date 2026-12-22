//! `apply` отдельной командой и `push --no-apply` (#210).
//!
//! Поддельный Конфигуратор отвечает `/GetConfigGenerationID` токеном из файла `token` рядом с
//! собой, у расширения `ext` — из `token-ext`. `/UpdateDBCfg` отказывает при файле
//! `apply-fails`, а при файле `apply-token` (у `ext` — `apply-token-ext`) переносит его в
//! токен. Замер 8.3.27.2074: применение не меняет поколение основной конфигурации, а
//! Конфигуратор `-Extension` читает применённое расширение — его поколение меняет только
//! применение. Подделка умеет оба исхода, и раннер не должен зависеть от того, какой выпал.
//! Загрузка отказывает при файле `fail`, сдвинув поколение на `drift`.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use support::fake_agent::{
    serve_managed_launches_on_a_reserved_port, write_fake_designer, FakeAgent, AGENT_PASSWORD,
};
use support::{temp_workspace, v8_runner_command, write_shell_script};

const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";
const THIRD: &str = "3333333333333333333333333333333333333333";

fn platform(root: &Path) -> String {
    format!(
        r#"printf '%s\n' "$*" >> '{calls}'
out=''
previous=''
for arg in "$@"; do
  if [ "$previous" = '/Out' ]; then out="$arg"; fi
  previous="$arg"
done
case "$*" in
  *'/DumpDBCfgList'*) echo ext > "$out"; exit 0 ;;
  *'/GetConfigGenerationID'*)
    file='{token}'
    case "$*" in *'-Extension ext'*) file='{token}-ext' ;; esac
    if [ -f "$file" ]; then cat "$file" > "$out"; fi
    exit 0 ;;
  *'/UpdateDBCfg -Extension ext'*)
    if [ -f '{apply_token}-ext' ]; then mv '{apply_token}-ext' '{token}-ext'; fi ;;
  *'/UpdateDBCfg'*)
    if [ -f '{apply_fails}' ]; then exit 1; fi
    if [ -f '{apply_token}' ]; then mv '{apply_token}' '{token}'; fi ;;
  *'/LoadConfigFromFiles'*)
    if [ -f '{fail}' ]; then
      if [ -f '{drift}' ]; then cp '{drift}' '{token}'; fi
      exit 1
    fi ;;
esac
if [ -n "$out" ]; then : > "$out"; fi
exit 0"#,
        calls = root.join("calls.log").display(),
        token = root.join("token").display(),
        apply_fails = root.join("apply-fails").display(),
        apply_token = root.join("apply-token").display(),
        drift = root.join("drift").display(),
        fail = root.join("fail").display(),
    )
}

struct Project {
    dir: tempfile::TempDir,
    config: PathBuf,
}

impl Project {
    fn new() -> Self {
        let dir = temp_workspace();
        let root = dir.path();
        let sources = root.join("sources");
        fs::create_dir_all(&sources).expect("sources");
        fs::write(sources.join("Configuration.xml"), "<Configuration/>\n").expect("source");
        fs::write(sources.join("Module.bsl"), "Procedure A()\nEndProcedure\n").expect("module");
        let ext = root.join("ext");
        fs::create_dir_all(&ext).expect("extension sources");
        fs::write(ext.join("Configuration.xml"), "<MetaDataObject><Configuration><Properties><Name>ext</Name></Properties></Configuration></MetaDataObject>\n").expect("extension");
        fs::write(ext.join("Module.bsl"), "Procedure B()\nEndProcedure\n").expect("module");
        write_shell_script(&root.join("1cv8"), &platform(root));
        let config = root.join("v8project.yaml");
        fs::write(
            &config,
            format!(
                "workPath: work\nformat: DESIGNER\n{designer_leads}source-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\ntools:\n  platform:\n    path: '{}'\n",
                root.join("1cv8").display(),
                designer_leads = support::DESIGNER_LEADS,
            ),
        )
        .expect("config");
        fs::write(
            root.join("v8project.local.yaml"),
            "infobases:\n  origin:\n    connection: 'File=ib'\n",
        )
        .expect("local layer");
        let project = Self { dir, config };
        project.base_generation(FIRST);
        project
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn with_extension(self) -> Self {
        fs::write(
            &self.config,
            fs::read_to_string(&self.config).expect("config").replace(
                "    path: sources\n",
                "    path: sources\n  - name: ext\n    type: EXTENSION\n    path: ext\n",
            ),
        )
        .expect("config");
        self
    }

    fn base_generation(&self, token: &str) {
        fs::write(self.root().join("token"), format!("{token}\r\n")).expect("token");
    }

    /// Поколение, которым база ответит после следующего применения.
    fn apply_moves_to(&self, token: &str) {
        fs::write(self.root().join("apply-token"), format!("{token}\r\n")).expect("token");
    }

    fn mark(&self, name: &str) {
        fs::write(self.root().join(name), "").expect("mark");
    }

    fn unmark(&self, name: &str) {
        fs::remove_file(self.root().join(name)).expect("unmark");
    }

    fn run(&self, args: &[&str]) -> Output {
        v8_runner_command()
            .arg("--config")
            .arg(&self.config)
            .arg("--json-message")
            .args(args)
            .output()
            .expect("run CLI")
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.root().join("calls.log")).unwrap_or_default()
    }

    fn forget_calls(&self) {
        let _ = fs::remove_file(self.root().join("calls.log"));
    }

    fn edit(&self) {
        let module = self.root().join("sources").join("Module.bsl");
        let text = fs::read_to_string(&module).expect("module");
        fs::write(&module, format!("{text}// edited\n")).expect("edit");
    }

    fn record(&self) -> Value {
        let file = self
            .root()
            .join(".local")
            .join("infobases")
            .join("origin")
            .join("generation.json");
        let text = fs::read_to_string(file).expect("generation ledger");
        serde_json::from_str::<Value>(&text).expect("ledger json")["main"].clone()
    }
}

fn envelope(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "no json envelope: {error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn succeeded(output: &Output) -> Value {
    let payload = envelope(output);
    assert!(output.status.success(), "{payload}");
    payload
}

/// Применение использует ответ списка: обновляет установленное расширение и пропускает
/// отсутствующее, не запуская второй управляемый агент.
#[test]
fn an_apply_without_a_set_uses_one_managed_agent_session() {
    let project = Project::new().with_extension();
    let root = project.root();
    let commands_log = root.join("agent-commands.log");
    let base_dir_file = root.join("base-dir.txt");
    let designer_pid_file = root.join("designer.pid");
    let designer_args_log = root.join("designer-args.log");
    let agent = FakeAgent::new(
        true,
        commands_log.clone(),
        None,
        base_dir_file.clone(),
        designer_pid_file.clone(),
    );
    agent.extensions.lock().expect("fake inventory")[0].name = "ext".to_owned();
    let port = serve_managed_launches_on_a_reserved_port(agent, None);
    write_fake_designer(
        &root.join("1cv8"),
        &designer_args_log,
        &designer_pid_file,
        &base_dir_file,
    );
    fs::create_dir(root.join("absent")).expect("absent extension directory");
    fs::write(root.join("absent/Configuration.xml"), "<MetaDataObject><Configuration><Properties><Name>absent</Name></Properties></Configuration></MetaDataObject>")
    .expect("absent extension sources");
    let config = fs::read_to_string(&project.config)
        .expect("config")
        .replace("  apply: designer\n", "  apply: agent\n")
        .replace(
            "    path: ext\n",
            "    path: ext\n  - name: absent\n    type: EXTENSION\n    path: absent\n",
        );
    fs::write(
        &project.config,
        format!("{config}  designer_agent:\n    port: {port}\n"),
    )
    .expect("agent config");
    fs::write(
        root.join("v8project.local.yaml"),
        format!(
            "infobases:\n  origin:\n    connection: 'File=ib'\n    password: '{AGENT_PASSWORD}'\n"
        ),
    )
    .expect("local layer");

    let applied = succeeded(&project.run(&["apply"]));
    support::stop_managed_agent(&project.config);
    assert_eq!(
        applied["data"]["provider"]["selected"], "agent",
        "{applied}"
    );
    let absent = &applied["data"]["steps"][2];
    assert_eq!(absent["source_set"], "absent", "{applied}");
    assert_eq!(absent["outcome"], "skipped", "{applied}");
    let commands = fs::read_to_string(commands_log).expect("agent commands");
    let apply_commands: Vec<_> = commands
        .lines()
        .filter(|line| {
            line.contains("--all-extensions") || line.starts_with("config update-db-cfg")
        })
        .collect();
    assert_eq!(
        apply_commands,
        [
            "config extensions properties get --all-extensions",
            "config update-db-cfg --dynamic-disable",
            "config update-db-cfg --extension=ext --dynamic-disable",
        ],
    );
    let launches = fs::read_to_string(designer_args_log).expect("Designer invocations");
    assert_eq!(
        launches
            .split_whitespace()
            .filter(|arg| *arg == "/AgentMode")
            .count(),
        1,
        "apply must list and apply through one managed agent"
    );
}

/// `push --no-apply` грузит в основную конфигурацию и не применяет; запись поколения помнит
/// загрузку непринятой; `apply` применяет и снимает признак.
#[test]
fn a_push_without_apply_loads_and_apply_applies_it() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    project.forget_calls();

    let pushed = succeeded(&project.run(&["push", "--no-apply"]));

    let step = &pushed["data"]["steps"][0];
    assert_eq!(step["ok"], true, "{pushed}");
    assert_eq!(step["applied"], false, "{pushed}");
    assert!(
        step["message"]
            .as_str()
            .unwrap_or_default()
            .contains("loaded without apply"),
        "{pushed}"
    );
    assert!(project.calls().contains("/LoadConfigFromFiles"));
    assert!(
        !project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
    assert_eq!(project.record()["applied"], false);
    assert_eq!(project.record()["after"], "build");

    project.forget_calls();
    let applied = succeeded(&project.run(&["apply"]));

    assert_eq!(applied["command"], "apply", "{applied}");
    let step = &applied["data"]["steps"][0];
    assert_eq!(step["source_set"], "main", "{applied}");
    assert_eq!(step["outcome"], "applied", "{applied}");
    assert_eq!(step["generation"], "recorded", "{applied}");
    assert_eq!(applied["data"]["provider_dispatched"], true, "{applied}");
    assert!(
        project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
    assert!(!project.calls().contains("/LoadConfigFromFiles"));
    assert!(
        project.record().get("applied").is_none(),
        "{}",
        project.record()
    );
}

/// Главная регрессия: применение, сменившее поколение, не делает следующую отправку чужой
/// правкой — `apply` переносит запись на ответ после себя.
#[test]
fn a_push_after_an_apply_that_changed_the_generation_is_not_refused() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    project.apply_moves_to(SECOND);

    succeeded(&project.run(&["apply"]));
    assert_eq!(project.record()["token"], SECOND);

    project.edit();
    let pushed = succeeded(&project.run(&["push"]));
    assert_eq!(pushed["data"]["steps"][0]["applied"], true, "{pushed}");
}

/// Выгрузка после `push --no-apply` видит то же поколение и ничего не берёт.
#[test]
fn a_pull_after_a_push_without_apply_is_up_to_date() {
    let project = Project::new();
    // Выгрузка по изменившемуся идёт только по копии описи раннера (#646).
    support::memory::remember_version_file(
        project.root(),
        "origin",
        support::memory::Base::File(&project.root().join("ib")),
        &support::memory::Set::configuration("main", &project.root().join("sources")),
        "<ConfigDumpInfo version=\"2.20\"/>\n",
    );
    support::commit_sources(project.root());
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    support::commit_sources(project.root());
    project.forget_calls();

    let pulled = succeeded(&project.run(&["pull", "main"]));

    assert!(
        !project.calls().contains("/DumpConfigToFiles"),
        "{pulled}\n{}",
        project.calls()
    );
    assert_eq!(project.record()["applied"], false, "{}", project.record());
}

/// Отправка, которой нечего грузить, применяет своё непринятое, когда поколение базы равно
/// записи, — и не трогает базу, когда применять нечего.
#[test]
fn a_push_with_nothing_to_load_applies_its_own_unapplied() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    project.apply_moves_to(THIRD);
    project.forget_calls();

    let pushed = succeeded(&project.run(&["push"]));

    let step = &pushed["data"]["steps"][0];
    assert_eq!(step["mode"], "skipped", "{pushed}");
    assert_eq!(step["applied"], true, "{pushed}");
    assert!(
        project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
    assert!(!project.calls().contains("/LoadConfigFromFiles"));
    assert_eq!(project.record()["token"], THIRD);
    assert!(project.record().get("applied").is_none());

    project.forget_calls();
    let again = succeeded(&project.run(&["push"]));
    assert_eq!(again["data"]["steps"][0]["applied"], false, "{again}");
    assert!(project.calls().is_empty(), "{}", project.calls());
}

/// Загрузка удалась, применение нет: память исходников и поколение запомнены непринятыми, а
/// отказ называет выход `apply`; после него обычная отправка проходит.
#[test]
fn a_push_whose_apply_failed_keeps_the_load() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    project.mark("apply-fails");

    let failed = project.run(&["push"]);
    let payload = envelope(&failed);

    assert!(!failed.status.success(), "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "apply", "{payload}");
    assert_eq!(payload["error"]["next"]["source_set"], "main", "{payload}");
    assert_eq!(payload["data"]["steps"][0]["applied"], false, "{payload}");
    assert_eq!(project.record()["applied"], false);
    assert_eq!(project.record()["after"], "build");

    project.unmark("apply-fails");
    succeeded(&project.run(&["apply", "main"]));
    project.forget_calls();
    let pushed = succeeded(&project.run(&["push"]));
    assert_eq!(pushed["data"]["steps"][0]["mode"], "skipped", "{pushed}");
    assert!(!project.calls().contains("/LoadConfigFromFiles"));
}

/// После неудачной загрузки, сдвинувшей поколение, `apply` отказывает `non_fast_forward` до
/// применения и первым выходом называет `push --force`.
#[test]
fn an_apply_after_a_failed_load_is_refused() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    project.mark("fail");
    fs::write(project.root().join("drift"), format!("{SECOND}\n")).expect("drift");
    assert!(!project.run(&["push"]).status.success());
    assert_eq!(project.record()["after"], "failed_build");
    project.forget_calls();

    let refused = project.run(&["apply"]);
    let payload = envelope(&refused);

    assert_eq!(refused.status.code(), Some(3), "{payload}");
    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "push", "{payload}");
    assert_eq!(payload["error"]["next"]["keys"]["--force"], "", "{payload}");
    assert_eq!(
        payload["data"]["steps"][0]["outcome"], "failed",
        "{payload}"
    );
    assert!(
        !project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
}

/// База ушла от записи до применения: `apply` применяет с предупреждением и запись не
/// трогает — следующая отправка откажет, пока базу не выгрузят или не перезапишут.
#[test]
fn an_apply_into_a_base_that_moved_keeps_the_record() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.base_generation(SECOND);

    let applied = succeeded(&project.run(&["apply"]));

    let step = &applied["data"]["steps"][0];
    assert_eq!(step["outcome"], "applied", "{applied}");
    assert_eq!(step["generation"], "kept", "{applied}");
    assert!(
        step["message"]
            .as_str()
            .unwrap_or_default()
            .contains("moved ahead of the record"),
        "{applied}"
    );
    assert_eq!(project.record()["token"], FIRST);
}

/// С набором `apply` применяет только его — у расширения с его именем.
#[test]
fn apply_uses_the_native_name_after_a_deferred_push_by_alias() {
    let project = Project::new().with_extension();
    let yaml = fs::read_to_string(&project.config)
        .unwrap()
        .replace("name: ext", "name: sales");
    fs::write(&project.config, yaml).unwrap();
    fs::write(project.root().join("token-ext"), format!("{FIRST}\r\n")).unwrap();
    for args in [&["apply"][..], &["apply", "sales"][..]] {
        succeeded(&project.run(&["push", "sales", "--force", "--no-apply"]));
        project.forget_calls();
        let applied = succeeded(&project.run(args));
        let steps = applied["data"]["steps"].as_array().unwrap();
        let sales = steps
            .iter()
            .find(|step| step["source_set"] == "sales")
            .unwrap();
        assert_eq!(sales["outcome"], "applied", "{applied}");
        let calls = project.calls();
        assert_eq!(
            calls.matches("/UpdateDBCfg -Extension ext").count(),
            1,
            "{calls}"
        );
        assert!(!calls.contains("-Extension sales"), "{calls}");
    }
}

#[test]
fn apply_rejects_two_owners_of_an_installed_extension_before_any_write() {
    let project = Project::new().with_extension();
    let duplicate = project.root().join("second");
    fs::create_dir(&duplicate).unwrap();
    fs::write(
        duplicate.join("Configuration.xml"),
        "<Configuration><Properties><Name>EXT</Name><ConfigurationExtensionPurpose>AddOn</ConfigurationExtensionPurpose></Properties></Configuration>",
    )
    .unwrap();
    let project_yaml = fs::read_to_string(&project.config)
        .unwrap()
        .replace("name: ext", "name: sales");
    let two_sets = project_yaml.replace(
        "    path: ext\n",
        "    path: ext\n  - name: other\n    type: EXTENSION\n    path: second\n",
    );
    let tool = format!("{project_yaml}  client_mcp:\n    extension:\n      name: ext\n      source:\n        path: second\n");
    for yaml in [two_sets, tool] {
        fs::write(&project.config, yaml).unwrap();
        for command in [&["apply"][..], &["push", "--force"][..]] {
            project.forget_calls();
            let refusal = envelope(&project.run(command));
            let message = refusal["error"]["message"].as_str().unwrap();
            assert!(message.contains("same infobase extension"), "{refusal}");
            let calls = project.calls();
            assert!(
                !calls.contains("/LoadConfigFromFiles") && !calls.contains("/UpdateDBCfg"),
                "{calls}"
            );
        }
    }
}

#[test]
fn apply_skips_an_uninstalled_empty_set_but_rejects_invalid_sources() {
    let project = Project::new().with_extension();
    let yaml = fs::read_to_string(&project.config)
        .unwrap()
        .replace("name: ext", "name: absent");
    fs::write(&project.config, yaml).unwrap();
    let marker = project.root().join("ext/Configuration.xml");
    fs::remove_file(&marker).unwrap();
    let applied = succeeded(&project.run(&["apply"]));
    assert_eq!(
        applied["data"]["steps"][0]["outcome"], "applied",
        "{applied}"
    );
    assert_eq!(
        applied["data"]["steps"][1]["outcome"], "skipped",
        "{applied}"
    );
    assert_eq!(project.calls().matches("/UpdateDBCfg").count(), 1);
    project.forget_calls();
    let explicit = project.run(&["apply", "absent"]);
    assert!(!explicit.status.success());
    assert_eq!(envelope(&explicit)["error"]["kind"], "validation");
    fs::write(&marker, "<Configuration/>").unwrap();
    assert!(!project.run(&["apply"]).status.success());
    assert!(!project.calls().contains("/UpdateDBCfg"));
}

#[test]
fn an_apply_of_one_set_applies_only_that_set() {
    let project = Project::new().with_extension();
    project.forget_calls();

    let applied = succeeded(&project.run(&["apply", "ext"]));

    let steps = applied["data"]["steps"].as_array().expect("steps");
    assert_eq!(steps.len(), 1, "{applied}");
    assert_eq!(steps[0]["source_set"], "ext", "{applied}");
    assert_eq!(steps[0]["purpose"], "EXTENSION", "{applied}");
    assert_eq!(steps[0]["generation"], "unchecked", "{applied}");
    let calls = project.calls();
    assert!(calls.contains("/UpdateDBCfg -Extension ext"), "{calls}");
    assert_eq!(calls.matches("/UpdateDBCfg").count(), 1, "{calls}");
}

/// Превью называет план и не запускает платформу.
#[test]
fn an_apply_preview_dispatches_nothing() {
    let project = Project::new();

    let planned = succeeded(&project.run(&["--dry-run", "apply"]));

    assert_eq!(planned["data"]["provider_dispatched"], false, "{planned}");
    assert_eq!(
        planned["data"]["steps"][0]["outcome"], "planned",
        "{planned}"
    );
    assert!(project.calls().is_empty(), "{}", project.calls());
}

/// `providers.apply` назначает исполнителя применения отдельно от `push`.
#[test]
fn providers_apply_assigns_the_executor_of_the_apply() {
    let project = Project::new();
    let ibcmd = project.root().join("ibcmd");
    write_shell_script(
        &ibcmd,
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\nexit 0",
            project.root().join("ibcmd.log").display()
        ),
    );
    fs::write(
        &project.config,
        fs::read_to_string(&project.config)
            .expect("config")
            .replace("  apply: designer\n", "  apply: ibcmd\n"),
    )
    .expect("config");

    let applied = succeeded(&project.run(&["apply"]));

    assert_eq!(
        applied["data"]["provider"]["selected"], "ibcmd",
        "{applied}"
    );
    let calls = fs::read_to_string(project.root().join("ibcmd.log")).expect("ibcmd calls");
    assert!(calls.contains("config apply"), "{calls}");
    assert!(calls.contains("--force"), "{calls}");
    assert!(calls.contains("--force --dynamic=disable"), "{calls}");
    assert!(!calls.contains("--dynamic auto"), "{calls}");
    assert!(
        !project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
}

/// `apply` основной конфигурации держит каталог данных проекта в каждом вызове `ibcmd`:
/// блокируется он, а не база, и умолчательный — один на пользователя, так что два проекта
/// конфликтуют (`rc=254`). Это и применение, и чтения поколения инструментом записи вокруг него.
#[test]
fn an_ibcmd_apply_of_the_main_configuration_holds_the_data_directory_of_the_project() {
    let project = Project::new();
    let log = project.root().join("ibcmd.log");
    write_shell_script(
        &project.root().join("ibcmd"),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in *'config generation-id'*) printf '%s\\n' '{FIRST}' ;; esac\nexit 0",
            log.display()
        ),
    );
    fs::write(
        &project.config,
        fs::read_to_string(&project.config)
            .expect("config")
            .replace("  push: designer\n", "  push: ibcmd\n")
            .replace("  apply: designer\n", "  apply: ibcmd\n"),
    )
    .expect("config");
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    fs::remove_file(&log).expect("forget ibcmd calls");

    succeeded(&project.run(&["apply"]));

    let calls = fs::read_to_string(&log).expect("ibcmd calls");
    for step in ["config generation-id", "config apply"] {
        assert!(calls.contains(step), "{step}: {calls}");
    }
    for call in calls.lines() {
        let data = call
            .split_once("--data ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .unwrap_or_else(|| panic!("no --data in: {call}"));
        assert!(data.ends_with("/work/ibcmd-data"), "{call}");
    }
}

/// Конфигуратор читает поколение применённого расширения: загрузка без применения его не
/// меняет, применение меняет. Запись после `push --no-apply` — прежнее поколение; `apply`
/// переносит её на новое, и следующая отправка не отказывает.
#[test]
fn an_extension_whose_generation_moves_only_on_apply_is_pushed_again_without_refusal() {
    let project = Project::new().with_extension();
    fs::write(project.root().join("token-ext"), format!("{FIRST}\r\n")).expect("token");
    succeeded(&project.run(&["push", "--force"]));
    let edit = || {
        let module = project.root().join("ext").join("Module.bsl");
        let text = fs::read_to_string(&module).expect("module");
        fs::write(&module, format!("{text}// edited\n")).expect("edit");
    };
    edit();
    succeeded(&project.run(&["push", "ext", "--force", "--no-apply"]));
    fs::write(
        project.root().join("apply-token-ext"),
        format!("{SECOND}\r\n"),
    )
    .expect("token");

    let applied = succeeded(&project.run(&["apply", "ext"]));
    assert_eq!(
        applied["data"]["steps"][0]["generation"], "recorded",
        "{applied}"
    );

    edit();
    let pushed = succeeded(&project.run(&["push", "ext", "--force"]));
    assert_eq!(pushed["data"]["steps"][0]["applied"], true, "{pushed}");
}

/// Конфигуратор читает поколение применённого расширения, и неудачная загрузка его не
/// сдвигает. Равенство поколения поэтому ничего не доказывает: `apply` после неудачной
/// загрузки отказывает всегда.
#[test]
fn an_apply_after_a_failed_extension_load_is_refused_even_with_an_unchanged_generation() {
    let project = Project::new().with_extension();
    fs::write(project.root().join("token-ext"), format!("{FIRST}\r\n")).expect("token");
    succeeded(&project.run(&["push", "--force"]));
    let module = project.root().join("ext").join("Module.bsl");
    fs::write(&module, "Procedure B()\n// edited\nEndProcedure\n").expect("edit");
    project.mark("fail");
    assert!(!project.run(&["push", "ext", "--force"]).status.success());
    project.unmark("fail");
    project.forget_calls();

    let refused = project.run(&["apply", "ext"]);
    let payload = envelope(&refused);

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "push", "{payload}");
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains(&format!("matches the record {FIRST}")),
        "{message}"
    );
    assert!(
        message.contains("does not prove that the failed load left the infobase untouched"),
        "{message}"
    );
    assert!(
        !project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
}

/// База ушла от записи «не применено»: отправка без изменений не применяет и называет
/// непринятое с выходом `apply`.
#[test]
fn a_push_with_nothing_to_load_names_an_unapplied_load_the_base_moved_away_from() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    project.base_generation(SECOND);
    project.forget_calls();

    let pushed = succeeded(&project.run(&["push"]));

    let step = &pushed["data"]["steps"][0];
    assert_eq!(step["mode"], "skipped", "{pushed}");
    assert_eq!(step["applied"], false, "{pushed}");
    let message = step["message"].as_str().unwrap_or_default();
    assert!(message.contains("moved away from that record"), "{message}");
    assert!(message.contains("apply main"), "{message}");
    assert!(
        !project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
}

/// Расширение через Конфигуратор: после `push --no-apply` его поколение прежнее, и отправка
/// без изменений применяет его, перенося запись на новое поколение.
#[test]
fn a_push_with_nothing_to_load_applies_an_unapplied_designer_extension() {
    let project = Project::new().with_extension();
    fs::write(project.root().join("token-ext"), format!("{FIRST}\r\n")).expect("token");
    succeeded(&project.run(&["push", "--force"]));
    let module = project.root().join("ext").join("Module.bsl");
    fs::write(&module, "Procedure B()\n// edited\nEndProcedure\n").expect("edit");
    succeeded(&project.run(&["push", "ext", "--force", "--no-apply"]));
    fs::write(
        project.root().join("apply-token-ext"),
        format!("{SECOND}\r\n"),
    )
    .expect("token");
    project.forget_calls();

    let pushed = succeeded(&project.run(&["push", "ext"]));

    assert_eq!(pushed["data"]["steps"][0]["applied"], true, "{pushed}");
    assert!(
        project.calls().contains("/UpdateDBCfg -Extension ext"),
        "{}",
        project.calls()
    );
    let file = project
        .root()
        .join(".local/infobases/origin/generation.json");
    let ledger: Value =
        serde_json::from_str(&fs::read_to_string(file).expect("ledger")).expect("json");
    assert_eq!(ledger["ext"]["token"], SECOND, "{ledger}");
    assert!(ledger["ext"].get("applied").is_none(), "{ledger}");
}

/// Запись «не применено» сделал Конфигуратор, а отправляет `ibcmd`. У основной конфигурации
/// файловой базы их токены сравнимы (#559): отправка без изменений применяет непринятое своим
/// исполнителем, Конфигуратора не зовёт.
#[test]
fn a_push_with_nothing_to_load_applies_an_unapplied_load_of_another_measured_tool() {
    let project = Project::new();
    let log = project.root().join("ibcmd.log");
    write_shell_script(
        &project.root().join("ibcmd"),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\ncase \"$*\" in *'config generation-id'*) printf '%s\\n' '{FIRST}' ;; esac\nexit 0",
            log.display()
        ),
    );
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    fs::write(
        &project.config,
        fs::read_to_string(&project.config)
            .expect("config")
            .replace("  push: designer\n", "  push: ibcmd\n"),
    )
    .expect("config");
    project.forget_calls();

    let pushed = succeeded(&project.run(&["push"]));

    let step = &pushed["data"]["steps"][0];
    assert_eq!(step["mode"], "skipped", "{pushed}");
    assert_eq!(step["applied"], true, "{pushed}");
    let calls = fs::read_to_string(&log).expect("ibcmd calls");
    assert!(calls.contains("config apply"), "{calls}");
    assert!(
        !project.calls().contains("/UpdateDBCfg"),
        "{}",
        project.calls()
    );
}

/// Инструмент не ответил поколением после загрузки без применения: записи «не применено»
/// нет, и память исходников не фиксируется — следующая отправка загружает набор снова.
#[test]
fn a_push_without_apply_and_without_a_generation_leaves_no_hash_memory() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    fs::remove_file(project.root().join("token")).expect("no generation");

    let pushed = succeeded(&project.run(&["push", "--no-apply"]));

    let message = pushed["data"]["steps"][0]["message"]
        .as_str()
        .unwrap_or_default();
    assert!(message.contains("is not remembered"), "{message}");
    project.base_generation(FIRST);
    project.forget_calls();
    let again = succeeded(&project.run(&["push"]));
    assert_ne!(again["data"]["steps"][0]["mode"], "skipped", "{again}");
    assert!(
        project.calls().contains("/LoadConfigFromFiles"),
        "{}",
        project.calls()
    );
}

/// Превью отправки без изменений называет предстоящее применение своего непринятого и
/// ничего не запускает.
#[test]
fn a_push_preview_names_the_pending_apply_of_its_own_unapplied() {
    let project = Project::new();
    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    project.forget_calls();

    let planned = succeeded(&project.run(&["--dry-run", "push"]));

    assert_eq!(planned["data"]["provider_dispatched"], false, "{planned}");
    let step = &planned["data"]["steps"][0];
    assert_eq!(step["mode"], "skipped", "{planned}");
    assert_eq!(step["applied"], false, "{planned}");
    let message = step["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("would apply the configuration loaded earlier without apply via designer"),
        "{message}"
    );
    assert!(project.calls().is_empty(), "{}", project.calls());
}
