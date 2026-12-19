use std::path::{Path, PathBuf};

use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::config::model::{InfobaseConfig, MissingDbmsField};
use crate::domain::extensions::ExtensionSettings;
use crate::domain::infobase_export::RestoreTargetMode;
use crate::platform::connection::{file_infobase, name_the_account, V8Connection};
use crate::platform::process::{
    ProcessError, ProcessExecutionPolicy, ProcessRequest, ProcessRunner,
};
use crate::platform::result::PlatformCommandResult;
use crate::platform::session_list::SessionTerminate;

use super::ibsrv::{file_server_pid, FileServerCheckError};

// Разбор пакета (`export --file`) в несколько потоков отказывает на годных пакетах (#476),
// поэтому он идёт в один поток. Выгрузка из базы ключа не несёт и идёт в потоках платформы:
// `INV.PLATFORM.AN-IBCMD-EXPORT-FROM-A-BASE-KEEPS-PLATFORM-THREADS`.
const PACKAGE_EXPORT_THREADS_ARG: &str = "--threads=1";

#[derive(Debug, Error)]
pub enum IbcmdError {
    #[error("file infobase '{}' is served by ibsrv pid {pid}; refusing direct ibcmd access", path.display())]
    FileServedByIbsrv { path: PathBuf, pid: u32 },

    #[error("cannot verify local ibsrv processes for file infobase '{}': {reason}; refusing direct ibcmd access", path.display())]
    FileServerUnverified { path: PathBuf, reason: String },

    #[cfg_attr(
        not(unix),
        allow(
            dead_code,
            reason = "only the POSIX kernel probe can report a lock holder"
        )
    )]
    /// `pid` is `None` when the kernel names no holder (an open file description lock).
    #[error("file infobase '{}' is held by {}; close its sessions before an IBCMD DT transfer", path.display(), lock_holder(*pid))]
    SnapshotBusy { path: PathBuf, pid: Option<i32> },

    #[error("cannot probe file infobase '{}': {source}", path.display())]
    SnapshotProbe {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("IBCMD DT transfers require a local POSIX file infobase; Windows session detection has not been measured")]
    SnapshotUnsupported,
    #[error(transparent)]
    MissingServerDbmsField(#[from] MissingDbmsField),

    #[error("failed to execute ibcmd process: {0}")]
    Spawn(ProcessError),

    /// `ibcmd` без конца спрашивал на закрытом вводе и снят. Так он спрашивает имя
    /// пользователя базы, у которой есть пользователи, когда раннеру оно не дано (замеры
    /// `dump`, `restore`, `config reset`, `config generation-id`); пароль он спрашивает один
    /// раз и отказывает. `target` называет базу и учётную запись, `question` — улика.
    #[error(
        "ibcmd kept asking \"{question}\" for {target} and was stopped: the infobase has users, and the runner gives ibcmd no answer on its input; declare the infobase user under infobases.<name>.user and infobases.<name>.password in v8project.local.yaml"
    )]
    UnansweredQuestion { target: String, question: String },

    #[error(
        "cannot start partial ibcmd import of {file_count} files: operating-system command-line or executable path limit exceeded; use push <SET> --full, or choose designer or agent via providers.push when available"
    )]
    PartialImportCommandLineTooLong { file_count: usize },

    /// `config export --sync --force` that falls back to a full export clears the whole
    /// directory, `.git` included (measured on 8.3.27, #425); the runner never sends it.
    #[error(
        "refusing to run 'ibcmd config export --sync --force': on a full fallback it deletes everything in the target directory, '.git' included"
    )]
    DirectoryWipingExport,
}

/// The same check protects callers which prepare a destructive step before invoking IBCMD.
pub(crate) fn refuse_file_base_served_by_ibsrv(
    path: &Path,
    cancellation: &CancellationToken,
) -> Result<(), IbcmdError> {
    check_file_server(path, cancellation, file_server_pid)
}

type FileServerProbe = fn(&Path, &CancellationToken) -> Result<Option<u32>, FileServerCheckError>;

fn check_file_server(
    path: &Path,
    cancellation: &CancellationToken,
    inspect: FileServerProbe,
) -> Result<(), IbcmdError> {
    if cancellation.is_cancelled() {
        return Ok(());
    }
    let server = inspect(path, cancellation);
    if cancellation.is_cancelled() {
        return Ok(());
    }
    match server {
        Ok(Some(pid)) => Err(IbcmdError::FileServedByIbsrv {
            path: path.to_path_buf(),
            pid,
        }),
        Ok(None) => Ok(()),
        Err(error) => Err(IbcmdError::FileServerUnverified {
            path: path.to_path_buf(),
            reason: error.to_string(),
        }),
    }
}

fn lock_holder(pid: Option<i32>) -> String {
    match pid {
        Some(pid) => format!("process {pid}"),
        None => "an unknown holder".to_owned(),
    }
}

/// Why this build refuses a file DT transfer through ibcmd, or `None` where it runs.
///
/// The single owner of the platform policy: only the POSIX lock probe is measured, so
/// callers choosing an executor ask here instead of testing the OS themselves.
pub fn dt_transfer_refusal() -> Option<IbcmdError> {
    cfg!(not(unix)).then_some(IbcmdError::SnapshotUnsupported)
}

/// Connection contract passed to `ibcmd infobase ...` commands.
#[derive(Debug, Clone)]
pub enum IbcmdConnection {
    File {
        database_path: PathBuf,
        user: Option<String>,
        password: Option<String>,
    },
    Server {
        dbms_kind: String,
        database_server: String,
        database_name: String,
        user: Option<String>,
        password: Option<String>,
        database_user: Option<String>,
        database_password: Option<String>,
    },
}

impl IbcmdConnection {
    /// Maps the public `infobase` config contract into `ibcmd` arguments.
    pub fn from_infobase(infobase: &InfobaseConfig) -> Result<Self, IbcmdError> {
        let conn = V8Connection::from_connection_string(&infobase.connection);
        let Some(database_path) = conn.file_path() else {
            let access = infobase.dbms_access()?;
            return Ok(Self::Server {
                dbms_kind: access.kind.to_owned(),
                database_server: access.server.to_owned(),
                database_name: access.name.to_owned(),
                user: infobase.user.clone(),
                password: infobase.password.clone(),
                database_user: access.user.map(str::to_owned),
                database_password: access.password.map(str::to_owned),
            });
        };

        Ok(Self::File {
            database_path: PathBuf::from(database_path),
            user: infobase.user.clone(),
            password: infobase.password.clone(),
        })
    }

    /// Names the target infobase and the account without echoing any secret.
    ///
    /// The raw connection string may carry `Pwd=`, so it is never reproduced here; only
    /// the pieces a caller needs to recognise the target are named.
    pub fn describe_target(&self) -> String {
        let (target, user) = match self {
            Self::File {
                database_path,
                user,
                ..
            } => (file_infobase(database_path.display()), user),
            Self::Server {
                dbms_kind,
                database_server,
                database_name,
                user,
                ..
            } => (
                format!("{dbms_kind} infobase '{database_name}' on '{database_server}'"),
                user,
            ),
        };
        name_the_account(&target, user.as_deref())
    }

    #[cfg(test)]
    fn args(&self) -> Vec<String> {
        let mut args = self.infobase_args();
        args.extend(self.auth_args());
        args.extend(self.dbms_auth_args());
        args
    }

    fn infobase_args(&self) -> Vec<String> {
        match self {
            Self::File { database_path, .. } => {
                let mut args = Vec::new();
                // 8.3.20 accepts only this short alias and expects it before nested commands.
                push_option_value(&mut args, "--db-path", database_path.display().to_string());
                args
            }
            Self::Server {
                dbms_kind,
                database_server,
                database_name,
                ..
            } => {
                let mut args = Vec::new();
                push_option_value(&mut args, "--dbms", dbms_kind);
                push_option_value(&mut args, "--database-server", database_server);
                push_option_value(&mut args, "--database-name", database_name);
                args
            }
        }
    }

    fn auth_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        let (user, password) = match self {
            Self::File { user, password, .. } | Self::Server { user, password, .. } => {
                (user, password)
            }
        };
        if let Some(user) = user {
            push_option_value(&mut args, "--user", user);
        }
        if let Some(password) = password {
            if !password.is_empty() {
                push_option_value(&mut args, "--password", password);
            }
        }
        args
    }

    fn mask_diagnostic(&self, text: &str) -> String {
        let (password, db_password) = match self {
            Self::File { password, .. } => (password, None),
            Self::Server {
                password,
                database_password,
                ..
            } => (password, database_password.as_deref()),
        };
        crate::platform::secrets::mask_text(
            text,
            &[
                password.as_deref().unwrap_or_default(),
                db_password.unwrap_or_default(),
            ],
        )
    }

    fn dbms_auth_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Self::Server {
            database_user,
            database_password,
            ..
        } = self
        {
            if let Some(user) = database_user {
                if !user.trim().is_empty() {
                    push_option_value(&mut args, "--database-user", user);
                }
            }
            if let Some(password) = database_password {
                if !password.is_empty() {
                    push_option_value(&mut args, "--database-password", password);
                }
            }
        }
        args
    }
}

/// Result status returned by `ibcmd infobase create`. `Failed` and `Unconfirmed` are failures
/// carried inside `Ok`, so the create result — and the interruption it deferred — stays with
/// them.
#[derive(Debug)]
pub enum IbcmdInfobaseCreateStatus {
    Created,
    AlreadyExists,
    Failed,
    /// Создание не удалось, а вопрос, есть ли база уже, остался без ответа: его не пустила
    /// или оборвала отмена, оборвал предел шага либо его процесс не запустился.
    Unconfirmed(ProcessError),
}

/// Normalized outcome for infobase creation with the raw platform payload preserved.
#[must_use]
#[derive(Debug)]
pub struct IbcmdInfobaseCreateOutcome {
    pub status: IbcmdInfobaseCreateStatus,
    pub result: PlatformCommandResult,
}

/// Low-level DSL for invoking `ibcmd`.
pub struct IbcmdDsl<'a> {
    binary: PathBuf,
    connection: IbcmdConnection,
    runner: &'a dyn ProcessRunner,
    execution_policy: ProcessExecutionPolicy,
    data_path: Option<PathBuf>,
    locale: Option<String>,
}

/// 8.3.24 accepts the termination policy but rejects the reason parameter.
pub(crate) fn supports_termination_message(binary: &std::path::Path) -> bool {
    use super::locator::{platform_version_of, UtilityType};
    platform_version_of(UtilityType::Ibcmd, binary)
        .is_none_or(|v| (v.major, v.minor, v.patch) >= (8, 3, 25))
}

impl<'a> IbcmdDsl<'a> {
    /// Creates a new DSL bound to a resolved `ibcmd` binary and target infobase.
    ///
    /// The policy is required: it carries the command's interrupt and its work mark.
    pub fn new(
        binary: PathBuf,
        connection: IbcmdConnection,
        runner: &'a dyn ProcessRunner,
        execution_policy: ProcessExecutionPolicy,
    ) -> Self {
        Self {
            binary,
            connection,
            runner,
            execution_policy,
            data_path: None,
            locale: None,
        }
    }

    /// Национальные настройки новой базы в СУБД: `--locale` у `infobase create`.
    pub fn with_locale(mut self, locale: Option<String>) -> Self {
        self.locale = locale;
        self
    }

    /// Uses an isolated standalone-server data directory for every IBCMD call.
    pub fn with_data_path(mut self, data_path: PathBuf) -> Self {
        self.data_path = Some(data_path);
        self
    }

    /// A DT is written to the caller's staging file: ibcmd truncates it even on failure.
    pub fn dump_infobase(&self, target: &Path) -> Result<PlatformCommandResult, IbcmdError> {
        let present = self.probe_snapshot_access()?;
        if !present {
            return Err(IbcmdError::SnapshotProbe {
                path: self.snapshot_path()?,
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "infobase does not exist",
                ),
            });
        }
        let mut args = self.authenticated_infobase_args(&["dump"]);
        args.push(target.display().to_string());
        self.run_with(&args, &self.execution_policy.for_reading())
    }

    /// The caller marks restore as a critical write and has already matched `mode`
    /// against the base on disk, so only the session probe matters here: a held base is
    /// refused, its presence is the caller's answer. --force does not end file sessions.
    pub fn restore_infobase(
        &self,
        source: &Path,
        mode: RestoreTargetMode,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let _present = self.probe_snapshot_access()?;
        let mut args = match mode {
            RestoreTargetMode::Create => {
                // The newly created empty base has no named users yet. The image brings them.
                let mut args = self.infobase_args(&["restore"]);
                args.push("--create-database".to_owned());
                args
            }
            RestoreTargetMode::Replace => self.authenticated_infobase_args(&["restore"]),
        };
        args.push(source.display().to_string());
        self.run(&args)
    }

    fn snapshot_path(&self) -> Result<PathBuf, IbcmdError> {
        match &self.connection {
            IbcmdConnection::File { database_path, .. } => Ok(database_path.join("1Cv8.1CD")),
            IbcmdConnection::Server { .. } => Err(IbcmdError::SnapshotUnsupported),
        }
    }

    /// Queries another process's lock without acquiring one that would also block ibcmd.
    /// `Ok(true)` is a present base no session holds, `Ok(false)` an absent one; a held
    /// base is [`IbcmdError::SnapshotBusy`].
    #[cfg(unix)]
    fn probe_snapshot_access(&self) -> Result<bool, IbcmdError> {
        use std::os::unix::fs::OpenOptionsExt;

        let path = self.snapshot_path()?;
        // A malformed target such as a FIFO must fail the metadata check without blocking.
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(source) => return Err(IbcmdError::SnapshotProbe { path, source }),
        };
        let metadata = file
            .metadata()
            .map_err(|source| IbcmdError::SnapshotProbe {
                path: path.clone(),
                source,
            })?;
        if !metadata.is_file() {
            return Err(IbcmdError::SnapshotProbe {
                path,
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "expected a regular 1Cv8.1CD file",
                ),
            });
        }
        match crate::platform::file_base_hold::lock_holder(&file) {
            Err(source) => Err(IbcmdError::SnapshotProbe { path, source }),
            Ok(crate::platform::file_base_hold::Hold::Held { pid }) => {
                Err(IbcmdError::SnapshotBusy { path, pid })
            }
            Ok(_) => Ok(true),
        }
    }

    /// No session probe is measured off POSIX: the refusal is [`dt_transfer_refusal`]'s.
    #[cfg(not(unix))]
    fn probe_snapshot_access(&self) -> Result<bool, IbcmdError> {
        dt_transfer_refusal().map_or(Ok(false), Err)
    }

    /// Imports a full configuration or extension snapshot into the target infobase.
    pub fn config_import_full(
        &self,
        source_dir: &Path,
        extension: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "import"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        args.push(source_dir.display().to_string());
        self.run(&args)
    }

    /// `config generation-id [--extension <имя>]`: токен поколения — последняя непустая
    /// строка stdout. Чтение базы, а не запись: отмена снимает его, как всякое чтение.
    /// Неудачный выход или строка не из сорока шестнадцатеричных знаков — отсутствие ответа.
    pub fn config_generation_id(
        &self,
        extension: Option<&str>,
    ) -> Result<Option<String>, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "generation-id"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        let result = self.run_with(&args, &self.execution_policy.for_reading())?;
        if result.process.exit_code != 0 {
            return Ok(None);
        }
        Ok(crate::platform::generation::generation_token(
            &result.process.stdout,
        ))
    }

    /// Ensures the infobase exists, asking the infobase itself what a failed create means.
    ///
    /// `ibcmd infobase create` answers 255 both when the infobase is already registered and
    /// when the path cannot be written (measured on 8.3.27.2074), so its exit code alone does
    /// not separate the benign case. The separation comes from a second structural question
    /// rather than from the complaint's wording (DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES): `config generation-id` answers
    /// zero only when the infobase exists **and** these credentials can read it — a missing
    /// infobase and a wrong user both answer 255. So a create that failed over an infobase we
    /// can still read is "already there", and anything else stays a failure, including the case
    /// where the infobase exists but is not ours to touch.
    ///
    /// The question only reads the infobase, and only a write is a critical phase
    /// (INV.USE-CASES.A-DATABASE-WRITE-IS-A-CRITICAL-PHASE), so a cancel stops it gracefully:
    /// SIGTERM, then kill. A question that goes unanswered — refused because the cancel came
    /// first, cut, or failed to start — leaves the status `Unconfirmed` and keeps the create
    /// result, with the interruption the create deferred.
    pub fn ensure_infobase_create(&self) -> Result<IbcmdInfobaseCreateOutcome, IbcmdError> {
        let args = self.create_infobase_args();
        let result = self.run(&args)?;
        if result.process.outcome().is_ok() {
            return Ok(IbcmdInfobaseCreateOutcome {
                status: IbcmdInfobaseCreateStatus::Created,
                result,
            });
        }
        let question = self.authenticated_infobase_args(&["config", "generation-id"]);
        let status = match self.run_with(&question, &self.execution_policy.for_reading()) {
            Ok(probe) if probe.process.outcome().is_ok() => {
                IbcmdInfobaseCreateStatus::AlreadyExists
            }
            Ok(_) => IbcmdInfobaseCreateStatus::Failed,
            Err(IbcmdError::Spawn(error)) => IbcmdInfobaseCreateStatus::Unconfirmed(error),
            Err(error) => return Err(error),
        };

        Ok(IbcmdInfobaseCreateOutcome { status, result })
    }

    /// `infobase create [--import=<каталог> --apply --force]`: новая база, с `import` — сразу с
    /// конфигурацией из XML-исходников, применённой к базе данных (замер 8.3.27.2074 у #205).
    /// Исход — по коду выхода, у вызывающего: о базе, которой до вызова не было, второй
    /// вопрос не задаётся — неудача импорта оставляет базу, и вопрос назвал бы её «уже
    /// была».
    pub fn infobase_create(
        &self,
        import: Option<&Path>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        self.create_with_configuration(import.map(|path| ("--import", path)))
    }

    pub fn infobase_create_from_cf(
        &self,
        input: &Path,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        self.create_with_configuration(Some(("--load", input)))
    }

    fn create_with_configuration(
        &self,
        configuration: Option<(&str, &Path)>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.create_infobase_args();
        if let Some((flag, path)) = configuration {
            args.push(format!("{flag}={}", path.display()));
            args.push("--apply".to_owned());
            args.push("--force".to_owned());
        }
        self.run(&args)
    }

    /// Updates extension security properties in the target infobase.
    pub fn infobase_extension_update_properties(
        &self,
        name: &str,
        safe_mode: bool,
        unsafe_action_protection: Option<bool>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        self.infobase_extension_set_properties(
            name,
            ExtensionSettings {
                safe_mode: Some(safe_mode),
                unsafe_action_protection,
                ..Default::default()
            },
        )
    }

    pub(crate) fn infobase_extension_set_properties(
        &self,
        name: &str,
        settings: ExtensionSettings,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "extension", "update"]);
        push_option_value(&mut args, "--name", name);
        for (flag, value) in settings.options() {
            push_option_value(&mut args, flag, value);
        }
        self.run(&args)
    }

    /// Reads the extension composition of the target infobase.
    ///
    /// `ibcmd config extension list` is the only way to read it: Designer has no batch
    /// key that reports installed extensions.
    pub fn infobase_extension_list(&self) -> Result<PlatformCommandResult, IbcmdError> {
        let args = self.authenticated_infobase_args(&["config", "extension", "list"]);
        self.run(&args)
    }

    /// Reads one extension of the target infobase by name.
    pub fn infobase_extension_info(&self, name: &str) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "extension", "info"]);
        push_option_value(&mut args, "--name", name);
        self.run(&args)
    }

    /// Registers a new extension in the target infobase.
    pub fn infobase_extension_create(
        &self,
        name: &str,
        name_prefix: &str,
        synonym: Option<&str>,
        purpose: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "extension", "create"]);
        push_option_value(&mut args, "--name", name);
        push_option_value(&mut args, "--name-prefix", name_prefix);
        if let Some(synonym) = synonym {
            push_option_value(&mut args, "--synonym", synonym);
        }
        if let Some(purpose) = purpose {
            push_option_value(&mut args, "--purpose", purpose);
        }
        self.run(&args)
    }

    /// Removes one extension from the target infobase.
    pub fn infobase_extension_delete(
        &self,
        name: &str,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "extension", "delete"]);
        push_option_value(&mut args, "--name", name);
        self.run(&args)
    }

    /// Sets extension activity in the target infobase.
    pub fn infobase_extension_set_active(
        &self,
        name: &str,
        active: bool,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        self.infobase_extension_set_properties(
            name,
            ExtensionSettings {
                active: Some(active),
                ..Default::default()
            },
        )
    }

    /// Imports a partial file list into the target infobase.
    pub fn config_import_partial(
        &self,
        base_dir: &Path,
        files: &[PathBuf],
        extension: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "import", "files"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        args.push("--partial".to_owned());
        push_option_value(&mut args, "--base-dir", base_dir.display().to_string());
        args.extend(files.iter().map(|path| path.display().to_string()));
        match self.run(&args) {
            Err(IbcmdError::Spawn(ProcessError::SpawnFailed { source, .. }))
                if invocation_too_long(&source) =>
            {
                Err(IbcmdError::PartialImportCommandLineTooLong {
                    file_count: files.len(),
                })
            }
            result => result,
        }
    }

    /// `config apply [--extension <name>] --force --dynamic=disable`: применяет загруженную
    /// конфигурацию к базе данных. Динамическое обновление запрещено всегда
    /// (`INV.USE-CASES.A-DB-UPDATE-NEVER-GOES-DYNAMIC`): если обычное невозможно, утилита
    /// отказывает, и отказ доходит до вызывающего как есть.
    pub fn config_apply(
        &self,
        extension: Option<&str>,
        sessions: SessionTerminate<'_>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "apply"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        args.push("--force".to_owned());
        args.push("--dynamic=disable".to_owned());
        match sessions {
            SessionTerminate::Keep => args.push("--session-terminate=disable".to_owned()),
            SessionTerminate::Force { message } => {
                args.push("--session-terminate=force".to_owned());
                if supports_termination_message(&self.binary) {
                    args.push(format!("--session-terminate-message={message}"));
                }
            }
        }
        self.run(&args)
    }

    /// `config reset [--extension <name>]`: основная конфигурация (или расширение)
    /// возвращается к конфигурации базы данных. Своих ключей, кроме `--extension`, у команды
    /// нет; учётные данные обязательны у базы с пользователями — без них `ibcmd` спрашивает
    /// имя бесконечно (замер 08.10.2026, 8.3.27.2074).
    pub fn config_reset(
        &self,
        extension: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "reset"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        self.run(&args)
    }

    /// Exports a full configuration or extension snapshot from the infobase.
    pub fn config_export_full(
        &self,
        target_dir: &Path,
        extension: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "export"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        args.push("--force".to_owned());
        args.push(target_dir.display().to_string());
        self.run(&args)
    }

    /// Saves the working or database configuration to a CF/CFE artifact.
    pub fn config_save(
        &self,
        target_file: &Path,
        database: bool,
        extension: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "save"]);
        if database {
            args.push("--db".to_owned());
        }
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        args.push(target_file.display().to_string());
        self.run(&args)
    }

    /// Exports a saved CF/CFE file using the `config` mode's target context.
    ///
    /// This is deliberately distinct from `config_export_full`, which reads the
    /// working configuration rather than the saved applied DB snapshot. Platform
    /// 8.3.27 still requires database connection arguments even with `--file`.
    pub fn config_export_file(
        &self,
        source_file: &Path,
        target_dir: &Path,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = vec!["config".to_owned()];
        args.extend(self.base_args());
        args.push("export".to_owned());
        args.extend(self.connection.auth_args());
        args.extend(self.connection.dbms_auth_args());
        args.push(PACKAGE_EXPORT_THREADS_ARG.to_owned());
        args.push(format!("--file={}", source_file.display()));
        args.push(target_dir.display().to_string());
        self.run(&args)
    }

    /// `config export status --base=<file> [--extension=<name>]`: прогноз выгрузки по
    /// изменившемуся относительно файла версий; ответ — в stdout (замер #166).
    pub fn config_export_status(
        &self,
        version_file: &Path,
        extension: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "export", "status"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        args.push(format!("--base={}", version_file.display()));
        self.run_with(&args, &self.execution_policy.for_reading())
    }

    /// `config export info --out=<каталог>`: один файл версий `ConfigDumpInfo.xml` основной
    /// конфигурации в каталог `out_dir` — свежая опись после крупной загрузки (#646). `--out` —
    /// каталог, не файл (замер «Версия формата файла версий», #403). Чтение базы.
    pub fn config_export_info(&self, out_dir: &Path) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "export", "info"]);
        args.push(format!("--out={}", out_dir.display()));
        self.run_with(&args, &self.execution_policy.for_reading())
    }

    /// The same answer as a file: unlike stdout, it is UTF-8 with a BOM in any console code page.
    pub fn config_export_status_to_file(
        &self,
        version_file: &Path,
        out_file: &Path,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "export", "status"]);
        args.push(format!("--base={}", version_file.display()));
        args.push(format!("--out={}", out_file.display()));
        self.run_with(&args, &self.execution_policy.for_reading())
    }

    /// `config export --base=<файл версий> <каталог>`: только изменённое относительно описи
    /// `version_file` и новая полная опись — в каталог, которого ещё нет (замер #646). Когда
    /// нужна полная выгрузка, `ibcmd` отказывает ([`needs_export_status`]) вместо неё.
    pub fn config_export_for_changes(
        &self,
        target_dir: &Path,
        version_file: &Path,
        extension: Option<&str>,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        let mut args = self.authenticated_infobase_args(&["config", "export"]);
        if let Some(extension) = extension {
            push_option_value(&mut args, "--extension", extension);
        }
        args.push(format!("--base={}", version_file.display()));
        args.push(target_dir.display().to_string());
        self.run(&args)
    }

    fn base_args(&self) -> Vec<String> {
        self.connection.infobase_args()
    }

    fn infobase_args(&self, command: &[&str]) -> Vec<String> {
        let mut args = vec!["infobase".to_owned()];
        args.extend(self.base_args());
        args.extend(command.iter().map(|part| (*part).to_owned()));
        args
    }

    fn authenticated_infobase_args(&self, command: &[&str]) -> Vec<String> {
        let mut args = self.infobase_args(command);
        args.extend(self.connection.auth_args());
        args.extend(self.connection.dbms_auth_args());
        args
    }

    fn create_infobase_args(&self) -> Vec<String> {
        let mut args = self.infobase_args(&["create"]);
        if matches!(self.connection, IbcmdConnection::Server { .. }) {
            args.push("--create-database".to_owned());
            if let Some(locale) = &self.locale {
                args.push(format!("--locale={locale}"));
            }
        }
        args.extend(self.connection.auth_args());
        args.extend(self.connection.dbms_auth_args());
        args
    }

    fn run(&self, args: &[String]) -> Result<PlatformCommandResult, IbcmdError> {
        self.run_with(args, &self.execution_policy)
    }

    fn run_with(
        &self,
        args: &[String],
        policy: &ProcessExecutionPolicy,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        self.run_with_file_server_probe(args, policy, file_server_pid)
    }

    fn run_with_file_server_probe(
        &self,
        args: &[String],
        policy: &ProcessExecutionPolicy,
        inspect: FileServerProbe,
    ) -> Result<PlatformCommandResult, IbcmdError> {
        // Единственная точка запуска ibcmd: запрет стоит здесь, а не у методов выгрузки.
        if wipes_the_export_directory(args) {
            return Err(IbcmdError::DirectoryWipingExport);
        }
        if let IbcmdConnection::File { database_path, .. } = &self.connection {
            check_file_server(database_path, &policy.cancellation, inspect)?;
        }
        let mut args_with_data = args.to_vec();
        if let Some(data_path) = &self.data_path {
            args_with_data.insert(1, data_path.display().to_string());
            args_with_data.insert(1, "--data".to_owned());
        }
        let _timing = crate::support::timing::platform(|| ibcmd_operation(args));
        let request = ProcessRequest {
            program: self.binary.clone(),
            args: args_with_data,
            workdir: None,
            stdout_log_path: None,
            stderr_log_path: None,
            startup_probe: None,
            windows_verbatim_args: Vec::new(),
        };
        let execution = if args
            .windows(3)
            .any(|words| words == ["config", "extension", "delete"])
        {
            self.runner.run_with_terminal_confirmation(&request, policy)
        } else {
            // Ввод у ibcmd закрыт: вопрос о пользователе он повторяет без конца.
            self.runner
                .run_with_policy(&request, &policy.stopping_a_repeated_question())
        };
        let mut process = execution.map_err(|error| match error {
            ProcessError::RepeatedQuestion { question, .. } => IbcmdError::UnansweredQuestion {
                target: self.connection.describe_target(),
                question: self.connection.mask_diagnostic(question.trim()),
            },
            error => IbcmdError::Spawn(error),
        })?;
        // Успешный stdout может содержать машинный ответ, например опись изменений.
        if process.outcome().is_err() {
            process.stdout = self.connection.mask_diagnostic(&process.stdout);
            process.stderr = self.connection.mask_diagnostic(&process.stderr);
        }

        Ok(PlatformCommandResult {
            process,
            platform_log_path: None,
            platform_log: None,
            platform_log_read_error: None,
        })
    }
}

// Only fixed labels leave the adapter. Arguments may contain credentials or paths.
fn ibcmd_operation(args: &[String]) -> &'static str {
    let mut words = args.iter().map(String::as_str);
    if words.next() != Some("infobase") {
        return "ibcmd.command";
    }
    loop {
        match words.next() {
            Some("--db-path" | "--dbms" | "--database-server" | "--database-name") => {
                words.next();
            }
            Some("config") => break,
            _ => return "ibcmd.command",
        }
    }
    match (words.next(), words.next()) {
        (Some("generation-id"), _) => "ibcmd.generation",
        (Some("export"), Some("status")) => "ibcmd.forecast",
        (Some("export"), Some("info")) => "ibcmd.inventory",
        (Some("export"), _) => "ibcmd.export",
        (Some("import"), _) => "ibcmd.import",
        (Some("apply"), _) => "ibcmd.apply",
        (Some("reset"), _) => "ibcmd.reset",
        _ => "ibcmd.command",
    }
}

#[cfg(test)]
#[test]
fn verbose_labels_ignore_connection_values() {
    let args = [
        "infobase",
        "--database-name",
        "config",
        "config",
        "export",
        "--password",
        "status",
    ];
    assert_eq!(ibcmd_operation(&args.map(str::to_owned)), "ibcmd.export");
}

fn push_option_value(args: &mut Vec<String>, key: &str, value: impl ToString) {
    args.push(key.to_owned());
    args.push(value.to_string());
}

fn invocation_too_long(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        // CreateProcessW reports the same error for an overlong executable path.
        error.raw_os_error()
            == Some(windows_sys::Win32::Foundation::ERROR_FILENAME_EXCED_RANGE as i32)
    }
    #[cfg(not(windows))]
    {
        error.kind() == std::io::ErrorKind::ArgumentListTooLong
    }
}

/// Неоднозначный отказ `config export --base`. Только `export status` может подтвердить,
/// что нужна полная выгрузка. В Unix -1 означает завершение без кода (например, сигнал).
pub(crate) fn needs_export_status(process: &crate::platform::process::ProcessResult) -> bool {
    process.exit_code == if cfg!(unix) { 255 } else { -1 }
}

/// `config export` with both `--sync` and `--force`: when the platform falls back to a full
/// export it deletes everything in the target directory, foreign files and `.git` included.
fn wipes_the_export_directory(args: &[String]) -> bool {
    let has = |flag: &str| {
        args.iter().any(|arg| {
            arg == flag
                || arg
                    .strip_prefix(flag)
                    .is_some_and(|rest| rest.starts_with('='))
        })
    };
    // `config export` и `config <база> export` (`config_export_file`): export после config.
    let exports = args
        .iter()
        .position(|arg| arg == "config")
        .is_some_and(|config| args[config..].iter().any(|arg| arg == "export"));
    exports && has("--sync") && has("--force")
}

#[cfg(test)]
mod tests {
    use super::{
        wipes_the_export_directory, IbcmdConnection, IbcmdDsl, IbcmdError,
        IbcmdInfobaseCreateStatus,
    };
    use crate::config::model::{InfobaseConfig, InfobaseDbmsConfig};
    #[cfg(not(unix))]
    use crate::domain::infobase_export::RestoreTargetMode;
    #[cfg(unix)]
    use crate::platform::process::ProcessInterruptionSafety;
    use crate::platform::process::{ProcessExecutionPolicy, ProcessExecutor, ProcessRunner};
    use crate::platform::session_list::SessionTerminate;
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    #[test]
    fn only_the_native_ambiguous_export_code_needs_status() {
        let needs_status = |exit_code| {
            super::needs_export_status(&crate::platform::process::ProcessResult {
                exit_code,
                stdout: String::new(),
                stderr: String::new(),
                interruption: None,
            })
        };
        assert_eq!(needs_status(255), cfg!(unix));
        assert_eq!(needs_status(-1), !cfg!(unix));
        assert!(!needs_status(17));
        assert!(!needs_status(0));
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create dirs");
        }
        let staged = path.with_extension("tmp");
        let mut file = fs::File::create(&staged).expect("create script");
        file.write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
            .expect("write script");
        file.sync_all().expect("sync script");
        drop(file);
        make_executable(&staged);
        fs::rename(&staged, path).expect("rename script");
    }

    fn file_connection(path: &str) -> IbcmdConnection {
        IbcmdConnection::from_infobase(&InfobaseConfig::file(path)).expect("connection")
    }

    #[test]
    fn ibcmd_connection_from_file_path() {
        let ibcmd = file_connection("File=/tmp/ib");

        assert_eq!(ibcmd.args(), vec!["--db-path", "/tmp/ib"]);
    }

    #[test]
    fn ibcmd_connection_from_server_uses_dbms_contract() {
        let ibcmd = IbcmdConnection::from_infobase(&InfobaseConfig::server(
            "Srvr=demo;Ref=test",
            InfobaseDbmsConfig::new("PostgreSQL", "localhost", "demo")
                .with_credentials(Some("postgres".to_owned()), Some("secret".to_owned())),
        ))
        .expect("connection");

        assert_eq!(
            ibcmd.args(),
            vec![
                "--dbms",
                "PostgreSQL",
                "--database-server",
                "localhost",
                "--database-name",
                "demo",
                "--database-user",
                "postgres",
                "--database-password",
                "secret"
            ]
        );
    }

    #[test]
    fn a_server_refusal_masks_both_passwords() {
        let connection = IbcmdConnection::from_infobase(
            &InfobaseConfig::server(
                "Srvr=demo;Ref=test",
                InfobaseDbmsConfig::new("PostgreSQL", "localhost", "demo")
                    .with_credentials(None, Some("db-secret".to_owned())),
            )
            .with_credentials(Some("test".to_owned()), Some("ib-secret".to_owned())),
        )
        .expect("connection");
        assert_eq!(
            connection.mask_diagnostic("Отказ: ib-secret, db-secret"),
            "Отказ: ***, ***"
        );
    }

    #[test]
    fn ibcmd_connection_includes_auth_args() {
        let ibcmd = IbcmdConnection::from_infobase(
            &InfobaseConfig::file("File=/tmp/ib")
                .with_credentials(Some("admin".to_owned()), Some("secret".to_owned())),
        )
        .expect("connection");

        assert_eq!(
            ibcmd.args(),
            vec![
                "--db-path",
                "/tmp/ib",
                "--user",
                "admin",
                "--password",
                "secret"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn config_import_full_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_import_full(dir.path(), Some("Ext"))
            .expect("import");

        let args = fs::read_to_string(args_log).expect("args");
        assert!(args.contains("config"));
        assert!(args.contains("import"));
        assert!(args.contains("infobase\n--db-path\n/ib\nconfig\nimport"));
        assert!(args.contains("--extension\nExt"));
    }

    #[cfg(unix)]
    #[test]
    fn config_import_partial_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );
        let files = vec![PathBuf::from("Catalogs/Items.xml")];

        dsl.config_import_partial(dir.path(), &files, None)
            .expect("import");

        let args = fs::read_to_string(args_log).expect("args");
        assert!(args.contains("import"));
        assert!(args.contains("files"));
        assert!(args.contains("--partial"));
        assert!(args.contains("--base-dir\n"));
        assert!(args.contains("Catalogs/Items.xml"));
    }

    #[cfg(unix)]
    #[test]
    fn config_apply_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_apply(None, SessionTerminate::Keep)
            .expect("apply");

        let args = fs::read_to_string(args_log).expect("args");
        assert!(args.contains("apply"));
        assert!(args.contains("--force"));
        assert!(args.contains("--force\n--dynamic=disable"), "{args}");
    }

    /// Каждое `config apply` запрещает динамическое обновление — у основной конфигурации и
    /// у расширения (`INV.USE-CASES.A-DB-UPDATE-NEVER-GOES-DYNAMIC`).
    #[test]
    fn config_apply_always_forbids_dynamic_update() {
        let runner = CapturingRunner::default();
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            file_connection("File=./ib"),
            &runner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_apply(None, SessionTerminate::Keep)
            .expect("apply the configuration");
        dsl.config_apply(Some("ext"), SessionTerminate::Keep)
            .expect("apply the extension");

        let requests = runner.requests.borrow();
        assert_eq!(requests.len(), 2);
        for (request, extension) in requests.iter().zip([None, Some("ext")]) {
            let args = &request.args;
            let apply = args
                .iter()
                .position(|arg| arg == "apply")
                .expect("config apply");
            assert_eq!(args[apply - 1], "config", "{args:?}");
            let tail: Vec<&str> = args[apply + 1..].iter().map(String::as_str).collect();
            let expected: Vec<&str> = match extension {
                Some(name) => vec![
                    "--extension",
                    name,
                    "--force",
                    "--dynamic=disable",
                    "--session-terminate=disable",
                ],
                None => vec![
                    "--force",
                    "--dynamic=disable",
                    "--session-terminate=disable",
                ],
            };
            assert_eq!(tail, expected, "{args:?}");
        }
    }

    /// Без принуждения `ibcmd` слышит явный запрет завершать сеансы; с ним — ключ завершения
    /// и всегда сообщение: без него `ibcmd` с 8.3.25 ждёт ввода
    /// (`INV.CLI.APPLY-SESSIONS-GOVERNS-FOREIGN-SESSIONS`).
    #[test]
    fn termination_messages_require_ibcmd_8_3_25() {
        assert!(!super::supports_termination_message(std::path::Path::new(
            "8.3.24.1819/bin/ibcmd"
        )));
        assert!(super::supports_termination_message(std::path::Path::new(
            "8.3.25.1633/bin/ibcmd"
        )));
    }

    #[test]
    fn config_apply_names_what_it_does_with_foreign_sessions() {
        let runner = CapturingRunner::default();
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            file_connection("File=./ib"),
            &runner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_apply(None, SessionTerminate::Force { message: "bye" })
            .expect("apply with the sessions ended");

        let requests = runner.requests.borrow();
        let args = &requests[0].args;
        let tail: Vec<&str> = args[args.len() - 4..].iter().map(String::as_str).collect();
        assert_eq!(
            tail,
            [
                "--force",
                "--dynamic=disable",
                "--session-terminate=force",
                "--session-terminate-message=bye"
            ],
            "{args:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn config_reset_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_reset(Some("Patch")).expect("reset");

        let args = fs::read_to_string(args_log).expect("args");
        let lines: Vec<&str> = args.lines().collect();
        assert_eq!(lines.first(), Some(&"infobase"), "{args}");
        let config = lines
            .iter()
            .position(|line| *line == "config")
            .expect("config");
        assert_eq!(lines.get(config + 1), Some(&"reset"), "{args}");
        assert!(args.contains("--extension\nPatch"), "{args}");
        assert!(!args.contains("--force"), "{args}");
    }

    #[cfg(unix)]
    #[test]
    fn config_export_full_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_export_full(dir.path(), None).expect("export");

        let args = fs::read_to_string(args_log).expect("args");
        assert!(args.contains("export"));
        assert!(args.contains("--force"));
        assert!(!args.contains("--threads"), "{args}");
    }

    /// Страж #481: один поток только у разбора пакета (#476); выгрузка из базы ключа не несёт.
    #[cfg(unix)]
    #[test]
    fn only_the_package_export_is_single_threaded() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let calls_log = dir.path().join("calls.log");
        write_script(
            &script,
            &format!(
                "printf '%s ' \"$@\" >> \"{log}\"\nprintf '\\n' >> \"{log}\"\nexit 0",
                log = calls_log.display()
            ),
        );
        let runner = ProcessExecutor;
        let dsl = IbcmdDsl::new(
            script,
            file_connection("File=/ib"),
            &runner,
            ProcessExecutionPolicy::default(),
        );
        let target = dir.path().join("xml");

        for extension in [None, Some("ext")] {
            dsl.config_export_full(&target, extension).expect("full");
            dsl.config_export_for_changes(&target, &dir.path().join("cdi.xml"), extension)
                .expect("incremental");
        }
        dsl.config_export_file(&dir.path().join("package.cf"), &target)
            .expect("package");

        let calls = fs::read_to_string(calls_log).expect("calls");
        let exports = calls
            .lines()
            .filter(|call| call.contains(" export "))
            .collect::<Vec<_>>();
        assert_eq!(exports.len(), 5, "{calls}");
        for call in exports {
            assert_eq!(
                call.contains("--threads"),
                call.contains("--file="),
                "{call}"
            );
            if call.contains("--file=") {
                assert!(call.contains(" --threads=1 "), "{call}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn config_export_file_uses_config_mode_and_the_target_context() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        let source = dir.path().join("database.cfe");
        let target = dir.path().join("xml");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let dsl = IbcmdDsl::new(
            script,
            file_connection("File=/ib"),
            &runner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_export_file(&source, &target)
            .expect("offline export");

        let args = fs::read_to_string(args_log).expect("args");
        let args = args.lines().collect::<Vec<_>>();
        assert_eq!(
            args,
            vec![
                "config",
                "--db-path",
                "/ib",
                "export",
                "--threads=1",
                format!("--file={}", source.display()).as_str(),
                target.to_str().expect("utf8 target"),
            ]
        );
    }

    #[derive(Default)]
    struct CapturingRunner {
        requests: std::cell::RefCell<Vec<crate::platform::process::ProcessRequest>>,
        spawn_error: Option<i32>,
    }

    #[cfg(not(unix))]
    #[test]
    fn dt_transfers_without_a_measured_lock_probe_never_dispatch() {
        let runner = CapturingRunner::default();
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            file_connection("File=./ib"),
            &runner,
            ProcessExecutionPolicy::default(),
        );
        assert!(matches!(
            dsl.dump_infobase(Path::new("base.dt")),
            Err(IbcmdError::SnapshotUnsupported)
        ));
        for mode in [RestoreTargetMode::Create, RestoreTargetMode::Replace] {
            assert!(matches!(
                dsl.restore_infobase(Path::new("base.dt"), mode),
                Err(IbcmdError::SnapshotUnsupported)
            ));
        }
        assert!(runner.requests.borrow().is_empty());
        assert!(matches!(
            super::dt_transfer_refusal(),
            Some(IbcmdError::SnapshotUnsupported)
        ));
    }

    #[test]
    fn a_lock_without_an_owning_process_names_an_unknown_holder() {
        let busy = IbcmdError::SnapshotBusy {
            path: PathBuf::from("ib/1Cv8.1CD"),
            pid: None,
        };
        let text = busy.to_string();
        assert!(text.contains("an unknown holder"), "{text}");
        assert!(!text.contains("-1"), "{text}");
        let held = IbcmdError::SnapshotBusy {
            path: PathBuf::from("ib/1Cv8.1CD"),
            pid: Some(4242),
        };
        assert!(held.to_string().contains("process 4242"));
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_snapshot_source_or_failed_probe_never_dispatches() {
        let root = tempdir().expect("tempdir");
        let runner = CapturingRunner::default();
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            IbcmdConnection::File {
                database_path: root.path().to_path_buf(),
                user: None,
                password: None,
            },
            &runner,
            ProcessExecutionPolicy::default(),
        );
        assert!(matches!(
            dsl.dump_infobase(Path::new("base.dt")),
            Err(IbcmdError::SnapshotProbe { .. })
        ));
        // A directory is not an absent database that restore may create.
        std::fs::create_dir(root.path().join("1Cv8.1CD")).expect("invalid database");
        assert!(matches!(
            dsl.dump_infobase(Path::new("base.dt")),
            Err(IbcmdError::SnapshotProbe { .. })
        ));
        assert!(runner.requests.borrow().is_empty());
    }

    #[test]
    fn unavailable_ibsrv_inspection_never_dispatches_ibcmd() {
        use super::FileServerProbe;
        use crate::platform::service::ProcessInspectionError;

        let runner = CapturingRunner::default();
        let policy = ProcessExecutionPolicy::default();
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            IbcmdConnection::File {
                database_path: PathBuf::from("base"),
                user: None,
                password: None,
            },
            &runner,
            policy.clone(),
        );

        let cases: [(FileServerProbe, &str); 2] = [
            (
                |_, _| Err(ProcessInspectionError::Inventory.into()),
                "process inventory unavailable",
            ),
            (
                |_, _| Err(ProcessInspectionError::Process(42).into()),
                "could not inspect ibsrv pid 42",
            ),
        ];
        for (inspect, expected) in cases {
            let result = dsl.run_with_file_server_probe(&["infobase".to_owned()], &policy, inspect);
            assert!(matches!(
                result,
                Err(IbcmdError::FileServerUnverified { reason, .. }) if reason == expected
            ));
            assert!(runner.requests.borrow().is_empty());
        }
    }

    impl ProcessRunner for CapturingRunner {
        fn run_with_policy(
            &self,
            request: &crate::platform::process::ProcessRequest,
            _policy: &ProcessExecutionPolicy,
        ) -> Result<crate::platform::process::ProcessResult, crate::platform::process::ProcessError>
        {
            let mut seen = request.clone();
            seen.args = crate::support::path::child_line(&request.args, None)
                .map_err(
                    |source| crate::platform::process::ProcessError::UnexpressiblePath {
                        cmd: String::new(),
                        source,
                    },
                )?
                .args
                .into_iter()
                .map(std::borrow::Cow::into_owned)
                .collect();
            self.requests.borrow_mut().push(seen);
            if let Some(code) = self.spawn_error {
                return Err(crate::platform::process::ProcessError::SpawnFailed {
                    cmd: request.args.join(" "),
                    source: std::io::Error::from_raw_os_error(code),
                });
            }
            Ok(crate::platform::process::ProcessResult {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
                interruption: None,
            })
        }

        fn spawn(
            &self,
            _request: &crate::platform::process::ProcessRequest,
            _work: &crate::platform::process::WorkGiven,
        ) -> Result<crate::platform::process::SpawnResult, crate::platform::process::ProcessError>
        {
            panic!("ibcmd must run synchronously")
        }
    }

    /// Исполнитель, у которого процесс повторяет вопрос на закрытом вводе: запоминает
    /// аргументы и признак политики у каждого запуска.
    #[derive(Default)]
    struct AskingRunner {
        runs: std::cell::RefCell<Vec<(Vec<String>, bool)>>,
    }

    impl ProcessRunner for AskingRunner {
        fn run_with_policy(
            &self,
            request: &crate::platform::process::ProcessRequest,
            policy: &ProcessExecutionPolicy,
        ) -> Result<crate::platform::process::ProcessResult, crate::platform::process::ProcessError>
        {
            self.runs
                .borrow_mut()
                .push((request.args.clone(), policy.stops_a_repeated_question));
            Err(crate::platform::process::ProcessError::RepeatedQuestion {
                cmd: "ibcmd".to_owned(),
                question: "Имя пользователя: ".to_owned(),
            })
        }

        fn spawn(
            &self,
            _request: &crate::platform::process::ProcessRequest,
            _work: &crate::platform::process::WorkGiven,
        ) -> Result<crate::platform::process::SpawnResult, crate::platform::process::ProcessError>
        {
            panic!("ibcmd must run synchronously")
        }
    }

    /// Каждый запуск `ibcmd` снимает повторённый вопрос, и ответ — отказ окружения со слоем
    /// `infobase_user`, который называет базу и ключи, которые нужно объявить
    /// (`INV.PLATFORM.A-REPEATED-IBCMD-QUESTION-IS-AN-INFOBASE-USER-REFUSAL`).
    #[test]
    fn every_ibcmd_run_stops_a_repeated_question_as_an_infobase_user_refusal() {
        use crate::support::error::{AppError, EnvironmentLayer};

        let runner = AskingRunner::default();
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            file_connection("File=./ib"),
            &runner,
            ProcessExecutionPolicy::default(),
        )
        .with_data_path(PathBuf::from("data"));
        let target = Path::new("target");
        let errors = [
            dsl.config_generation_id(None).map(|_| ()),
            dsl.config_generation_id(Some("ext")).map(|_| ()),
            dsl.config_export_full(target, None).map(|_| ()),
            dsl.config_export_status(target, None).map(|_| ()),
            dsl.config_export_info(target).map(|_| ()),
            dsl.config_export_for_changes(target, target, None)
                .map(|_| ()),
            dsl.config_import_full(target, None).map(|_| ()),
            dsl.config_import_partial(target, &[PathBuf::from("a.xml")], None)
                .map(|_| ()),
            dsl.config_apply(None, SessionTerminate::Keep).map(|_| ()),
            dsl.config_reset(None).map(|_| ()),
            dsl.config_save(target, true, None).map(|_| ()),
            dsl.config_export_file(target, target).map(|_| ()),
            dsl.infobase_extension_list().map(|_| ()),
            dsl.infobase_extension_info("ext").map(|_| ()),
            dsl.infobase_extension_set_active("ext", true).map(|_| ()),
            dsl.infobase_create(None).map(|_| ()),
            dsl.ensure_infobase_create().map(|_| ()),
        ];

        let runs = runner.runs.borrow();
        assert_eq!(runs.len(), errors.len());
        assert!(runs.iter().all(|(_, stops)| *stops), "{runs:?}");
        for error in errors {
            let error = error.expect_err("the question is a refusal");
            assert!(
                matches!(&error, IbcmdError::UnansweredQuestion { target, question }
                    if target.contains("with no configured infobase user")
                        && question == "Имя пользователя:"),
                "{error:?}"
            );
            let app = AppError::from(error);
            assert_eq!(
                app.environment_layer(),
                Some(EnvironmentLayer::InfobaseUser)
            );
            let text = app.to_string();
            assert!(text.starts_with("environment unavailable: "), "{text}");
            assert!(text.contains("infobases.<name>.user"), "{text}");
            assert!(text.contains("v8project.local.yaml"), "{text}");
        }
    }

    /// Объявленные пользователь и пароль доходят до `config generation-id`: вопроса тогда нет.
    #[test]
    fn the_generation_question_carries_the_declared_credentials() {
        let runner = CapturingRunner::default();
        let mut infobase = InfobaseConfig::file("File=./ib");
        infobase.user = Some("Админ".to_owned());
        infobase.password = Some("secret".to_owned());
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            IbcmdConnection::from_infobase(&infobase).expect("connection"),
            &runner,
            ProcessExecutionPolicy::default(),
        );

        let _ = dsl.config_generation_id(None).expect("generation");

        let args = runner.requests.borrow()[0].args.join("\n");
        assert!(args.contains("generation-id"), "{args}");
        assert!(args.contains("--user\nАдмин"), "{args}");
        assert!(args.contains("--password\nsecret"), "{args}");
    }

    #[test]
    fn config_import_partial_reports_oversized_argv_without_retries() {
        #[cfg(windows)]
        let code = windows_sys::Win32::Foundation::ERROR_FILENAME_EXCED_RANGE as i32;
        #[cfg(unix)]
        let code = libc::E2BIG;
        let runner = CapturingRunner {
            spawn_error: Some(code),
            ..Default::default()
        };
        let dsl = IbcmdDsl::new(
            "ibcmd".into(),
            file_connection("File=./ib"),
            &runner,
            ProcessExecutionPolicy::default(),
        );
        let files: Vec<_> = (0..1000)
            .map(|index| {
                PathBuf::from(format!("CommonModules/LongConfigurationPath{index:04}.xml"))
            })
            .collect();

        let error = dsl
            .config_import_partial(Path::new("sources"), &files, None)
            .expect_err("oversized list must be refused")
            .to_string();

        let requests = runner.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].args.contains(&"--partial".to_owned()));
        assert!(
            error.contains("1000 files"),
            "{}",
            error.chars().take(300).collect::<String>()
        );
        assert!(error.contains("command-line or executable path limit"));
        assert!(!error.contains("LongConfigurationPath"));
    }

    #[cfg(windows)]
    #[test]
    fn config_save_passes_windows_paths_without_verbatim_prefix() {
        for (target, expected) in [
            (
                r"\\?\C:\Каталог с пробелами\конфигурация.cf",
                r"C:\Каталог с пробелами\конфигурация.cf",
            ),
            (
                r"\\?\UNC\server\share\Каталог с пробелами\конфигурация.cf",
                r"\\server\share\Каталог с пробелами\конфигурация.cf",
            ),
            (
                r"C:\Каталог с пробелами\конфигурация.cf",
                r"C:\Каталог с пробелами\конфигурация.cf",
            ),
        ] {
            let runner = CapturingRunner::default();
            let dsl = IbcmdDsl::new(
                "ibcmd.exe".into(),
                file_connection("File=C:/ib"),
                &runner,
                ProcessExecutionPolicy::default(),
            );

            dsl.config_save(Path::new(target), false, None)
                .expect("save configuration");

            let requests = runner.requests.borrow();
            assert_eq!(requests.len(), 1);
            assert_eq!(
                requests[0].args.last().map(String::as_str),
                Some(expected),
                "{target}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn config_save_builds_expected_args_for_database_extension() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        let target = dir.path().join("database.cfe");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        dsl.config_save(&target, true, Some("SalesAddon"))
            .expect("save database extension");

        let args = fs::read_to_string(args_log)
            .expect("args")
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            vec![
                "infobase",
                "--db-path",
                "/ib",
                "config",
                "save",
                "--db",
                "--extension",
                "SalesAddon",
                target.to_str().expect("utf-8 target"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn config_save_preserves_auth_and_data_path_conventions() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        let target = dir.path().join("working.cf");
        let data_path = dir.path().join("ibcmd-data");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = IbcmdConnection::from_infobase(
            &InfobaseConfig::file("File=/ib")
                .with_credentials(Some("admin".to_owned()), Some("secret".to_owned())),
        )
        .expect("connection");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        )
        .with_data_path(data_path.clone());

        dsl.config_save(&target, false, None)
            .expect("save working configuration");

        let args = fs::read_to_string(args_log)
            .expect("args")
            .lines()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            vec![
                "infobase".to_owned(),
                "--data".to_owned(),
                data_path.display().to_string(),
                "--db-path".to_owned(),
                "/ib".to_owned(),
                "config".to_owned(),
                "save".to_owned(),
                "--user".to_owned(),
                "admin".to_owned(),
                "--password".to_owned(),
                "secret".to_owned(),
                target.display().to_string(),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn config_export_full_with_data_path_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        let data_path = dir.path().join("ibcmd-data");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        )
        .with_data_path(data_path.clone());

        dsl.config_export_full(dir.path(), None).expect("export");

        let args = fs::read_to_string(args_log).expect("args");
        let args = args.lines().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(
            args,
            vec![
                "infobase".to_owned(),
                "--data".to_owned(),
                data_path.display().to_string(),
                "--db-path".to_owned(),
                "/ib".to_owned(),
                "config".to_owned(),
                "export".to_owned(),
                "--force".to_owned(),
                dir.path().display().to_string(),
            ]
        );
    }

    /// Сборка пакета из XML всегда несёт `--out`: без него та же команда загрузила бы
    /// исходники в базу (замер #182).
    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn config_export_full_repeatedly_executes_fresh_script_without_etxtbsy() {
        for _ in 0..32 {
            let dir = tempdir().expect("tempdir");
            let script = dir.path().join("ibcmd");
            let args_log = dir.path().join("args.log");
            write_script(
                &script,
                &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
            );
            let runner = ProcessExecutor;
            let conn = file_connection("File=/ib");
            let dsl = IbcmdDsl::new(
                script,
                conn,
                &runner as &dyn ProcessRunner,
                ProcessExecutionPolicy::default(),
            );

            dsl.config_export_full(dir.path(), None).expect("export");

            let args = fs::read_to_string(args_log).expect("args");
            assert!(args.contains("export"));
            assert!(args.contains("--force"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn config_export_for_changes_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let base = dir.path().join("ConfigDumpInfo.xml");
        dsl.config_export_for_changes(&dir.path().join("out"), &base, None)
            .expect("export");

        let args = fs::read_to_string(args_log).expect("args");
        assert!(
            args.contains(&format!(
                "--base={}\n{}\n",
                base.display(),
                dir.path().join("out").display()
            )),
            "{args}"
        );
        assert!(!args.contains("--sync"), "{args}");
        assert!(!args.contains("--threads"), "{args}");
        assert!(!args.contains("--force"), "{args}");
    }

    #[cfg(unix)]
    #[test]
    fn a_sync_export_with_force_is_never_started() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let started = dir.path().join("started");
        write_script(&script, &format!("touch \"{}\"\nexit 0", started.display()));
        let runner = ProcessExecutor;
        let dsl = IbcmdDsl::new(
            script,
            file_connection("File=/ib"),
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let mut args = dsl.authenticated_infobase_args(&["config", "export"]);
        args.extend(["--sync", "--force", "/target"].map(str::to_owned));
        let error = dsl.run(&args).expect_err("the wiping export is refused");

        assert!(
            matches!(error, IbcmdError::DirectoryWipingExport),
            "{error}"
        );
        assert!(!started.exists(), "ibcmd must not be started");
    }

    /// Сочетание ловится в любом написании ключей и в обеих формах `config … export`;
    /// `--sync` и `--force` поодиночке и не-выгрузка разрешены.
    #[test]
    fn the_wiping_export_is_recognised_in_every_spelling() {
        let args = |parts: &[&str]| {
            parts
                .iter()
                .map(|part| (*part).to_owned())
                .collect::<Vec<_>>()
        };
        for wiping in [
            args(&[
                "infobase",
                "--db-path",
                "/ib",
                "config",
                "export",
                "--sync",
                "--force",
                "/t",
            ]),
            args(&[
                "config",
                "--db-path=/ib",
                "export",
                "--force",
                "--sync",
                "/t",
            ]),
            args(&[
                "infobase",
                "config",
                "export",
                "--sync=yes",
                "--force=yes",
                "/t",
            ]),
        ] {
            assert!(wipes_the_export_directory(&wiping), "{wiping:?}");
        }
        for allowed in [
            args(&["infobase", "config", "export", "--sync", "/t"]),
            args(&["infobase", "config", "export", "--force", "/t"]),
            args(&["infobase", "config", "import", "--sync", "--force", "/t"]),
            args(&["infobase", "config", "export", "--forced", "--sync", "/t"]),
        ] {
            assert!(!wipes_the_export_directory(&allowed), "{allowed:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_returns_stdout_stderr_without_platform_log() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        write_script(&script, "echo out; echo err 1>&2; exit 7");
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let result = dsl
            .config_apply(None, SessionTerminate::Keep)
            .expect("apply");

        assert_eq!(result.process.exit_code, 7);
        assert_eq!(result.process.stdout.trim(), "out");
        assert_eq!(result.process.stderr.trim(), "err");
        assert!(result.platform_log_path.is_none());
        assert!(result.platform_log.is_none());
        assert!(result.platform_log_read_error.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn infobase_create_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let outcome = dsl.ensure_infobase_create().expect("create");

        let args = fs::read_to_string(args_log).expect("args");
        assert!(
            matches!(outcome.status, IbcmdInfobaseCreateStatus::Created),
            "{outcome:?}"
        );
        assert!(args.contains("infobase"));
        assert!(args.contains("create"));
        assert!(args.contains("infobase\n--db-path\n/ib\ncreate"));
    }

    /// `infobase create` с импортом — ключи замера: `--import=<каталог> --apply --force`;
    /// исход только по коду выхода, второго вопроса к базе нет.
    #[cfg(unix)]
    #[test]
    fn infobase_create_with_import_passes_the_measured_keys_and_asks_nothing_more() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!(
                "printf '%s\\n' \"$@\" >> \"{}\"\nexit 255",
                args_log.display()
            ),
        );
        let runner = ProcessExecutor;
        let dsl = IbcmdDsl::new(
            script,
            file_connection("File=/ib"),
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let result = dsl
            .infobase_create(Some(std::path::Path::new("/src/main")))
            .expect("create");

        assert_eq!(result.process.exit_code, 255);
        let args = fs::read_to_string(args_log).expect("args");
        assert_eq!(
            args,
            "infobase\n--db-path\n/ib\ncreate\n--import=/src/main\n--apply\n--force\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn server_infobase_create_adds_create_database_and_asks_the_infobase() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        // The create fails and the infobase still reads, so it was already there. The message
        // the platform prints plays no part.
        write_script(
            &script,
            &format!(
                "printf '%s\\n' \"$@\" >> \"{}\"\nif printf '%s' \"$*\" | grep -F -q -- 'generation-id'; then exit 0; fi\nprintf 'already exists\\n' >&2\nexit 17",
                args_log.display()
            ),
        );
        let runner = ProcessExecutor;
        let conn = IbcmdConnection::from_infobase(&InfobaseConfig::server(
            "Srvr=demo;Ref=test",
            InfobaseDbmsConfig::new("PostgreSQL", "localhost", "demo")
                .with_credentials(Some("postgres".to_owned()), Some("secret".to_owned())),
        ))
        .expect("connection");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let outcome = dsl.ensure_infobase_create().expect("ensure");

        assert!(
            matches!(outcome.status, IbcmdInfobaseCreateStatus::AlreadyExists),
            "{outcome:?}"
        );
        let args = fs::read_to_string(args_log).expect("args");
        assert!(args.contains("--create-database"));
        assert!(args.contains("--dbms\nPostgreSQL"));
        assert!(args.contains("--database-server\nlocalhost"));
        assert!(args.contains("--database-name\ndemo"));
        assert!(args.contains("--database-user\npostgres"));
        assert!(args.contains("--database-password\nsecret"));
    }

    /// Two tests used to stand here, proving that the phrase «уже существует» was benign in
    /// upper case and that «ошибка авторизации» next to it was not. Both read the platform's
    /// wording, which DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES forbids, and the fact they protected is now asked of the
    /// infobase instead.
    #[cfg(unix)]
    #[test]
    fn a_failed_create_over_a_readable_infobase_is_already_there() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        // Creation fails; reading the generation id succeeds. No message says so.
        write_script(
            &script,
            &format!(
                "printf '%s\\n' \"$@\" >> \"{}\"\nif [ \"$2\" = \"create\" ] || [ \"$1\" = \"create\" ]; then exit 255; fi\nif printf '%s' \"$*\" | grep -F -q -- 'generation-id'; then exit 0; fi\nexit 255",
                args_log.display()
            ),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let outcome = dsl.ensure_infobase_create().expect("create outcome");

        assert!(
            matches!(outcome.status, IbcmdInfobaseCreateStatus::AlreadyExists),
            "{outcome:?}"
        );
        let args = fs::read_to_string(&args_log).expect("args");
        assert!(
            args.contains("generation-id"),
            "the question is asked of the infobase: {args}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_create_over_an_unreadable_infobase_stays_a_failure() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        // Everything fails, including the read — an unwritable path and a wrong user both land
        // here, and neither is silently turned into "already there".
        write_script(&script, "exit 255");
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        let outcome = dsl.ensure_infobase_create().expect("create outcome");

        assert!(
            matches!(outcome.status, IbcmdInfobaseCreateStatus::Failed),
            "{outcome:?}"
        );
    }

    /// Политика создания базы в работе: критическая, с отменой теста.
    #[cfg(unix)]
    fn critical_policy(
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> ProcessExecutionPolicy {
        ProcessExecutionPolicy {
            cancellation: cancellation.clone(),
            safety: ProcessInterruptionSafety::CriticalNonAbortable,
            ..ProcessExecutionPolicy::default()
        }
    }

    /// Создание, отложившее отмену и отказавшее, не теряет своего результата: вопрос, есть
    /// ли база, после отмены уже не запускается, и ответ несёт код создания и его отсрочку.
    #[cfg(unix)]
    #[test]
    fn a_create_that_deferred_a_cancel_keeps_its_result_when_the_question_is_refused() {
        use crate::platform::process::{
            HeldCommand, ProcessError, ProcessInterruption, ProcessInterruptionReason,
        };

        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        let held = HeldCommand::in_dir(dir.path());
        write_script(
            &script,
            &format!(
                "args=\"$*\"\nprintf '%s\\n' \"$args\" >> \"{}\"\n{}exit 0",
                args_log.display(),
                held.script_branch("create", 255)
            ),
        );
        let cancellation = tokio_util::sync::CancellationToken::new();
        let runner = ProcessExecutor;
        let dsl = IbcmdDsl::new(
            script,
            file_connection("File=/ib"),
            &runner as &dyn ProcessRunner,
            critical_policy(&cancellation),
        );
        let outcome = held
            .interrupt_during(cancellation, || dsl.ensure_infobase_create())
            .expect("the create ran");

        assert!(
            matches!(
                outcome.status,
                IbcmdInfobaseCreateStatus::Unconfirmed(ProcessError::Cancelled {
                    delivered: false,
                    ..
                })
            ),
            "{outcome:?}"
        );
        assert_eq!(outcome.result.process.exit_code, 255);
        assert_eq!(
            outcome.result.process.interruption,
            Some(ProcessInterruption::deferred(
                ProcessInterruptionReason::Cancelled
            ))
        );
        let args = fs::read_to_string(&args_log).expect("args");
        assert!(!args.contains("generation-id"), "{args}");
    }

    /// Вопрос после неудачного создания только читает базу: отмена обрывает его, не
    /// дожидаясь конца, и ответ остаётся без подтверждения.
    #[cfg(unix)]
    #[test]
    fn a_cancel_cuts_the_question_after_a_failed_create() {
        use crate::platform::process::{HeldCommand, ProcessError};

        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let held = HeldCommand::in_dir(dir.path());
        write_script(
            &script,
            &format!(
                "args=\"$*\"\nif printf '%s' \"$args\" | grep -F -q -- 'create'; then exit 255; fi\n{}exit 0",
                held.script_branch("generation-id", 0)
            ),
        );
        let cancellation = tokio_util::sync::CancellationToken::new();
        let runner = ProcessExecutor;
        let dsl = IbcmdDsl::new(
            script,
            file_connection("File=/ib"),
            &runner as &dyn ProcessRunner,
            critical_policy(&cancellation),
        );
        let operator = held.cancel_when_started(cancellation);
        let started = std::time::Instant::now();

        let outcome = dsl.ensure_infobase_create().expect("the create ran");
        assert!(
            operator.join().expect("operator thread"),
            "the question never started"
        );

        assert!(
            matches!(
                outcome.status,
                IbcmdInfobaseCreateStatus::Unconfirmed(ProcessError::Cancelled {
                    delivered: true,
                    ..
                })
            ),
            "{outcome:?}"
        );
        assert_eq!(outcome.result.process.exit_code, 255);
        assert!(outcome.result.process.interruption.is_none());
        // Критический вопрос дождался бы отпуска — полминуты; снятый кончается сразу.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "the question was waited for: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn infobase_extension_update_properties_builds_expected_args() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("ibcmd");
        let args_log = dir.path().join("args.log");
        write_script(
            &script,
            &format!("printf '%s\\n' \"$@\" > \"{}\"\nexit 0", args_log.display()),
        );
        let runner = ProcessExecutor;
        let conn = file_connection("File=/ib");
        let dsl = IbcmdDsl::new(
            script,
            conn,
            &runner as &dyn ProcessRunner,
            ProcessExecutionPolicy::default(),
        );

        dsl.infobase_extension_update_properties("client_mcp", false, Some(false))
            .expect("update");

        let args = fs::read_to_string(args_log).expect("args");
        assert!(args.contains("extension"));
        assert!(args.contains("update"));
        assert!(args.contains("infobase\n--db-path\n/ib\nconfig\nextension\nupdate"));
        assert!(args.contains("--name\nclient_mcp"));
        assert!(args.contains("--safe-mode\nno"));
        assert!(args.contains("--unsafe-action-protection\nno"));
    }
}
