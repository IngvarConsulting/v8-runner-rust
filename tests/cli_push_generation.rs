//! Память о базе и её поколение перед обменом (#215).
//!
//! Поддельный Конфигуратор отвечает `/GetConfigGenerationID` токеном из файла `token` рядом
//! с собой (у расширения `ext` — из `token-ext`, если он есть); тест меняет его, как меняла
//! бы базу правка в Конфигураторе. Загрузка файла версий не пишет; при файле `fail` она падает,
//! сдвинув поколение на `drift`.
#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use support::{temp_workspace, v8_runner_command, write_shell_script};

const FIRST: &str = "1111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222";

/// Поддельный Конфигуратор: журнал вызовов, токен поколения из файла, выгрузка.
fn platform(root: &Path) -> String {
    format!(
        r#"printf '%s\n' "$*" >> '{calls}'
out=''
target=''
previous=''
for arg in "$@"; do
  if [ "$previous" = '/Out' ]; then out="$arg"; fi
  if [ "$previous" = '/DumpConfigToFiles' ]; then target="$arg"; fi
  previous="$arg"
done
case "$*" in
  *'/DumpDBCfgList'*) printf 'ext\n' > "$out"; exit 0 ;;
  *'/GetConfigGenerationID'*)
    file='{token}'
    case "$*" in *'-Extension ext'*) if [ -f '{token}-ext' ]; then file='{token}-ext'; fi ;; esac
    if [ -f "$file" ]; then cat "$file" > "$out"; fi
    exit 0 ;;
  *'CREATEINFOBASE'*)
    mkdir -p '{base}'
    : > '{base}/1Cv8.1CD'
    exit 0 ;;
  *'/LoadConfigFromFiles'*)
    if [ -f '{fail}' ]; then
      if [ -f '{drift}' ]; then cp '{drift}' '{token}'; fi
      cat '{fail}' > "$out"
      exit 1
    fi ;;
  *'/DumpConfigToFiles'*)
    mkdir -p "$target"
    case "$*" in
      *'-Extension ext'*) printf '<Configuration><Properties><Name>ext</Name><ConfigurationExtensionPurpose>AddOn</ConfigurationExtensionPurpose></Properties></Configuration>\n' > "$target/Configuration.xml" ;;
      *) printf '<Configuration/>\n' > "$target/Configuration.xml" ;;
    esac
    printf '<ConfigDumpInfo version="2.17"/>\n' > "$target/ConfigDumpInfo.xml"
    if [ -f '{drift}' ]; then cp '{drift}' '{token}'; fi
    exit 0 ;;
esac
if [ -n "$out" ]; then : > "$out"; fi
exit 0"#,
        calls = root.join("calls.log").display(),
        token = root.join("token").display(),
        drift = root.join("drift").display(),
        fail = root.join("fail").display(),
        base = root.join("ib").display(),
    )
}

struct Project {
    dir: tempfile::TempDir,
    config: PathBuf,
    sources: PathBuf,
}

impl Project {
    /// Проект с одним набором `main` и файловой базой `connection` (по умолчанию `File=ib`).
    fn new(connection: &str) -> Self {
        let dir = temp_workspace();
        let root = dir.path();
        let sources = root.join("sources");
        fs::create_dir_all(&sources).expect("sources");
        fs::write(sources.join("Configuration.xml"), "<Configuration/>\n").expect("source");
        fs::write(sources.join("Module.bsl"), "Procedure A()\nEndProcedure\n").expect("module");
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
            format!("infobases:\n  origin:\n    connection: '{connection}'\n"),
        )
        .expect("local layer");
        Self {
            dir,
            config,
            sources,
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Поколение, которым база ответит дальше.
    fn base_generation(&self, token: &str) {
        fs::write(self.root().join("token"), format!("{token}\r\n")).expect("token");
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
        fs::write(
            self.sources.join("Module.bsl"),
            "Procedure A()\n// edited\nEndProcedure\n",
        )
        .expect("edit");
    }

    /// Второй набор — расширение `ext` в каталоге `ext`.
    fn with_extension(self) -> Self {
        let ext = self.root().join("ext");
        fs::create_dir_all(&ext).expect("extension sources");
        fs::write(ext.join("Configuration.xml"), "<Configuration><Properties><Name>ext</Name><ConfigurationExtensionPurpose>AddOn</ConfigurationExtensionPurpose></Properties></Configuration>\n").expect("extension");
        fs::write(ext.join("Module.bsl"), "Procedure B()\nEndProcedure\n").expect("module");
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

    /// Поколение, которым ответит расширение `ext`.
    fn extension_generation(&self, token: &str) {
        fs::write(self.root().join("token-ext"), format!("{token}\r\n")).expect("token");
    }

    fn edit_extension(&self) {
        fs::write(
            self.root().join("ext").join("Module.bsl"),
            "Procedure B()\n// edited\nEndProcedure\n",
        )
        .expect("edit");
    }

    /// Файл версий принадлежит базе и в git не хранится.
    fn ignore_version_files(&self) {
        fs::write(self.root().join(".gitignore"), "ConfigDumpInfo.xml\n").expect("gitignore");
    }

    fn ledger_file(&self) -> PathBuf {
        self.root()
            .join(".local")
            .join("infobases")
            .join("origin")
            .join("generation.json")
    }

    fn ledger(&self) -> Value {
        let text = fs::read_to_string(self.ledger_file()).expect("generation ledger");
        serde_json::from_str(&text).expect("ledger json")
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

#[test]
fn repository_advice_follows_the_selected_set_and_infobase() {
    let project = Project::new("File=ib");
    let config = fs::read_to_string(&project.config).expect("config");
    fs::write(&project.config, config.replace("name: main", "name: sales")).expect("rename set");
    fs::write(
        project.root().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: 'File=ib'\n  second:\n    connection: 'File=other'\n",
    )
    .expect("local layer");
    project.base_generation(FIRST);
    let push = || envelope(&project.run(&["--infobase", "second", "push", "sales"]));
    let check = |reply: Value, code: &str| {
        assert_eq!(reply["error"]["code"], code, "{reply}");
        let message = reply["error"]["message"].as_str().expect("message");
        for part in [
            "--infobase second pull sales`",
            "--infobase second push sales --force`",
            "full load",
            "configuration repository",
        ] {
            assert!(message.contains(part), "missing {part}: {message}");
        }
    };
    check(push(), "untracked_base");
    succeeded(&project.run(&["--infobase", "second", "push", "sales", "--force"]));
    project.edit();
    project.base_generation(SECOND);
    check(push(), "non_fast_forward");
}

#[test]
fn repository_load_refusals_keep_platform_diagnostics_without_retry_or_password() {
    let project = Project::new("File=ib");
    fs::write(
        project.root().join("v8project.local.yaml"),
        "infobases:\n  origin:\n    connection: 'File=ib'\n    user: Admin\n    password: repo-secret-220\n",
    )
    .expect("local layer");
    project.base_generation(FIRST);
    support::commit_sources(project.root());
    let pulled = succeeded(&project.run(&["pull", "main"]));
    assert!(project.calls().contains("/DumpConfigToFiles"));
    let advice = pulled["data"]["message"].as_str().expect("dump advice");
    for part in [
        "save local changes",
        "pull main --force",
        "replace the directory",
    ] {
        assert!(advice.contains(part), "{advice}");
    }
    // The first dump over existing files has no hash baseline. Replace this test tree
    // with the infobase contents before exercising partial loads.
    succeeded(&project.run(&["pull", "main", "--force"]));
    let edit_root = |revision: u8| {
        let xml = format!(
            r#"<MetaDataObject><Configuration edited="{revision}"><ChildObjects/></Configuration></MetaDataObject>"#
        );
        fs::write(project.sources.join("Configuration.xml"), xml).expect("edit");
    };
    edit_root(1);
    let pushed = succeeded(&project.run(&["push", "main"]));
    assert_eq!(
        pushed["data"]["steps"][0]["mode"]["partial"]["file_count"], 1,
        "{pushed}"
    );
    edit_root(2);
    for (args, diagnostic) in [
        (
            &["push", "main"][..],
            "Объект метаданных Справочник.Товары не захвачен в хранилище!",
        ),
        (
            &["push", "main", "--force"][..],
            "Текущая конфигурация помещена в хранилище",
        ),
    ] {
        assert!(!project.calls().contains("/ConfigurationRepository"));
        project.forget_calls();
        fs::write(
            project.root().join("fail"),
            format!("{diagnostic} repo-secret-220\n"),
        )
        .expect("failure");
        let output = project.run(args);
        let reply = envelope(&output);
        assert!(!output.status.success(), "{reply}");
        assert!(reply.to_string().contains(diagnostic), "{reply}");
        for bytes in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(bytes).contains("repo-secret-220"));
        }
        let calls = project.calls();
        let mut loads = calls
            .lines()
            .filter(|line| line.contains("/LoadConfigFromFiles"));
        let load = loads.next().expect("one load");
        assert_eq!(
            load.contains("-partial"),
            !args.contains(&"--force"),
            "{calls}"
        );
        assert!(loads.next().is_none(), "{calls}");
        assert!(!calls.contains("/UpdateDBCfg"), "{calls}");
    }
    assert!(!project.calls().contains("/ConfigurationRepository"));
}

/// Без памяти о базе `push` отказывает до платформы и называет оба выхода: `pull` следующим
/// шагом и `push --force` текстом; пустую базу он не различает.
#[test]
fn a_push_without_memory_of_the_base_is_refused_with_both_ways_out() {
    let project = Project::new("File=ib");
    project.base_generation("0000000000000000000000000000000000000000");

    let refused = project.run(&["push"]);
    let payload = envelope(&refused);

    assert_eq!(refused.status.code(), Some(3), "{payload}");
    assert_eq!(payload["error"]["code"], "untracked_base", "{payload}");
    assert_eq!(payload["error"]["kind"], "untracked_base", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "pull", "{payload}");
    assert_eq!(payload["error"]["next"]["source_set"], "main", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("pull main`"), "{message}");
    assert!(message.contains("push --force`"), "{message}");
    assert!(
        project.calls().is_empty(),
        "the platform does not start before the refusal: {}",
        project.calls()
    );
}

/// `push --force` грузит без памяти, поколение записывается с инструментом, и следующая
/// отправка уже не отказывает.
#[test]
fn a_push_force_loads_without_memory_and_remembers_the_generation() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);

    let forced = succeeded(&project.run(&["push", "--force"]));
    assert_eq!(forced["data"]["steps"][0]["mode"], "full", "{forced}");
    let record = &project.ledger()["main"];
    assert_eq!(record["token"], FIRST, "{record}");
    assert_eq!(record["tool"], "designer", "{record}");
    assert_eq!(record["after"], "build", "{record}");

    project.edit();
    succeeded(&project.run(&["push"]));
}

/// Удаление `workPath` целиком не теряет памяти о базе: она лежит под `localPath`. Следующий
/// `push` идёт по изменившемуся — грузит один изменённый файл — без отказа `untracked_base`
/// (`INV.USE-CASES.DELETING-THE-WORKPATH-KEEPS-STANDS-AND-BASES`).
#[test]
fn deleting_the_work_path_keeps_the_memory_and_the_next_push_loads_only_the_change() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    fs::remove_dir_all(project.root().join("work")).expect("delete the whole workPath");

    project.edit();
    let pushed = succeeded(&project.run(&["push"]));

    assert_eq!(
        pushed["data"]["steps"][0]["mode"]["partial"]["file_count"], 1,
        "{pushed}"
    );
    assert!(
        project.ledger_file().is_file(),
        "the memory stayed under localPath"
    );
}

/// Каталоги раннера прячут себя от git: после первой команды в пустом проекте с `workPath` по
/// умолчанию `git status` не видит неотслеживаемых файлов `.build` и `.local`, а корневой
/// `.gitignore` раннер не заводит (`INV.USE-CASES.THE-WORK-PATH-IGNORES-ITSELF`).
#[test]
fn the_first_command_leaves_no_untracked_runner_files_for_git() {
    let project = Project::new("File=ib");
    fs::write(
        &project.config,
        fs::read_to_string(&project.config)
            .expect("config")
            .replace(
                "workPath: work
",
                "",
            ),
    )
    .expect("default workPath");
    support::commit_sources(project.root());
    project.base_generation(FIRST);

    succeeded(&project.run(&["push", "--force"]));

    assert!(project.root().join(".build/v8-runner/.gitignore").is_file());
    assert!(project.root().join(".build/.gitignore").is_file());
    assert!(project.root().join(".local/.gitignore").is_file());
    assert!(project.ledger_file().is_file());
    assert!(!project.root().join(".gitignore").exists());
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(project.root())
        .args([
            "status",
            "--porcelain",
            "--ignored",
            "--untracked-files=all",
        ])
        .output()
        .expect("git status");
    let status = String::from_utf8_lossy(&status.stdout);
    let untracked: Vec<_> = status
        .lines()
        .filter(|line| line.starts_with("??"))
        .filter(|line| line.contains(".build") || line.contains(".local"))
        .collect();
    assert!(untracked.is_empty(), "{status}");
}

/// База ушла вперёд записанного поколения: отказ `non_fast_forward` до загрузки, с обоими
/// поколениями и `pull` следующим шагом; `push --force` её перезаписывает.
#[test]
fn a_push_into_a_base_that_moved_ahead_is_refused_before_the_load() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    project.base_generation(SECOND);
    project.edit();
    project.forget_calls();

    let refused = project.run(&["push"]);
    let payload = envelope(&refused);

    assert_eq!(refused.status.code(), Some(3), "{payload}");
    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["base_generation"], SECOND, "{payload}");
    assert_eq!(payload["error"]["local_generation"], FIRST, "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "pull", "{payload}");
    assert_eq!(payload["error"]["next"]["source_set"], "main", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("push main --force`"), "{message}");
    assert!(
        !project.calls().contains("/LoadConfigFromFiles"),
        "nothing is loaded: {}",
        project.calls()
    );

    succeeded(&project.run(&["push", "--force"]));
    assert_eq!(project.ledger()["main"]["token"], SECOND);
}

/// У базы в кластере отказ говорит ещё, что базу могла изменить другая рабочая копия.
#[test]
fn a_server_base_that_moved_ahead_may_have_been_changed_by_another_copy() {
    let project = Project::new("Srvr=cluster;Ref=dev");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    project.base_generation(SECOND);
    project.edit();

    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("another working copy"), "{message}");
}

/// Копии базы (`infobase create --from`) до первой отправки ни один ответ не предлагает
/// `pull`: отказ называет только `push --force` и то, что база — копия; первая отправка
/// снимает признак, и выгрузка снова становится выходом.
#[test]
fn a_copied_base_offers_no_pull_before_its_first_push() {
    let project = Project::new("File=ib");
    let base = project.root().join("ib");
    fs::create_dir_all(&base).expect("base");
    fs::write(base.join("1Cv8.1CD"), "database").expect("base file");
    let memory = project
        .root()
        .join(".local")
        .join("infobases")
        .join("origin");
    support::memory::remember_base(
        project.root(),
        "origin",
        support::memory::Base::File(&base),
        &[support::memory::Set::configuration(
            "main",
            &project.sources,
        )],
    );
    // Запись поколения сделана выгрузкой после копии, признак копии остался: база ответит
    // другим токеном.
    fs::write(
        memory.join("copied-from.json"),
        r#"{"source":"upstream","snapshot":"/work/copies/upstream.dt","since":"2026-10-07T00:00:00Z"}"#,
    )
    .expect("copy mark");
    recorded_by_designer(&project);
    project.base_generation(FIRST);

    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "push", "{payload}");
    assert_eq!(payload["error"]["next"]["keys"]["--force"], "", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(!message.contains("pull"), "{message}");
    assert!(
        message.contains("is a copy of the infobase 'upstream'"),
        "{message}"
    );

    succeeded(&project.run(&["push", "--force"]));
    assert!(!memory.join("copied-from.json").exists());
    project.base_generation(SECOND);
    project.edit();
    let payload = envelope(&project.run(&["push"]));
    assert_eq!(payload["error"]["next"]["command"], "pull", "{payload}");
}

/// Базу правили во время выгрузки: ответ это называет, а память о поколении не обновляется,
/// и следующая отправка видит расхождение.
#[test]
fn a_base_changed_during_a_pull_is_named_and_not_remembered() {
    let project = Project::new("File=ib");
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    fs::write(project.root().join("drift"), format!("{SECOND}\n")).expect("drift");

    let pulled = succeeded(&project.run(&["pull", "main", "--force"]));

    let message = pulled["data"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("changed while source-set 'main' was being dumped"),
        "{pulled}"
    );
    assert_eq!(project.ledger()["main"]["token"], FIRST);
    project.edit();
    let payload = envelope(&project.run(&["push"]));
    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
}

/// Выгрузка, до и после которой поколение то же, записывает его: следующая отправка проходит.
#[test]
fn a_pull_records_the_generation_it_saw_before_and_after() {
    let project = Project::new("File=ib");
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    project.base_generation(SECOND);

    succeeded(&project.run(&["pull", "main", "--force"]));

    let record = &project.ledger()["main"];
    assert_eq!(record["token"], SECOND, "{record}");
    assert_eq!(record["after"], "dump", "{record}");
    project.edit();
    succeeded(&project.run(&["push"]));
}

/// `pull --all` выгружает каждый набор как `pull <SET>` и так же записывает поколение, после
/// чего обычная отправка не отказывает.
#[test]
fn a_pull_all_records_the_generation_of_each_set() {
    let project = Project::new("File=ib");
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    project.base_generation(SECOND);

    succeeded(&project.run(&["pull", "--all", "--force"]));

    let record = &project.ledger()["main"];
    assert_eq!(record["token"], SECOND, "{record}");
    assert_eq!(record["after"], "dump", "{record}");
    project.edit();
    succeeded(&project.run(&["push"]));
}

/// После полной отправки раннер получает свежий файл версий отдельной выгрузкой
/// `-configDumpInfoOnly` во временный каталог и делает его копией, если поколение после загрузки
/// и после выгрузки одно и то же (#646): в каталог набора опись не попадает, ключа обновления
/// описи у загрузки нет.
#[test]
fn a_full_push_refreshes_the_runner_copy() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);

    succeeded(&project.run(&["push", "--force"]));

    let calls = project.calls();
    assert!(calls.contains("-configDumpInfoOnly"), "{calls}");
    assert!(!calls.contains("-updateConfigDumpInfo"), "{calls}");
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
    assert!(project
        .root()
        .join(".local/infobases/origin/dump-info/main/ConfigDumpInfo.xml")
        .is_file());
}

/// Поколение изменилось, пока выгружалась опись: копия не обновляется, и ответ это называет.
#[test]
fn a_version_file_dumped_while_the_base_changed_is_not_recorded() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    fs::write(project.root().join("drift"), format!("{SECOND}\n")).expect("drift");

    let pushed = succeeded(&project.run(&["push", "--force"]));

    assert!(!project
        .root()
        .join(".local/infobases/origin/dump-info/main/ConfigDumpInfo.xml")
        .exists());
    let message = pushed["data"]["steps"][0]["message"]
        .as_str()
        .expect("message");
    assert!(
        message.contains("was not refreshed after the load"),
        "{message}"
    );
}

/// `ibcmd` отвечает поколением в последней непустой строке stdout после приглашения ввести
/// пароль; предупреждения СУБД в stderr ответом не являются. Расхождение — тот же отказ.
#[test]
fn ibcmd_reads_the_generation_from_its_last_stdout_line() {
    let project = Project::new("File=ib");
    let root = project.root().to_path_buf();
    write_shell_script(
        &root.join("ibcmd"),
        &format!(
            r#"printf '%s\n' "$*" >> '{calls}'
case "$*" in
  *'generation-id'*)
    printf 'ПРЕДУПРЕЖДЕНИЕ:  нет незавершённой транзакции\n' >&2
    printf 'Введите пароль для подключения к базе данных: \n'
    cat '{token}'
    exit 0 ;;
esac
exit 0"#,
            calls = root.join("calls.log").display(),
            token = root.join("token").display(),
        ),
    );
    fs::write(
        &project.config,
        format!(
            "workPath: work\nformat: DESIGNER\nproviders:\n  build: ibcmd\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\ntools:\n  platform:\n    path: '{}'\n",
            root.join("ibcmd").display()
        ),
    )
    .expect("config");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    let record = &project.ledger()["main"];
    assert_eq!(record["token"], FIRST, "{record}");
    assert_eq!(record["tool"], "ibcmd", "{record}");

    project.base_generation(SECOND);
    project.edit();
    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["base_generation"], SECOND, "{payload}");
}

/// Поддельный `ibcmd`: поколение основной конфигурации из файла `token`, расширения `ext` —
/// из `token-ext`, если он есть; `config export` пишет в каталог из командной строки.
fn ibcmd(root: &Path) -> String {
    format!(
        r#"printf '%s\n' "$*" >> '{calls}'
case "$*" in
  *'extension list'*) cat <<'INVENTORY'
name : "ext"
version :
active : yes
purpose : add-on
safe-mode : yes
security-profile-name :
unsafe-action-protection : yes
used-in-distributed-infobase : no
scope : infobase
hash-sum : "AAAAAAAAAAAAAAAAAAAAAAAAAAA="
INVENTORY
    exit 0 ;;
  *'generation-id'*'--extension'*)
    if [ -f '{token}-ext' ]; then cat '{token}-ext'; else cat '{token}'; fi
    exit 0 ;;
  *'generation-id'*) cat '{token}'; exit 0 ;;
  *'config export status'*) exit 0 ;;
  *'export info'*)
    for arg in "$@"; do case "$arg" in --out=*) out="${{arg#--out=}}" ;; esac; done
    mkdir -p "$out"
    printf '<ConfigDumpInfo version="2.20" by="ibcmd"/>\n' > "$out/ConfigDumpInfo.xml"
    exit 0 ;;
  *'config export'*)
    for arg in "$@"; do target="$arg"; done
    mkdir -p "$target"
    printf '<Configuration/>\n' > "$target/Configuration.xml"
    printf '<ConfigDumpInfo version="2.20" by="export"/>\n' > "$target/ConfigDumpInfo.xml"
    exit 0 ;;
esac
exit 0"#,
        calls = root.join("calls.log").display(),
        token = root.join("token").display(),
    )
}

/// Переключает отправку проекта на `ibcmd` ключом `providers.push`.
fn push_through_ibcmd(project: &Project) {
    let root = project.root().to_path_buf();
    write_shell_script(&root.join("ibcmd"), &ibcmd(&root));
    fs::write(
        &project.config,
        fs::read_to_string(&project.config)
            .expect("config")
            .replace("  push: designer\n", "  push: ibcmd\n")
            .replace(
                &root.join("1cv8").display().to_string(),
                &root.join("ibcmd").display().to_string(),
            ),
    )
    .expect("config");
}

/// Основная конфигурация файловой базы (#559): поколение, записанное Конфигуратором, `ibcmd`
/// сверяет — токены агента, Конфигуратора и `ibcmd` у неё общие. База ушла вперёд — отказ
/// `non_fast_forward` до загрузки; то же поколение — отправка проходит.
#[test]
fn a_generation_of_another_tool_refuses_a_push_into_a_base_that_moved_ahead() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    assert_eq!(project.ledger()["main"]["tool"], "designer");
    push_through_ibcmd(&project);
    project.edit();
    project.base_generation(SECOND);
    project.forget_calls();

    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["base_generation"], SECOND, "{payload}");
    assert_eq!(payload["error"]["local_generation"], FIRST, "{payload}");
    assert!(
        !project.calls().contains("config import"),
        "{}",
        project.calls()
    );

    project.base_generation(FIRST);
    succeeded(&project.run(&["push"]));
    let record = &project.ledger()["main"];
    assert_eq!(record["tool"], "ibcmd", "{record}");
    assert_eq!(record["token"], FIRST, "{record}");
}

/// Токен применённого поколения, оставшийся после старой отправки Конфигуратором,
/// не подтверждает загруженное поколение расширения.
#[test]
fn a_legacy_designer_extension_record_cannot_authorize_an_ibcmd_push() {
    let project = Project::new("File=ib").with_extension();
    project.base_generation(FIRST);
    project.extension_generation(FIRST);
    succeeded(&project.run(&["push", "ext", "--force"]));
    assert_eq!(project.ledger()["ext"]["tool"], "designer");
    push_through_ibcmd(&project);
    project.edit_extension();
    project.forget_calls();

    let payload = envelope(&project.run(&["push", "ext"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("no recorded ibcmd baseline"), "{payload}");
    assert!(message.contains("push ext --force"), "{payload}");
    let calls = project.calls();
    assert!(!calls.contains("/GetConfigGenerationID"), "{calls}");
    assert!(!calls.contains("config import"), "{calls}");

    succeeded(&project.run(&["push", "ext", "--force"]));
    assert_eq!(project.ledger()["ext"]["tool"], "ibcmd");
    assert_eq!(project.ledger()["ext"]["token"], FIRST);
}

/// Совпадение загруженного поколения разрешает защищённую отправку расширения,
/// а недоступный токен и чужая загрузка отказывают до импорта.
#[test]
fn an_ibcmd_extension_push_requires_an_answer_that_matches_its_baseline() {
    let project = Project::new("File=ib").with_extension();
    push_through_ibcmd(&project);
    project.base_generation(FIRST);
    project.extension_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    assert_eq!(project.ledger()["ext"]["tool"], "ibcmd");
    project.edit_extension();

    for token in ["", SECOND] {
        project.extension_generation(token);
        project.forget_calls();
        let refused = envelope(&project.run(&["push", "ext"]));
        assert_eq!(refused["error"]["code"], "non_fast_forward", "{refused}");
        if token == SECOND {
            assert_eq!(refused["error"]["base_generation"], SECOND, "{refused}");
            assert_eq!(refused["error"]["local_generation"], FIRST, "{refused}");
        }
        let calls = project.calls();
        assert!(
            calls.contains("generation-id") && calls.contains("--extension"),
            "{calls}"
        );
        assert!(!calls.contains("config import"), "{calls}");
        assert_eq!(project.ledger()["ext"]["token"], FIRST);
    }

    project.extension_generation(FIRST);
    project.forget_calls();
    succeeded(&project.run(&["push", "ext"]));
    assert!(
        project.calls().contains("config import"),
        "{}",
        project.calls()
    );
}

/// Отправка `ibcmd`, загрузившая без применения, оставляет запись «не применено»; выгрузка
/// Конфигуратором того же поколения её не снимает: инструменты сравнимы, и признак
/// непринятого переживает смену инструмента.
#[test]
fn an_unapplied_mark_survives_a_dump_by_another_tool() {
    let project = Project::new("File=ib");
    project.ignore_version_files();
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    support::commit_sources(project.root());
    let designer_config = fs::read_to_string(&project.config).expect("config");
    push_through_ibcmd(&project);
    project.edit();
    succeeded(&project.run(&["push", "--no-apply"]));
    let record = &project.ledger()["main"];
    assert_eq!(record["tool"], "ibcmd", "{record}");
    assert_eq!(record["applied"], false, "{record}");
    support::commit_sources(project.root());
    fs::write(&project.config, designer_config).expect("back to the Designer");

    succeeded(&project.run(&["pull", "main", "--force"]));

    let record = &project.ledger()["main"];
    assert_eq!(record["tool"], "designer", "{record}");
    assert_eq!(record["after"], "dump", "{record}");
    assert_eq!(record["applied"], false, "{record}");
}

/// Отправку обслуживает двойник ibcmd, выбор исполнителя для последующего pull свободен.
fn project_with_ibcmd_push() -> Project {
    let project = Project::new("File=ib");
    let root = project.root().to_path_buf();
    let bin = root.join("platform").join("8.3.27.2074").join("bin");
    write_shell_script(&bin.join("1cv8"), &platform(&root));
    write_shell_script(&bin.join("ibcmd"), &ibcmd(&root));
    fs::write(
        &project.config,
        format!(
            "workPath: work\nformat: DESIGNER\nproviders:\n  push: ibcmd\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\ntools:\n  platform:\n    path: '{}'\n    strict: true\n    version: '8.3.27'\n",
            root.join("platform").display()
        ),
    )
    .expect("config");
    project
}

/// Полная отправка через `ibcmd` освежает копию раннера описью `config export info` (#646):
/// в каталог набора опись не попадает, а следующий `pull` идёт по изменившемуся по этой копии.
#[test]
fn a_full_ibcmd_push_refreshes_the_runner_copy_and_the_next_pull_goes_by_it() {
    let project = project_with_ibcmd_push();
    project.base_generation(FIRST);

    let pushed = succeeded(&project.run(&["push", "--force"]));

    assert_eq!(pushed["data"]["provider"]["selected"], "ibcmd", "{pushed}");
    assert_eq!(
        pushed["data"]["provider"]["origin"]["kind"], "override",
        "{pushed}"
    );
    assert!(
        pushed["data"]["provider"].get("reason").is_none(),
        "{pushed}"
    );
    assert!(
        project.calls().contains("export info"),
        "{}",
        project.calls()
    );
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
    assert_eq!(
        fs::read_to_string(
            project
                .root()
                .join(".local/infobases/origin/dump-info/main/ConfigDumpInfo.xml")
        )
        .expect("runner copy"),
        "<ConfigDumpInfo version=\"2.20\" by=\"ibcmd\"/>\n"
    );

    let preview = succeeded(&project.run(&["pull", "main", "--dry-run"]));

    assert_eq!(preview["data"]["mode"], "INCREMENTAL", "{preview}");
    assert_eq!(
        preview["data"]["provider"]["reason"], "by_changes",
        "{preview}"
    );
}

/// Последняя выгрузка не узнала удалений (#646), а полная отправка грузит каталог целиком:
/// база ему равна, свежая опись верна, и её запись снимает отметку.
#[test]
fn a_full_push_after_a_pull_with_unknown_removals_refreshes_the_copy_and_clears_the_mark() {
    let project = project_with_ibcmd_push();
    project.base_generation(FIRST);
    let memory = project
        .root()
        .join(".local/infobases/origin/dump-info/main");
    fs::create_dir_all(&memory).expect("memory");
    fs::write(memory.join("removals-unknown"), "").expect("mark");

    let pushed = succeeded(&project.run(&["push", "--force"]));

    assert!(
        project.calls().contains("export info"),
        "{}",
        project.calls()
    );
    assert!(memory.join("ConfigDumpInfo.xml").is_file(), "{pushed}");
    assert!(
        !pushed
            .to_string()
            .contains("did not learn which elements the infobase dropped"),
        "{pushed}"
    );
    assert!(
        !memory.join("removals-unknown").exists(),
        "the mark is cleared"
    );
}

/// Последняя выгрузка не узнала удалений (#646): отправка по изменившемуся, которой опись
/// полагалась бы (правка `Configuration.xml`), копию не освежает — свежая опись забыла бы
/// пропавшие элементы, чьи файлы остались в каталоге, — и ответ это называет.
#[test]
fn a_partial_push_after_a_pull_with_unknown_removals_leaves_the_copy_and_says_so() {
    let project = project_with_ibcmd_push();
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    let memory = project
        .root()
        .join(".local/infobases/origin/dump-info/main");
    let copy = fs::read(memory.join("ConfigDumpInfo.xml")).expect("copy after the full push");
    fs::write(memory.join("removals-unknown"), "").expect("mark");
    let before = project.calls().len();
    fs::write(
        project.sources.join("Configuration.xml"),
        "<MetaDataObject><Configuration edited=\"1\"><ChildObjects/></Configuration></MetaDataObject>\n",
    )
    .expect("edit the root");

    let pushed = succeeded(&project.run(&["push"]));

    let calls = project.calls();
    assert!(calls.len() > before, "the push loaded: {calls}");
    assert!(!calls[before..].contains("export info"), "{calls}");
    assert!(!calls[before..].contains("-configDumpInfoOnly"), "{calls}");
    assert_eq!(
        fs::read(memory.join("ConfigDumpInfo.xml")).expect("copy"),
        copy
    );
    assert!(
        pushed
            .to_string()
            .contains("did not learn which elements the infobase dropped"),
        "{pushed}"
    );
    let warning = pushed.to_string();
    for part in [
        "save local changes",
        "pull main --force",
        "replace the source directory",
    ] {
        assert!(warning.contains(part), "{warning}");
    }
    assert!(memory.join("removals-unknown").exists(), "the mark stays");
}

/// Поколение после загрузки не узнать (#646): копия не освежается, и ответ называет это, а не
/// молчит.
#[test]
fn a_push_without_the_generation_after_the_load_says_the_copy_was_not_refreshed() {
    let project = project_with_ibcmd_push();
    project.base_generation(FIRST);
    let bin = project
        .root()
        .join("platform")
        .join("8.3.27.2074")
        .join("bin");
    let token = project.root().join("token");
    write_shell_script(
        &bin.join("ibcmd"),
        &ibcmd(project.root()).replace(
            "  *'config export status'*) exit 0 ;;",
            &format!(
                "  *'config import'*) rm -f '{}'; exit 0 ;;\n  *'config export status'*) exit 0 ;;",
                token.display()
            ),
        ),
    );

    let pushed = succeeded(&project.run(&["push", "--force"]));

    assert!(
        project.calls().contains("config import"),
        "{}",
        project.calls()
    );
    assert!(!project.calls().contains("export info"));
    assert!(
        pushed
            .to_string()
            .contains("was not refreshed after the load: the configuration generation after the load is unknown"),
        "{pushed}"
    );
}

/// Первый `pull` без памяти о базе, во время которого базу правили: ответ это называет, а
/// записывается поколение до выгрузки — и следующий `push` отказывает `non_fast_forward`,
/// а не проходит молча по хеш-памяти, которую эта выгрузка записала.
#[test]
fn a_first_pull_that_saw_the_base_change_leaves_the_next_push_refused() {
    let project = Project::new("File=ib");
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    fs::write(project.root().join("drift"), format!("{SECOND}\n")).expect("drift");

    let pulled = succeeded(&project.run(&["pull", "main", "--force"]));

    let message = pulled["data"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("was being dumped"), "{pulled}");
    assert!(message.contains("non-fast-forward"), "{pulled}");
    assert_eq!(project.ledger()["main"]["token"], FIRST);
    fs::remove_file(project.root().join("drift")).expect("drift");
    project.edit();
    project.forget_calls();

    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["base_generation"], SECOND, "{payload}");
    assert_eq!(payload["error"]["local_generation"], FIRST, "{payload}");
    assert!(!project.calls().contains("/LoadConfigFromFiles"));
}

/// Если память записана для другой базы под тем же именем, `push --full` отказывает
/// с кодом `untracked_base` и предлагает `push --force`.
#[test]
fn a_full_push_with_memory_of_another_base_is_refused_as_no_memory() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    let local = project.root().join("v8project.local.yaml");
    fs::write(
        &local,
        fs::read_to_string(&local)
            .expect("local layer")
            .replace("File=ib", "File=replacement-ib"),
    )
    .expect("retarget");
    project.forget_calls();

    let refused = project.run(&["push", "--full"]);
    let payload = envelope(&refused);

    assert_eq!(refused.status.code(), Some(3), "{payload}");
    assert_eq!(payload["error"]["code"], "untracked_base", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "pull", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("push --force`"), "{message}");
    assert!(
        project.calls().is_empty(),
        "nothing is loaded: {}",
        project.calls()
    );
}

/// `push --full` проходит сверку поколения, как обычная отправка: база ушла вперёд —
/// отказ `non_fast_forward` до загрузки. Обходит её только `--force`.
#[test]
fn a_full_push_into_a_base_that_moved_ahead_is_refused() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    project.base_generation(SECOND);
    project.forget_calls();

    let payload = envelope(&project.run(&["push", "--full"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    assert_eq!(payload["error"]["base_generation"], SECOND, "{payload}");
    assert!(!project.calls().contains("/LoadConfigFromFiles"));
}

/// Превью отправки без памяти о базе называет тот же отказ `untracked_base`, что и прогон, и
/// платформу для этого не запускает; с памятью превью проходит.
#[test]
fn a_preview_of_a_push_without_memory_names_the_refusal() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);

    let refused = project.run(&["push", "--dry-run"]);
    let payload = envelope(&refused);

    assert_eq!(refused.status.code(), Some(3), "{payload}");
    assert_eq!(payload["error"]["code"], "untracked_base", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "pull", "{payload}");
    assert!(project.calls().is_empty(), "{}", project.calls());
    assert!(
        !project.root().join("work").exists(),
        "a preview leaves no trace"
    );

    succeeded(&project.run(&["push", "--force"]));
    project.edit();
    succeeded(&project.run(&["push", "--dry-run"]));
}

/// Выгрузка Конфигуратором по изменившемуся, перед которой поколение совпало с записанным
/// тем же инструментом, не запускает выгрузку: ответ «всё актуально».
#[test]
fn a_designer_pull_with_an_unchanged_generation_dumps_nothing() {
    let project = Project::new("File=ib");
    project.ignore_version_files();
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    // Копию описи раннера кладёт выгрузка, а не отправка (#646).
    succeeded(&project.run(&["pull", "main", "--force"]));
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
    support::commit_sources(project.root());
    project.forget_calls();

    let pulled = succeeded(&project.run(&["pull", "main"]));

    assert_eq!(pulled["data"]["up_to_date"], true, "{pulled}");
    assert!(
        pulled["data"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("nothing to dump"),
        "{pulled}"
    );
    assert!(
        !project.calls().contains("/DumpConfigToFiles"),
        "{}",
        project.calls()
    );

    project.base_generation(SECOND);
    let pulled = succeeded(&project.run(&["pull", "main"]));
    assert_eq!(pulled["data"]["up_to_date"], false, "{pulled}");
    assert!(project.calls().contains("/DumpConfigToFiles"));
}

/// Выгрузка `ibcmd` по изменившемуся пропускается так же: поколение до неё совпало с
/// записанным `ibcmd`.
#[test]
fn an_ibcmd_pull_with_an_unchanged_generation_dumps_nothing() {
    let project = Project::new("File=ib");
    let root = project.root().to_path_buf();
    write_shell_script(
        &root.join("ibcmd"),
        &format!(
            r#"printf '%s\n' "$*" >> '{calls}'
case "$*" in
  *'generation-id'*) cat '{token}'; exit 0 ;;
  *'config export'*)
    for arg in "$@"; do target="$arg"; done
    mkdir -p "$target"
    printf '<Configuration/>\n' > "$target/Configuration.xml"
    printf '<ConfigDumpInfo version="2.17"/>\n' > "$target/ConfigDumpInfo.xml"
    exit 0 ;;
esac
exit 0"#,
            calls = root.join("calls.log").display(),
            token = root.join("token").display(),
        ),
    );
    fs::write(
        &project.config,
        format!(
            "workPath: work\nformat: DESIGNER\nproviders:\n  build: ibcmd\n  dump: ibcmd\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\ntools:\n  platform:\n    path: '{}'\n",
            root.join("ibcmd").display()
        ),
    )
    .expect("config");
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    // Копию описи раннера кладёт выгрузка, а не отправка (#646).
    succeeded(&project.run(&["pull", "main", "--force"]));
    support::commit_sources(project.root());
    assert_eq!(project.ledger()["main"]["tool"], "ibcmd");
    project.forget_calls();

    let pulled = succeeded(&project.run(&["pull", "main"]));

    assert_eq!(pulled["data"]["up_to_date"], true, "{pulled}");
    assert!(
        !project.calls().contains("dump"),
        "only the generation is asked: {}",
        project.calls()
    );
}

/// Файлы каталога с содержимым: чтобы видеть, что `pull` его не тронул.
fn tree(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(dir).expect("inside").to_path_buf();
                files.insert(relative, fs::read(&path).expect("read file"));
            }
        }
    }
    files
}

/// Выгрузка `pull <SET> --force`, не закоммиченная, и поверх неё правка человека, которой нет
/// нигде больше: сторож незакоммиченной работы на этом каталоге отказал бы.
fn pulled_and_edited_without_a_commit() -> Project {
    let project = Project::new("File=ib");
    project.ignore_version_files();
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    succeeded(&project.run(&["pull", "main", "--force"]));
    project.edit();
    project.forget_calls();
    project
}

/// Второй `pull` без коммита первого при неизменном поколении отвечает «всё актуально»:
/// поколение проверяется раньше сторожа, а выгрузка, которой нет, дерево не трогает (#683).
#[test]
fn a_second_pull_before_a_commit_with_an_unchanged_generation_is_up_to_date() {
    let project = pulled_and_edited_without_a_commit();
    let before = tree(&project.sources);

    let pulled = succeeded(&project.run(&["pull", "main"]));

    assert_eq!(pulled["data"]["up_to_date"], true, "{pulled}");
    assert!(
        !project.calls().contains("/DumpConfigToFiles"),
        "{}",
        project.calls()
    );
    assert_eq!(tree(&project.sources), before, "the tree is left as it was");
}

/// Поколение изменилось: сначала получаем состав выгрузки в стадию. Правка
/// затронутого файла останавливает перенос до изменения рабочего дерева.
#[test]
fn an_uncommitted_edit_with_a_changed_generation_is_refused_by_the_guard() {
    let project = pulled_and_edited_without_a_commit();
    fs::write(project.sources.join("Configuration.xml"), "local edit").expect("conflict");
    project.base_generation(SECOND);
    let before = tree(&project.sources);

    let output = project.run(&["pull", "main"]);

    let payload = envelope(&output);
    assert!(!output.status.success(), "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("refusing to overwrite"), "{message}");
    assert!(
        project.calls().contains("/GetConfigGenerationID"),
        "the generation is asked first: {}",
        project.calls()
    );
    assert!(
        project.calls().contains("/DumpConfigToFiles"),
        "{}",
        project.calls()
    );
    assert_eq!(tree(&project.sources), before, "the tree is left as it was");
}

/// Загрузка упала, успев сдвинуть поколение: ответ говорит, что поколение не записано, а
/// следующая отправка отказывает `non_fast_forward` и называет неудачную загрузку, а не
/// «ушла вперёд с прошлого обмена». Не проходит она и без сверки.
#[test]
fn after_a_failed_load_the_next_push_names_it_and_is_not_let_through() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    fs::write(project.root().join("fail"), "").expect("fail");
    fs::write(project.root().join("drift"), format!("{SECOND}\n")).expect("drift");
    project.edit();

    let failed = envelope(&project.run(&["push"]));

    assert_eq!(failed["ok"], false, "{failed}");
    let message = failed["data"]["steps"][0]["message"]
        .as_str()
        .expect("message");
    assert!(message.contains("is not recorded"), "{message}");
    assert_eq!(project.ledger()["main"]["after"], "failed_build");
    assert_eq!(project.ledger()["main"]["token"], FIRST);
    fs::remove_file(project.root().join("fail")).expect("fail");
    fs::remove_file(project.root().join("drift")).expect("drift");
    project.forget_calls();

    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "non_fast_forward", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("failed"), "{message}");
    assert!(!message.contains("since the last exchange"), "{message}");
    assert!(!project.calls().contains("/LoadConfigFromFiles"));
}

/// Загрузка удалась, а поколения после неё нет: запись набора стирается, и ответ это
/// называет.
#[test]
fn without_an_answer_after_the_load_the_record_is_erased_and_named() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    fs::remove_file(project.root().join("token")).expect("token");
    project.edit();

    let pushed = succeeded(&project.run(&["push", "--force"]));

    let message = pushed["data"]["steps"][0]["message"]
        .as_str()
        .expect("message");
    assert!(message.contains("previous record is erased"), "{message}");
    assert!(
        project.ledger().get("main").is_none(),
        "{}",
        project.ledger()
    );
}

/// Выгрузка, о которой инструмент не ответил поколением, запись не меняет; выборка объектов
/// поколения не пишет вовсе.
#[test]
fn a_pull_without_an_answer_or_of_objects_leaves_the_record_as_it_was() {
    let project = Project::new("File=ib");
    project.ignore_version_files();
    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    let recorded = project.ledger();
    support::commit_sources(project.root());

    project.base_generation(SECOND);
    succeeded(&project.run(&["pull", "main", "--object", "Catalog.Items"]));
    assert_eq!(project.ledger(), recorded);

    fs::remove_file(project.root().join("token")).expect("token");
    succeeded(&project.run(&["pull", "main", "--force"]));
    assert_eq!(project.ledger(), recorded);
}

/// Создание запоминает основную конфигурацию, а первая загрузка расширения
/// без базового загруженного поколения требует явного согласия.
#[test]
fn a_base_created_by_the_runner_takes_the_first_push() {
    let project = Project::new("File=ib").with_extension();

    succeeded(&project.run(&["infobase", "create"]));
    let main = succeeded(&project.run(&["push", "main"]));
    assert_eq!(main["data"]["steps"][0]["source_set"], "main", "{main}");
    assert_eq!(main["data"]["steps"][0]["mode"], "skipped", "{main}");

    project.forget_calls();
    let refused = envelope(&project.run(&["push", "ext"]));
    assert_eq!(refused["error"]["code"], "non_fast_forward", "{refused}");
    assert!(!project.calls().contains("/LoadConfigFromFiles"));

    let extension = succeeded(&project.run(&["push", "ext", "--force"]));
    assert_eq!(
        extension["data"]["steps"][0]["source_set"], "ext",
        "{extension}"
    );
    assert_eq!(extension["data"]["steps"][0]["mode"], "full", "{extension}");
}

/// Поколение всех наборов сверяется до первой загрузки: отказ по расширению приходит раньше,
/// чем основная конфигурация легла в базу.
#[test]
fn every_set_is_checked_before_the_first_load() {
    let project = Project::new("File=ib").with_extension();
    push_through_ibcmd(&project);
    project.base_generation(FIRST);
    project.extension_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    assert_eq!(project.ledger()["ext"]["token"], FIRST);
    project.extension_generation(SECOND);
    project.edit();
    project.edit_extension();
    project.forget_calls();

    let refused = envelope(&project.run(&["push"]));

    assert_eq!(refused["error"]["code"], "non_fast_forward", "{refused}");
    assert_eq!(refused["error"]["next"]["source_set"], "ext", "{refused}");
    assert!(
        !project.calls().contains("config import"),
        "nothing is loaded before the refusal: {}",
        project.calls()
    );
    let steps = refused["data"]["steps"].as_array().expect("steps");
    assert_eq!(steps[0]["source_set"], "ext", "{refused}");
    assert!(
        !steps[0]["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("non-fast-forward"),
        "the step names the refusal once: {refused}"
    );
}

/// Своя запись поколения не спасает чужую хеш-память: каталог от этой базы она не выводит,
/// и `push` отказывает `untracked_base`, а не идёт в анализ изменений.
#[test]
fn a_generation_record_does_not_make_memory_of_another_pair_own() {
    let project = Project::new("File=ib");
    project.base_generation(FIRST);
    succeeded(&project.run(&["push", "--force"]));
    let hashes = project
        .root()
        .join(".local")
        .join("infobases")
        .join("origin")
        .join("hashes")
        .join("main.redb");
    let of_the_first_base = fs::read(&hashes).expect("hash memory");
    let local = project.root().join("v8project.local.yaml");
    fs::write(
        &local,
        fs::read_to_string(&local)
            .expect("local layer")
            .replace("File=ib", "File=replacement-ib"),
    )
    .expect("retarget");
    succeeded(&project.run(&["push", "--force"]));
    assert_eq!(project.ledger()["main"]["tool"], "designer");
    // Запись поколения — этой пары, хеш-память — прежней.
    fs::write(&hashes, of_the_first_base).expect("foreign hash memory");
    project.edit();
    project.forget_calls();

    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "untracked_base", "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("another infobase"), "{message}");
    assert!(project.calls().is_empty(), "{}", project.calls());
}

/// Для кластерного Конфигуратора обычная выгрузка может записать поколение.
#[test]
fn a_cluster_base_without_memory_offers_an_incremental_pull() {
    let project = Project::new("Srvr=cluster;Ref=dev");
    let payload = envelope(&project.run(&["push"]));

    assert_eq!(payload["error"]["code"], "untracked_base", "{payload}");
    assert_eq!(payload["error"]["next"]["command"], "pull", "{payload}");
    assert_eq!(payload["error"]["next"]["source_set"], "main", "{payload}");
    assert!(payload["error"]["next"].get("keys").is_none(), "{payload}");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("pull main`"), "{message}");
    assert!(project.calls().is_empty(), "{}", project.calls());

    support::commit_sources(project.root());
    project.base_generation(FIRST);
    succeeded(&project.run(&["pull", "main"]));
    assert_eq!(project.ledger()["main"]["token"], FIRST);
    project.edit();
    succeeded(&project.run(&["push"]));
}

/// Запись памяти о базе — от Конфигуратора с нулевым токеном: его ответ поколением с ней
/// сравним, и отказ проверяет именно расхождение токенов.
fn recorded_by_designer(project: &Project) {
    let ledger = project
        .root()
        .join(".local/infobases/origin/generation.json");
    let text = fs::read_to_string(&ledger).expect("generation ledger");
    fs::write(&ledger, text.replace("\"ibcmd-rs\"", "\"designer\"")).expect("ledger");
}
