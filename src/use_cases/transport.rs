use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::Path;

use crate::config::loader::{load_declared_infobases, ConfigLoadError};
use crate::config::model::{default_project_file, AppConfig, InfobaseConfig};
use crate::domain::infobase_export::InfobaseTransferPhase;
use crate::domain::warning::Warning;
use crate::platform::connection::V8Connection;
use crate::support::fs::AdvisoryLockGuard;
use crate::support::path::{nearest_existing_canonical_path, stable_path_identity};
use crate::use_cases::context::{CommandName, StandChange};
use crate::use_cases::infobase_lock::{
    acquire_infobase_lock, file_infobase_dir, BaseAccess, InfobaseLock,
};
#[cfg(test)]
use crate::use_cases::result::UseCaseFailure;
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};
use crate::use_cases::workspace_lock::{
    acquire_local_lock, acquire_memory_lock, acquire_workspace_lock,
};

/// Отказ границы команды: шаг и ошибка. Сценарий не запускался.
#[derive(Debug)]
pub struct BoundaryRefusal {
    pub phase: InfobaseTransferPhase,
    pub error: UseCaseError,
}

/// Что граница говорит сверх ответа команды: шаг, на котором это замечено, и предупреждение.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundaryNote {
    pub phase: InfobaseTransferPhase,
    pub warning: Warning,
}

/// Запускает команду под нужными ей замками. Для `dbms start|stop|restart`
/// замок `workPath` нужен только при очистке журналов.
///
/// Занятый каталог отказывает здесь своим родом `WorkspaceBusy`, занятая база —
/// `InfobaseBusy` для всякой команды: словарь провода выбирает транспорт, а не граница
/// замка. Перед запуском вызывается обработчик под захваченными
/// замками и получает то, что граница говорит сверх ответа команды.
pub fn dispatch_with_workspace_lock<TResult>(
    config: &AppConfig,
    command: CommandName,
    base: BaseAccess,
    clean_before_execution: bool,
    before_dispatch: impl FnOnce(&[BoundaryNote]) -> Result<(), UseCaseError>,
    run: impl FnOnce() -> TResult,
) -> Result<TResult, BoundaryRefusal> {
    let (_workspace_lock, _infobase_lock, notes) =
        acquire(config, command, base, clean_before_execution)?;
    before_dispatch(&notes).map_err(|error| BoundaryRefusal {
        phase: InfobaseTransferPhase::WorkspacePreparation,
        error,
    })?;
    Ok(run())
}

pub(crate) fn dispatch_with_workspace_boundary<TResult>(
    config: &AppConfig,
    command: CommandName,
    base: BaseAccess,
    preview: bool,
    clean_before_execution: bool,
    before_dispatch: impl FnOnce(&[BoundaryNote]) -> Result<(), UseCaseError>,
    run: impl FnOnce() -> TResult,
) -> Result<TResult, BoundaryRefusal> {
    if preview {
        check_projection(config, base)?;
        before_dispatch(&[]).map_err(|error| BoundaryRefusal {
            phase: InfobaseTransferPhase::WorkspacePreparation,
            error,
        })?;
        Ok(run())
    } else {
        dispatch_with_workspace_lock(
            config,
            command,
            base,
            clean_before_execution,
            before_dispatch,
            run,
        )
    }
}

/// У проекции проверяем только объявление выбранной ИБ в исходном проекте.
pub fn check_projection(config: &AppConfig, base: BaseAccess) -> Result<(), BoundaryRefusal> {
    if base == BaseAccess::Untouched {
        return Ok(());
    }
    if let Some(copy) = &config.working_copy {
        if let Some(dir) = file_infobase_dir(config) {
            named_copy_declares(copy, &config.project_file, &dir).map_err(|error| {
                BoundaryRefusal {
                    phase: InfobaseTransferPhase::WorkspacePreparation,
                    error,
                }
            })?;
        }
    }
    Ok(())
}

/// Объявляет ли какая-нибудь секция местного слоя копии файловую базу `base_dir`; пути — от
/// каталога копии `project`.
fn declares<'a>(
    sections: impl IntoIterator<Item = &'a InfobaseConfig>,
    project: &Path,
    base_dir: &Path,
) -> bool {
    sections.into_iter().any(|infobase| {
        let managed = infobase
            .standalone
            .as_ref()
            .and_then(|standalone| standalone.managed.as_ref())
            .and_then(|managed| managed.db_path.as_ref());
        managed.is_some_and(|dir| same_path(dir, base_dir))
            || V8Connection::from_connection_string(&infobase.connection)
                .file_infobase_dir(project)
                .is_some_and(|dir| same_path(&dir, base_dir))
    })
}

fn named_copy_declares(
    copy: &Path,
    project_file: &OsStr,
    base_dir: &Path,
) -> Result<(), UseCaseError> {
    let refusal = |why: &str| {
        UseCaseError::new(
            UseCaseErrorKind::Validation,
            format!(
                "working-copy '{}' of v8project.local.yaml {why}; it must name the working copy that declares the infobase '{}'",
                copy.display(),
                base_dir.display()
            ),
        )
    };
    let canonical = match std::fs::canonicalize(copy) {
        Ok(canonical) if canonical.is_dir() => canonical,
        Ok(_) => return Err(refusal("is not a directory")),
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(refusal("does not exist")),
        Err(error) => return Err(refusal(&format!("cannot be read: {}", error.kind()))),
    };
    match copy_declares(&canonical, project_file, base_dir) {
        Err(error) => Err(refusal(&format!(
            "cannot be checked: {}",
            unreadable_declarations_reason(&error)
        ))),
        Ok(true) => Ok(()),
        Ok(false) => Err(refusal("does not declare this infobase")),
    }
}

/// Объявляет ли проект в каталоге `project` файловую базу `base_dir`. Объявленный путь
/// разрешается от каталога проекта: у проекта, скопированного целиком, `File=build/ib`
/// указывает на его собственную базу.
fn copy_declares(
    project: &Path,
    project_file: &OsStr,
    base_dir: &Path,
) -> Result<bool, ConfigLoadError> {
    let default = default_project_file();
    let mut names = vec![project_file];
    if project_file != default.as_os_str() {
        names.push(default.as_os_str());
    }
    for name in names {
        let declared = load_declared_infobases(project, name)?;
        if declares(declared.values(), project, base_dir) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unreadable_declarations_reason(error: &ConfigLoadError) -> String {
    match error {
        ConfigLoadError::ReadError(error) if error.kind() == ErrorKind::Unsupported => {
            "its coherent project declarations cannot be established on this volume".to_owned()
        }
        ConfigLoadError::ReadError(error) => format!(
            "its v8project.yaml or v8project.local.yaml cannot be read: {}",
            error.kind()
        ),
        ConfigLoadError::NotFound(_)
        | ConfigLoadError::ParseError(_)
        | ConfigLoadError::ValidationError(_)
        | ConfigLoadError::LocalOverlayAsPrimaryConfig(_)
        | ConfigLoadError::LocalOverlayForbiddenKey(_)
        | ConfigLoadError::LocalOverlayUnsupportedKey(_)
        | ConfigLoadError::LocalOverlayUnsupportedShape(_)
        | ConfigLoadError::UnsupportedShape(_)
        | ConfigLoadError::StandOfAnotherProject(_) => {
            "its v8project.yaml or v8project.local.yaml cannot be parsed".to_owned()
        }
    }
}

fn canonical(path: &Path) -> std::path::PathBuf {
    nearest_existing_canonical_path(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Пути сравниваются канонически и так же, как у замков: на macOS и Windows без учёта
/// регистра.
fn same_path(left: &Path, right: &Path) -> bool {
    stable_path_identity(&canonical(left)) == stable_path_identity(&canonical(right))
}

/// Порядок полей задаёт порядок освобождения замков — память ИБ, стенд, `workPath`.
pub(crate) struct CommandLocks {
    _memory: Option<AdvisoryLockGuard>,
    _local: Option<AdvisoryLockGuard>,
    _workspace: Option<AdvisoryLockGuard>,
}

/// Меняет ли команда стенд под `localPath` (`INV.CLI.THE-LOCAL-LOCK-FOLLOWS-THE-WORKPATH-LOCK`).
fn changes_the_stand(config: &AppConfig, command: CommandName) -> bool {
    if command == CommandName::Publish {
        return config.infobase.web.as_ref().is_some_and(|web| web.managed);
    }
    match command.stand_change() {
        StandChange::Always => true,
        StandChange::Never => false,
        StandChange::WhenManaged => {
            let infobase = &config.infobase;
            // Загрузчик помечает базу стенда памятью `managed:<имя>`, даже когда для создания
            // подставил файловую базу сервера вместо его секции.
            infobase.managed_memory.is_some()
                || infobase
                    .standalone
                    .as_ref()
                    .is_some_and(|standalone| standalone.managed.is_some())
                || infobase
                    .cluster
                    .as_ref()
                    .is_some_and(|cluster| cluster.managed.is_some())
                || infobase
                    .dbms
                    .as_ref()
                    .is_some_and(|dbms| dbms.managed.is_some())
        }
    }
}

/// Проверки памяти и поколения идут в сценарии под замками команды.
fn acquire(
    config: &AppConfig,
    command: CommandName,
    base: BaseAccess,
    clean_before_execution: bool,
) -> Result<(CommandLocks, InfobaseLock, Vec<BoundaryNote>), BoundaryRefusal> {
    let workspace_lock = if !clean_before_execution
        && matches!(
            command,
            CommandName::DbmsStart
                | CommandName::DbmsStop
                | CommandName::DbmsRestart
                | CommandName::SessionsList
                | CommandName::SessionsTerminate
                | CommandName::SessionsDeny
                | CommandName::SessionsAllow
        ) {
        None
    } else {
        Some(
            acquire_workspace_lock(config, command.as_str()).map_err(|error| BoundaryRefusal {
                phase: InfobaseTransferPhase::WorkspaceLock,
                error: error.into(),
            })?,
        )
    };
    let local_lock = config
        .infobase_name
        .as_deref()
        .filter(|_| changes_the_stand(config, command))
        .map(|name| acquire_local_lock(config, command.as_str(), name))
        .transpose()
        .map_err(|error| BoundaryRefusal {
            phase: InfobaseTransferPhase::WorkspaceLock,
            error: error.into(),
        })?;
    let memory_lock = if matches!(
        base,
        BaseAccess::Writes | BaseAccess::CreatesNewFile | BaseAccess::ReadsWithMemory
    ) {
        acquire_memory_lock(config, command.as_str()).map_err(|error| BoundaryRefusal {
            phase: InfobaseTransferPhase::WorkspaceLock,
            error: error.into(),
        })?
    } else {
        None
    };
    let workspace_lock = CommandLocks {
        _memory: memory_lock,
        _local: local_lock,
        _workspace: workspace_lock,
    };
    let lock_base = || {
        #[cfg(target_os = "macos")]
        if matches!(
            command,
            CommandName::StandaloneStart | CommandName::StandaloneRestart
        ) {
            return super::infobase_lock::lock_standalone_start(config, command.as_str());
        }
        acquire_infobase_lock(config, command.as_str(), base)
    };
    let infobase_lock = lock_base().map_err(|error| BoundaryRefusal {
        phase: InfobaseTransferPhase::InfobaseLock,
        error: error.into(),
    })?;
    if command != CommandName::SessionsList
        && !matches!(base, BaseAccess::Untouched | BaseAccess::CreatesNewFile)
    {
        // `infobase create` снимает простаивающих агентов сам, после своих проверок и перед
        // тем, как тронуть базу (`INV.USE-CASES.RECREATE-REFUSES-A-BUSY-BASE-BEFORE-REMOVING`);
        // здесь только отказ занятой базы.
        crate::use_cases::infobase_lock::settle_live_agents(
            config,
            command.as_str(),
            live_agents_at_the_boundary(command),
        )
        .map(|_| ())
        .map_err(|error| BoundaryRefusal {
            phase: InfobaseTransferPhase::InfobaseLock,
            error: error.into(),
        })?;
    }
    if command.restarts_a_server() {
        // Остановка кластера или его СУБД оставила бы подключение живых агентов к серверным
        // базам устаревшим: следующая сессия взяла бы его без `common connect-ib` (#644).
        crate::use_cases::infobase_lock::release_server_connections();
    }
    let notes = infobase_lock
        .warning()
        .map(|message| BoundaryNote {
            phase: InfobaseTransferPhase::InfobaseLock,
            warning: Warning::Plain(message.to_owned()),
        })
        .into_iter()
        .collect();
    check_projection(config, base)?;
    Ok((workspace_lock, infobase_lock, notes))
}

/// Запуск Предприятия сохраняет подключение. Только сценарий запуска знает,
/// когда нужно освободить базу для Конфигуратора.
fn live_agents_at_the_boundary(
    command: CommandName,
) -> crate::use_cases::infobase_lock::LiveAgents {
    use crate::use_cases::infobase_lock::LiveAgents;
    if command == CommandName::InfobaseRestore {
        LiveAgents::Remove
    } else {
        LiveAgents::Keep
    }
}

/// Замок базы-источника у команды, которая читает её целиком, — `infobase create --from`.
///
/// Граница берёт замок после замков `workPath` и цели. Он защищает источник
/// до завершения выгрузки и проверки DT.
pub(crate) fn hold_source_base(
    source: &AppConfig,
    command: CommandName,
) -> Result<(InfobaseLock, Vec<BoundaryNote>), BoundaryRefusal> {
    let lock =
        acquire_infobase_lock(source, command.as_str(), BaseAccess::Reads).map_err(|error| {
            BoundaryRefusal {
                phase: InfobaseTransferPhase::InfobaseLock,
                error: error.into(),
            }
        })?;
    let notes = lock
        .warning()
        .map(|message| BoundaryNote {
            phase: InfobaseTransferPhase::InfobaseLock,
            warning: Warning::Plain(message.to_owned()),
        })
        .into_iter()
        .collect();
    Ok((lock, notes))
}

/// Maps a use-case failure payload into a transport-specific response while preserving the
/// original transport-neutral error for the adapter boundary.
#[cfg(test)]
pub fn map_failure_response<TPayload, TResponse, FPayload, FFallback>(
    failure: UseCaseFailure<TPayload>,
    payload_mapper: FPayload,
    fallback_response: FFallback,
) -> (UseCaseError, TResponse)
where
    FPayload: FnOnce(TPayload) -> TResponse,
    FFallback: FnOnce(&UseCaseError) -> TResponse,
{
    let error = failure.error;
    let response = match failure.payload {
        Some(payload) => payload_mapper(payload),
        None => fallback_response(&error),
    };
    (error, response)
}

#[cfg(test)]
mod tests {
    /// `INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`.
    #[test]
    fn the_boundary_decides_what_happens_to_the_connected_live_agents() {
        use crate::use_cases::context::CommandName;
        use crate::use_cases::infobase_lock::LiveAgents;
        assert_eq!(
            super::live_agents_at_the_boundary(CommandName::InfobaseRestore),
            LiveAgents::Remove
        );
        for command in [
            CommandName::Test,
            CommandName::Launch,
            CommandName::Build,
            CommandName::Dump,
            CommandName::Apply,
            CommandName::Reset,
            CommandName::InfobaseDump,
        ] {
            assert_eq!(
                super::live_agents_at_the_boundary(command),
                LiveAgents::Keep
            );
        }
        for command in [
            CommandName::ClusterStop,
            CommandName::ClusterRestart,
            CommandName::DbmsStop,
            CommandName::DbmsRestart,
        ] {
            assert!(command.restarts_a_server(), "{command:?}");
        }
        assert!(!CommandName::ClusterStart.restarts_a_server());
        assert!(crate::platform::connection::is_server_identity(
            "server:host\\ib"
        ));
        assert!(!crate::platform::connection::is_server_identity(
            "file:/srv/ib (/srv/ib)"
        ));
    }

    use super::{dispatch_with_workspace_lock, map_failure_response};
    use crate::config::model::{
        AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose, TestsConfig, ToolsConfig,
    };
    use crate::domain::infobase_export::InfobaseTransferPhase;
    use crate::support::fs::acquire_advisory_lock;
    use crate::use_cases::context::CommandName;
    use crate::use_cases::infobase_lock::BaseAccess;
    use crate::use_cases::result::{UseCaseError, UseCaseErrorKind, UseCaseFailure};
    use crate::use_cases::workspace_lock::workspace_lock_path;
    use std::cell::Cell;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    fn sample_config(work_path: &Path) -> AppConfig {
        AppConfig {
            local_path: work_path.join("base").join(".local"),
            base_path: work_path.join("base"),
            work_path: work_path.to_path_buf(),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file(format!(
                "File={}",
                work_path.with_file_name("ib").display()
            )),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: PathBuf::from("main"),
            }],
            tools: ToolsConfig::default(),
            tests: TestsConfig::default(),
        }
    }

    #[test]
    fn maps_failure_payload_without_losing_transport_neutral_error() {
        let (error, response) = map_failure_response(
            UseCaseFailure::with_payload(
                UseCaseError::new(UseCaseErrorKind::Runtime, "boom"),
                41_u32,
            ),
            |value| value + 1,
            |_| 0,
        );

        assert_eq!(error.kind(), UseCaseErrorKind::Runtime);
        assert_eq!(error.message(), "boom");
        assert_eq!(response, 42);
    }

    #[test]
    fn dispatch_with_workspace_lock_stops_before_run_when_workspace_is_busy() {
        let dir = tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work dir");
        let config = sample_config(&work);
        let canonical_work = fs::canonicalize(&config.work_path).expect("canonical work");
        let lock_path = workspace_lock_path(&canonical_work);
        let _guard = acquire_advisory_lock(&lock_path).expect("workspace lock");
        let ran = Cell::new(false);

        let refusal = dispatch_with_workspace_lock(
            &config,
            CommandName::Build,
            BaseAccess::Writes,
            false,
            |_| Ok(()),
            || {
                ran.set(true);
            },
        )
        .expect_err("busy workspace");

        assert_eq!(refusal.phase, InfobaseTransferPhase::WorkspaceLock);
        assert_eq!(refusal.error.kind(), UseCaseErrorKind::WorkspaceBusy);
        assert!(!ran.get());
        // Замок базы идёт после замка `workPath`: занятый каталог его не трогает.
        assert_eq!(
            fs::read_dir(dir.path())
                .expect("dir")
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().contains("infobase"))
                .count(),
            0
        );
    }

    /// Один стенд нельзя менять разом из разных `workPath`. Стенд другой ИБ
    /// и замок памяти той же ИБ доступны. Занятый `workPath` отказывает первым.
    #[test]
    fn a_stand_command_takes_the_local_lock_after_the_work_path_lock() {
        let dir = tempdir().expect("tempdir");
        let mut first = sample_config(&dir.path().join("first"));
        first.infobase_name = Some("origin".to_owned());
        first.infobase = crate::config::model::InfobaseConfig::server(
            "Srvr=srv;Ref=demo",
            crate::config::model::InfobaseDbmsConfig {
                managed: Some(Default::default()),
                name: Some("demo".into()),
                ..Default::default()
            },
        );
        let mut second = first.clone();
        second.work_path = dir.path().join("second");
        fs::create_dir_all(&first.work_path).expect("first work");
        fs::create_dir_all(&second.work_path).expect("second work");

        // Занятый `workPath` отказывает до замка стенда.
        let canonical_work = fs::canonicalize(&first.work_path).expect("canonical work");
        let workspace =
            acquire_advisory_lock(&workspace_lock_path(&canonical_work)).expect("workspace lock");
        for (command, clean) in [
            (CommandName::ClusterStart, false),
            (CommandName::DbmsStart, true),
        ] {
            let refusal = dispatch_with_workspace_lock(
                &first,
                command,
                BaseAccess::Untouched,
                clean,
                |_| Ok(()),
                || (),
            )
            .expect_err("busy workspace");
            assert_eq!(refusal.phase, InfobaseTransferPhase::WorkspaceLock);
            assert!(!first.local_path.exists(), "the local lock comes later");
        }
        for command in [
            CommandName::DbmsStart,
            CommandName::DbmsStop,
            CommandName::DbmsRestart,
        ] {
            dispatch_with_workspace_lock(
                &first,
                command,
                BaseAccess::Untouched,
                false,
                |_| Ok(()),
                || {
                    assert!(first
                        .local_path
                        .join("infobases/origin/.stand.lock")
                        .exists())
                },
            )
            .expect("dbms without cleaning only locks the stand");
        }
        drop(workspace);

        let origin = first.local_path.join("infobases/origin");
        let refused = dispatch_with_workspace_lock(
            &first,
            CommandName::ClusterStart,
            BaseAccess::Untouched,
            false,
            |_| Ok(()),
            || {
                let refusal = dispatch_with_workspace_lock(
                    &second,
                    CommandName::DbmsStop,
                    BaseAccess::Untouched,
                    false,
                    |_| Ok(()),
                    || (),
                )
                .expect_err("the stand is being changed");
                assert_eq!(refusal.error.kind(), UseCaseErrorKind::WorkspaceBusy);
                assert!(
                    refusal.error.message().contains("localPath"),
                    "{}",
                    refusal.error.message()
                );
                for command in [CommandName::SessionsDeny, CommandName::SessionsAllow] {
                    dispatch_with_workspace_lock(
                        &second,
                        command,
                        BaseAccess::Untouched,
                        false,
                        |_| Ok(()),
                        || (),
                    )
                    .expect("session access belongs to the selected infobase");
                }
                let mut other = second.clone();
                other.infobase_name = Some("test".to_owned());
                other.infobase.connection = "Srvr=srv;Ref=test".into();
                dispatch_with_workspace_lock(
                    &other,
                    CommandName::DbmsStop,
                    BaseAccess::Untouched,
                    false,
                    |_| Ok(()),
                    || (),
                )
                .expect("a different infobase has its own stand");
                assert!(refusal.error.message().contains("origin"));
                dispatch_with_workspace_lock(
                    &second,
                    CommandName::Build,
                    BaseAccess::Writes,
                    false,
                    |_| Ok(()),
                    || {
                        assert!(!first.local_path.join(".lock").exists());
                        assert!(origin.join(".stand.lock").is_file());
                        assert!(origin.join(".lock").is_file());
                    },
                )
                .expect("a command that leaves the stand alone");
            },
        );
        refused.expect("the first command holds both locks");
        assert!(!origin.join(".stand.lock").exists());
        assert_eq!(
            fs::read_to_string(first.local_path.join(".gitignore")).expect("gitignore"),
            "*
"
        );
    }

    #[test]
    fn file_stands_share_the_bsp_id_or_the_canonical_directory() {
        use crate::config::model::{
            InfobaseConfig, InfobaseWebConfig, ManagedServerConfig, StandaloneConfig,
        };

        let dir = tempdir().unwrap();
        let base = dir.path().join("base");
        let other = dir.path().join("other");
        fs::create_dir_all(base.join("sub")).unwrap();
        fs::create_dir(&other).unwrap();
        #[cfg(unix)]
        let db_path = {
            // На Unix родитель ссылки определяется после её разрешения.
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(base.join("sub"), &link).unwrap();
            link.join("..")
        };
        #[cfg(not(unix))]
        let db_path = base.clone();
        let mut server = sample_config(&dir.path().join("server"));
        server.infobase_name = Some("server".into());
        server.infobase = InfobaseConfig::file(String::new());
        server.infobase.standalone = Some(StandaloneConfig {
            managed: Some(ManagedServerConfig {
                db_path: Some(db_path),
                ..Default::default()
            }),
            gate: None,
            host_fingerprint: None,
            exchange: None,
        });
        let check = |path: &Path, command, busy| {
            let mut file = server.clone();
            file.work_path = dir.path().join("second");
            file.infobase_name = Some("second".into());
            file.infobase = InfobaseConfig::file(format!("File={}", path.display()));
            if command == CommandName::Init {
                // После проекции файлового standalone загрузчиком остаётся File=.
                file.infobase.managed_memory = Some("managed:second".into());
            } else {
                file.infobase.web = Some(InfobaseWebConfig {
                    managed: true,
                    ..Default::default()
                });
            }
            dispatch_with_workspace_lock(
                &server,
                CommandName::StandaloneStart,
                BaseAccess::Untouched,
                false,
                |_| Ok(()),
                || {
                    let result = dispatch_with_workspace_lock(
                        &file,
                        command,
                        BaseAccess::Untouched,
                        false,
                        |_| Ok(()),
                        || (),
                    );
                    if busy {
                        assert_eq!(
                            result.unwrap_err().error.kind(),
                            UseCaseErrorKind::WorkspaceBusy
                        );
                    } else {
                        result.expect("independent stand");
                    }
                },
            )
            .expect("standalone holds its stand");
        };

        let marker = base.join("DoNotCopy.txt");
        let second = other.join("DoNotCopy.txt");
        let alias = base.join("sub").join("..");
        check(&alias, CommandName::Init, true);
        check(&other, CommandName::WebStart, false);
        assert!(!marker.exists() && !second.exists());
        fs::create_dir(&marker).unwrap();
        check(&base, CommandName::WebStart, true);
        fs::remove_dir(&marker).unwrap();

        let id = "ad2c4672-6f28-4504-af8d-755723655592";
        for file in [&marker, &second] {
            fs::write(file, format!("bad id\n{id}")).unwrap();
        }
        check(&alias, CommandName::Publish, true);
        check(&other, CommandName::Publish, false);

        let contents = format!("\u{feff}{}\r\nBSP", id.to_uppercase());
        fs::write(&marker, &contents).unwrap();
        fs::write(&second, id).unwrap();
        check(&other, CommandName::WebStart, true);
        check(&other, CommandName::Publish, true);
        assert_eq!(fs::read_to_string(marker).unwrap(), contents);
        assert_eq!(fs::read_to_string(&second).unwrap(), id);
        fs::write(second, "fdc5ac76-f371-4d01-9da7-35e11591d763").unwrap();
        check(&other, CommandName::WebStart, false);
    }

    #[test]
    fn aliases_of_one_external_database_share_only_the_stand_lock() {
        use crate::config::model::{InfobaseConfig, InfobaseDbmsConfig};

        let dir = tempdir().expect("tempdir");
        let profile = |alias: &str, server: &str, name: &str| {
            let mut config = sample_config(&dir.path().join(alias));
            config.local_path = dir.path().join(".local");
            config.infobase_name = Some(alias.to_owned());
            config.infobase = InfobaseConfig::server(
                format!("Srvr=host;Ref={alias}"),
                InfobaseDbmsConfig {
                    server: Some(server.into()),
                    name: Some(name.into()),
                    user: Some(alias.into()),
                    ..Default::default()
                },
            );
            config.infobase.managed_memory = Some(format!("managed:{alias}"));
            config
        };
        let first = profile("origin", "  LocalHost   port=5432 ", "demo");
        let alias = profile("second", "localhost port=5432", "demo");
        let start = |config: &AppConfig| {
            dispatch_with_workspace_lock(
                config,
                CommandName::StandaloneStart,
                BaseAccess::Untouched,
                false,
                |_| Ok(()),
                || (),
            )
        };

        dispatch_with_workspace_lock(
            &first,
            CommandName::Init,
            BaseAccess::Writes,
            false,
            |_| Ok(()),
            || {
                assert!(first.local_path.join("infobases/origin/.lock").is_file());
                let busy = start(&alias).expect_err("the same database is starting");
                assert_eq!(busy.error.kind(), UseCaseErrorKind::WorkspaceBusy);
                dispatch_with_workspace_lock(
                    &alias,
                    CommandName::Build,
                    BaseAccess::Writes,
                    false,
                    |_| Ok(()),
                    || assert!(alias.local_path.join("infobases/second/.lock").is_file()),
                )
                .expect("each profile keeps its own memory");
                start(&profile("other", "localhost port=5432", "Demo")).expect("distinct name");
                start(&profile("remote", "127.0.0.1 port=5432", "demo")).expect("distinct server");
            },
        )
        .expect("create on the managed stand");
        start(&alias).expect("the stand lock was released");
    }

    /// Память о базе лежит под `localPath` и общая для запусков с разными `workPath`: команда,
    /// которая пишет базу, берёт замок памяти после замка `workPath`, занятый — `WorkspaceBusy`.
    /// Занятый `workPath` отказывает раньше и памяти не заводит; команда чтения замка памяти не
    /// берёт. Замок — первый писатель памяти: `localPath` появляется со своим `.gitignore`.
    #[test]
    fn a_write_command_takes_the_memory_lock_after_the_work_path_lock() {
        let dir = tempdir().expect("tempdir");
        let mut first = sample_config(&dir.path().join("first"));
        first.infobase = crate::config::model::InfobaseConfig::file("Srvr=srv;Ref=demo");
        first.infobase_name = Some("origin".to_owned());
        let mut second = sample_config(&dir.path().join("second"));
        second.base_path = first.base_path.clone();
        second.local_path = first.local_path.clone();
        second.infobase = first.infobase.clone();
        second.infobase_name = first.infobase_name.clone();
        fs::create_dir_all(&first.work_path).expect("first work");

        let canonical_work = fs::canonicalize(&first.work_path).expect("canonical work");
        let workspace =
            acquire_advisory_lock(&workspace_lock_path(&canonical_work)).expect("workspace lock");
        let refusal = dispatch_with_workspace_lock(
            &first,
            CommandName::Build,
            BaseAccess::Writes,
            false,
            |_| Ok(()),
            || (),
        )
        .expect_err("busy workspace");
        assert_eq!(refusal.phase, InfobaseTransferPhase::WorkspaceLock);
        assert!(!first.local_path.exists(), "the memory lock comes later");
        drop(workspace);

        dispatch_with_workspace_lock(
            &first,
            CommandName::Build,
            BaseAccess::Writes,
            false,
            |_| Ok(()),
            || {
                let refusal = dispatch_with_workspace_lock(
                    &second,
                    CommandName::Dump,
                    BaseAccess::Writes,
                    false,
                    |_| Ok(()),
                    || (),
                )
                .expect_err("the memory is being written");
                assert_eq!(refusal.phase, InfobaseTransferPhase::WorkspaceLock);
                assert_eq!(refusal.error.kind(), UseCaseErrorKind::WorkspaceBusy);
                assert!(
                    refusal.error.message().contains("memory of the infobase"),
                    "{}",
                    refusal.error.message()
                );
                dispatch_with_workspace_lock(
                    &second,
                    CommandName::Status,
                    BaseAccess::Reads,
                    false,
                    |_| Ok(()),
                    || (),
                )
                .expect("a read takes no memory lock");
            },
        )
        .expect("the first command holds the memory lock");
        assert_eq!(
            fs::read_to_string(first.local_path.join(".gitignore")).expect("gitignore"),
            "*\n"
        );
        assert!(first.local_path.join("infobases").join("origin").is_dir());
    }

    #[test]
    fn a_held_base_stops_the_dispatch_after_the_workspace_lock() {
        let dir = tempdir().expect("tempdir");
        let first_work = dir.path().join("first");
        let second_work = dir.path().join("second");
        fs::create_dir_all(&first_work).expect("first work");
        fs::create_dir_all(&second_work).expect("second work");
        let mut second = sample_config(&second_work);
        second.infobase = sample_config(&first_work).infobase;
        let ran = Cell::new(false);

        let refusal = dispatch_with_workspace_lock(
            &sample_config(&first_work),
            CommandName::Build,
            BaseAccess::Writes,
            false,
            |_| Ok(()),
            || {
                dispatch_with_workspace_lock(
                    &second,
                    CommandName::Test,
                    BaseAccess::Writes,
                    false,
                    |_| Ok(()),
                    || ran.set(true),
                )
            },
        )
        .expect("first command holds both locks")
        .expect_err("second command is refused on the base");

        assert_eq!(refusal.phase, InfobaseTransferPhase::InfobaseLock);
        assert_eq!(refusal.error.kind(), UseCaseErrorKind::InfobaseBusy);
        assert!(!ran.get());
    }
}
