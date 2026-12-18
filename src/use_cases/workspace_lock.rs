use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::config::model::AppConfig;
use crate::domain::source_set::{connection_memory_key, infobase_memory_dir};
use crate::support::error::AppError;
use crate::support::fs::{open_regular_file_without_following_leaf, AdvisoryLockGuard};
use crate::support::path::{nearest_existing_canonical_path, stable_path_identity};
use crate::use_cases::command_lock::{command_lock_holder, take_command_lock};

const WORKSPACE_LOCK_FILE_NAME: &str = ".v8-runner.workspace.lock";

pub(crate) fn acquire_workspace_lock(
    config: &AppConfig,
    command_name: &str,
) -> Result<AdvisoryLockGuard, AppError> {
    // Замок — первый писатель в `workPath`: каталог появляется вместе с `.gitignore`
    // (`INV.USE-CASES.THE-WORK-PATH-IGNORES-ITSELF`).
    crate::support::local_dir::prepare_work_dir(&config.work_path).map_err(|error| {
        AppError::Runtime(format!(
            "failed to prepare workPath '{}': {error}",
            config.work_path.display()
        ))
    })?;
    let canonical_work_path =
        nearest_existing_canonical_path(&config.work_path).map_err(|error| {
            AppError::Runtime(format!(
                "failed to canonicalize workPath '{}': {error}",
                config.work_path.display()
            ))
        })?;
    let lock_path = workspace_lock_path(&canonical_work_path);

    take_command_lock(&lock_path, command_name, &canonical_work_path).map_err(|error| {
        match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::AlreadyExists => AppError::WorkspaceBusy(format!(
                "{}; {error}",
                render_busy_message(command_name, &canonical_work_path, &lock_path)
            )),
            _ => AppError::Runtime(format!(
                "failed to acquire {command_name} workspace lock '{}': {error}",
                lock_path.display()
            )),
        }
    })
}

/// БСП хранит UUID в первой строке. Остальной текст зависит от языка приложения.
fn bsp_id(dir: &Path) -> Option<uuid::Uuid> {
    use std::io::{BufRead, BufReader, Read};

    let file = open_regular_file_without_following_leaf(
        std::fs::OpenOptions::new().read(true),
        &dir.join("DoNotCopy.txt"),
    )
    .ok()?;
    let mut first = String::new();
    // Для UUID с UTF-8 BOM и CRLF достаточно 41 байта. Не принимаем обрезанную строку.
    if BufReader::new(file.take(64)).read_line(&mut first).ok()? == 64 {
        return None;
    }
    let id = uuid::Uuid::parse_str(first.trim_start_matches('\u{feff}').trim()).ok()?;
    (!id.is_nil()).then_some(id)
}

fn file_stand_key(config: &AppConfig) -> Option<String> {
    // У файлового ibsrv есть db-path. Для create загрузчик, как и для web, даёт File=.
    let dir = config
        .infobase
        .standalone
        .as_ref()
        .and_then(|server| server.managed.as_ref()?.db_path.as_ref())
        .map(|path| nearest_existing_canonical_path(path).unwrap_or_else(|_| path.clone()))
        .or_else(|| crate::use_cases::infobase_lock::file_infobase_dir(config))?;
    Some(match bsp_id(&dir) {
        Some(id) => format!("@bsp-{id}"),
        None => format!("@file-{}", stable_path_identity(&dir)),
    })
}

/// Замок стенда выбранной ИБ. Берётся после замка `workPath`: запуски
/// одного проекта с разными `workPath` (`--workdir`) не меняют один стенд разом
/// (`INV.CLI.THE-LOCAL-LOCK-FOLLOWS-THE-WORKPATH-LOCK`). Замок — первый писатель в
/// `localPath`: каталог заводит [`LocalDir::prepare`](crate::support::local_dir::LocalDir::prepare).
pub(crate) fn acquire_local_lock(
    config: &AppConfig,
    command_name: &str,
    infobase: &str,
) -> Result<AdvisoryLockGuard, AppError> {
    let local = config.local_dir();
    // Длина адреса разделяет поля даже при наличии разделителя в имени БД.
    let key = crate::use_cases::managed_stand::external_database(&config.infobase)
        .map(|(server, name)| connection_memory_key(&format!("{}:{server}{name}", server.len())))
        .or_else(|| file_stand_key(config));
    let dir = infobase_memory_dir(local.path(), key.as_deref().unwrap_or(infobase));
    local
        .prepare()
        .and_then(|()| std::fs::create_dir_all(&dir))
        .map_err(|error| {
            AppError::Runtime(format!(
                "failed to prepare stand directory '{}': {error}",
                dir.display()
            ))
        })?;
    let lock_path = dir.join(crate::support::local_dir::STAND_LOCK_FILE_NAME);
    let canonical_work_path = nearest_existing_canonical_path(&config.work_path)
        .unwrap_or_else(|_| config.work_path.clone());
    take_command_lock(&lock_path, command_name, &canonical_work_path).map_err(|error| {
        match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::AlreadyExists => {
                let holder = match command_lock_holder(&lock_path) {
                    Some(holder) => format!(
                        "is already locked. Last recorded command '{}' in workspace '{}' (pid {}, started at {})",
                        holder.command,
                        holder.canonical_work_path.display(),
                        holder.pid,
                        holder.started_at.to_rfc3339(),
                    ),
                    None => "is already in use by another command".to_owned(),
                };
                AppError::WorkspaceBusy(format!(
                    "cannot start {command_name}: stand '{infobase}' under localPath '{}' {holder}; {error}",
                    local.path().display()
                ))
            }
            _ => AppError::Runtime(format!(
                "failed to acquire {command_name} localPath lock '{}': {error}",
                lock_path.display()
            )),
        }
    })
}

/// Замок памяти выбранной базы `<localPath>/infobases/<ключ>/.lock` у команды, которая пишет
/// базу. Память лежит под `localPath` и общая для запусков с разными `workPath` (`--workdir`,
/// проекция Unica), поэтому её охраняет свой замок, а не замок `workPath`
/// (`INV.CLI.THE-MEMORY-LOCK-FOLLOWS-THE-WORKPATH-LOCK`). Берётся после замков `workPath` и
/// стенда. Занятый замок даёт отказ `WorkspaceBusy`. Замок — первый писатель памяти: `localPath`
/// заводится вместе со своим `.gitignore`. База, адрес которой не распознан, памяти не имеет, и
/// замка нет.
pub(crate) fn acquire_memory_lock(
    config: &AppConfig,
    command_name: &str,
) -> Result<Option<AdvisoryLockGuard>, AppError> {
    let Some(memory) =
        crate::change_detection::source_sets::SourceSetsService::new(config).base_memory_dir()
    else {
        return Ok(None);
    };
    let lock_path = memory_lock_path(&memory);
    config
        .local_dir()
        .prepare_for(&lock_path)
        .and_then(|()| std::fs::create_dir_all(&memory))
        .map_err(|error| {
            AppError::Runtime(format!(
                "failed to prepare the memory of the infobase '{}': {error}",
                memory.display()
            ))
        })?;
    let canonical_work_path = nearest_existing_canonical_path(&config.work_path)
        .unwrap_or_else(|_| config.work_path.clone());
    take_command_lock(&lock_path, command_name, &canonical_work_path)
        .map(Some)
        .map_err(|error| match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::AlreadyExists => {
                let holder = match command_lock_holder(&lock_path) {
                    Some(holder) => format!(
                        "is already locked. Last recorded command '{}' in workspace '{}' (pid {}, started at {})",
                        holder.command,
                        holder.canonical_work_path.display(),
                        holder.pid,
                        holder.started_at.to_rfc3339(),
                    ),
                    None => "is already in use by another command".to_owned(),
                };
                AppError::WorkspaceBusy(format!(
                    "cannot start {command_name}: the memory of the infobase '{}' {holder}. Retry when the lock is free. {error}",
                    memory.display()
                ))
            }
            _ => AppError::Runtime(format!(
                "failed to acquire {command_name} memory lock '{}': {error}",
                lock_path.display()
            )),
        })
}

/// Замок памяти ИБ не зависит от замка её стенда.
pub(crate) fn memory_lock_path(memory: &Path) -> PathBuf {
    memory.join(crate::support::local_dir::LOCAL_LOCK_FILE_NAME)
}

pub(crate) fn workspace_lock_path(work_path: &Path) -> PathBuf {
    work_path.join(WORKSPACE_LOCK_FILE_NAME)
}

pub(crate) fn is_workspace_lock_file(name: &std::ffi::OsStr) -> bool {
    name == WORKSPACE_LOCK_FILE_NAME
}

fn render_busy_message(command_name: &str, canonical_work_path: &Path, lock_path: &Path) -> String {
    match command_lock_holder(lock_path) {
        Some(holder) => format!(
            "cannot start {command_name}: workspace '{}' is already locked. Last recorded command '{}' (pid {}, started at {})",
            canonical_work_path.display(),
            holder.command,
            holder.pid,
            holder.started_at.to_rfc3339(),
        ),
        None => format!(
            "cannot start {command_name}: workspace '{}' is already in use by another command",
            canonical_work_path.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{acquire_workspace_lock, workspace_lock_path, AdvisoryLockGuard};
    use crate::config::model::{
        AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose, TestsConfig, ToolsConfig,
    };
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    /// Замок — первый писатель в `workPath`: каталог и родитель `.build`, которого не было,
    /// появляются вместе с `.gitignore` со строкой `*` (`INV.USE-CASES.THE-WORK-PATH-IGNORES-ITSELF`).
    #[test]
    fn the_workspace_lock_creates_the_work_path_with_its_gitignore() {
        let dir = tempdir().expect("tempdir");
        let config = sample_config(&dir.path().join(".build").join("v8-runner"));
        let guard = acquire_workspace_lock(&config, "build").expect("workspace lock");
        for ignored in [config.work_path.clone(), dir.path().join(".build")] {
            assert_eq!(
                fs::read_to_string(ignored.join(".gitignore")).expect("gitignore"),
                "*\n"
            );
        }
        drop(guard);
    }

    fn sample_config(work_path: &Path) -> AppConfig {
        AppConfig {
            local_path: work_path.join("base").join(".local"),
            base_path: work_path.join("base"),
            work_path: work_path.to_path_buf(),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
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
            mcp: Default::default(),
            tests: TestsConfig::default(),
        }
    }

    fn hold_lock(config: &AppConfig, command_name: &str) -> AdvisoryLockGuard {
        acquire_workspace_lock(config, command_name).expect("workspace lock")
    }

    #[cfg(unix)]
    #[test]
    fn conflicts_use_canonical_workspace_path_and_command_metadata() {
        let dir = tempdir().expect("tempdir");
        let real_work = dir.path().join("real-work");
        fs::create_dir_all(&real_work).expect("work dir");
        let link_work = dir.path().join("work-link");
        std::os::unix::fs::symlink(&real_work, &link_work).expect("symlink");

        let first = sample_config(&real_work);
        let second = sample_config(&link_work);
        let _guard = hold_lock(&first, "build");

        let error = acquire_workspace_lock(&second, "test").expect_err("busy workspace");
        let message = error.to_string();

        assert!(message.contains(
            &std::fs::canonicalize(&real_work)
                .expect("canonical")
                .display()
                .to_string()
        ));
        assert!(message.contains("'build'"));
        assert!(message.contains("pid"));
        assert!(message.contains("started at"));
    }

    #[test]
    fn one_file_holds_the_lock_and_current_command() {
        let work = tempdir().unwrap();
        let config = sample_config(work.path());
        let path = workspace_lock_path(work.path());
        fs::write(&path, r#" {"pid":42,"command":"previous","started_at":"2026-01-01T00:00:00Z","canonical_work_path":"old"}"#).unwrap();
        let guard = hold_lock(&config, "next");
        let busy = acquire_workspace_lock(&config, "third").unwrap_err();
        assert!(
            busy.to_string().contains("Last recorded command 'next'"),
            "{busy}"
        );
        assert!(!busy.to_string().contains("previous"), "{busy}");
        assert!(path.is_file());
        assert_eq!(fs::read_dir(work.path()).unwrap().count(), 2); // .gitignore and the lock
        drop(guard);
        assert!(!path.exists());
    }

    #[test]
    fn incomplete_diagnostics_fall_back_to_generic_busy_message() {
        use std::io::{Seek, SeekFrom, Write};
        let work = tempdir().unwrap();
        let config = sample_config(work.path());
        let _guard = hold_lock(&config, "build");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(workspace_lock_path(work.path()))
            .unwrap();
        file.seek(SeekFrom::Start(1)).unwrap();
        file.write_all(b"!").unwrap();
        let busy = acquire_workspace_lock(&config, "dump").unwrap_err();
        assert!(
            busy.to_string()
                .contains("already in use by another command"),
            "{busy}"
        );
        assert!(!busy.to_string().contains("'build'"), "{busy}");
    }

    #[test]
    fn diagnostics_failure_does_not_release_the_lock() {
        let work = tempdir().unwrap();
        let config = sample_config(work.path());
        let path = workspace_lock_path(work.path());
        fs::write(&path, r#" {"pid":42,"command":"previous","started_at":"2026-01-01T00:00:00Z","canonical_work_path":"old"}"#).unwrap();
        // JSON cannot represent a sequence as an object key.
        let invalid = std::collections::BTreeMap::from([(vec![1], 1)]);
        let guard = crate::support::fs::try_acquire_lock_with_metadata(&path, &invalid).unwrap();
        let busy = acquire_workspace_lock(&config, "dump").unwrap_err();
        assert!(
            matches!(busy, crate::support::error::AppError::WorkspaceBusy(_)),
            "{busy}"
        );
        assert!(!busy.to_string().contains("previous"), "{busy}");
        drop(guard);
        let _next = hold_lock(&config, "dump");
    }
}
