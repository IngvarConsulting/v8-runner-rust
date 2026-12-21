//! Автономный сервер как цель: раннер подключается к его SSH-шлюзу, ничего не
//! запуская, и обменивается файлами только объявленным каналом — каталогом
//! пользователя шлюза (`DEC.2026-09-14.THE-TARGET-MAY-LIVE-ON-ANOTHER-MACHINE`).
//!
//! Двойник шлюза — тот же `support::fake_agent` с фиксированным каталогом пользователя
//! и именованным логином, как у настоящего `ibsrv` (замер 15.09.2026).
//!
//! Набор идёт и под Windows: поддельная утилита платформы здесь не нужна — раннер к
//! шлюзу подключается, ничего не запуская, а двойник шлюза это обычный сервер на
//! `russh`. Под Windows набор заодно проверяет то, чего не видно под unix: пути на
//! стороне цели собираются через `/`, хотя локальные приходят с `\\`.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use support::fake_agent::{
    fingerprint_of, fingerprint_with, random_host_key, read_or_empty,
    start_fake_agent_with_host_key, FakeAgent, Hold, SftpHold, AGENT_PASSWORD,
};
use support::{temp_workspace, v8_runner_command};

struct Harness {
    dir: tempfile::TempDir,
    config_path: PathBuf,
    commands_log: PathBuf,
    user_dir: PathBuf,
    port: u16,
    /// Что объявлено в `infobase.standalone.host-fingerprint`, если объявлено.
    declared_fingerprint: Option<String>,
    /// Опись, которую напишет выгрузка двойника; `None` — опись без элементов.
    dump_info: Arc<Mutex<Option<String>>>,
    /// Поколение основной конфигурации двойника.
    generation: Arc<AtomicU64>,
}

const GATE_USER: &str = "agent";

fn write_config(harness: &Harness, infobase: &str, extra: &str) {
    let root = harness.dir.path();
    // Платформы на машине раннера нет вовсе: пустой каталог в `tools.platform.path`
    // закрывает и системный поиск `1cv8`, чтобы установленная платформа не скрыла
    // лишнюю зависимость.
    let no_platform = root.join("no-platform");
    fs::create_dir_all(&no_platform).expect("empty platform dir");
    let tools = if extra.contains("tools:") {
        extra.replacen(
            "tools:\n",
            &format!(
                "tools:\n  platform:\n    path: {}\n    strict: true\n",
                no_platform.display()
            ),
            1,
        )
    } else {
        format!(
            "{extra}tools:\n  platform:\n    path: {}\n    strict: true\n",
            no_platform.display()
        )
    };
    fs::write(
        &harness.config_path,
        format!(
            "workPath: {work}\nformat: DESIGNER\ninfobase:\n{infobase}source-set:\n  - name: main\n    type: CONFIGURATION\n    path: project/configuration\n  - name: Зонд\n    type: EXTENSION\n    path: project/ext\n{tools}",
            work = root.join("work").display(),
        ),
    )
    .expect("write config");
}

fn standalone_infobase(harness: &Harness) -> String {
    format!(
        "  user: {GATE_USER}\n  password: '{password}'\n  standalone:\n    gate: 127.0.0.1:{port}\n    exchange:\n      dir: {dir}\n",
        password = AGENT_PASSWORD,
        port = harness.port,
        dir = harness.user_dir.display(),
    )
}

fn harness() -> Harness {
    harness_with_channel(Channel::Dir)
}

/// Канал обмена двойника: каталог пользователя шлюза на машине раннера или SFTP.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Dir,
    Sftp,
    /// SFTP только на чтение — как у живого шлюза `ibsrv` 8.3.27.
    SftpReadOnly,
}

fn harness_with_channel(channel: Channel) -> Harness {
    harness_with(channel, random_host_key(), |_| None)
}

fn harness_with(
    channel: Channel,
    host_key: russh::keys::PrivateKey,
    declared: impl Fn(&russh::keys::PrivateKey) -> Option<String>,
) -> Harness {
    harness_holding(channel, host_key, declared, None, None, |_| {})
}

/// Стенд, который может удержать shell-команду или первую запись по SFTP.
fn harness_holding(
    channel: Channel,
    host_key: russh::keys::PrivateKey,
    declared: impl Fn(&russh::keys::PrivateKey) -> Option<String>,
    sftp_hold: Option<SftpHold>,
    hold: Option<Hold>,
    configure: impl FnOnce(&mut FakeAgent),
) -> Harness {
    let declared_fingerprint = declared(&host_key);
    let dir = temp_workspace();
    let root = dir.path().to_path_buf();
    let project = root.join("project");
    fs::create_dir_all(project.join("configuration").join("Catalogs")).expect("configuration");
    fs::write(
        project.join("configuration").join("Configuration.xml"),
        "<Configuration/>",
    )
    .expect("root");
    fs::write(
        project
            .join("configuration")
            .join("Catalogs")
            .join("Items.xml"),
        "<Catalog/>",
    )
    .expect("catalog");
    fs::create_dir_all(project.join("ext")).expect("ext");
    fs::write(
        project.join("ext").join("Configuration.xml"),
        "<Configuration/>",
    )
    .expect("ext root");
    fs::create_dir_all(root.join("work")).expect("work dir");
    // Каталог пользователя шлюза — «сторона цели»: лежит отдельно от workPath.
    let user_dir = root.join("server").join("users-data").join(GATE_USER);
    fs::create_dir_all(&user_dir).expect("gate user dir");
    let commands_log = root.join("gate-commands.log");
    let mut gate = FakeAgent::gate(commands_log.clone(), GATE_USER, user_dir.clone());
    gate.sftp_read_only = channel == Channel::SftpReadOnly;
    gate.sftp_hold = sftp_hold;
    gate.hold = hold;
    configure(&mut gate);
    let dump_info = Arc::clone(&gate.dump_info);
    let generation = Arc::clone(&gate.generation);
    let port = start_fake_agent_with_host_key(gate, host_key);
    let harness = Harness {
        config_path: root.join("v8project.yaml"),
        commands_log,
        user_dir,
        port,
        declared_fingerprint,
        dump_info,
        generation,
        dir,
    };
    let infobase = match channel {
        Channel::Dir => standalone_infobase(&harness),
        Channel::Sftp | Channel::SftpReadOnly => sftp_infobase(&harness),
    };
    write_config(&harness, &infobase, "");
    // Память о базе, как после её создания: тесты шлюза начинают не с первого знакомства.
    support::memory::remember_base(
        &root,
        "origin",
        support::memory::Base::Standalone {
            host: "127.0.0.1",
            port,
        },
        &[
            support::memory::Set::configuration("main", &project.join("configuration")),
            support::memory::Set::extension("Зонд", &project.join("ext")),
        ],
    );
    harness
}

fn sftp_infobase(harness: &Harness) -> String {
    format!(
        "  user: {GATE_USER}\n  password: '{password}'\n  standalone:\n    gate: 127.0.0.1:{port}\n{fingerprint}    exchange: sftp\n",
        password = AGENT_PASSWORD,
        port = harness.port,
        fingerprint = harness.declared_fingerprint.as_deref().map_or_else(
            String::new,
            |value| format!("    host-fingerprint: '{value}'\n")
        ),
    )
}

/// Объявленный отпечаток закрепляет шлюз: тот же ключ пускают, чужой — нет.
///
/// Раньше ключ хоста принимался любой, и подменивший адрес получал бы учётные данные
/// пользователя базы: их раннер отправляет сразу после рукопожатия.
#[test]
fn a_declared_fingerprint_lets_the_gate_through() {
    let harness = harness_with(Channel::Sftp, random_host_key(), |key| {
        Some(fingerprint_of(key))
    });

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_eq!(code, 0, "{payload}");
}

/// Отпечаток сверяется тем алгоритмом, каким записан.
///
/// Отпечатки разных алгоритмов не равны никогда, поэтому сверка, всегда считавшая
/// `SHA256`, читала бы объявленный `SHA512` как подменённый ключ — и объявивший его
/// не смог бы подключиться вовсе.
#[test]
fn a_declared_fingerprint_is_compared_with_its_own_algorithm() {
    let harness = harness_with(Channel::Sftp, random_host_key(), |key| {
        Some(fingerprint_with(key, russh::keys::ssh_key::HashAlg::Sha512))
    });

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_eq!(code, 0, "{payload}");
}

#[test]
fn a_gate_that_presents_another_key_is_refused_by_name() {
    // Шлюз держит свой ключ, а в конфигурации назван отпечаток другого — ровно то,
    // что увидел бы владелец при подмене адреса.
    let someone_else = fingerprint_of(&random_host_key());
    let harness = harness_with(Channel::Sftp, random_host_key(), |_| {
        Some(someone_else.clone())
    });

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_ne!(code, 0, "{payload}");
    let message = payload["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        message.contains("host key"),
        "the refusal says what was wrong: {message}"
    );
    assert!(
        message.contains(&someone_else),
        "the refusal names what was expected: {message}"
    );
}

#[test]
fn sessions_reject_a_substituted_gateway_key_before_dispatch() {
    let expected = fingerprint_of(&random_host_key());
    let key = random_host_key();
    let presented = fingerprint_of(&key);
    let harness = harness_with(Channel::Sftp, key, |_| Some(expected.clone()));

    let (code, payload) = run(&harness, &["sessions", "list"]);

    assert_ne!(code, 0, "{payload}");
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(&expected), "{payload}");
    assert!(message.contains(&presented), "{payload}");
    assert!(commands(&harness).is_empty());
}

#[test]
fn sessions_report_a_gateway_that_refuses_the_scop_subsystem() {
    // Двойник принимает пароль и знает SFTP, но отклоняет запрос SCOP.
    let harness = harness_with(Channel::Sftp, random_host_key(), |key| {
        Some(fingerprint_of(key))
    });
    let (code, payload) = run(&harness, &["sessions", "list"]);
    assert_ne!(code, 0, "{payload}");
    let message = payload["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("did not accept the SCOP subsystem"),
        "{payload}"
    );
}

fn sftp_lines(harness: &Harness) -> Vec<String> {
    commands(harness)
        .into_iter()
        .filter(|line| line.starts_with("sftp "))
        .collect()
}

#[test]
fn a_selected_agent_dump_stages_both_channels_and_replaces_only_its_output() {
    for channel in [Channel::Dir, Channel::Sftp] {
        let marks = temp_workspace();
        let started = marks.path().join("started");
        let release = marks.path().join("release");
        let harness = harness_holding(
            channel,
            random_host_key(),
            |_| None,
            None,
            Some(Hold {
                command: "config dump-config-to-files".to_owned(),
                started: started.clone(),
                release: release.clone(),
                reply: support::fake_agent::HoldReply::Normal,
            }),
            |_| {},
        );
        let project = harness.dir.path().join("project");
        let file = project.join("configuration/Configuration.xml");
        let neighbor = project.join("configuration/Neighbor.bsl");
        let changed = neighbor.clone();
        let stages = harness.dir.path().join("work/stage");
        let links = harness.user_dir.join("target");
        let edited = file.clone();
        let editor = std::thread::spawn(move || {
            let ready = support::wait_for_file(&started, std::time::Duration::from_secs(30));
            let staged = ready
                && fs::read_dir(&stages).unwrap().flatten().any(|entry| {
                    let output = entry.path().join("out");
                    output.is_dir()
                        && (channel == Channel::Sftp
                            || fs::read_dir(&links).unwrap().flatten().any(|link| {
                                link.path().canonicalize().unwrap()
                                    == output.canonicalize().unwrap()
                            }))
                });
            if staged {
                fs::write(edited, "local edit").unwrap();
                fs::write(changed, "neighbor").unwrap();
            }
            fs::write(release, "").unwrap();
            staged
        });
        let (code, payload) = run(&harness, &["pull", "main", "--object", "Catalog:Items"]);
        assert!(editor.join().unwrap(), "{payload}");
        assert_eq!(code, 0, "{payload}");
        assert_eq!(
            payload["data"]["provider"]["selected"], "agent",
            "{payload}"
        );
        assert_eq!(fs::read_to_string(file).unwrap(), "<Configuration/>\n");
        assert_eq!(fs::read_to_string(neighbor).unwrap(), "neighbor");
        assert!(commands(&harness)
            .iter()
            .any(|line| line == "list: Catalog.Items"));
        if channel == Channel::Sftp {
            assert!(sftp_lines(&harness)
                .iter()
                .any(|line| line.starts_with("sftp read target/")
                    && line.ends_with("/Configuration.xml")));
        }
    }
}

/// По SFTP выгрузка приходит к раннеру через шлюз: результат опубликован локально, на
/// стороне сервера следа нет, а каталог пользователя шлюза раннер напрямую не трогал.
#[test]
fn a_full_dump_travels_through_sftp() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = harness.dir.path().join("project").join("configuration");

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_eq!(code, 0, "{payload}\n{:?}", commands(&harness));
    assert_eq!(
        fs::read_to_string(target.join("Configuration.xml")).expect("published dump"),
        "<Configuration/>\n"
    );
    let lines = commands(&harness);
    let dumps = lines
        .iter()
        .filter(|line| line.starts_with("config dump-config-to-files"))
        .collect::<Vec<_>>();
    assert_eq!(dumps.len(), 1, "{lines:?}");
    let directory = dumps[0]
        .strip_prefix("config dump-config-to-files --dir=dump/")
        .unwrap_or_else(|| panic!("{lines:?}"));
    assert!(
        !directory.is_empty() && !directory.contains(char::is_whitespace),
        "one directory argument and no extra options: {lines:?}"
    );
    let sftp = sftp_lines(&harness);
    assert!(
        sftp.iter().any(|line| line.starts_with("sftp mkdir dump/")),
        "{sftp:?}"
    );
    assert!(
        sftp.iter().any(|line| line.starts_with("sftp read dump/") && line.ends_with("/Configuration.xml")),
        "{sftp:?}"
    );
    assert!(
        sftp.iter().any(|line| line.starts_with("sftp rmdir dump/")),
        "remote run dir is removed: {sftp:?}"
    );
    assert!(
        fs::read_dir(&harness.user_dir)
            .map(|entries| entries.count() == 0)
            .unwrap_or(true),
        "nothing is left on the server side"
    );
}

/// Сборка по SFTP: исходники уходят на сторону сервера через шлюз, список частичной
/// загрузки — тоже; после команды на сервере пусто.
#[test]
fn a_build_travels_through_sftp() {
    let harness = harness_with_channel(Channel::Sftp);

    let (code, payload) = run(&harness, &["build", "main"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["steps"][0]["mode"], "full", "{payload}");
    let sftp = sftp_lines(&harness);
    assert!(
        sftp.iter()
            .any(|line| line.starts_with("sftp write build/")
                && line.ends_with("/Configuration.xml")),
        "{sftp:?}"
    );
    assert!(
        commands(&harness)
            .iter()
            .any(|line| line.starts_with("config load-config-from-files --dir=build/")),
        "{:?}",
        commands(&harness)
    );
    assert!(
        fs::read_dir(&harness.user_dir)
            .map(|entries| entries.count() == 0)
            .unwrap_or(true),
        "nothing is left on the server side"
    );
}

#[test]
fn a_full_push_of_the_project_root_through_sftp_sends_only_dump_files() {
    let mut harness = harness_with_channel(Channel::Sftp);
    let sources = harness.dir.path().join("mixed-project");
    fs::create_dir_all(sources.join("Ext/assets/data")).expect("nested dump directory");

    fs::create_dir_all(sources.join("Ext/build/target")).expect("ignored tree");
    fs::write(sources.join("Ext/build/target/Resource.bin"), b"ignored").unwrap();
    let original = fs::read_to_string(&harness.config_path).expect("stand config");
    let sets = "    path: project/configuration\n  - name: Зонд\n    type: EXTENSION\n    path: project/ext\n";
    assert!(
        original.contains(sets),
        "fixture must declare its two default sets"
    );
    harness.config_path = sources.join("v8project.yaml");
    fs::write(
        &harness.config_path,
        original.replace(sets, "    path: .\n"),
    )
    .expect("root set");
    fs::write(sources.join("v8project.local.yaml"), "{}\n").expect("local project file");
    fs::write(sources.join(".gitignore"), "# project-only\n").expect("gitignore");
    fs::write(sources.join("keep-local.txt"), b"project-only").expect("project note");
    fs::write(sources.join("Configuration.xml"), b"<Configuration/>").expect("root descriptor");
    fs::write(
        sources.join("Ext/ManagedApplicationModule.bsl"),
        b"// module",
    )
    .expect("module");
    fs::write(sources.join("Ext/assets/Template.txt"), b"template").expect("nested text resource");
    fs::write(sources.join("Ext/assets/data/Resource.bin"), b"binary").expect("nested binary");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("Template.txt", sources.join("Ext/assets/Linked.txt"))
            .expect("nested source link");
        std::os::unix::fs::symlink(
            "../../v8project.local.yaml",
            sources.join("Ext/assets/LocalAlias.txt"),
        )
        .expect("link to a project file");
    }

    let (code, payload) = run(&harness, &["push", "main", "--force"]);

    assert_eq!(code, 0, "{payload}\n{:?}", commands(&harness));
    assert_eq!(payload["data"]["steps"][0]["mode"], "full", "{payload}");
    let writes = sftp_lines(&harness);
    let mut sent = writes
        .iter()
        .filter_map(|line| line.strip_prefix("sftp write build/"))
        .map(|line| line.split_once("/00-main/").expect(line).1)
        .collect::<Vec<_>>();
    sent.sort_unstable();

    let expected = [
        "Configuration.xml",
        "Ext/ManagedApplicationModule.bsl",
        "Ext/assets/Template.txt",
        "Ext/assets/data/Resource.bin",
    ];
    assert_eq!(sent, expected, "{writes:?}");
}

/// Частичная сборка по SFTP не возит набор целиком: на сервер уходят корневые описатели,
/// изменённые файлы и список — и ничего больше.
#[test]
fn a_partial_build_through_sftp_ships_only_the_changed_files() {
    let harness = harness_with_channel(Channel::Sftp);
    let (code, payload) = run(&harness, &["build", "main"]);
    assert_eq!(code, 0, "{payload}");
    let seen_before = commands(&harness).len();
    fs::write(
        harness
            .dir
            .path()
            .join("project/configuration/Catalogs/Items.xml"),
        "<Catalog changed='1'/>",
    )
    .expect("change");

    let (code, payload) = run(&harness, &["build", "main"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["steps"][0]["mode"]["partial"]["file_count"], 1,
        "{payload}"
    );
    let writes: Vec<String> = commands(&harness)
        .into_iter()
        .skip(seen_before)
        .filter(|line| line.starts_with("sftp write "))
        .map(|line| line.rsplit('/').next().unwrap_or_default().to_owned())
        .collect();
    let mut expected = vec![
        "Configuration.xml".to_owned(),
        "Items.xml".to_owned(),
        "00-main.list.txt".to_owned(),
    ];
    let mut actual = writes.clone();
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected, "{writes:?}");
}

#[test]
fn a_partial_root_load_through_sftp_stages_dependencies_outside_the_load_list() {
    let harness = harness_with_channel(Channel::Sftp);
    let sources = harness.dir.path().join("project/configuration");
    let root = sources.join("Configuration.xml");
    let module = sources.join("Catalogs/Items/Ext/ObjectModule.bsl");
    fs::create_dir_all(module.parent().expect("module directory")).expect("module directory");
    fs::write(module, "Procedure Test() Export\nEndProcedure").expect("unchanged payload");
    fs::write(sources.join("unrelated.txt"), "not for the partial upload").expect("unrelated");
    fs::write(
        &root,
        "<MetaDataObject><Configuration><ChildObjects/></Configuration></MetaDataObject>",
    )
    .expect("configuration without the object");
    let (code, payload) = run(&harness, &["push", "main", "--force"]);
    assert_eq!(code, 0, "{payload}");
    let seen_before = commands(&harness).len();
    fs::write(
        root,
        "<MetaDataObject><Configuration><ChildObjects><Catalog>Items</Catalog></ChildObjects></Configuration></MetaDataObject>",
    )
    .expect("restore the declaration without editing object files");

    let (code, payload) = run(&harness, &["push", "main"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["steps"][0]["mode"]["partial"]["file_count"], 1,
        "{payload}"
    );
    let commands: Vec<_> = commands(&harness).into_iter().skip(seen_before).collect();
    let mut uploaded: Vec<_> = commands
        .iter()
        .filter(|line| line.starts_with("sftp write "))
        .filter_map(|line| line.rsplit('/').next())
        .collect();
    uploaded.sort_unstable();
    assert_eq!(
        uploaded,
        [
            "00-main.list.txt",
            "Configuration.xml",
            "Items.xml",
            "ObjectModule.bsl"
        ],
        "{commands:?}"
    );
    let lists: Vec<_> = commands
        .iter()
        .filter(|line| line.starts_with("list: "))
        .collect();
    assert_eq!(lists, ["list: Configuration.xml"], "{commands:?}");
}

/// По SFTP изменённый модуль общего модуля едет с описанием владельца: в список и в
/// передаваемые файлы возвращается `CommonModules/X.xml`
/// (`INV.USE-CASES.A-CHANGED-MODULE-LOADS-WITHOUT-ITS-DESCRIPTION`).
#[test]
fn a_changed_module_through_sftp_takes_its_description_back() {
    let harness = harness_with_channel(Channel::Sftp);
    let sources = harness.dir.path().join("project/configuration");
    let module = sources.join("CommonModules/X/Ext/Module.bsl");
    fs::create_dir_all(module.parent().expect("module directory")).expect("module directory");
    fs::write(sources.join("CommonModules/X.xml"), "<CommonModule/>").expect("descriptor");
    fs::write(
        &module,
        "Procedure A() Export
EndProcedure",
    )
    .expect("module");
    let (code, payload) = run(&harness, &["push", "main", "--force"]);
    assert_eq!(code, 0, "{payload}");
    let seen_before = commands(&harness).len();
    fs::write(
        &module,
        "Procedure B() Export
EndProcedure",
    )
    .expect("change the module");

    let (code, payload) = run(&harness, &["push", "main"]);

    assert_eq!(code, 0, "{payload}");
    let commands: Vec<_> = commands(&harness).into_iter().skip(seen_before).collect();
    let writes: Vec<_> = commands
        .iter()
        .filter(|line| line.starts_with("sftp write "))
        .collect();
    for file in ["/CommonModules/X.xml", "/CommonModules/X/Ext/Module.bsl"] {
        assert!(
            writes.iter().any(|line| line.ends_with(file)),
            "{file} is shipped: {commands:?}"
        );
    }
    // Строка `list:` — записи списка через `;`, с разделителем пути платформы.
    let mut listed: Vec<_> = commands
        .iter()
        .filter_map(|line| line.strip_prefix("list: "))
        .flat_map(|list| list.split(';'))
        .map(|entry| entry.replace('\\', "/"))
        .collect();
    listed.sort_unstable();
    assert_eq!(
        listed,
        ["CommonModules/X.xml", "CommonModules/X/Ext/Module.bsl"],
        "{commands:?}"
    );
}

/// Копия описи раннера, как её оставляет удачная выгрузка: первая выгрузка набора без копии
/// идёт полной поверх каталога и делает опись двойника `description` копией раннера (#646).
/// Каталог фиксируется, а база сдвигается, чтобы следующую выгрузку не пропустить по поколению.
fn record_the_runner_copy(harness: &Harness, description: &str) {
    *harness.dump_info.lock().expect("dump info") = Some(description.to_owned());
    let project = harness.dir.path().join("project");
    support::commit_sources(&project);
    let (code, payload) = run(harness, &["dump"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["mode"], "FULL", "{payload}");
    support::commit_sources(&project);
    harness.generation.fetch_add(1, Ordering::SeqCst);
}

/// Инкрементальная выгрузка по SFTP не возит цель целиком: на сервер уходит только
/// опись выгрузки из памяти раннера, обратно приходят изменённые файлы — в стадию раннера, и
/// оттуда поверх локальной цели; опись в каталог набора не попадает.
#[test]
fn an_incremental_dump_through_sftp_sends_only_the_dump_info() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = harness.dir.path().join("project").join("configuration");
    fs::write(target.join("Untouched.xml"), "<Keep/>").expect("untouched");
    record_the_runner_copy(&harness, "<ConfigDumpInfo version=\"2.17\"/>");
    let before = sftp_lines(&harness).len();

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    let sftp: Vec<String> = sftp_lines(&harness).into_iter().skip(before).collect();
    let writes: Vec<&String> = sftp
        .iter()
        .filter(|line| line.starts_with("sftp write "))
        .collect();
    assert_eq!(writes.len(), 1, "{sftp:?}");
    assert!(writes[0].ends_with("/ConfigDumpInfo.xml"), "{sftp:?}");
    assert!(
        commands(&harness).iter().any(|line| line
            .starts_with("config dump-config-to-files --dir=target/")
            && line.ends_with("--update")),
        "{:?}",
        commands(&harness)
    );
    assert!(
        target.join("updated.txt").is_file(),
        "changed files merged into the target"
    );
    assert!(
        target.join("Untouched.xml").is_file(),
        "files the server did not touch stay"
    );
    assert!(
        !target.join("ConfigDumpInfo.xml").exists(),
        "the description stays in the runner's memory"
    );
}

/// Опись выгрузки с элементами `names`, как её пишет платформа.
fn dump_info(names: &[&str]) -> String {
    let elements = names
        .iter()
        .map(|name| format!("\t\t<Metadata name=\"{name}\" id=\"{name}\"/>\n"))
        .collect::<String>();
    format!(
        "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ConfigDumpInfo xmlns=\"http://v8.1c.ru/8.3/xcf/dumpinfo\" format=\"Hierarchical\" version=\"2.17\">\n\t<ConfigVersions>\n{elements}\t</ConfigVersions>\n</ConfigDumpInfo>\n"
    )
}

/// Каталог набора с файлами `files` и копией раннера `before`, зафиксированный в гите;
/// следующая выгрузка двойника напишет опись `after`.
fn sftp_target(harness: &Harness, before: &str, after: &[&str], files: &[&str]) -> PathBuf {
    let target = harness.dir.path().join("project").join("configuration");
    for file in files {
        let path = target.join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(&path, file).expect("file");
    }
    record_the_runner_copy(harness, before);
    *harness.dump_info.lock().expect("dump info") = Some(dump_info(after));
    target
}

/// Точка входа по SFTP удалений не возвращает: файлы объекта и формы, которых нет в новой
/// описи, раннер удаляет сам, а файлы элементов, что остались, не трогает
/// (`INV.USE-CASES.THE-DUMP-MODE-IS-FORECAST-IN-THE-SAME-COMMAND`).
#[test]
fn an_sftp_dump_removes_the_files_of_removed_elements() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = sftp_target(
        &harness,
        &dump_info(&[
            "Catalog.Items",
            "Catalog.Items.Form.Kept",
            "Catalog.Items.Form.Old",
            "Catalog.Gone",
        ]),
        &["Catalog.Items", "Catalog.Items.Form.Kept"],
        &[
            "Catalogs/Items/Forms/Kept.xml",
            "Catalogs/Items/Forms/Old.xml",
            "Catalogs/Items/Forms/Old/Ext/Form.xml",
            "Catalogs/Gone.xml",
            "Catalogs/Gone/Ext/ObjectModule.bsl",
        ],
    );

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    for gone in [
        "Catalogs/Items/Forms/Old.xml",
        "Catalogs/Items/Forms/Old",
        "Catalogs/Gone.xml",
        "Catalogs/Gone",
    ] {
        assert!(!target.join(gone).exists(), "{gone} stays: {payload}");
    }
    for kept in [
        "Configuration.xml",
        "Catalogs/Items.xml",
        "Catalogs/Items/Forms/Kept.xml",
    ] {
        assert!(target.join(kept).is_file(), "{kept} is gone: {payload}");
    }
    // Описи файлов, которых выгрузка не трогала, остались прежними: режим по изменившемуся.
    assert_eq!(payload["data"]["mode"], "INCREMENTAL", "{payload}");
}

/// Модуль, удалённый у оставшегося объекта, уходит из каталога: опись больше не называет часть
/// `Catalog.Items.ObjectModule`, а сам объект остаётся (#646; так делала выгрузка `-update`
/// поверх дерева).
#[test]
fn a_dump_removes_the_file_of_a_dropped_part_and_keeps_the_object() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = sftp_target(
        &harness,
        &dump_info(&["Catalog.Items", "Catalog.Items.ObjectModule"]),
        &["Catalog.Items"],
        &["Catalogs/Items.xml", "Catalogs/Items/Ext/ObjectModule.bsl"],
    );

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    assert!(
        !target.join("Catalogs/Items/Ext/ObjectModule.bsl").exists(),
        "{payload}"
    );
    assert!(target.join("Catalogs/Items.xml").is_file(), "{payload}");
}

/// Посторонний файл в каталоге оставшегося объекта, файл вида, которого раннер не знает, и
/// элемент, которого не было в прежней описи, удаление не трогает.
#[test]
fn an_sftp_dump_keeps_stray_files() {
    let harness = harness_with_channel(Channel::Sftp);
    let names = ["Catalog.Items", "Catalog.Items.Form.Dropped"];
    let files = [
        "Catalogs/Items/Stray.txt",
        "Catalogs/Items/Forms/Dropped.xml",
        "Catalogs/Items/Forms/Never.xml",
        "Unknowns/Thing.xml",
        "Notes.txt",
    ];
    let target = sftp_target(&harness, &dump_info(&names), &["Catalog.Items"], &files);

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    assert!(
        !target.join("Catalogs/Items/Forms/Dropped.xml").exists(),
        "the form dropped from the description is removed: {payload}"
    );
    for kept in files.iter().filter(|file| !file.ends_with("Dropped.xml")) {
        assert!(target.join(kept).is_file(), "{kept} is gone: {payload}");
    }
}

/// Элемент, переименованный только регистром букв, не пропал: на файловой системе без учёта
/// регистра его файлы лежат под прежним написанием, и удаление их не трогает.
#[test]
fn an_sftp_dump_keeps_an_element_renamed_by_letter_case() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = sftp_target(
        &harness,
        &dump_info(&["Catalog.Товары", "Catalog.Товары.Form.ФормаЭлемента"]),
        &["Catalog.ТОВАРЫ", "Catalog.ТОВАРЫ.Form.ФОРМАЭЛЕМЕНТА"],
        &[
            "Catalogs/Товары.xml",
            "Catalogs/Товары/Forms/ФормаЭлемента.xml",
        ],
    );

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    for kept in [
        "Catalogs/Товары.xml",
        "Catalogs/Товары/Forms/ФормаЭлемента.xml",
    ] {
        assert!(target.join(kept).is_file(), "{kept} is gone: {payload}");
    }
}

/// Новая опись без элементов при непустой прежней базу не описывает: удаления не переносятся.
#[test]
fn an_sftp_dump_with_an_empty_new_description_deletes_nothing() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = sftp_target(
        &harness,
        &dump_info(&["Catalog.Items", "Catalog.Gone"]),
        &[],
        &["Catalogs/Gone.xml"],
    );

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    assert!(target.join("Catalogs/Gone.xml").is_file(), "{payload}");
}

/// Новую опись разобрать нельзя — удаления не переносятся.
#[test]
fn an_sftp_dump_with_an_unreadable_new_description_deletes_nothing() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = sftp_target(
        &harness,
        &dump_info(&["Catalog.Items", "Catalog.Gone"]),
        &[],
        &["Catalogs/Gone.xml"],
    );
    *harness.dump_info.lock().expect("dump info") = Some(
        "<ConfigDumpInfo version=\"2.17\"><Metadata name=\"Catalog.Items\"></ConfigDumpInfo>"
            .to_owned(),
    );

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    assert!(target.join("Catalogs/Gone.xml").is_file(), "{payload}");
}

/// Файлы, которые раннер удалил за выгрузкой по SFTP, память забывает: следующая отправка
/// без правок человека ничего не грузит
/// (`INV.USE-CASES.A-PULL-BY-CHANGES-RECORDS-WHAT-IT-WROTE`).
#[test]
fn the_memory_forgets_the_files_an_sftp_dump_removed() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = sftp_target(
        &harness,
        &dump_info(&["Catalog.Items", "Catalog.Gone"]),
        &["Catalog.Items"],
        &["Catalogs/Gone.xml", "Catalogs/Gone/Ext/ObjectModule.bsl"],
    );
    // Полная загрузка кладёт в базу всё дерево, `Catalog.Gone` с ним: свежая опись после неё
    // его ещё называет (#646).
    *harness.dump_info.lock().expect("dump info") =
        Some(dump_info(&["Catalog.Items", "Catalog.Gone"]));
    let (code, payload) = run(&harness, &["push", "main", "--force"]);
    assert_eq!(code, 0, "{payload}");
    // Потом `Catalog.Gone` удалили в базе: выгрузку по поколению не пропустить.
    *harness.dump_info.lock().expect("dump info") = Some(dump_info(&["Catalog.Items"]));
    harness.generation.fetch_add(1, Ordering::SeqCst);

    let (code, payload) = run(&harness, &["dump"]);
    assert_eq!(code, 0, "{payload}");
    assert!(!target.join("Catalogs/Gone.xml").exists(), "{payload}");
    let project = harness.dir.path().join("project");
    support::commit_sources(&project);

    let (code, payload) = run(&harness, &["push", "main"]);

    assert_eq!(code, 0, "{payload}");
    let steps = payload["data"]["steps"].as_array().expect("push steps");
    assert!(
        !steps.is_empty() && steps.iter().all(|step| step["mode"] == "skipped"),
        "{payload}"
    );
}

/// Прежнюю опись разобрать нельзя — удаления не переносятся: по ней не сказать, что пропало.
#[test]
fn an_sftp_dump_without_a_readable_prior_description_deletes_nothing() {
    let harness = harness_with_channel(Channel::Sftp);
    let target = sftp_target(
        &harness,
        "<ConfigDumpInfo version=\"2.17\"><Metadata name=\"Catalog.Gone\"></ConfigDumpInfo>",
        &[],
        &["Catalogs/Gone.xml"],
    );

    let (code, payload) = run(&harness, &["dump"]);

    assert_eq!(code, 0, "{payload}");
    assert!(
        commands(&harness).iter().any(|line| line
            .starts_with("config dump-config-to-files --dir=target/")
            && line.ends_with("--update")),
        "{:?}",
        commands(&harness)
    );
    assert!(target.join("Catalogs/Gone.xml").is_file(), "{payload}");
}

/// Шлюз, чей SFTP не принимает запись (живой `ibsrv` 8.3.27): сборка отказывает
/// типизированно, назвав канал, а не падает где-то посередине.
#[test]
fn a_read_only_sftp_gate_refuses_uploads() {
    let harness = harness_with_channel(Channel::SftpReadOnly);

    let (code, payload) = run(&harness, &["build", "main"]);
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "platform", "{payload}");
    assert!(
        error_message(&payload).contains("sftp exchange"),
        "{payload}"
    );
    assert!(
        !payload
            .to_string()
            .contains("is not recorded after the failed load"),
        "{payload}"
    );
    assert!(
        !commands(&harness)
            .iter()
            .any(|line| line.starts_with("config load-config-from-files")),
        "nothing is loaded when the sources could not be delivered: {:?}",
        commands(&harness)
    );
}

fn run(harness: &Harness, arguments: &[&str]) -> (i32, Value) {
    let output = v8_runner_command()
        .args([
            "--config",
            &harness.config_path.display().to_string(),
            "--json-message",
        ])
        .args(arguments)
        .output()
        .expect("run command");
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "`{}` printed no json envelope: {error}\nstdout: {}\nstderr: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code().unwrap_or(-1), payload)
}

fn commands(harness: &Harness) -> Vec<String> {
    read_or_empty(&harness.commands_log)
        .lines()
        .map(str::to_owned)
        .collect()
}

fn error_message(payload: &Value) -> String {
    payload["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// Пути в командах шлюза относительны его каталога пользователя, а не `workPath`;
/// результат читается из объявленного канала. Платформы на машине раннера нет вовсе,
/// и никто её не ищет: шлюз держит сам сервер.
#[test]
fn gate_commands_carry_target_side_relative_paths() {
    let harness = harness();
    let target = harness.dir.path().join("project").join("configuration");

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert_eq!(
        fs::read_to_string(target.join("Configuration.xml")).expect("published dump"),
        "<Configuration/>\n",
        "dump published from the declared dir"
    );
    let lines = commands(&harness);
    assert_eq!(
        lines.first().map(String::as_str),
        Some("options set --show-prompt=no --output-format=json"),
        "{lines:?}"
    );
    assert_eq!(
        lines.get(1).map(String::as_str),
        Some("options set --notify-progress=yes"),
        "{lines:?}"
    );
    assert_eq!(
        lines.get(2).map(String::as_str),
        Some("common connect-ib"),
        "{lines:?}"
    );
    let dump = lines
        .iter()
        .find(|line| line.starts_with("config dump-config-to-files"))
        .unwrap_or_else(|| panic!("{lines:?}"));
    let dir = dump
        .split_whitespace()
        .find_map(|word| word.strip_prefix("--dir="))
        .expect("--dir");
    assert!(
        !Path::new(dir).is_absolute() && !dir.contains("work"),
        "target-side path must be relative to the gate user dir: {dump}"
    );
    let work_path = harness.dir.path().join("work").display().to_string();
    assert!(
        lines.iter().all(|line| !line.contains(&work_path)),
        "no command may carry the runner's workPath: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line == "common shutdown"),
        "a server the runner did not start is never shut down: {lines:?}"
    );
    // Журнал, который называет ответ, — журнал сессии на машине раннера, а не на стороне цели.
    let log = payload["data"]["platform_log_path"]
        .as_str()
        .unwrap_or_else(|| panic!("{payload}"));
    assert!(
        Path::new(log).starts_with(harness.dir.path().join("work")) && Path::new(log).is_file(),
        "{payload}"
    );
}

/// Сборка через шлюз: исходники выставляются в каталог пользователя шлюза, загрузка и
/// обновление базы — одна сессия.
#[test]
fn build_through_the_gate_loads_from_the_declared_dir() {
    let harness = harness();

    let (code, payload) = run(&harness, &["build", "main"]);

    assert_eq!(code, 0, "{payload}");
    assert_eq!(payload["data"]["steps"][0]["mode"], "full", "{payload}");
    let lines = commands(&harness);
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("config load-config-from-files --dir=build/")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"config update-db-cfg --dynamic-disable".to_owned()),
        "{lines:?}"
    );
}

/// `download` через шлюз автономного сервера отдаёт основную конфигурацию: шлюзу уходит
/// одна команда `config dump-cfg` с путём на стороне цели и без `--extension`, ответ
/// называет предметом основную конфигурацию, а пакет — то, что выгрузил шлюз.
#[test]
fn a_download_through_the_gate_exports_the_main_configuration() {
    let harness = harness();
    let output = harness.dir.path().join("dist").join("main.cf");

    let (code, payload) = run(
        &harness,
        &[
            "download",
            "main",
            "--output",
            &output.display().to_string(),
        ],
    );

    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert_eq!(payload["data"]["subject"]["kind"], "main", "{payload}");
    assert_eq!(payload["data"]["state"], "working", "{payload}");
    assert_eq!(payload["data"]["artifact_kind"], "cf", "{payload}");
    assert_eq!(payload["data"]["published"], true, "{payload}");
    assert_eq!(fs::read_to_string(&output).expect("package"), "CF:main");
    let lines = commands(&harness);
    let exports = lines
        .iter()
        .filter(|line| line.starts_with("config dump-cfg"))
        .collect::<Vec<_>>();
    assert_eq!(exports.len(), 1, "{lines:?}");
    let file = exports[0]
        .strip_prefix("config dump-cfg --file=")
        .unwrap_or_else(|| panic!("{lines:?}"));
    assert!(
        file.starts_with("export/")
            && file.ends_with("/main.cf")
            && !file.contains(char::is_whitespace),
        "a target-side path of the main configuration package: {lines:?}"
    );
}

/// `download --state db` шлюзу не адресуется: конфигурацию базы данных выгружают
/// Конфигуратор и `ibcmd`, а автономному серверу без строки прямого шлюза в цепочке
/// `download` остаётся только агент. Отказ приходит до сессии и называет оба выхода:
/// объявить прямой шлюз или выгрузить рабочую конфигурацию.
#[test]
fn a_download_of_the_database_configuration_is_refused_before_the_gate() {
    let harness = harness();
    let output = harness.dir.path().join("dist").join("main.cf");

    for extra in [&[][..], &["--dry-run"][..]] {
        let mut arguments = vec![
            "download".to_owned(),
            "main".to_owned(),
            "--state".to_owned(),
            "db".to_owned(),
            "--output".to_owned(),
            output.display().to_string(),
        ];
        arguments.extend(extra.iter().map(|argument| (*argument).to_owned()));
        let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();

        let (code, payload) = run(&harness, &arguments);

        assert_ne!(code, 0, "{extra:?}: {payload}");
        assert_eq!(
            payload["error"]["code"], "capability_unavailable",
            "{payload}"
        );
        assert_eq!(
            error_message(&payload),
            "download --state db takes the database configuration, which only designer or ibcmd exports: agent has no command for it; a standalone target as declared serves download only through the agent: designer reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>, or omit --state db to export the working configuration",
            "{payload}"
        );
        assert_eq!(payload["data"]["provider"]["selected"], Value::Null);
        assert_eq!(
            payload["data"]["provider"]["skipped"],
            serde_json::json!([{"provider": "agent", "reason": "agent has no command for the database configuration that download --state db takes"}]),
            "{payload}"
        );
        assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
        assert!(!output.exists());
    }
}

/// Квитанция шлюза автономного сервера называет адрес шлюза. Ни логина шлюза, ни
/// пароля в адресе нет: он печатается из хоста и порта, а не из записи с учётными данными.
#[test]
fn a_gate_session_is_named_in_the_receipt() {
    let harness = harness();

    let (code, payload) = run(&harness, &["build", "main"]);

    assert_eq!(code, 0, "{payload}");
    let receipt = &payload["data"]["provider"];
    assert_eq!(
        receipt["endpoint"],
        serde_json::json!({"mode": "gate", "address": format!("127.0.0.1:{}", harness.port)}),
        "{payload}"
    );
    let shown = receipt.to_string();
    assert!(
        !shown.contains(AGENT_PASSWORD) && !shown.contains(&format!("{GATE_USER}@")),
        "the receipt carries no credentials: {receipt}"
    );
}

/// Состав расширений идёт сессией шлюза, а `make` шлюза не касается: пакет он собирает из
/// исходников во временной базе раннера, а не в базе сервера (#364).
#[test]
fn extensions_go_through_the_gate_and_make_never_does() {
    let harness = harness();
    let output = harness.dir.path().join("dist").join("release.cf");

    let _ = run(
        &harness,
        &[
            "artifacts",
            "main",
            "--output",
            &output.display().to_string(),
        ],
    );
    assert!(
        commands(&harness).is_empty(),
        "make opened the gate: {:?}",
        commands(&harness)
    );

    let (code, payload) = run(&harness, &["extensions", "list"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["extensions"][0]["name"], "Зонд",
        "{payload}"
    );

    // Превью свойств называет шлюз: строки подключения у автономного сервера нет.
    let (code, payload) = run(&harness, &["extensions", "--dry-run"]);
    assert_eq!(code, 0, "{payload}");
    let message = payload["data"]["steps"][0]["message"]
        .as_str()
        .expect("step message");
    assert!(message.contains("standalone server at"), "{message}");
}

fn synonym_gate(channel: Channel, languages: &[&'static str], hold: Option<Hold>) -> Harness {
    harness_holding(
        channel,
        random_host_key(),
        |_| None,
        None,
        hold,
        |gate| {
            gate.languages = languages.to_vec();
            gate.gate_language_dump = true;
            gate.extensions.lock().expect("extensions")[0].name = "Расширение".to_owned();
        },
    )
}

fn create_extension(harness: &Harness, synonym: Option<&str>) -> (i32, Value) {
    let mut args = vec![
        "extensions",
        "create",
        "--name",
        "Проба",
        "--name-prefix",
        "Пр_",
    ];
    if let Some(synonym) = synonym {
        args.extend(["--synonym", synonym]);
    }
    run(harness, &args)
}

#[test]
fn gate_create_reads_languages_before_its_only_mutation() {
    for (channel, language, synonym, value) in [
        (Channel::Sftp, "ru", None, "Проба"),
        (Channel::Dir, "ru", Some("Моя проба"), "Моя проба"),
        (Channel::SftpReadOnly, "en", None, "Проба"),
    ] {
        let harness = synonym_gate(channel, &[language], None);
        let (code, payload) = create_extension(&harness, synonym);
        assert_eq!(code, 0, "{payload}");
        let lines = commands(&harness);
        let relevant: Vec<_> = lines
            .iter()
            .filter(|line| line.starts_with("common ") || line.starts_with("config "))
            .map(String::as_str)
            .collect();
        let dump_count = if channel == Channel::SftpReadOnly {
            1
        } else {
            2
        };
        assert_eq!(relevant.len(), dump_count + 3, "{relevant:?}");
        assert_eq!(relevant[0], "common connect-ib");
        assert!(relevant[1..=dump_count]
            .iter()
            .all(|line| line.starts_with("config dump-config-to-files")));
        let expected = format!("{language}='{value}'");
        let create = relevant[dump_count + 1];
        assert!(
            create.starts_with("config extensions create --extension=Проба "),
            "{create}"
        );
        assert!(create.contains(&expected), "{create}");
        assert_eq!(relevant[dump_count + 2], "common disconnect-ib");
        assert!(fs::read_dir(&harness.user_dir)
            .expect("exchange")
            .next()
            .is_none());

        let (code, payload) = run(&harness, &["extensions", "info", "--name", "Проба"]);
        assert_eq!(code, 0, "{payload}");
    }
}

#[test]
fn gate_refuses_an_absent_named_language_without_changing_inventory() {
    let harness = synonym_gate(Channel::Sftp, &["ru"], None);
    let (code, before) = run(&harness, &["extensions", "list"]);
    assert_eq!(code, 0, "{before}");
    for synonym in ["en='Absent'", "ru='Точка; ''кавычка'''; en = 'Absent'"] {
        let (code, payload) = create_extension(&harness, Some(synonym));
        assert_ne!(code, 0, "{payload}");
        assert!(error_message(&payload).contains("'en'"), "{payload}");
    }
    let (code, after) = run(&harness, &["extensions", "list"]);
    assert_eq!(code, 0, "{after}");
    assert_eq!(before["data"]["extensions"], after["data"]["extensions"]);
    assert!(!commands(&harness).iter().any(|line| {
        line.starts_with("config extensions create") || line.starts_with("config extensions delete")
    }));
}

#[test]
fn a_gate_create_argument_cannot_start_another_shell_command() {
    let harness = synonym_gate(Channel::Dir, &["ru"], None);
    let (code, payload) = create_extension(
        &harness,
        Some("ru='first line\nconfig extensions delete --extension=Расширение\nlast line'"),
    );
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["code"], "invalid_argument", "{payload}");
    assert!(!commands(&harness).iter().any(|line| {
        line.starts_with("config extensions create") || line.starts_with("config extensions delete")
    }));
}

#[test]
fn gate_create_refuses_unreadable_language_metadata() {
    let harness = harness();
    let (code, payload) = create_extension(&harness, Some("ru='Текст'"));
    assert_ne!(code, 0, "{payload}");
    assert!(
        error_message(&payload).contains("Configuration.xml"),
        "{payload}"
    );
    assert!(!commands(&harness)
        .iter()
        .any(|line| line.starts_with("config extensions create")));
    assert!(fs::read_dir(&harness.user_dir)
        .expect("exchange")
        .next()
        .is_none());
}

#[test]
fn gate_create_does_not_export_or_mutate_after_losing_sftp() {
    let harness = harness_holding(
        Channel::Sftp,
        random_host_key(),
        |_| None,
        None,
        None,
        |gate| gate.refuse_sftp = true,
    );
    let (code, payload) = create_extension(&harness, None);
    assert_eq!(code, 4, "{payload}");
    assert!(
        error_message(&payload).contains("sftp exchange"),
        "{payload}"
    );
    assert!(!commands(&harness)
        .iter()
        .any(|line| line.starts_with("config ")));
}

#[test]
fn gate_forwards_a_supported_named_synonym_once_even_if_creation_fails() {
    let marks = temp_workspace();
    let release = marks.path().join("release");
    fs::write(&release, "").expect("release the create immediately");
    let harness = synonym_gate(
        Channel::Dir,
        &["ru", "en"],
        Some(Hold {
            command: "config extensions create".to_owned(),
            started: marks.path().join("started"),
            release,
            reply: support::fake_agent::HoldReply::JsonMessages(
                r#"[{"message":"Отказ платформы","type":"error"}]"#,
            ),
        }),
    );
    let synonym = r#"ru ='Точка; ''кавычка'''; en = 'abc\xyz \"Example"'; "#;
    let (code, payload) = create_extension(&harness, Some(synonym));
    assert_eq!(code, 4, "{payload}");
    assert_eq!(payload["error"]["code"], "platform_failure", "{payload}");
    let message = error_message(&payload);
    assert!(message.contains("UnknownError"), "{payload}");
    assert!(message.contains("Отказ платформы"), "{payload}");
    assert!(message.contains("extensions list"), "{payload}");
    let lines = commands(&harness);
    let mutations: Vec<_> = lines
        .iter()
        .filter(|line| {
            line.starts_with("config extensions create")
                || line.starts_with("config extensions delete")
        })
        .collect();
    assert_eq!(
        mutations,
        [
            r#"config extensions create --extension=Проба --name-prefix=Пр_ --synonym="ru ='Точка; ''кавычка'''; en = 'abc\xyz \\\"Example\"'; ""#
        ]
    );
}

#[cfg(unix)]
#[test]
fn cancellation_during_gate_language_export_prevents_creation() {
    let marks = temp_workspace();
    let started = marks.path().join("started");
    let release = marks.path().join("release");
    let harness = synonym_gate(
        Channel::Dir,
        &["ru"],
        Some(Hold {
            command: "config dump-config-to-files".to_owned(),
            started: started.clone(),
            release: release.clone(),
            reply: support::fake_agent::HoldReply::Normal,
        }),
    );
    let mut runner = v8_runner_command();
    runner.args([
        "--config",
        harness.config_path.to_str().expect("config path"),
        "--json-message",
        "extensions",
        "create",
        "--name",
        "Проба",
        "--name-prefix",
        "Пр_",
    ]);
    let (code, payload) = support::interrupt_at_hold_waiting_for_any(
        runner,
        &marks.path().join("actions.log"),
        &started,
        &release,
        &[WAITING_FOR_EXTERNAL_AGENT, support::AGENT_COMMAND_ABANDONED],
    );
    assert_eq!(code, 4, "{payload}");
    assert_eq!(payload["error"]["code"], "cancelled", "{payload}");
    assert!(!commands(&harness)
        .iter()
        .any(|line| line.starts_with("config extensions create")));
}

/// Без объявленного канала обмена шлюз не вызывается: отказ до сессии называет ключ.
#[test]
fn a_standalone_server_without_a_declared_channel_is_refused_before_any_session() {
    let harness = harness();
    write_config(
        &harness,
        &format!(
            "  user: {GATE_USER}\n  password: '{password}'\n  standalone:\n    gate: 127.0.0.1:{port}\n",
            password = AGENT_PASSWORD,
            port = harness.port
        ),
        "",
    );

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert!(
        error_message(&payload).contains("infobase.standalone.exchange"),
        "{payload}"
    );
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
}

/// Явно назначенный агент требует канал обмена и при наличии прямого шлюза.
/// Отказ называет ключ до открытия сессии.
#[test]
fn an_agent_chosen_next_to_the_direct_gate_without_a_channel_is_refused_before_any_session() {
    let harness = harness();
    write_config(
        &harness,
        &format!(
            "  connection: 'Srvr=127.0.0.1:1541;Ref=demo'\n  user: {GATE_USER}\n  password: '{password}'\n  standalone:\n    gate: 127.0.0.1:{port}\n",
            password = AGENT_PASSWORD,
            port = harness.port
        ),
        "providers:\n  pull: agent\n",
    );

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert!(
        error_message(&payload).contains("infobase.standalone.exchange")
            && !error_message(&payload).contains("infobase.connection"),
        "the string is declared already, only the channel is missing: {payload}"
    );
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
}

/// Рабочий каталог раннера не назначается на сторону цели: `workPath` внутри
/// каталога обмена — отказ валидации.
#[test]
fn a_work_path_on_the_target_side_is_refused() {
    let harness = harness();
    let infobase = standalone_infobase(&harness);
    let yaml = fs::read_to_string(&harness.config_path).expect("config");
    let inside_target = harness.user_dir.join("work");
    fs::write(
        &harness.config_path,
        yaml.replace(
            &format!("workPath: {}", harness.dir.path().join("work").display()),
            &format!("workPath: {}", inside_target.display()),
        ),
    )
    .expect("config");
    let _ = infobase;

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert!(
        error_message(&payload).contains("workPath stays on the runner's side"),
        "{payload}"
    );
}

/// Ключи запуска агента к автономному серверу не относятся: его никто не поднимает;
/// отказ называет ключи и причину.
#[test]
fn launch_keys_do_not_apply_to_a_standalone_server() {
    let harness = harness();
    let infobase = standalone_infobase(&harness);
    write_config(
        &harness,
        &infobase,
        "tools:\n  designer_agent:\n    port: 1543\n",
    );

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    let message = error_message(&payload);
    assert!(
        message.contains("tools.designer_agent.port")
            && message.contains("never started by the runner"),
        "{payload}"
    );
    assert!(commands(&harness).is_empty());
}

/// Агент обслуживает выгрузку первым и не получает адрес соседнего прямого шлюза.
#[test]
fn a_direct_gate_address_next_to_the_ssh_gate_keeps_the_agent_first() {
    let harness = harness();
    let infobase = format!(
        "  connection: 'Srvr=127.0.0.1:1541;Ref=demo'\n{}",
        standalone_infobase(&harness)
    );
    write_config(&harness, &infobase, "");

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_eq!(code, 0, "{payload}");
    let receipt = &payload["data"]["provider"];
    assert_eq!(receipt["selected"], "agent", "{payload}");
    assert_eq!(receipt["origin"]["kind"], "default", "{payload}");
    assert!(receipt.get("skipped").is_none(), "{payload}");
    let commands = commands(&harness);
    assert!(
        !commands.is_empty(),
        "the gate served the command: {payload}"
    );
    assert!(
        commands.iter().all(|command| {
            !command.contains("Srvr=")
                && !command.contains("Ref=")
                && !command.contains("1541\\demo")
                && !command.contains("/S ")
        }),
        "the direct gate address never reaches the gate in any form: {commands:?}"
    );
    assert!(
        payload["warnings"]
            .as_array()
            .is_none_or(|warnings| warnings
                .iter()
                .filter_map(Value::as_str)
                .all(|warning| !warning.contains("direct gate"))),
        "{payload}"
    );
}

/// Файлового адреса у автономного сервера нет: `File=` рядом с `standalone` — отказ до
/// первого обращения к шлюзу.
#[test]
fn a_file_address_next_to_the_standalone_section_is_refused() {
    let harness = harness();
    let infobase = format!(
        "  connection: 'File={}'\n{}",
        harness.dir.path().join("ib").display(),
        standalone_infobase(&harness)
    );
    write_config(&harness, &infobase, "");

    let (code, payload) = run(&harness, &["dump", "--force"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert!(
        error_message(&payload).contains("Srvr=<host[:port]>;Ref=<name>"),
        "{payload}"
    );
    assert!(commands(&harness).is_empty(), "no gate session was opened");
}

/// Без строки прямого шлюза автономному серверу остаётся агент: ключ `providers.*`,
/// назначивший Конфигуратор, — ошибка, называющая строку; агента назначить можно.
/// Операции, которые исполняет только Конфигуратор (`upload`, `check`), отказывают с тем же
/// выходом и сессии не открывают; `infobase create` отказывает с рецептом.
#[test]
fn without_the_direct_gate_a_standalone_server_has_only_the_agent() {
    let harness = harness();
    let infobase = standalone_infobase(&harness);
    write_config(&harness, &infobase, "providers:\n  pull: designer\n");
    let (code, payload) = run(&harness, &["dump", "--force"]);
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert_eq!(
        error_message(&payload),
        "config validation failed: providers.pull: designer reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>, or remove the key",
        "{payload}"
    );
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));

    write_config(&harness, &infobase, "providers:\n  pull: agent\n");
    let (code, payload) = run(&harness, &["dump", "--force"]);
    assert_eq!(code, 0, "{payload}");
    assert_eq!(
        payload["data"]["provider"]["selected"], "agent",
        "{payload}"
    );
    assert_eq!(
        payload["data"]["provider"]["origin"]["kind"], "override",
        "{payload}"
    );

    write_config(&harness, &infobase, "");
    let before = commands(&harness).len();
    let artifact = harness.dir.path().join("in.cf");
    fs::write(&artifact, "cf").expect("cf");
    let (code, payload) = run(
        &harness,
        &["load", "--path", &artifact.display().to_string()],
    );
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert_eq!(
        error_message(&payload),
        "upload has no executor with a declared way to the standalone server: designer reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>",
        "{payload}"
    );
    assert_eq!(commands(&harness).len(), before, "{:?}", commands(&harness));

    let (code, payload) = run(&harness, &["check"]);
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert_eq!(
        error_message(&payload),
        "syntax has no executor with a declared way to the standalone server: designer reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>",
        "{payload}"
    );
    assert_eq!(commands(&harness).len(), before, "{:?}", commands(&harness));

    // Базу автономного сервера создают на его машине до запуска: отказ рода подбора с
    // рецептом (#204).
    let (code, payload) = run(&harness, &["infobase", "create"]);
    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["code"], "target", "{payload}");
    assert!(
        error_message(&payload).contains("ibcmd server config init"),
        "{payload}"
    );
    assert_eq!(commands(&harness).len(), before, "{:?}", commands(&harness));
}

/// Откат непринятого у автономного сервера — только Конфигуратором по прямому шлюзу: у
/// агента команды отката нет. Без строки прямого шлюза отказ приходит до сессии и называет,
/// что объявить (#235).
#[test]
fn a_standalone_reset_without_the_direct_gate_is_refused_before_any_session() {
    let harness = harness();

    let (code, payload) = run(&harness, &["reset"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert_eq!(
        error_message(&payload),
        "reset has no executor with a declared way to the standalone server: designer reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>",
        "{payload}"
    );
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
}

/// Снимок автономного сервера через SSH-шлюз не снимается: `dump-ib` роняет `ibsrv` 8.3.27
/// (живой прогон 15.09.2026), и снимок снимает только Конфигуратор по прямому шлюзу. Без
/// строки прямого шлюза отказ приходит до сессии и называет, что объявить.
#[test]
fn a_standalone_snapshot_without_the_direct_gate_is_refused_before_any_session() {
    let harness = harness();
    let dt = harness.dir.path().join("out").join("base.dt");

    let (code, payload) = run(
        &harness,
        &["infobase", "dump", "--output", &dt.display().to_string()],
    );

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert_eq!(
        error_message(&payload),
        "infobase.dump has no executor with a declared way to the standalone server: designer reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>",
        "{payload}"
    );
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
}

/// У автономной цели без прямого шлюза и без `infobase.web.url` тонкому клиенту идти
/// некуда: отказ называет оба ключа, а не платформу — платформы на этой машине нет вовсе,
/// и до её поиска дело не доходит.
#[test]
fn a_thin_client_without_either_address_names_both() {
    let harness = harness();

    let (code, payload) = run(&harness, &["launch", "thin", "--dry-run"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    let message = error_message(&payload);
    assert!(
        message.contains("infobase.connection") && message.contains("infobase.web.url"),
        "{payload}"
    );
}

/// Конфигуратор ходит к автономной цели только строкой прямого шлюза; без неё отказ
/// называет строку тем же текстом, что у пакетных команд, — до поиска платформы.
#[test]
fn the_designer_without_the_direct_gate_names_the_connection_string() {
    let harness = harness();

    let (code, payload) = run(&harness, &["launch", "designer", "--dry-run"]);

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert_eq!(
        error_message(&payload),
        "designer reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>",
        "{payload}"
    );
}

/// Толстый клиент и обычное приложение против автономной цели не запускаются ни
/// `launch`, ни `launch mcp`: род `capability`, код `target`, выход назван полем `next` —
/// тонкий клиент того же вида запуска.
#[test]
fn a_thick_client_against_a_standalone_server_is_refused() {
    let harness = harness();

    for (mode, next) in [
        (vec!["launch", "thick", "--dry-run"], "launch thin"),
        (vec!["launch", "ordinary", "--dry-run"], "launch thin"),
        (
            vec!["launch", "mcp", "--mode", "thick", "--dry-run"],
            "launch mcp",
        ),
        (
            vec!["launch", "mcp", "--mode", "ordinary", "--dry-run"],
            "launch mcp",
        ),
    ] {
        let (code, payload) = run(&harness, &mode);

        assert_eq!(code, 2, "{mode:?}: {payload}");
        assert_eq!(
            payload["error"]["kind"], "capability",
            "{mode:?}: {payload}"
        );
        assert_eq!(payload["error"]["code"], "target", "{mode:?}: {payload}");
        assert_eq!(
            payload["error"]["next"]["command"], next,
            "{mode:?}: {payload}"
        );
    }
}

/// Отказ называет следующий шаг полем, а не только прозой: машина читает `error.next`,
/// человеку остаётся текст. Код отличает «не для этой цели» от общего отказа.
#[test]
fn a_standalone_target_refusal_names_the_next_step_as_a_field() {
    let harness = harness();

    let (code, payload) = run(&harness, &["launch", "thick", "--dry-run"]);

    assert_eq!(code, 2, "{payload}");
    assert_eq!(payload["error"]["kind"], "capability", "{payload}");
    assert_eq!(payload["error"]["code"], "target", "{payload}");
    assert_eq!(
        payload["error"]["next"]["command"], "launch thin",
        "{payload}"
    );
    // Проза не сокращается: выход назван и ей тоже.
    assert!(error_message(&payload).contains("thin client"), "{payload}");
}

/// Клиент тестов подчиняется той же границе режимов, и отказ приходит до сборки: в базу,
/// которую клиент тестов не откроет, исходники не отправляются.
#[test]
fn a_thick_test_client_against_a_standalone_server_is_refused_before_the_build() {
    let harness = harness();

    for client_mode in ["thick", "ordinary"] {
        let (code, payload) = run(
            &harness,
            &["test", "--client-mode", client_mode, "yaxunit", "all"],
        );

        assert_eq!(code, 2, "{client_mode}: {payload}");
        assert_eq!(
            payload["error"]["kind"], "capability",
            "{client_mode}: {payload}"
        );
        assert_eq!(
            payload["error"]["code"], "target",
            "{client_mode}: {payload}"
        );
        assert!(
            payload["error"].get("next").is_none_or(Value::is_null),
            "у test следующего шага нет: {client_mode}: {payload}"
        );
    }
    assert!(commands(&harness).is_empty(), "{:?}", commands(&harness));
}

/// `--via connection` без строки прямого шлюза — ошибка конфигурации, а не пустой запуск:
/// отказ называет строку, которую нужно объявить.
#[test]
fn via_connection_without_the_direct_gate_names_the_connection_string() {
    let harness = harness();

    let (code, payload) = run(
        &harness,
        &["launch", "thin", "--via", "connection", "--dry-run"],
    );

    assert_ne!(code, 0, "{payload}");
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert_eq!(
        error_message(&payload),
        "the thin client reaches a standalone server by the direct gate, which is not declared: declare infobase.connection as Srvr=<host>:<port>;Ref=<name>",
        "{payload}"
    );
}

/// Отмена, пришедшая, пока исходники идут на шлюз, останавливает сборку до загрузки:
/// команду запроса агенту после отмены не отдают, как раннер не запускает процесс. Это
/// безопасная точка, и загрузка в базу не начинается (#317).
#[cfg(unix)]
#[test]
fn an_interrupt_during_the_upload_stops_the_build_before_the_load() {
    let marks = temp_workspace();
    let (started, release) = (marks.path().join("started"), marks.path().join("release"));
    let harness = harness_holding(
        Channel::Sftp,
        random_host_key(),
        |_| None,
        Some(SftpHold {
            started: started.clone(),
            release: release.clone(),
        }),
        None,
        |_| {},
    );
    let mut runner = v8_runner_command();
    runner.args([
        "--config",
        &harness.config_path.display().to_string(),
        "--json-message",
        "build",
        "main",
    ]);

    let (code, payload) = support::interrupt_at_hold(
        runner,
        &marks.path().join("actions.log"),
        &started,
        &release,
        support::OPERATOR_INTERRUPT_RECEIVED,
    );

    assert_eq!(code, 4, "{payload}");
    assert_eq!(payload["error"]["code"], "cancelled", "{payload}");
    // Работы агент не получил: отказ до неё отметку не ставит.
    assert_eq!(payload["data"]["provider_dispatched"], false, "{payload}");
    let lines = commands(&harness);
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("config load-config-from-files")),
        "the load must not reach the agent after the interrupt: {lines:?}"
    );
}

/// Строка журнала первого сигнала у чужого агента: раннер ждёт итог команды.
const WAITING_FOR_EXTERNAL_AGENT: &str =
    "interruption requested after sending a command to an external agent; waiting for terminal reply";

/// Чужая точка входа выгрузки: шлюз автономного сервера или подключённый агент.
#[derive(Clone, Copy, Debug)]
enum Entry {
    Gate,
    Attached,
}

/// Выгрузка `pull main --force` через точку входа `Entry`, чью команду
/// `config dump-config-to-files` двойник держит до `release`.
struct HeldDump {
    harness: Harness,
    marks: tempfile::TempDir,
    started: PathBuf,
    release: PathBuf,
}

impl HeldDump {
    fn new(entry: Entry, reply: support::fake_agent::HoldReply) -> Self {
        let marks = temp_workspace();
        let started = marks.path().join("started");
        let release = marks.path().join("release");
        let harness = harness_holding(
            Channel::Dir,
            random_host_key(),
            |_| None,
            None,
            Some(Hold {
                command: "config dump-config-to-files".into(),
                started: started.clone(),
                release: release.clone(),
                reply,
            }),
            |_| {},
        );
        if let Entry::Attached = entry {
            let root = harness.dir.path();
            let base = harness.user_dir.parent().expect("agent base directory");
            fs::write(
                base.join("agentbasedir.json"),
                r#"{"usersInfo":[{"name":"agent","dir":"agent"}]}"#,
            )
            .expect("write attached user map");
            write_config(
                &harness,
                &format!(
                    "  connection: 'File={}'\n  user: {GATE_USER}\n  password: '{AGENT_PASSWORD}'\n",
                    root.join("ib").display(),
                ),
                &format!(
                    "providers:\n  pull: agent\ntools:\n  designer_agent:\n    attach: 127.0.0.1:{}\n    base-dir: '{}'\n",
                    harness.port,
                    base.display(),
                ),
            );
        }
        Self {
            harness,
            marks,
            started,
            release,
        }
    }

    fn runner(&self) -> std::process::Command {
        let mut runner = v8_runner_command();
        runner.args([
            "--config",
            self.harness.config_path.to_str().expect("config path"),
            "--json-message",
            "pull",
            "main",
            "--force",
        ]);
        runner
    }

    fn action_log(&self) -> PathBuf {
        self.marks.path().join("actions.log")
    }

    fn transcript(&self) -> String {
        fs::read_to_string(
            self.harness
                .dir
                .path()
                .join("work/logs/platform/dump-main-agent.log"),
        )
        .expect("agent transcript")
    }

    /// Прерванная выгрузка не публикуется: исходники набора остаются прежними.
    fn assert_not_published(&self) {
        assert_eq!(
            fs::read_to_string(
                self.harness
                    .dir
                    .path()
                    .join("project/configuration/Configuration.xml")
            )
            .unwrap(),
            "<Configuration/>",
            "an interrupted dump must not be published"
        );
    }
}

#[cfg(unix)]
#[test]
fn cancellation_of_an_external_agent_waits_for_a_terminal_reply() {
    use support::fake_agent::HoldReply;

    const REPLIES: &str = concat!(
        "[{\"type\":\"progress\",\"message\":\"dump still running\"}]\n",
        "[{\"type\":\"success\",\"message\":\"held dump finished\"}]\n",
    );
    for entry in [Entry::Gate, Entry::Attached] {
        for (reply, expected, evidence) in [
            (
                HoldReply::JsonMessages(REPLIES),
                "cancelled",
                "held dump finished",
            ),
            (
                HoldReply::JsonMessages(
                    r#"[{"type":"canceled","message":"held dump stopped by platform"}]"#,
                ),
                "cancelled",
                "held dump stopped by platform",
            ),
            (HoldReply::Close, "platform_failure", "ended before a reply"),
            (HoldReply::Error, "platform_failure", "held command failed"),
            (
                HoldReply::JsonMessages(
                    r#"[{"type":"question","message":"waiting for held dump input"}]"#,
                ),
                "platform_failure",
                "waiting for held dump input",
            ),
        ] {
            let held = HeldDump::new(entry, reply);
            let (code, payload) = support::interrupt_at_hold_waiting_for_any(
                held.runner(),
                &held.action_log(),
                &held.started,
                &held.release,
                &[WAITING_FOR_EXTERNAL_AGENT, support::AGENT_COMMAND_ABANDONED],
            );
            if expected == "cancelled" {
                let transcript = held.transcript();
                assert!(
                    transcript.contains(evidence),
                    "external agent cancellation returned without reading the terminal reply ({entry:?}): {transcript}"
                );
                assert_eq!(code, 4, "{payload}");
            } else {
                assert!(error_message(&payload).contains(evidence), "{payload}");
            }
            assert_eq!(payload["error"]["code"], expected, "{payload}");
            held.assert_not_published();
        }
    }
}

/// Второй сигнал во время ожидания итога чужого агента бросает ожидание: раннер выходит, не
/// дождавшись команды, и отвечает не отменой, а исходом `agent_command_abandoned` рода
/// `platform` с кодом выхода 4 — агент, возможно, ещё работает.
#[cfg(unix)]
#[test]
fn a_second_interrupt_abandons_the_wait_for_an_external_agent() {
    use support::fake_agent::HoldReply;

    for entry in [Entry::Gate, Entry::Attached] {
        let held = HeldDump::new(
            entry,
            HoldReply::JsonMessages(
                r#"[{"type":"success","message":"held dump finished after abandonment"}]"#,
            ),
        );
        let (code, payload) = support::interrupt_twice_at_hold(
            held.runner(),
            &held.action_log(),
            &held.started,
            &held.release,
            WAITING_FOR_EXTERNAL_AGENT,
        );
        assert_eq!(payload["ok"], false, "{payload}");
        assert_eq!(
            payload["error"]["code"], "agent_command_abandoned",
            "{entry:?}: {payload}"
        );
        assert_eq!(payload["error"]["kind"], "platform", "{payload}");
        assert!(
            error_message(&payload).contains("may still be running"),
            "{payload}"
        );
        assert_eq!(code, 4, "{payload}");
        assert!(
            !held
                .transcript()
                .contains("held dump finished after abandonment"),
            "the runner must not have waited for the terminal reply ({entry:?})"
        );
        held.assert_not_published();
    }
}

/// `CTRL_BREAK` — прерывание оператора на Windows, как `Ctrl+C`: тот, кто запустил раннер в
/// своей группе процессов (`CREATE_NEW_PROCESS_GROUP`), иначе прервать его не может, а по
/// умолчанию `CTRL_BREAK` обрывает процесс без ответа. Раннер ждёт итог чужого агента и
/// отвечает конвертом `cancelled`.
#[cfg(windows)]
#[test]
fn a_ctrl_break_from_another_process_group_cancels_like_ctrl_c() {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    use std::time::Duration;
    use support::fake_agent::HoldReply;
    use windows_sys::Win32::System::Console::{
        AllocConsole, GenerateConsoleCtrlEvent, GetConsoleWindow, CTRL_BREAK_EVENT,
    };
    use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

    // Событие доходит только до процессов той же консоли; у теста без консоли её заводят.
    // SAFETY: вызовы без аргументов-указателей; консоль своего процесса тестов.
    unsafe {
        if GetConsoleWindow().is_null() {
            AllocConsole();
        }
    }
    for entry in [Entry::Gate, Entry::Attached] {
        let held = HeldDump::new(
            entry,
            HoldReply::JsonMessages(r#"[{"type":"success","message":"held dump finished"}]"#),
        );
        let action_log = held.action_log();
        let mut command = held.runner();
        command
            .env("V8TR_ACTION_LOG_FILE", &action_log)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NEW_PROCESS_GROUP);
        let mut runner = support::RunnerGuard(command.spawn().expect("spawn runner"));
        let mut stdout = runner.0.stdout.take().expect("piped stdout");
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            stdout.read_to_string(&mut text).map(|_| text)
        });
        let timeout = Duration::from_secs(30);
        assert!(
            support::wait_for_file(&held.started, timeout),
            "the held work never started"
        );
        // SAFETY: группа процессов раннера — его pid (`CREATE_NEW_PROCESS_GROUP`).
        let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, runner.0.id()) };
        assert_ne!(sent, 0, "CTRL_BREAK was not delivered");
        let waited = support::wait_until(timeout, Duration::from_millis(20), || {
            fs::read_to_string(&action_log)
                .is_ok_and(|log| log.contains(WAITING_FOR_EXTERNAL_AGENT))
        });
        assert!(
            waited,
            "the runner never waited for the agent ({entry:?}): {}",
            fs::read_to_string(&action_log).unwrap_or_default()
        );
        fs::write(&held.release, "").expect("release the held work");
        let exited =
            support::wait_until(Duration::from_secs(60), Duration::from_millis(20), || {
                runner.0.try_wait().expect("wait runner").is_some()
            });
        assert!(exited, "the runner did not exit after the release");
        let code = runner.0.wait().expect("exit status").code().unwrap_or(-1);
        let stdout = reader.join().expect("reader").expect("stdout");
        let payload: Value = serde_json::from_str(&stdout)
            .unwrap_or_else(|error| panic!("no json envelope: {error}: {stdout}"));
        assert_eq!(
            payload["error"]["code"], "cancelled",
            "{entry:?}: {payload}"
        );
        assert_eq!(code, 4, "{payload}");
        assert!(
            held.transcript().contains("held dump finished"),
            "the runner answered before the agent's terminal reply ({entry:?})"
        );
        held.assert_not_published();
    }
}
