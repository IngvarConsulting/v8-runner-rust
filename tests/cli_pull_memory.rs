#![cfg(unix)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::Value;
use support::fake_agent::{start_fake_agent, FakeAgent, AGENT_PASSWORD};
use support::{
    interruptible_stub, temp_workspace, terminate_and_wait, v8_runner_command, wait_for_file,
    write_shell_script, write_shell_script_atomically, RunnerGuard,
};

struct Project {
    _dir: tempfile::TempDir,
    config: PathBuf,
    sources: PathBuf,
    work: PathBuf,
    calls: PathBuf,
    binary: PathBuf,
    extension: bool,
    /// Поколение конфигурации у поддельного агента: тест сдвигает его, как правка в базе.
    agent_generation: Option<Arc<AtomicU64>>,
}

/// Поддельная платформа, которая выгружает в каталог из командной строки два файла.
fn dumping_platform(calls: &Path) -> String {
    format!(
        r#"printf '%s\n' "$*" >> '{}'
target=''
exports=''
previous=''
for arg in "$@"; do
  if [ "$previous" = '/DumpConfigToFiles' ]; then target="$arg"; fi
  if [ "$previous" = 'config' ] && [ "$arg" = 'export' ]; then exports=1; fi
  case "$previous $arg" in 'export status'|'export info') exit 0;; esac
  previous="$arg"
done
if [ -n "$exports" ]; then target="$previous"; fi
if [ -n "$target" ]; then
  mkdir -p "$target"
  printf '<Configuration/>\n' > "$target/Configuration.xml"
  printf 'Procedure Published()\nEndProcedure\n' > "$target/Module.bsl"
fi
exit 0"#,
        calls.display()
    )
}

impl Project {
    /// `localPath` по умолчанию: память о базе лежит под ним.
    fn local(&self) -> PathBuf {
        self.config.with_file_name(".local")
    }
}

fn project(provider: &str, extension: bool) -> Project {
    let dir = temp_workspace();
    let root = dir.path();
    let config = root.join("v8project.yaml");
    let sources = root.join("sources");
    let work = root.join("work");
    let calls = root.join("calls.log");
    fs::create_dir_all(&sources).expect("sources");
    fs::write(sources.join("Configuration.xml"), "<Configuration/>\n").expect("source");
    fs::write(sources.join("old.txt"), "local contents before pull").expect("old source");
    let base_source = if extension {
        fs::create_dir_all(root.join("base")).expect("base source");
        fs::write(root.join("base/Configuration.xml"), "<Configuration/>\n").expect("base marker");
        "  - name: base\n    type: CONFIGURATION\n    path: base\n"
    } else {
        ""
    };
    let binary = root.join(if provider == "ibcmd" { "ibcmd" } else { "1cv8" });
    write_shell_script(&binary, &dumping_platform(&calls));
    let mut agent_generation = None;
    let agent_yaml = if provider == "agent" {
        let base = root.join("agent-base");
        fs::create_dir_all(base.join("0")).expect("agent user dir");
        fs::write(
            base.join("agentbasedir.json"),
            r#"{"usersInfo":[{"name":"","dir":"0"}]}"#,
        )
        .expect("agent map");
        let agent = FakeAgent::new(
            true,
            calls.clone(),
            Some(base.clone()),
            root.join("base-dir.txt"),
            root.join("designer.pid"),
        );
        agent_generation = Some(agent.generation.clone());
        let port = start_fake_agent(agent);
        format!(
            "  designer_agent:\n    attach: 127.0.0.1:{port}\n    base-dir: '{}'\n",
            base.display()
        )
    } else {
        String::new()
    };
    fs::write(
        &config,
        format!(
            "workPath: '{}'\nformat: DESIGNER\nproviders:\n  dump: {provider}\n  build: {provider}\nsource-set:\n{base_source}  - name: main\n    type: {}\n    path: sources\ntools:\n  platform:\n    path: '{}'\n{agent_yaml}",
            work.display(),
            if extension { "EXTENSION" } else { "CONFIGURATION" },
            binary.display(),
        ),
    ).expect("config");
    fs::write(root.join("v8project.local.yaml"), format!(
        "infobases:\n  origin:\n    connection: 'File={}'\n    password: '{AGENT_PASSWORD}'\n  second:\n    connection: 'File={}'\n    password: '{AGENT_PASSWORD}'\n",
        root.join("ib").display(), root.join("second-ib").display(),
    )).expect("local config");
    Project {
        _dir: dir,
        config,
        sources,
        work,
        calls,
        binary,
        extension,
        agent_generation,
    }
}

fn run(project: &Project, args: &[&str]) -> Output {
    v8_runner_command()
        .arg("--config")
        .arg(&project.config)
        .arg("--json-message")
        .args(args)
        .output()
        .expect("run CLI")
}

fn succeeded(output: Output) -> Value {
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON output")
}

fn pull(project: &Project) {
    if project.extension {
        succeeded(run(project, &["pull", "--force", "--source-set", "base"]));
    }
    let selector = if project.extension {
        "--extension"
    } else {
        "--source-set"
    };
    succeeded(run(project, &["pull", "--force", selector, "main"]));
}

fn assert_push_skips(project: &Project) {
    let before = fs::read_to_string(&project.calls).unwrap_or_default();
    let response = succeeded(run(project, &["push"]));
    let steps = response["data"]["steps"].as_array().expect("push steps");
    assert!(!steps.is_empty(), "{response}");
    assert!(
        steps.iter().all(|step| step["mode"] == "skipped"),
        "{response}"
    );
    assert_eq!(
        fs::read_to_string(&project.calls).unwrap_or_default(),
        before,
        "an unchanged push must not dispatch the platform"
    );
}

/// The published tree is the baseline for every full exporter, for both main
/// configuration and extension. No preceding push is needed to establish it.
#[test]
fn first_full_pull_establishes_the_baseline_for_all_exporters() {
    for provider in ["designer", "ibcmd", "agent"] {
        for extension in [false, true] {
            let project = project(provider, extension);
            pull(&project);
            assert!(!project.sources.join("old.txt").exists());
            assert_push_skips(&project);
        }
    }
}

#[test]
fn a_repeated_full_pull_keeps_the_files_and_reports_no_losses() {
    use std::os::unix::fs::MetadataExt;
    for provider in ["designer", "ibcmd", "agent"] {
        let project = project(provider, false);
        pull(&project);
        let file = project.sources.join("Configuration.xml");
        let before = fs::metadata(&file).unwrap();
        let root = fs::metadata(&project.sources).unwrap();
        let response = succeeded(run(&project, &["pull", "main", "--force"]));
        assert!(
            response["data"]["losses"].is_null(),
            "{provider}: {response}"
        );
        assert_eq!(
            fs::metadata(&project.sources).unwrap().ino(),
            root.ino(),
            "{provider}"
        );
        let after = fs::metadata(&file).unwrap();
        assert_eq!(after.ino(), before.ino(), "{provider}");
        assert_eq!(
            after.modified().unwrap(),
            before.modified().unwrap(),
            "{provider}"
        );
        assert_push_skips(&project);
    }
}

#[test]
fn full_pull_replaces_a_previous_push_baseline() {
    for provider in ["designer", "ibcmd", "agent"] {
        let project = project(provider, false);
        succeeded(run(&project, &["push", "--force"]));
        pull(&project);
        assert_push_skips(&project);
    }
}

#[test]
fn full_pull_replacing_a_source_symlink_records_the_published_directory_identity() {
    let project = project("designer", false);
    let original = project.sources.with_file_name("original-sources");
    fs::rename(&project.sources, &original).expect("move sources");
    std::os::unix::fs::symlink(&original, &project.sources).expect("source symlink");

    pull(&project);

    assert!(!project.sources.is_symlink());
    assert_push_skips(&project);
}

#[test]
fn relative_file_address_uses_the_project_directory_and_matches_absolute_memory() {
    let project = project("designer", false);
    let local = project.config.with_file_name("v8project.local.yaml");
    let absolute = fs::read_to_string(&local).expect("local config");
    let base = project.config.parent().expect("project root").join("ib");
    fs::write(
        &local,
        absolute.replace(&format!("File={}", base.display()), "fIlE = ib"),
    )
    .expect("relative address");
    let caller = temp_workspace();

    succeeded(
        v8_runner_command()
            .current_dir(caller.path())
            .arg("--config")
            .arg(&project.config)
            .arg("--json-message")
            .args(["pull", "--force", "--source-set", "main"])
            .output()
            .expect("pull from another directory"),
    );

    let calls = fs::read_to_string(&project.calls).expect("platform calls");
    assert!(calls.contains(&base.display().to_string()), "{calls}");
    fs::write(&local, absolute).expect("absolute address");
    assert_push_skips(&project);
}

fn snapshot(project: &Project) -> PathBuf {
    project.local().join("infobases/origin/hashes/main.redb")
}

#[test]
fn full_pull_repairs_corrupt_hash_memory() {
    let project = project("designer", false);
    pull(&project);
    let path = snapshot(&project);
    assert!(path.is_file(), "missing snapshot {}", path.display());
    fs::write(&path, "corrupt hash memory").expect("corrupt memory");
    pull(&project);
    assert_push_skips(&project);
}

#[test]
fn a_pull_over_local_edits_needs_no_git_and_the_next_push_skips() {
    let project = remembering_project("designer");
    let root = root_of(&project);
    let module = project.sources.join("Module.bsl");
    let bin = root.join("bin");
    write_shell_script(&bin.join("git"), r#"echo called > "$0.called"; exit 1"#);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&path)))
            .expect("PATH");
    for args in [&["pull", "main", "--force"][..], &["pull", "main"]] {
        if !args.contains(&"--force") {
            edit_base(&project, 1);
        }
        fs::write(&module, "local edit").expect("edit");
        succeeded(
            v8_runner_command()
                .env("PATH", &path)
                .arg("--config")
                .arg(&project.config)
                .arg("--json-message")
                .args(args)
                .output()
                .expect("pull"),
        );
        assert_eq!(read(&module), read(&root.join("module")));
        assert!(!bin.join("git.called").exists(), "Git ran during {args:?}");
        assert!(!push_loads(&project));
    }
}

#[test]
fn a_pull_from_one_base_does_not_mark_another_base_as_loaded() {
    let project = project("designer", false);
    pull(&project);
    // Память первой базы другой не достаётся: о второй памяти нет, и превью её отправки
    // называет отказ `untracked_base`, а не пропуск неизменившегося.
    let output = run(&project, &["--infobase", "second", "push", "--dry-run"]);
    let response: Value = serde_json::from_slice(&output.stdout).expect("JSON refusal");
    assert_eq!(
        response["error"]["code"], "untracked_base",
        "another base inherited the first baseline: {response}"
    );
    assert_push_skips(&project);
}

#[test]
fn foreign_memory_is_named_in_the_response_without_dispatching_or_exposing_credentials() {
    let project = project("designer", false);
    pull(&project);
    let old_memory = fs::read(snapshot(&project)).expect("memory");
    let local = project.config.with_file_name("v8project.local.yaml");
    let original = fs::read_to_string(&local).expect("local config");
    let old_address = project.config.parent().expect("root").join("ib");
    let new_address = project
        .config
        .parent()
        .expect("root")
        .join("replacement-ib");
    fs::write(
        &local,
        original.replace(
            &format!("File={}", old_address.display()),
            &format!("File={}", new_address.display()),
        ),
    )
    .expect("retarget");
    let before = fs::read_to_string(&project.calls).expect("calls");
    let output = run(&project, &["push"]);
    assert!(!output.status.success());
    let json: Value = serde_json::from_slice(&output.stdout).expect("JSON refusal");
    // Чужая память — отсутствие памяти (решение владельца от 06.10.2026): отказ
    // `untracked_base` называет её и оба выхода — выгрузку набора и перезапись.
    assert_eq!(json["error"]["code"], "untracked_base", "{json}");
    let message = json.to_string();
    assert!(
        message.contains("written for another infobase or source directory"),
        "{message}"
    );
    assert!(message.contains(" pull main`"), "{message}");
    assert!(message.contains(" push --force`"), "{message}");
    assert!(message.contains("replacement-ib"), "{message}");
    assert!(!message.contains(AGENT_PASSWORD), "{message}");
    assert_eq!(json["data"]["provider_dispatched"], false, "{json}");
    assert_eq!(fs::read_to_string(&project.calls).expect("calls"), before);
    assert_eq!(fs::read(snapshot(&project)).expect("memory"), old_memory);
    // Выгрузка набора записывает память для выбранной базы.
    succeeded(run(&project, &["pull", "main", "--force"]));
    assert_push_skips(&project);
}

/// Совет чужой памяти несёт глобальные ключи вызова: `pull main --force` без `--infobase`
/// выгрузил бы базу по умолчанию, а без `--config` из другого каталога — чужой проект.
/// Совет, выполненный буквально из другого каталога, выгружает ту же базу и записывает её
/// память; память базы по умолчанию он не трогает.
#[test]
fn foreign_memory_advice_runs_as_written_against_the_same_base() {
    let project = project("designer", false);
    succeeded(run(
        &project,
        &["--infobase", "second", "pull", "main", "--force"],
    ));
    let second_memory = project.local().join("infobases/second/hashes/main.redb");
    let old_memory = fs::read(&second_memory).expect("memory of the second base");
    assert!(
        !snapshot(&project).exists(),
        "the default base was never used"
    );
    let local = project.config.with_file_name("v8project.local.yaml");
    let original = fs::read_to_string(&local).expect("local config");
    let root = project.config.parent().expect("root");
    let moved = root.join("moved-second-ib");
    fs::write(
        &local,
        original.replace(
            &format!("File={}", root.join("second-ib").display()),
            &format!("File={}", moved.display()),
        ),
    )
    .expect("retarget");

    let output = run(&project, &["--infobase", "second", "push"]);
    assert!(!output.status.success());
    let json: Value = serde_json::from_slice(&output.stdout).expect("JSON refusal");
    let message = json["error"]["message"].as_str().expect("message");
    assert_eq!(json["error"]["code"], "untracked_base", "{json}");
    assert!(message.contains("another infobase"), "{message}");
    // Раннер называет конфиг каноническим путём: на macOS временный `/var/…` — ссылка на
    // `/private/var/…`.
    let config = format!(
        "--config {}",
        fs::canonicalize(&project.config)
            .expect("canonical config")
            .display()
    );
    for tail in ["pull main", "push --force"] {
        let advice = format!("`v8-runner {config} --infobase second {tail}`");
        assert!(message.contains(&advice), "must advise {advice}: {message}");
    }
    // Перезапись названа вместе с потерей: совет не уводит молча в уничтожение.
    assert!(
        message.contains("losing what was changed there"),
        "{message}"
    );
    assert_eq!(fs::read(&second_memory).expect("memory"), old_memory);

    // Совет буквально, оболочкой и из другого каталога.
    let advice = message
        .split('`')
        .find(|part| part.starts_with("v8-runner ") && part.ends_with(" pull main"))
        .expect("pull advice");

    let binary = support::v8_runner_binary();
    let literal = advice.replacen("v8-runner", &format!("'{}'", binary.display()), 1);
    let elsewhere = tempfile::tempdir().expect("another directory");
    let before = fs::read_to_string(&project.calls).expect("calls");
    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg(&literal)
        .current_dir(elsewhere.path())
        .output()
        .expect("run the advice");
    assert!(
        output.status.success(),
        "{literal}: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let calls = fs::read_to_string(&project.calls).expect("calls");
    let dispatched = &calls[before.len()..];
    assert!(
        dispatched.contains(&moved.display().to_string()),
        "the advice must dump the selected base: {dispatched}"
    );
    assert!(
        !snapshot(&project).exists(),
        "the advice must not touch the default base"
    );
    // Поддельная платформа о поколении не отвечает, а выгрузка поверх каталога хеш-памяти не
    // пишет; память о выбранной базе записывает полная выгрузка.
    succeeded(run(
        &project,
        &["--infobase", "second", "pull", "main", "--force"],
    ));
    assert_ne!(fs::read(&second_memory).expect("memory"), old_memory);
    succeeded(run(&project, &["--infobase", "second", "push"]));
}

/// База, названная строкой соединения, помнится по строке: первая отправка грузит, вторая
/// с той же строкой продолжает с памятью и пропускает неизменившееся. Память именованной
/// базы при этом не трогается, а каталог памяти по строке с её именем не совпадает.
#[test]
fn an_ad_hoc_base_is_remembered_by_its_connection_string() {
    let project = project("designer", false);
    pull(&project);
    let memory = fs::read(snapshot(&project)).expect("memory");
    let connection = format!(
        "File={}",
        project.config.parent().expect("root").join("ib").display()
    );
    let first = succeeded(run(
        &project,
        &["--infobase", &connection, "push", "--force"],
    ));
    assert_ne!(first["data"]["steps"][0]["mode"], "skipped", "{first}");
    assert_eq!(fs::read(snapshot(&project)).expect("named memory"), memory);
    let again = succeeded(run(&project, &["--infobase", &connection, "push"]));
    assert_eq!(again["data"]["steps"][0]["mode"], "skipped", "{again}");
    let mut bases: Vec<_> = fs::read_dir(project.local().join("infobases"))
        .expect("bases")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    bases.sort();
    assert_eq!(bases.len(), 2, "{bases:?}");
    assert!(bases[0].starts_with('@'), "{bases:?}");
    assert_eq!(bases[1], "origin");
    assert_push_skips(&project);
}

/// Файлы замка выгрузки, лежащие рядом с набором исходников.
fn dump_lock_files(project: &Project) -> Vec<String> {
    let parent = project.sources.parent().expect("source set parent");
    let mut names: Vec<String> = fs::read_dir(parent)
        .expect("source set parent")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.starts_with(".dump-") && name.contains(".lock"))
        .collect();
    names.sort();
    names
}

/// Запускает полную выгрузку на заглушке, которая ждёт `release`, и возвращает раннер,
/// когда выгрузка уже идёт и замок выгрузки взят.
fn start_a_blocked_pull(project: &Project, release: &Path) -> RunnerGuard {
    let root = project.sources.parent().expect("project root");
    let started = root.join("dump-started");
    write_shell_script_atomically(&project.binary, &interruptible_stub(&started, release));
    let runner = RunnerGuard(
        v8_runner_command()
            .arg("--config")
            .arg(&project.config)
            .arg("--json-message")
            .args(["pull", "--force", "--source-set", "main"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn pull"),
    );
    assert!(
        wait_for_file(&started, std::time::Duration::from_secs(30)),
        "the dump never started"
    );
    assert!(
        dump_lock_files(project)
            .iter()
            .any(|name| name.ends_with(".lock")),
        "the dump runs under its lock: {:?}",
        dump_lock_files(project)
    );
    runner
}

#[test]
fn a_finished_pull_leaves_no_dump_lock_beside_the_source_set() {
    for provider in ["designer", "ibcmd"] {
        for extension in [false, true] {
            let project = project(provider, extension);
            pull(&project);
            assert_eq!(
                dump_lock_files(&project),
                Vec::<String>::new(),
                "{provider}"
            );
        }
    }
}

#[test]
fn an_interrupted_pull_leaves_no_dump_lock_beside_the_source_set() {
    let project = project("designer", false);
    let release = project.work.with_file_name("dump-release");
    let mut runner = start_a_blocked_pull(&project, &release);

    let stopped = terminate_and_wait(&mut runner.0, std::time::Duration::from_secs(30));
    fs::write(&release, "").expect("release a stray dump");

    assert!(stopped, "pull did not stop after SIGTERM");
    assert_eq!(dump_lock_files(&project), Vec::<String>::new());
}

/// После `kill -9` ОС снимает замок, но его файлы остаются. Следующая команда их не
/// пугается: берёт замок как обычно и уносит файлы с собой.
#[test]
fn a_pull_after_a_killed_pull_succeeds_and_removes_the_left_lock_files() {
    let project = project("designer", false);
    let release = project.work.with_file_name("dump-release");
    let mut runner = start_a_blocked_pull(&project, &release);

    runner.0.kill().expect("kill -9 the pull");
    runner.0.wait().expect("killed pull");
    fs::write(&release, "").expect("release the orphaned dump");
    assert_ne!(
        dump_lock_files(&project),
        Vec::<String>::new(),
        "a killed pull cannot remove its lock files"
    );

    write_shell_script_atomically(&project.binary, &dumping_platform(&project.calls));
    pull(&project);

    assert_eq!(dump_lock_files(&project), Vec::<String>::new());
}

/// Поддельная платформа, которая, как настоящая, пишет опись версий в каталог выгрузки, а
/// загрузка её не пишет. Выгрузка по изменившемуся (`-configDumpInfoForChanges <файл>` у
/// Конфигуратора, `--base=<файл>` у `ibcmd`) записывает в `seen`, от какой описи считала
/// разницу. С файлом `fail` рядом вызов, успев записать, кончается сбоем.
fn version_writing_platform(root: &Path) -> String {
    let calls = root.join("calls.log");
    let counter = root.join("counter");
    let seen = root.join("seen.log");
    let fail = root.join("fail");
    format!(
        r#"printf '%s\n' "$*" >> '{calls}'
case " $* " in *" -getChanges "*) exit 1;; *" export status "*) exit 0;; esac
target=''
base=''
exports=''
previous=''
for arg in "$@"; do
  if [ "$previous" = '/DumpConfigToFiles' ]; then target="$arg"; fi
  if [ "$previous" = '-configDumpInfoForChanges' ]; then base="$arg"; fi
  case "$arg" in --base=*) base="${{arg#--base=}}";; esac
  if [ "$previous" = 'config' ] && [ "$arg" = 'export' ]; then exports=1; fi
  previous="$arg"
done
if [ -n "$exports" ]; then target="$previous"; fi
n=$(( $(cat '{counter}' 2>/dev/null || echo 0) + 1 ))
printf '%s\n' "$n" > '{counter}'
if [ -n "$target" ]; then
  mkdir -p "$target"
  if [ -n "$base" ]; then cat "$base" >> '{seen}'; fi
  printf '<Configuration/>\n' > "$target/Configuration.xml"
  printf '<ConfigDumpInfo version="2.17" dump="%s"/>\n' "$n" > "$target/ConfigDumpInfo.xml"
fi
if [ -f '{fail}' ]; then exit 1; fi
exit 0"#,
        calls = calls.display(),
        counter = counter.display(),
        seen = seen.display(),
        fail = fail.display(),
    )
}

fn version_project(provider: &str) -> Project {
    let project = project(provider, false);
    write_shell_script_atomically(
        &project.binary,
        &version_writing_platform(project.config.parent().expect("project root")),
    );
    project
}

fn runner_copy(project: &Project) -> PathBuf {
    project
        .local()
        .join("infobases/origin/dump-info/main/ConfigDumpInfo.xml")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Последний файл версий, от которого выгрузка по изменившемуся считала разницу.
fn last_seen(project: &Project) -> String {
    let seen = read(&project.config.with_file_name("seen.log"));
    seen.lines()
        .last()
        .expect("an incremental dump ran")
        .to_owned()
}

fn fail_platform(project: &Project, fail: bool) {
    let flag = project.config.with_file_name("fail");
    if fail {
        fs::write(flag, "").expect("fail flag");
    } else {
        fs::remove_file(flag).expect("clear fail flag");
    }
}

/// Опись версий живёт только в памяти раннера (#646): полная выгрузка публикует дерево без
/// неё, выгрузка по изменившемуся считает разницу от копии раннера и новую опись тоже уносит в
/// память. `ConfigDumpInfo.xml`, оставшийся в каталоге набора, раннер не читает и не трогает.
#[test]
fn a_version_file_in_the_sources_never_reaches_the_dump() {
    for provider in ["designer", "ibcmd"] {
        let project = version_project(provider);
        succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
        let version_file = project.sources.join("ConfigDumpInfo.xml");
        assert!(
            !version_file.exists(),
            "{provider}: a full pull publishes no version file"
        );
        let ours = read(&runner_copy(&project));
        assert!(ours.contains("dump="), "{provider}: {ours}");

        let left = "<ConfigDumpInfo left=\"by an earlier runner\"/>\n";
        fs::write(&version_file, left).expect("a version file left in the sources");
        succeeded(run(&project, &["pull", "--source-set", "main"]));

        assert_eq!(format!("{}\n", last_seen(&project)), ours, "{provider}");
        assert_eq!(
            read(&version_file),
            left,
            "{provider}: the left file is untouched"
        );
        let recorded = read(&runner_copy(&project));
        assert!(recorded.contains("dump="), "{provider}: {recorded}");
        assert_ne!(
            recorded, ours,
            "{provider}: the new description became the copy"
        );
    }
}

#[test]
fn a_failed_pull_does_not_change_the_runner_copy() {
    let project = version_project("designer");
    succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
    let ours = read(&runner_copy(&project));

    fail_platform(&project, true);
    for args in [
        &["pull", "--source-set", "main"][..],
        &["pull", "--force", "--source-set", "main"][..],
    ] {
        assert!(!run(&project, args).status.success(), "{args:?}");
        assert_eq!(read(&runner_copy(&project)), ours, "{args:?}");
    }
    // Выгрузка по изменившемуся пишет в стадию: её сбой ни описи, ни дерева не трогает.
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());

    fail_platform(&project, false);
    succeeded(run(&project, &["pull", "--source-set", "main"]));
    assert_eq!(format!("{}\n", last_seen(&project)), ours);
}

/// Небольшой `push` по изменившемуся ключа обновления описи не передаёт и копию раннера не
/// трогает (#646): копия устаревает только на загруженное, и следующая выгрузка по
/// изменившемуся идёт от неё.
#[test]
fn a_push_leaves_the_runner_copy_and_passes_no_update_key() {
    for provider in ["designer", "ibcmd"] {
        let project = version_project(provider);
        succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
        let ours = read(&runner_copy(&project));
        fs::write(
            project.sources.join("Module.bsl"),
            "Procedure Edited()\nEndProcedure\n",
        )
        .expect("edit");

        succeeded(run(&project, &["push"]));

        let calls = read(&project.calls);
        assert!(
            !calls.contains("-updateConfigDumpInfo"),
            "{provider}: {calls}"
        );
        assert!(
            !calls.contains("-configDumpInfoOnly"),
            "{provider}: {calls}"
        );
        assert!(!calls.contains("export info"), "{provider}: {calls}");
        assert_eq!(read(&runner_copy(&project)), ours, "{provider}");
        assert!(
            !project.sources.join("ConfigDumpInfo.xml").exists(),
            "{provider}"
        );
        succeeded(run(&project, &["pull", "--source-set", "main"]));
        assert_eq!(format!("{}\n", last_seen(&project)), ours, "{provider}");
    }
}

#[test]
fn a_failed_copy_write_is_a_warning_not_a_refusal() {
    let project = version_project("designer");
    let memory = project.local().join("infobases/origin");
    fs::create_dir_all(&memory).expect("memory dir");
    fs::write(memory.join("dump-info"), "not a directory").expect("block the copy dir");

    let response = succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));

    let message = response["data"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("the runner version copy was not updated"),
        "{response}"
    );
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
    assert!(project.sources.join("Configuration.xml").is_file());
}

#[test]
fn a_designer_partial_pull_leaves_the_runner_copy_alone() {
    let project = version_project("designer");
    succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
    let ours = read(&runner_copy(&project));

    succeeded(run(
        &project,
        &["pull", "--source-set", "main", "--object", "Catalog:Items"],
    ));

    assert_eq!(read(&runner_copy(&project)), ours);
}

#[test]
fn an_ibcmd_partial_pull_dumps_from_the_runner_copy() {
    let project = version_project("ibcmd");
    succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
    let ours = read(&runner_copy(&project));
    let version_file = project.sources.join("ConfigDumpInfo.xml");
    let left = "<ConfigDumpInfo left=\"1\"/>\n";
    fs::write(&version_file, left).expect("a left version file");

    succeeded(run(
        &project,
        &["pull", "--source-set", "main", "--object", "Catalog:Items"],
    ));

    assert_eq!(format!("{}\n", last_seen(&project)), ours);
    let recorded = read(&runner_copy(&project));
    assert!(recorded.contains("dump=") && recorded != ours, "{recorded}");
    assert_eq!(read(&version_file), left);
}

/// Полная отправка через агента грузит без `--update-config-dump-info` — опись в каталог загрузки
/// не пишется, — а копию раннера освежает отдельной выгрузкой одной описи (#646).
#[test]
fn an_agent_full_push_passes_no_update_key_and_refreshes_the_copy_separately() {
    let project = project("agent", false);

    succeeded(run(&project, &["push", "--force"]));

    let calls = read(&project.calls);
    assert!(calls.contains("load-config-from-files"), "{calls}");
    assert!(!calls.contains("--update-config-dump-info"), "{calls}");
    assert!(calls.contains("--config-dump-info-only"), "{calls}");
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
    assert!(runner_copy(&project).is_file(), "{calls}");
}

/// Частичная отправка через агента ниже порога грузит без `--update-config-dump-info`, опись
/// отдельно не выгружает и копию раннера не меняет (#646).
#[test]
fn an_agent_partial_push_passes_no_update_key_and_leaves_the_copy() {
    let project = project("agent", false);
    succeeded(run(&project, &["push", "--force"]));
    let copy = fs::read(runner_copy(&project)).ok();
    let before = read(&project.calls).len();
    fs::write(
        project.sources.join("Module.bsl"),
        "Procedure Edited()\nEndProcedure\n",
    )
    .expect("edit");

    succeeded(run(&project, &["push"]));

    let calls = read(&project.calls);
    let calls = &calls[before..];
    assert!(calls.contains("load-config-from-files"), "{calls}");
    assert!(!calls.contains("--update-config-dump-info"), "{calls}");
    assert!(!calls.contains("--config-dump-info-only"), "{calls}");
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
    assert_eq!(fs::read(runner_copy(&project)).ok(), copy);
}

#[test]
fn a_failed_push_does_not_change_the_runner_copy() {
    let project = version_project("designer");
    succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
    let ours = read(&runner_copy(&project));
    fs::write(
        project.sources.join("Module.bsl"),
        "Procedure Edited()\nEndProcedure\n",
    )
    .expect("edit");

    fail_platform(&project, true);
    assert!(!run(&project, &["push"]).status.success());

    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
    assert_eq!(read(&runner_copy(&project)), ours);
}

/// Правка исходников выгрузку полной не делает: она идёт по копии раннера.
#[test]
fn a_source_edit_keeps_the_pull_incremental() {
    let project = version_project("designer");
    succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
    fs::write(
        project.sources.join("Module.bsl"),
        "Procedure Edited()\nEndProcedure\n",
    )
    .expect("edit");

    succeeded(run(&project, &["pull", "--source-set", "main"]));

    let calls = read(&project.calls);
    let last = calls.lines().next_back().expect("a dump ran");
    assert!(last.contains("/DumpConfigToFiles"), "{last}");
    assert!(
        // Путь копии раннер называет каноническим (на macOS `/private/var/…`).
        last.contains("-update -configDumpInfoForChanges ")
            && last.contains("/infobases/origin/dump-info/main/ConfigDumpInfo.xml"),
        "{last}"
    );
    assert!(
        !last.contains(&project.sources.display().to_string()),
        "{last}"
    );
}

/// Каталог набора, созданный заново (новый клон), копию раннера не подтверждает: выгрузка
/// идёт полной, хотя копия есть.
#[test]
fn a_recloned_source_directory_is_pulled_full() {
    let project = version_project("designer");
    succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
    let parent = project.sources.parent().expect("project root");
    fs::rename(&project.sources, parent.join("old-clone")).expect("move the old clone away");
    fs::create_dir_all(&project.sources).expect("a new clone");
    fs::write(
        project.sources.join("Configuration.xml"),
        "<Configuration/>\n",
    )
    .expect("source");

    let response = succeeded(run(&project, &["pull", "--source-set", "main"]));

    assert_eq!(response["data"]["mode"], "FULL", "{response}");
    assert_eq!(
        response["data"]["mode_reason"], "version_file",
        "{response}"
    );
    let last = read(&project.calls);
    let last = last.lines().next_back().expect("a dump ran");
    assert!(!last.contains("-update"), "{last}");
}

/// Переход со старой памяти: копия прежней версии раннера без свидетельства дерева годится,
/// если в каталоге набора лежит тот же файл, что прежняя сверка держала равным копии; иначе
/// первая выгрузка полная. Файл в каталоге набора остаётся как был.
#[test]
fn a_copy_of_an_earlier_runner_is_adopted_beside_the_same_file() {
    let earlier = "<ConfigDumpInfo version=\"2.17\" earlier=\"1\"/>\n";
    let other = "<ConfigDumpInfo version=\"2.17\" other=\"1\"/>\n";
    for (left, adopted) in [(earlier, true), (other, false)] {
        let project = version_project("designer");
        let root = project.config.parent().expect("project root").to_path_buf();
        support::memory::remember_version_file_of_an_earlier_runner(
            &root,
            "origin",
            support::memory::Base::File(&root.join("ib")),
            &support::memory::Set::configuration("main", &project.sources),
            earlier,
        );
        let version_file = project.sources.join("ConfigDumpInfo.xml");
        fs::write(&version_file, left).expect("a file left by an earlier runner");

        let response = succeeded(run(&project, &["pull", "--source-set", "main"]));

        if adopted {
            assert_eq!(format!("{}\n", last_seen(&project)), earlier, "{response}");
            assert_ne!(
                response["data"]["mode_reason"], "version_file",
                "{response}"
            );
        } else {
            assert_eq!(response["data"]["mode"], "FULL", "{response}");
            assert_eq!(
                response["data"]["mode_reason"], "version_file",
                "{response}"
            );
            assert!(!project.config.with_file_name("seen.log").exists());
        }
        assert_eq!(read(&version_file), left, "the left file is untouched");
        assert!(read(&runner_copy(&project)).contains("dump="), "{response}");
    }
}

#[cfg(target_os = "linux")]
fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// При первой выгрузке без описи каждый исполнитель пишет поверх исходников.
/// Только полная замена очищает каталог от посторонних файлов.
#[test]
fn a_full_dump_over_the_directory_overwrites_only_exported_files() {
    for provider in ["designer", "ibcmd", "agent"] {
        let project = project(provider, false);
        let edited = project.sources.join("Configuration.xml");
        let other = project.sources.join("old.txt");
        fs::write(&edited, "local edit").expect("edit");
        assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
        let response = succeeded(run(&project, &["pull", "--source-set", "main"]));
        assert_eq!(response["data"]["mode"], "FULL", "{provider}: {response}");
        assert_eq!(read(&edited), "<Configuration/>\n", "{provider}");
        assert_eq!(read(&other), "local contents before pull", "{provider}");

        let response = succeeded(run(&project, &["pull", "main", "--force"]));
        assert_eq!(response["data"]["mode"], "FULL", "{provider}: {response}");
        assert!(!other.exists(), "{provider}");
    }
}

/// Превью называет тот режим, который выполнит выгрузка: без копии описи раннера — полный и
/// причину; с копией — по изменившемуся, что бы ни лежало в каталоге набора. Превью ничего не
/// пишет, платформа не запускается.
#[test]
fn a_preview_names_the_mode_the_pull_would_run() {
    let project = version_project("designer");
    let preview = |project: &Project| {
        let calls_before = fs::read_to_string(&project.calls).unwrap_or_default();
        let response = succeeded(run(project, &["pull", "--source-set", "main", "--dry-run"]));
        assert_eq!(
            fs::read_to_string(&project.calls).unwrap_or_default(),
            calls_before,
            "the preview must not start the platform"
        );
        response
    };

    let missing = preview(&project);
    assert_eq!(missing["data"]["mode"], "FULL", "{missing}");
    assert!(
        missing["data"]["message"].as_str().is_some_and(|message| {
            message.contains("no version file ConfigDumpInfo.xml")
                && message.contains("would run full instead of incremental")
        }),
        "{missing}"
    );

    succeeded(run(&project, &["pull", "--force", "--source-set", "main"]));
    let outside = preview(&project);
    assert_eq!(outside["data"]["mode"], "INCREMENTAL");
    assert!(
        !outside["data"]["message"]
            .as_str()
            .unwrap()
            .contains("would stop"),
        "{outside}"
    );
    let version_file = project.sources.join("ConfigDumpInfo.xml");
    fs::write(&version_file, "<ConfigDumpInfo/>\n").expect("a file left in the sources");
    let by_copy = preview(&project);
    assert_eq!(by_copy["data"]["mode"], "INCREMENTAL", "{by_copy}");
    assert_eq!(read(&version_file), "<ConfigDumpInfo/>\n");
    let response = succeeded(run(&project, &["pull", "--source-set", "main"]));
    // Выгрузка шла с `-update`; поддельная платформа переписала каждый файл каталога, и
    // режим по факту — полный (`INV.USE-CASES.THE-DUMP-MODE-IS-FORECAST-IN-THE-SAME-COMMAND`).
    assert!(
        read(&project.calls)
            .lines()
            .any(|line| line.contains("/DumpConfigToFiles") && line.contains("-update")),
        "{response}"
    );
    assert_eq!(response["data"]["mode"], "FULL", "{response}");
    assert_eq!(
        response["data"]["mode_reason"], "platform_rewrote_all",
        "{response}"
    );

    fs::remove_file(runner_copy(&project)).expect("a lost runner copy");
    let lost = preview(&project);
    assert_eq!(lost["data"]["mode"], "FULL", "{lost}");
    let response = succeeded(run(&project, &["pull", "--source-set", "main"]));
    assert_eq!(response["data"]["mode"], "FULL", "{response}");
}

/// Полная выгрузка поверх каталога без файла версий лишнего не удаляет и хеш-память не
/// пишет: каталог с файлами, которых нет в базе, базу не описывает. Ответ называет это и
/// совет `pull <SET> --force` для полного выравнивания.
#[test]
fn a_full_dump_over_the_directory_names_the_memory_it_does_not_write() {
    let project = project("designer", false);
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());

    let response = succeeded(run(&project, &["pull", "--source-set", "main"]));

    assert_eq!(response["data"]["mode"], "FULL", "{response}");
    let message = response["data"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("files the base does not have stay in the directory")
            && message.contains("hash memory is not updated")
            && message.contains("pull main --force"),
        "{response}"
    );
    assert_eq!(
        read(&project.sources.join("old.txt")),
        "local contents before pull"
    );
    assert!(
        !project
            .local()
            .join("infobases/origin/hashes/main.redb")
            .exists(),
        "a dump over the directory records no hashes"
    );
}

/// Поддельная платформа выгрузки по изменившемуся: поколение — из файла `token`, модуль —
/// из файла `module` (так правка в базе доходит до выгрузки). Без файла `gone` в базе есть общий
/// модуль `Gone` (`CommonModules/Gone.xml` и элемент описи), с ним — нет; с файлом `fail`
/// выгрузка, успев записать, кончается сбоем.
fn remembering_platform(root: &Path) -> String {
    format!(
        r#"printf '%s\n' "$*" >> '{calls}'
out=''
target=''
exports=''
previous=''
for arg in "$@"; do
  if [ "$previous" = '/Out' ]; then out="$arg"; fi
  if [ "$previous" = '/DumpConfigToFiles' ]; then target="$arg"; fi
  if [ "$previous" = 'config' ] && [ "$arg" = 'export' ]; then exports=1; fi
  previous="$arg"
done
case " $* " in
  *'/GetConfigGenerationID'*) cat '{root}/token' > "$out"; exit 0 ;;
  *' generation-id '*) cat '{root}/token'; exit 0 ;;
  *' -getChanges '*) exit 1 ;;
  *' export status '*) exit 0 ;;
esac
if [ -n "$exports" ]; then target="$previous"; fi
if [ -n "$target" ]; then
  mkdir -p "$target"
  printf '<Configuration/>\n' > "$target/Configuration.xml"
  cp '{root}/module' "$target/Module.bsl"
  if [ -f '{root}/gone' ]; then
    elements=''
  else
    mkdir -p "$target/CommonModules"
    printf 'gone\n' > "$target/CommonModules/Gone.xml"
    elements='<Metadata name="CommonModule.Gone" id="1"/>'
  fi
  printf '<ConfigDumpInfo version="2.17" dump="%s"><ConfigVersions><Metadata name="Configuration.Main" id="0"/>%s</ConfigVersions></ConfigDumpInfo>\n' "$(cat '{root}/token')" "$elements" > "$target/ConfigDumpInfo.xml"
  if [ -f '{root}/fail' ]; then exit 1; fi
fi
if [ -n "$out" ]; then : > "$out"; fi
exit 0"#,
        calls = root.join("calls.log").display(),
        root = root.display(),
    )
}

fn root_of(project: &Project) -> &Path {
    project.config.parent().expect("project root")
}

fn remembering_project(provider: &str) -> Project {
    let project = project(provider, false);
    let root = root_of(&project);
    fs::write(root.join("token"), format!("{:040}", 1)).expect("token");
    fs::write(root.join("module"), "Procedure Base()\nEndProcedure\n").expect("module");
    if provider != "agent" {
        write_shell_script_atomically(&project.binary, &remembering_platform(root));
    }
    project
}

/// Правка в базе: новое поколение и, где платформа поддельная, новый текст модуля.
fn edit_base(project: &Project, round: u64) {
    match &project.agent_generation {
        Some(generation) => {
            generation.fetch_add(1, Ordering::SeqCst);
        }
        None => {
            let root = root_of(project);
            fs::write(root.join("token"), format!("{:040}", round + 1)).expect("token");
            fs::write(
                root.join("module"),
                format!("Procedure Edited{round}()\nEndProcedure\n"),
            )
            .expect("module");
        }
    }
}

/// Грузит ли `push` что-нибудь в базу; ответ сверяется с вызовами платформы.
fn push_loads(project: &Project) -> bool {
    let before = fs::read_to_string(&project.calls).unwrap_or_default().len();
    let response = succeeded(run(project, &["push"]));
    let steps = response["data"]["steps"].as_array().expect("push steps");
    let skipped = !steps.is_empty() && steps.iter().all(|step| step["mode"] == "skipped");
    let calls = fs::read_to_string(&project.calls).unwrap_or_default();
    let new_calls = &calls[before..];
    let loaded = [
        "/LoadConfigFromFiles",
        "config import",
        "load-config-from-files",
    ]
    .iter()
    .any(|load| new_calls.contains(load));
    assert_eq!(skipped, !loaded, "{response}\n{new_calls}");
    loaded
}

/// Контрольная выгрузка по описи.
fn pull_by_changes(project: &Project) -> Output {
    run(project, &["pull", "--source-set", "main"])
}

#[test]
fn object_pull_stages_only_the_selection_and_remembers_only_the_files_it_published() {
    let project = remembering_project("designer");
    let root = root_of(&project);
    pull(&project);
    let module = project.sources.join("Module.bsl");
    let other = project.sources.join("Kept.bsl");
    let first = project.sources.join("CommonModules/Gone.xml");
    fs::write(&other, "before").unwrap();
    assert!(push_loads(&project));
    assert!(!push_loads(&project));
    let inventory = project.sources.join("ConfigDumpInfo.xml");
    let copy = runner_copy(&project);
    let ledger = project.local().join("infobases/origin/generation.json");
    let remembered = [&copy, &ledger].map(|p| fs::read(p).unwrap());
    let stub = remembering_platform(root).replace(
        "  mkdir -p \"$target\"",
        &format!(
            r#"  case "$target" in */stage/.dump-stage-*/out) ;; *) exit 73 ;; esac
  mkdir -p "$target/CommonModules"
  printf 'late edit' > '{source}/Module.bsl'
  printf 'late neighbor' > '{source}/Kept.bsl'
  printf 'user inventory' > '{source}/ConfigDumpInfo.xml'
  printf 'platform inventory' > "$target/ConfigDumpInfo.xml"
  printf 'updated\n' > "$target/CommonModules/Gone.xml"
  printf 'updated module' > "$target/Module.bsl"
  test "$(cat '{source}/Module.bsl')" = 'late edit' || exit 74
  test "$(cat '{source}/CommonModules/Gone.xml')" = 'gone' || exit 75
  exit 0"#,
            source = project.sources.display(),
        ),
    );
    write_shell_script_atomically(&project.binary, &stub);
    let response = succeeded(run(
        &project,
        &["pull", "main", "--object", "CommonModule:Gone"],
    ));
    assert_eq!(response["data"]["provider"]["selected"], "designer");
    assert_eq!(read(&module), "updated module");
    assert_eq!(read(&first), "updated\n");
    assert_eq!(read(&other), "late neighbor");
    assert_eq!(read(&inventory), "user inventory");
    assert_eq!(fs::read(copy).unwrap(), remembered[0]);
    assert_eq!(fs::read(ledger).unwrap(), remembered[1]);

    // Только соседняя правка должна отличаться от памяти после выборки.
    fs::remove_file(&inventory).unwrap();
    fs::write(&other, "before").unwrap();
    assert!(!push_loads(&project));
    fs::write(&other, "late neighbor").unwrap();
    assert!(push_loads(&project));
}

#[test]
fn a_failed_object_pull_leaves_the_files_and_memory_alone() {
    let project = remembering_project("designer");
    pull(&project);
    let root = root_of(&project);
    let memory = snapshot(&project);
    let copy = runner_copy(&project);
    let ledger = project.local().join("infobases/origin/generation.json");
    let before = [&memory, &copy, &ledger].map(|p| fs::read(p).unwrap());
    let module = project.sources.join("Module.bsl");
    let original = read(&module);
    fs::write(root.join("module"), "failed result").unwrap();
    fs::write(root.join("fail"), "").unwrap();
    let output = run(&project, &["pull", "main", "--object", "CommonModule:Gone"]);
    assert!(!output.status.success());
    assert_eq!(read(&module), original);
    assert_eq!(
        [&memory, &copy, &ledger].map(|p| fs::read(p).unwrap()),
        before
    );
    assert!(!project.sources.join("ConfigDumpInfo.xml").exists());
}

#[test]
fn an_interrupted_object_pull_discards_the_platform_output() {
    let project = remembering_project("designer");
    pull(&project);
    let root = root_of(&project);
    let module = project.sources.join("Module.bsl");
    let original = read(&module);
    let before = fs::read(snapshot(&project)).unwrap();
    fs::write(root.join("module"), "unpublished").unwrap();
    let started = root.join("stage-written");
    let release = root.join("release");
    let stub = remembering_platform(root).replace(
        "  if [ -f '",
        &format!("  {}\n  if [ -f '", interruptible_stub(&started, &release)),
    );
    write_shell_script_atomically(&project.binary, &stub);
    let mut runner = RunnerGuard(
        v8_runner_command()
            .arg("--config")
            .arg(&project.config)
            .args([
                "--json-message",
                "pull",
                "main",
                "--object",
                "CommonModule:Gone",
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let wait = std::time::Duration::from_secs(30);
    assert!(wait_for_file(&started, wait));
    assert_eq!(read(&module), original);
    let stopped = terminate_and_wait(&mut runner.0, wait);
    fs::write(release, "").unwrap();
    assert!(stopped);
    assert!(!runner.0.wait().unwrap().success());
    assert_eq!(read(&module), original);
    assert_eq!(fs::read(snapshot(&project)).unwrap(), before);
}

#[test]
fn an_agent_object_pull_remembers_the_selected_bytes_without_confirming_the_set() {
    let project = remembering_project("agent");
    pull(&project);
    let config = project.sources.join("Configuration.xml");
    fs::write(
        &config,
        "<MetaDataObject><Configuration><ChildObjects/></Configuration></MetaDataObject>",
    )
    .unwrap();
    assert!(push_loads(&project));
    let ledger = project.local().join("infobases/origin/generation.json");
    let before = fs::read(&ledger).unwrap();
    succeeded(run(
        &project,
        &["pull", "main", "--object", "Catalog:Items"],
    ));
    assert_eq!(read(&config), "<Configuration/>\n");
    assert_eq!(fs::read(&ledger).unwrap(), before);
    assert!(!push_loads(&project));
}

#[test]
fn an_object_pull_without_memory_does_not_establish_a_baseline() {
    let project = remembering_project("designer");
    succeeded(run(
        &project,
        &["pull", "main", "--object", "CommonModule:Gone"],
    ));
    assert!(project.sources.join("CommonModules/Gone.xml").is_file());
    assert!(!snapshot(&project).exists());
    assert!(!runner_copy(&project).exists());
    assert!(!project
        .local()
        .join("infobases/origin/generation.json")
        .exists());
    let calls = read(&project.calls);
    assert!(!calls.contains("/GetConfigGenerationID"), "{calls}");
}

#[test]
fn an_object_pull_does_not_remember_a_changed_or_unknown_generation() {
    for token in ["0000000000000000000000000000000000000002", ""] {
        let project = remembering_project("designer");
        pull(&project);
        let root = root_of(&project);
        let memory = snapshot(&project);
        let ledger = project.local().join("infobases/origin/generation.json");
        let before = [&memory, &ledger].map(|p| fs::read(p).unwrap());
        let stub = remembering_platform(root).replace(
            "  mkdir -p \"$target\"",
            &format!(
                "  printf '{token}' > '{}/token'\n  mkdir -p \"$target\"",
                root.display()
            ),
        );
        write_shell_script_atomically(&project.binary, &stub);
        fs::write(root.join("module"), "selected result").unwrap();
        succeeded(run(
            &project,
            &["pull", "main", "--object", "CommonModule:Gone"],
        ));
        assert_eq!(read(&project.sources.join("Module.bsl")), "selected result");
        assert_eq!([&memory, &ledger].map(|p| fs::read(p).unwrap()), before);
    }
}

/// Произвольный путь меняется внутри вызова платформы, после записи стадии.
/// Одинаковое время не превращает правку человека в результат выгрузки.
#[test]
fn a_concurrent_edit_with_the_platform_timestamp_survives_the_pull() {
    for name in ["Kept.bsl", "Module.bsl", "CommonModules/Gone.xml"] {
        let project = remembering_project("designer");
        let root = root_of(&project);
        pull(&project);
        let other = project.sources.join("Kept.bsl");
        fs::write(&other, "before").unwrap();
        assert!(push_loads(&project));
        assert!(!push_loads(&project));
        edit_base(&project, 1);
        fs::write(root.join("gone"), "").unwrap();
        let target = project.sources.join(name);
        let module = project.sources.join("Module.bsl");
        let gone = project.sources.join("CommonModules/Gone.xml");
        let stub = remembering_platform(root).replacen(
            "  if [ -f",
            &format!(
                r#"  printf 'late' > '{0}'
  touch -r "$target/Module.bsl" '{0}'
  if [ -f"#,
                target.display()
            ),
            1,
        );
        write_shell_script_atomically(&project.binary, &stub);
        let response = succeeded(run(&project, &["pull", "main"]));
        assert_eq!(read(&module), "Procedure Edited1()\nEndProcedure\n");
        assert!(!gone.exists());
        let note = response["data"]["message"].as_str().unwrap();
        assert!(
            note.contains(&project.local().join("pull-recovery-").display().to_string()),
            "{note}"
        );
        if name == "Kept.bsl" {
            assert_eq!(read(&target), "late");
            assert_eq!(
                fs::metadata(&module).unwrap().modified().unwrap(),
                fs::metadata(&other).unwrap().modified().unwrap()
            );
            fs::write(&other, "before").unwrap();
            assert!(!push_loads(&project));
            fs::write(&other, "late").unwrap();
            assert!(push_loads(&project));
        } else {
            // Правка предшествует подготовке переноса. В Unix прежние байты
            // остаются в резерве, память получает только результат платформы.
            let saved = fs::read_dir(project.local())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("pull-recovery-")
                })
                .expect("recovery directory");
            assert_eq!(read(&saved.join(name)), "late");
            assert_eq!(read(&other), "before");
            assert!(!push_loads(&project));
        }
    }
}

#[test]
fn an_unreadable_description_forces_a_retry_even_if_the_marker_cannot_be_written() {
    use std::os::unix::fs::PermissionsExt;
    for block_marker in [false, true] {
        let project = remembering_project("designer");
        let root = root_of(&project);
        pull(&project);
        let copy = runner_copy(&project);
        let dir = copy.parent().unwrap();
        let old = read(&copy);
        edit_base(&project, 1);
        fs::write(root.join("gone"), "").unwrap();
        let platform = remembering_platform(root);
        let broken = platform.replace(
            "fi\nif [ -n \"$out\" ]",
            "  echo broken > \"$target/ConfigDumpInfo.xml\"\nfi\nif [ -n \"$out\" ]",
        );
        write_shell_script_atomically(&project.binary, &broken);
        let permissions = fs::metadata(dir).unwrap().permissions();
        if block_marker {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        // root может писать даже в каталог 0555. Проверяем доступ отдельно от ответа.
        let blocked = block_marker && tempfile::tempfile_in(dir).is_err();
        let first = pull_by_changes(&project);
        fs::set_permissions(dir, permissions).unwrap();
        let response = succeeded(first);
        let note = response["data"]["message"].as_str().unwrap();
        assert!(note.contains("are not known"), "{note}");
        let marker = dir.join("removals-unknown");
        assert_eq!(marker.exists(), !blocked, "{note}");
        assert_eq!(note.contains("failed to remember"), blocked, "{note}");
        assert_eq!(read(&copy), old);
        let gone = project.sources.join("CommonModules/Gone.xml");
        assert!(gone.exists());
        write_shell_script_atomically(&project.binary, &platform);
        let retry = succeeded(pull_by_changes(&project));
        assert_eq!(retry["data"]["up_to_date"], false, "{retry}");
        assert!(!gone.exists());
        assert!(!marker.exists());
        assert_ne!(read(&copy), old);
        let unchanged = succeeded(run(&project, &["pull", "main"]));
        assert_eq!(unchanged["data"]["up_to_date"], true, "{unchanged}");
        assert!(!push_loads(&project));
    }
}

#[test]
fn counting_transfers_needs_no_complete_source_listing() {
    let project = remembering_project("designer");
    let root = root_of(&project);
    pull(&project);
    let log = root.join("listing.log");
    for (round, mode, lists) in [(1, "INCREMENTAL", 0), (2, "FULL", 0), (3, "FULL", 1)] {
        edit_base(&project, round);
        if round == 3 {
            fs::write(root.join("gone"), "").unwrap();
        }
        let mut stub = remembering_platform(root);
        if round == 1 {
            stub = stub
                .replace("  printf '<Configuration/>", "  # printf '<Configuration/>")
                .replace("    printf 'gone", "    # printf 'gone");
        }
        write_shell_script_atomically(&project.binary, &stub);
        fs::write(&log, "").unwrap();
        let response = succeeded(
            v8_runner_command()
                .env("V8TR_ACTION_LOG_FILE", &log)
                .arg("--config")
                .arg(&project.config)
                .args(["--log-level", "debug", "--json-message", "pull", "main"])
                .output()
                .unwrap(),
        );
        assert_eq!(response["data"]["mode"], mode, "{response}");
        let trace = read(&log);
        assert!(trace.contains("the dump description was parsed"));
        assert_eq!(
            trace.matches("the source tree was listed").count(),
            lists,
            "round {round}"
        );
        assert!(!push_loads(&project));
    }
}

#[test]
fn a_pull_keeps_an_unrelated_edit_and_the_next_push_sees_it() {
    for provider in ["designer", "ibcmd", "agent"] {
        let project = remembering_project(provider);
        pull(&project);
        let other = project.sources.join("Kept.bsl");
        fs::write(&other, "before").expect("unrelated module");
        assert!(push_loads(&project), "establish baseline for {provider}");
        assert!(!push_loads(&project), "baseline for {provider}");
        edit_base(&project, 1);
        fs::write(&other, "local edit").expect("user edit");
        succeeded(run(&project, &["pull", "--source-set", "main"]));
        if provider == "agent" {
            assert_eq!(read(&project.sources.join("updated.txt")), "updated");
        } else {
            assert_eq!(
                read(&project.sources.join("Module.bsl")),
                "Procedure Edited1()\nEndProcedure\n",
                "{provider}"
            );
        }
        assert_eq!(read(&other), "local edit", "{provider}");
        // Единственная разница между двумя push — содержимое Kept.bsl.
        fs::write(&other, "before").expect("revert edit");
        assert!(!push_loads(&project), "unexpected change for {provider}");
        fs::write(&other, "local edit").expect("restore user edit");
        assert!(push_loads(&project), "unrelated edit lost for {provider}");
    }
}

/// После выгрузки по изменившемуся память знает, что легло в каталог: `push` без правок
/// человека ничего не грузит — у всех исполнителей выгрузки (#557).
#[test]
fn a_push_after_a_pull_by_changes_loads_nothing() {
    for provider in ["designer", "ibcmd", "agent"] {
        let project = remembering_project(provider);
        pull(&project);
        assert!(!push_loads(&project), "{provider}: after the full pull");
        for round in 1..=2 {
            edit_base(&project, round);
            let response = succeeded(pull_by_changes(&project));
            // Поддельные Конфигуратор и агент переписывают каждый файл каталога: режим по
            // факту полный. `ibcmd` успешно выполняет `export --base`.
            let (mode, reason) = if provider == "ibcmd" {
                ("INCREMENTAL", Value::Null)
            } else {
                ("FULL", Value::from("platform_rewrote_all"))
            };
            assert_eq!(response["data"]["mode"], mode, "{provider}: {response}");
            assert_eq!(
                response["data"]["mode_reason"], reason,
                "{provider}: {response}"
            );
            if project.agent_generation.is_none() {
                assert_eq!(
                    read(&project.sources.join("Module.bsl")),
                    format!("Procedure Edited{round}()\nEndProcedure\n"),
                    "{provider}"
                );
            }
            assert!(!push_loads(&project), "{provider}: round {round}");
        }
    }
}

/// Правка человека в другом файле после выгрузки по изменившемуся остаётся изменением.
#[test]
fn a_user_edit_after_a_pull_by_changes_is_still_loaded() {
    for provider in ["designer", "ibcmd", "agent"] {
        let project = remembering_project(provider);
        pull(&project);
        edit_base(&project, 1);
        succeeded(pull_by_changes(&project));
        fs::write(
            project.sources.join("Mine.bsl"),
            "Procedure Mine()\nEndProcedure\n",
        )
        .expect("user edit");
        assert!(push_loads(&project), "{provider}");
    }
}

/// Файлы элемента, который пропал из описи, раннер удаляет сами (#646), а память их забывает:
/// они не грузятся заново и не числятся удалёнными.
#[test]
fn a_file_removed_by_a_pull_by_changes_is_forgotten() {
    for provider in ["designer", "ibcmd"] {
        let project = remembering_project(provider);
        pull(&project);
        let gone = project.sources.join("CommonModules/Gone.xml");
        assert!(gone.is_file(), "{provider}");
        edit_base(&project, 1);
        fs::write(root_of(&project).join("gone"), "").expect("gone flag");
        succeeded(pull_by_changes(&project));
        assert!(!gone.exists(), "{provider}");
        assert!(!push_loads(&project), "{provider}");
    }
}

/// Отказ выгрузки память не меняет.
#[test]
fn a_failed_pull_by_changes_leaves_the_memory() {
    for provider in ["designer", "ibcmd"] {
        let project = remembering_project(provider);
        pull(&project);
        let memory = fs::read(snapshot(&project)).expect("memory after the full pull");
        edit_base(&project, 1);
        fs::write(root_of(&project).join("fail"), "").expect("fail flag");
        let output = pull_by_changes(&project);
        assert!(!output.status.success(), "{provider}");
        assert_eq!(
            fs::read(snapshot(&project)).expect("memory"),
            memory,
            "{provider}"
        );
    }
}

/// Скрытая переменная раннера: задержка фонового удаления прежнего дерева (#616).
const BACKUP_REMOVAL_DELAY_ENV: &str = "V8_RUNNER_BACKUP_REMOVAL_DELAY_MS";

/// Прежние деревья полной выгрузки рядом с каталогом набора.
fn replaced_trees(project: &Project) -> Vec<PathBuf> {
    let parent = project.sources.parent().expect("parent");
    let mut trees: Vec<PathBuf> = fs::read_dir(parent)
        .expect("project dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".dump-backup-"))
        })
        .collect();
    trees.sort();
    trees
}

fn full_pull_with_removal_delay(project: &Project, delay_ms: u64) -> Value {
    succeeded(
        v8_runner_command()
            .env(BACKUP_REMOVAL_DELAY_ENV, delay_ms.to_string())
            .arg("--config")
            .arg(&project.config)
            .arg("--json-message")
            .args(["pull", "--force", "--source-set", "main"])
            .output()
            .expect("run CLI"),
    )
}

/// Ответ `pull --force` приходит до удаления прежнего каталога: его удаляет процесс раннера,
/// переживший команду (`INV.USE-CASES.A-REPLACED-TREE-IS-REMOVED-IN-THE-BACKGROUND`).
#[test]
fn a_full_pull_answers_before_the_replaced_tree_is_removed() {
    let project = project("designer", false);

    full_pull_with_removal_delay(&project, 3_000);

    let trees = replaced_trees(&project);
    assert_eq!(
        trees.len(),
        1,
        "the replaced tree is still there: {trees:?}"
    );
    assert!(
        trees[0].join("old.txt").is_file(),
        "it is the previous tree"
    );
    assert!(fs::read_to_string(trees[0].join(".gitignore"))
        .expect("hidden from git")
        .starts_with("*\n"));
    assert!(project.sources.join("Module.bsl").is_file(), "published");
    assert!(
        support::wait_until(
            std::time::Duration::from_secs(60),
            std::time::Duration::from_millis(100),
            || replaced_trees(&project).is_empty()
        ),
        "the background removal removes the replaced tree"
    );
    let parent = project.sources.parent().expect("parent");
    let backup_entries = || {
        fs::read_dir(parent)
            .expect("project dir")
            .filter_map(|entry| entry.expect("entry").file_name().into_string().ok())
            .filter(|name| name.starts_with(".dump-backup-"))
            .collect::<Vec<_>>()
    };
    assert!(
        support::wait_until(
            std::time::Duration::from_secs(10),
            std::time::Duration::from_millis(100),
            || backup_entries().is_empty()
        ),
        "its metadata goes too: {:?}",
        backup_entries()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn git_add_can_overlap_background_removal_after_a_full_pull() {
    let project = project("designer", false);
    let root = project.config.parent().expect("project root");
    full_pull_with_removal_delay(&project, 60_000);
    let trees = replaced_trees(&project);
    assert_eq!(trees.len(), 1);
    let backup = &trees[0];
    let runner = support::v8_runner_binary();

    // Initialize Git after the pull, as in a workspace placed under Git for the first time.
    let git_output = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .expect("git")
    };
    let init = git_output(&["init", "-q"]);
    assert!(init.status.success(), "{}", output_text(&init));
    fs::write(
        root.join(".gitattributes"),
        ".00-user.txt filter=finish-cleanup\n",
    )
    .expect("attributes");
    fs::write(root.join(".00-user.txt"), "user file\n").expect("user file");

    let pending = git_output(&["status", "--porcelain", "--untracked-files=all"]);
    assert!(pending.status.success(), "{}", output_text(&pending));

    // Git has collected candidates by the time it indexes this early-sorting user file.
    // Start the actual remover before Git opens a later candidate such as the old sidecar.
    let finish = format!(
        "filter.finish-cleanup.clean='{}' remove-backup --path '{}' && cat",
        runner.display(),
        backup.display()
    );
    let add = git_output(&[
        "-c",
        &finish,
        "-c",
        "filter.finish-cleanup.required=true",
        "add",
        "-A",
    ]);
    assert!(add.status.success(), "{}", output_text(&add));
    assert!(
        !backup.exists(),
        "Git's clean filter must have run the remover"
    );
    let pending = String::from_utf8_lossy(&pending.stdout);
    assert!(
        pending.lines().any(|line| line == "?? .00-user.txt"),
        "{pending}"
    );
    assert!(!pending.contains(".dump-backup-"), "{pending}");

    let staged = git_output(&["diff", "--cached", "--name-only"]);
    assert!(staged.status.success(), "{}", output_text(&staged));
    let names = String::from_utf8_lossy(&staged.stdout);
    assert!(names.lines().any(|name| name == ".00-user.txt"), "{names}");
    assert!(
        names.lines().any(|name| name == "sources/Module.bsl"),
        "{names}"
    );
    assert!(!names.contains(".dump-backup-"), "{names}");
}

/// Прежний каталог, который фон не успел удалить, убирает уборка следующей команды.
#[test]
fn the_next_pull_removes_a_replaced_tree_the_background_left() {
    let project = project("designer", false);
    full_pull_with_removal_delay(&project, 30_000);
    let left = replaced_trees(&project);
    assert_eq!(left.len(), 1, "{left:?}");

    full_pull_with_removal_delay(&project, 30_000);

    assert!(
        !left[0].exists(),
        "the next command removed the tree the background had not yet removed"
    );
    assert!(project.sources.join("Module.bsl").is_file());
}
