use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::domain::capability::SessionEndpoint;
use crate::domain::source_history::{Analysis, HistoryReply, Query};
use crate::platform::process::{
    GateProbes, ProcessExecutionPolicy, ProcessInterruptionSafety, WorkGiven,
};
use crate::support::error::AppError;

/// Identifies the logical command being executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandName {
    Bootstrap,
    ToolsDownload,
    Init,
    Extensions,
    Build,
    Apply,
    Reset,
    Diff,
    Load,
    Dist,
    Test,
    Dump,
    InfobaseConfigurationExport,
    InfobaseCheck,
    InfobaseSnapshot,
    InfobaseDump,
    InfobaseRestore,
    Convert,
    Artifacts,
    Syntax,
    Launch,
    Publish,
    Platforms,
    DbmsStart,
    DbmsStatus,
    DbmsStop,
    DbmsRestart,
    StandaloneStart,
    StandaloneStatus,
    StandaloneStop,
    StandaloneRestart,
    ClusterStart,
    ClusterStatus,
    ClusterStop,
    ClusterRestart,
    WebStart,
    WebStatus,
    WebStop,
    WebRestart,
    DebugServerStart,
    DebugServerStatus,
    DebugServerStop,
    AgentHold,
    AgentRelease,
    AgentStop,
    AgentStatus,
    RepoBind,
    RepoUnbind,
    RepoLock,
    RepoUnlock,
    RepoCommit,
    CacheClean,
    RepoLocks,
    SessionsList,
    SessionsTerminate,
    SessionsDeny,
    SessionsAllow,
    Status,
}

/// Меняет ли команда стенд под `localPath` и берёт ли поэтому его замок.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandChange {
    /// Управление службой берёт замок стенда без замка `workPath`.
    Always,
    /// Только у базы управляемого стенда: `infobase create`.
    WhenManaged,
    /// Принудительное обновление файловой ИБ может остановить её Apache.
    WhenForcedFileUpdate,
    Never,
}

impl CommandName {
    /// Меняет ли команда стенд. Перечень полный: новая команда решает это явно.
    pub const fn stand_change(self) -> StandChange {
        match self {
            Self::DbmsStart
            | Self::DbmsStop
            | Self::DbmsRestart
            | Self::StandaloneStart
            | Self::StandaloneStop
            | Self::StandaloneRestart
            | Self::ClusterStart
            | Self::ClusterStop
            | Self::ClusterRestart
            | Self::WebStart
            | Self::WebStop
            | Self::WebRestart => StandChange::Always,
            Self::Init | Self::Publish => StandChange::WhenManaged,
            Self::Build | Self::Apply => StandChange::WhenForcedFileUpdate,
            Self::Bootstrap
            | Self::ToolsDownload
            | Self::Extensions
            | Self::Reset
            | Self::Diff
            | Self::Load
            | Self::Dist
            | Self::Test
            | Self::Dump
            | Self::InfobaseConfigurationExport
            | Self::InfobaseCheck
            | Self::InfobaseSnapshot
            | Self::InfobaseDump
            | Self::InfobaseRestore
            | Self::Convert
            | Self::Artifacts
            | Self::Syntax
            | Self::Launch
            | Self::Platforms
            | Self::DbmsStatus
            | Self::StandaloneStatus
            | Self::ClusterStatus
            | Self::WebStatus
            | Self::DebugServerStart
            | Self::DebugServerStatus
            | Self::DebugServerStop
            | Self::AgentHold
            | Self::AgentRelease
            | Self::AgentStop
            | Self::AgentStatus
            | Self::RepoBind
            | Self::RepoUnbind
            | Self::RepoLock
            | Self::RepoUnlock
            | Self::RepoCommit
            | Self::CacheClean
            | Self::RepoLocks
            | Self::SessionsList
            | Self::SessionsTerminate
            | Self::SessionsDeny
            | Self::SessionsAllow
            | Self::Status => StandChange::Never,
        }
    }

    /// Останавливает ли команда сервер, к базам которого может быть подключён живой агент:
    /// кластер раннера или его СУБД (#644).
    pub const fn restarts_a_server(self) -> bool {
        matches!(
            self,
            Self::ClusterStop | Self::ClusterRestart | Self::DbmsStop | Self::DbmsRestart
        )
    }

    /// Returns the stable command label used in logs and CLI envelopes.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bootstrap => "clone",
            Self::ToolsDownload => "tools download",
            Self::Init => "infobase create",
            Self::Extensions => "extensions",
            Self::Build => "push",
            Self::Apply => "apply",
            Self::Reset => "reset",
            Self::Diff => "diff",
            Self::Load => "upload",
            Self::Dist => "dist",
            Self::Test => "test",
            Self::Dump => "pull",
            Self::InfobaseConfigurationExport => "download",
            Self::InfobaseCheck => "infobase.check",
            Self::InfobaseSnapshot => "infobase.snapshot",
            Self::InfobaseDump => "infobase.dump",
            Self::InfobaseRestore => "infobase.restore",
            Self::Convert => "convert",
            Self::Artifacts => "make",
            Self::Syntax => "check",
            Self::Launch => "launch",
            Self::Publish => "publish",
            Self::Platforms => "platforms",
            Self::DbmsStart => "dbms start",
            Self::DbmsStatus => "dbms status",
            Self::DbmsStop => "dbms stop",
            Self::DbmsRestart => "dbms restart",
            Self::StandaloneStart => "standalone start",
            Self::StandaloneStatus => "standalone status",
            Self::StandaloneStop => "standalone stop",
            Self::StandaloneRestart => "standalone restart",
            Self::ClusterStart => "cluster start",
            Self::ClusterStatus => "cluster status",
            Self::ClusterStop => "cluster stop",
            Self::ClusterRestart => "cluster restart",
            Self::WebStart => "web start",
            Self::WebStatus => "web status",
            Self::WebStop => "web stop",
            Self::WebRestart => "web restart",
            Self::DebugServerStart => "debug-server start",
            Self::DebugServerStatus => "debug-server status",
            Self::DebugServerStop => "debug-server stop",
            Self::AgentHold => "agent hold",
            Self::AgentRelease => "agent release",
            Self::AgentStop => "agent stop",
            Self::AgentStatus => "agent status",
            Self::RepoBind => "repo bind",
            Self::RepoUnbind => "repo unbind",
            Self::RepoLock => "repo lock",
            Self::RepoUnlock => "repo unlock",
            Self::RepoCommit => "repo commit",
            Self::CacheClean => "cache clean",
            Self::RepoLocks => "repo locks",
            Self::SessionsList => "sessions list",
            Self::SessionsTerminate => "sessions terminate",
            Self::SessionsDeny => "sessions deny",
            Self::SessionsAllow => "sessions allow",
            Self::Status => "status",
        }
    }
}

/// Global keys of a command line that reach the same project, infobase and work directory
/// as this run.
///
/// A refusal that names a command to run must name one that hits the same target when it
/// is executed literally from another directory or with a different default infobase.
///
/// A connection string never gets here: the loader refuses credentials in it, yet the
/// address of a foreign base and parameters the loader does not know stay in it, and an
/// advice is shown, logged and pasted. With
/// [`AdvisedInfobase::SameConnection`] the advice asks for "the same `--infobase` value"
/// instead of repeating it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandLineTarget {
    /// Absolute path of the primary `v8project.yaml`. `None` where it did not resolve (and
    /// in unit tests, where nothing was loaded from a file): the advice then names the
    /// project directory as the place to run it from instead of `--config`.
    pub config: Option<PathBuf>,
    /// How the advice names the base when the run did not select the default one.
    pub infobase: Option<AdvisedInfobase>,
    /// The effective work directory when `--workdir` overrode it.
    pub workdir: Option<PathBuf>,
}

/// How a refusal advice names the base that `--infobase` selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvisedInfobase {
    /// A base declared in the project, repeated as `--infobase <name>`.
    Name(String),
    /// A connection string: the advice asks for the same `--infobase` value in words and
    /// never repeats the string.
    SameConnection,
}

impl CommandLineTarget {
    /// `v8-runner <global keys> <tail>`, with every value quoted for the shell of this
    /// platform where it needs quoting (see [`shell_word`]). A connection string is not
    /// among the keys: [`ExecutionContext::advised_command`] asks for it in words.
    pub fn command(&self, tail: &str) -> String {
        let infobase = match &self.infobase {
            Some(AdvisedInfobase::Name(name)) => Some(name.clone()),
            Some(AdvisedInfobase::SameConnection) | None => None,
        };
        let keys = [
            ("--config", self.config.as_deref().map(path_text)),
            ("--infobase", infobase),
            ("--workdir", self.workdir.as_deref().map(path_text)),
        ];
        let global_keys = keys
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| format!("{key} {}", shell_word(&value))));
        std::iter::once("v8-runner".to_owned())
            .chain(global_keys)
            .chain(std::iter::once(tail.to_owned()))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn path_text(path: &std::path::Path) -> String {
    path.display().to_string()
}

/// One shell word: as is when it holds nothing the shell would split, expand or unescape,
/// otherwise quoted for the shell of this platform.
///
/// On Unix the advice is for a POSIX shell: single quotes, and a backslash is not plain,
/// because unquoted `sh` drops it. On Windows the same text has to run in PowerShell and in
/// `cmd`: double quotes are the only quoting both understand, and a backslash is an
/// ordinary path character in both. Inside double quotes PowerShell still expands `$` and
/// `` ` `` and `cmd` expands `%`; no quoting serves both shells for those. The words quoted
/// here are paths and source-set names, and a Windows path cannot hold `"`.
pub(crate) fn shell_word(value: &str) -> String {
    let plain = !value.is_empty() && value.chars().all(is_plain_shell_char);
    if plain {
        value.to_owned()
    } else if cfg!(windows) {
        format!("\"{value}\"")
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

fn is_plain_shell_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(
            ch,
            '_' | '-' | '.' | '/' | ':' | '=' | '+' | ',' | '@' | '%'
        )
        || (cfg!(windows) && ch == '\\')
}

/// Command-boundary interruption signal observed at safe points.
///
/// A command carries no deadline (DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE), so the only
/// thing that interrupts one at a safe point is the operator. A step that overruns its own
/// cap is a different signal and arrives as `ProcessInterruptionReason::TimedOut`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionInterruption {
    Cancelled,
}

/// Command-level interruption safety contract from DEC.2026-04-20.A-MUTATING-CRITICAL-PHASE-IS-NOT-HARD-KILLED.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptionSafetyClass {
    Interruptible,
    GracefulThenKill,
    CriticalNonAbortable,
    NoExternalProcess,
}

impl InterruptionSafetyClass {
    /// Returns the subset of process-runner safety semantics for commands that spawn a child.
    pub const fn process_safety(self) -> ProcessInterruptionSafety {
        match self {
            Self::Interruptible => ProcessInterruptionSafety::Interruptible,
            Self::GracefulThenKill => ProcessInterruptionSafety::GracefulThenKill,
            Self::CriticalNonAbortable | Self::NoExternalProcess => {
                ProcessInterruptionSafety::CriticalNonAbortable
            }
        }
    }
}

/// Result of a critical in-process phase that must complete without mid-phase aborts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CriticalPhaseResult<T> {
    pub value: T,
    pub deferred_interruption: Option<ExecutionInterruption>,
}

/// Второй сигнал оператора командной строки. Сигналы ОС приходят процессу, а не команде,
/// а токен отмены протянут по командной строке десятками путей: второй токен рядом с ним
/// живёт в слоте, который ставит сторож сигналов (`CliSignalGuard`) на время своей жизни.
/// Каждый сторож ставит свежий токен и при уходе возвращает прежний: сработавший токен не
/// переживает своего сторожа и не отравляет следующие команды того же процесса.
#[must_use = "the second signal is in force only while the guard lives"]
pub struct OperatorInsistence {
    stack: &'static InsistenceStack,
    id: u64,
}

/// Действующие вторые сигналы по номеру стража; действует последний поставленный. Страж
/// снимает только свою запись, в каком бы порядке стражи ни уходили.
#[derive(Default)]
struct InsistenceStack {
    entries: std::sync::Mutex<Vec<(u64, CancellationToken)>>,
    next: std::sync::atomic::AtomicU64,
}

static OPERATOR_INSISTENCE: InsistenceStack = InsistenceStack {
    entries: std::sync::Mutex::new(Vec::new()),
    next: std::sync::atomic::AtomicU64::new(0),
};

impl InsistenceStack {
    fn enter(&'static self, token: CancellationToken) -> OperatorInsistence {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.entries().push((id, token));
        OperatorInsistence { stack: self, id }
    }

    fn current(&self) -> CancellationToken {
        self.entries()
            .last()
            .map(|(_, token)| token.clone())
            .unwrap_or_default()
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<(u64, CancellationToken)>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl OperatorInsistence {
    /// Ставит `token` вторым сигналом командной строки, пока жив возвращённый страж.
    pub fn enter(token: CancellationToken) -> Self {
        OPERATOR_INSISTENCE.enter(token)
    }

    /// Действующий второй сигнал или свежий токен, который никто не выставит.
    fn current() -> CancellationToken {
        OPERATOR_INSISTENCE.current()
    }
}

impl Drop for OperatorInsistence {
    fn drop(&mut self) {
        self.stack.entries().retain(|(id, _)| *id != self.id);
    }
}

/// The caller may provide a confirmed interval for a source set and receive
/// the outcome of each analysis. No channel means independent analysis.
pub(crate) trait HistoryChannel: Send + Sync + std::fmt::Debug {
    fn request(
        &self,
        query: &Query,
        interrupted: &mut dyn FnMut() -> Option<crate::support::error::AppError>,
    ) -> Result<Option<HistoryReply>, crate::support::error::AppError>;
    fn record(&self, analysis: Analysis);
}

/// Per-invocation metadata passed into transport-neutral use cases.
#[derive(Debug, Clone)]
pub struct ExecutionContext {
    /// Inject cancellation after earlier command checks, before probing a candidate.
    #[cfg(test)]
    pub(crate) cancel_at_selection: bool,
    command: CommandName,
    edt_timeout: Option<Duration>,
    cancellation: CancellationToken,
    /// Второй сигнал оператора: перестать ждать работу, которую раннер не может снять, —
    /// команду чужого агента (`INV.USE-CASES.AN-ATTACHED-AGENT-ANSWERS-CANCELLED-AFTER-ITS-COMMAND-ENDS`).
    abandonment: CancellationToken,
    /// Получил ли исполнитель работу этой команды; отмечает платформа, читает ответ.
    work: WorkGiven,
    /// Пробы прямого шлюза, пройденные этой командой: следующий шаг к тому же шлюзу их не
    /// повторяет.
    gate_probes: GateProbes,
    /// Installed names verified before the first load of this build.
    pub(super) extension_targets: std::sync::OnceLock<std::collections::HashMap<String, String>>,
    /// Один каталог на опрос ИБ в `status` или прямой вызов `extensions list/info`.
    pub(super) read_dir: Option<PathBuf>,
    /// Точка входа сессии агента, которую открыла эта команда; отмечает подключение,
    /// читает квитанция исполнителя. Клоны контекста делят этот слот, как и `work`:
    /// клон для другой команды унаследовал бы отметку.
    session: std::sync::Arc<std::sync::Mutex<Option<SessionEndpoint>>>,
    /// Глобальные ключи командной строки, которые ведут к той же цели.
    pub(super) command_line: CommandLineTarget,
    pub(super) selections: super::source_changes::Selections,
    history: Option<std::sync::Arc<dyn HistoryChannel>>,
    full_pull: Option<std::sync::Arc<super::full_pull_publication::ExternalFullPull>>,
    /// Каким путём найдены изменения каждого набора; отмечает анализ, читает ответ `push`.
    /// Клоны контекста делят слот, как и `session`.
    detections: std::sync::Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<String, crate::domain::change_detection::ChangeDetection>,
        >,
    >,
    /// Политика чужих сеансов у применения (`--sessions`) и её исход; без ключа — `disable`.
    sessions: super::apply::sessions::SessionsGate,
}

impl ExecutionContext {
    /// Creates a CLI execution context for the specified command.
    ///
    /// Второй сигнал оператора — тот, что поставил действующий сторож сигналов
    /// ([`OperatorInsistence`]); без сторожа — свой, который никто не выставит.
    pub fn cli(command: CommandName) -> Self {
        Self {
            #[cfg(test)]
            cancel_at_selection: false,
            command,
            edt_timeout: None,
            cancellation: CancellationToken::new(),
            abandonment: OperatorInsistence::current(),
            work: WorkGiven::for_command(),
            gate_probes: GateProbes::for_command(),
            extension_targets: Default::default(),
            read_dir: None,
            session: std::sync::Arc::default(),
            command_line: CommandLineTarget::default(),
            history: None,
            selections: Default::default(),
            full_pull: None,
            detections: std::sync::Arc::default(),
            sessions: super::apply::sessions::SessionsGate::default(),
        }
    }

    pub(crate) fn with_source_history(
        mut self,
        history: std::sync::Arc<dyn HistoryChannel>,
    ) -> Self {
        self.history = Some(history);
        self
    }

    pub(crate) fn source_history(&self) -> Option<&dyn HistoryChannel> {
        self.history.as_deref()
    }

    pub fn with_external_full_pull(
        mut self,
        publication: std::sync::Arc<super::full_pull_publication::ExternalFullPull>,
    ) -> Self {
        self.full_pull = Some(publication);
        self
    }

    pub(crate) fn external_full_pull(
        &self,
    ) -> Option<&super::full_pull_publication::ExternalFullPull> {
        self.full_pull.as_deref()
    }

    /// Рабочие данные ibcmd живут до конца чтения одной базы.
    /// Ключ живого агента всегда использует исходный workPath.
    pub(super) fn with_private_read<T>(
        &self,
        work: &Path,
        read: impl FnOnce(&Self) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let temp = crate::support::local_dir::prepare_work_dir(work)
            .and_then(|()| {
                crate::support::temp::private_temp_dir(work, &format!("{}-", self.command.as_str()))
            })
            .map_err(|error| {
                AppError::Runtime(format!("cannot prepare a private read directory: {error}"))
            })?;
        let mut context = self.clone();
        context.read_dir = Some(temp.path().to_owned());
        let result = read(&context);
        match temp.close_waiting_for_windows_sharing(Duration::from_secs(1)) {
            Ok(()) => result,
            // Опрос уже получил ответ ИБ. Ошибка уборки не делает базу недоступной.
            Err(error) if self.command == CommandName::Status => {
                tracing::warn!(%error, "could not clean up the status query directory");
                result
            }
            Err(error) => {
                let message = format!("clean up the private read directory: {error}");
                Err(match result {
                    Ok(_) => AppError::Runtime(message),
                    Err(primary) => primary.with_context(message),
                })
            }
        }
    }

    /// Returns the command being executed.
    pub const fn command(&self) -> CommandName {
        self.command
    }

    /// Attaches an EDT subprocess timeout budget to the execution context.
    pub fn with_edt_timeout(mut self, edt_timeout: Option<Duration>) -> Self {
        self.edt_timeout = edt_timeout;
        self
    }

    /// Attaches a cancellation token shared with the caller.
    pub fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.cancellation = cancellation;
        self
    }

    /// Политика чужих сеансов этого вызова (`push`/`apply --sessions`).
    pub fn with_sessions(mut self, sessions: super::apply::sessions::SessionsGate) -> Self {
        self.sessions = sessions;
        self
    }

    /// Политика чужих сеансов и её исход.
    pub(crate) const fn sessions(&self) -> &super::apply::sessions::SessionsGate {
        &self.sessions
    }

    /// Attaches the global keys a command line needs to reach the same target.
    pub fn with_command_line(mut self, command_line: CommandLineTarget) -> Self {
        self.command_line = command_line;
        self
    }

    /// `` `v8-runner <global keys> <tail>` `` and where to run it, for a refusal that
    /// advises a command. The command reaches the same target as this run.
    ///
    /// Without a resolved config path the advice says to run it from the project directory
    /// instead of naming `--config`; a base selected by a connection string is asked for as
    /// "the same `--infobase` value", and the string itself is never repeated.
    pub fn advised_command(&self, tail: &str) -> String {
        let command = self.command_line.command(tail);
        let place = if self.command_line.config.is_some() {
            ""
        } else {
            " from the project directory"
        };
        let same_connection = match &self.command_line.infobase {
            Some(AdvisedInfobase::SameConnection) => {
                ", with the same `--infobase` value as this command"
            }
            Some(AdvisedInfobase::Name(_)) | None => "",
        };
        format!("`{command}`{place}{same_connection}")
    }

    /// Keep the repository restriction outside the runnable command. The runner does
    /// not know whether this infobase is connected to a configuration repository.
    pub(crate) fn advised_push_force(&self, source_set: Option<&str>) -> String {
        let command = self.advised_command(&match source_set {
            Some(set) => format!("push {} --force", shell_word(set)),
            None => "push --force".to_owned(),
        });
        format!("{command} (full load, unavailable for configurations connected to a configuration repository)")
    }

    /// [`Self::advised_command`] for `pull <SET> --force`: the one spelling of the full
    /// replacement of a source set that refusals send the caller to.
    pub fn advised_pull_force(&self, source_set: &str) -> String {
        self.advised_command(&format!("pull {} --force", shell_word(source_set)))
    }

    /// Returns the EDT subprocess timeout budget for this execution.
    pub const fn edt_timeout(&self) -> Option<Duration> {
        self.edt_timeout
    }

    /// Returns the shared cancellation token for this execution.
    pub fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    /// Второй сигнал этого вызова: отмена уже пришла, и вызывающий не хочет больше ждать.
    pub fn abandonment(&self) -> CancellationToken {
        self.abandonment.clone()
    }

    /// Builds a process policy bounded by the step's own cap, if the step declares one.
    ///
    /// There is no command budget to cap it against: see
    /// DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE. A step that passes `None` runs until it
    /// reaches a terminal outcome.
    pub fn process_policy(
        &self,
        safety: InterruptionSafetyClass,
        timeout_cap: Option<Duration>,
    ) -> ProcessExecutionPolicy {
        ProcessExecutionPolicy::new(
            timeout_cap,
            self.cancellation(),
            safety.process_safety(),
            self.work.clone(),
        )
        .with_gate_probes(self.gate_probes.clone())
    }

    /// Политика шага, который снимает поднятое этой командой. Отмена его не касается: отменённая
    /// политика не запустила бы процесс вовсе, и поднятое осталось бы работать.
    pub(crate) fn cleanup_policy(&self) -> ProcessExecutionPolicy {
        ProcessExecutionPolicy::new(
            None,
            CancellationToken::new(),
            InterruptionSafetyClass::GracefulThenKill.process_safety(),
            self.work.clone(),
        )
        .with_gate_probes(self.gate_probes.clone())
    }

    /// Отметка работы исполнителя для этой команды: `provider_dispatched` ответа.
    pub fn work(&self) -> &WorkGiven {
        &self.work
    }

    /// Отмечает точку входа открытой сессии агента. Сессий у команды бывает несколько,
    /// но конфиг у неё один, и точка входа у них общая: первая отметка остаётся.
    pub(crate) fn note_session(&self, endpoint: SessionEndpoint) {
        self.session_slot().get_or_insert(endpoint);
    }

    /// Дописывает в отмеченную точку входа, был ли управляемый агент живым: это узнаётся только
    /// в конце сессии, а слот у команды один.
    pub(crate) fn note_live(&self, live: crate::domain::capability::LiveAgentReceipt) {
        if let Some(endpoint) = self.session_slot().as_mut() {
            endpoint.live = Some(Box::new(live));
        }
    }

    /// Отмечает, каким путём найдены изменения набора `source_set`.
    pub(crate) fn note_detection(
        &self,
        source_set: &str,
        detection: crate::domain::change_detection::ChangeDetection,
    ) {
        self.detections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(source_set.to_owned(), detection);
    }

    /// Каким путём найдены изменения наборов этой команды.
    pub(crate) fn detections(
        &self,
    ) -> std::collections::BTreeMap<String, crate::domain::change_detection::ChangeDetection> {
        self.detections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Точка входа сессии агента, если команда её открывала.
    pub(crate) fn opened_session(&self) -> Option<SessionEndpoint> {
        self.session_slot().clone()
    }

    fn session_slot(&self) -> std::sync::MutexGuard<'_, Option<SessionEndpoint>> {
        self.session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns the pending command-boundary interruption, if any.
    ///
    /// The operator's interrupt is the only thing that ends a command early.
    pub fn interruption(&self) -> Option<ExecutionInterruption> {
        self.cancellation
            .is_cancelled()
            .then_some(ExecutionInterruption::Cancelled)
    }

    /// Runs a non-process critical phase and reports whether interruption was deferred until
    /// after the operation completed.
    pub fn run_no_process_critical_phase<T, E>(
        &self,
        operation: impl FnOnce() -> Result<T, E>,
    ) -> Result<CriticalPhaseResult<T>, E> {
        let value = operation()?;
        Ok(CriticalPhaseResult {
            value,
            deferred_interruption: self.interruption(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use crate::platform::process::ProcessInterruptionSafety;

    use std::path::PathBuf;

    use super::{
        AdvisedInfobase, CommandLineTarget, CommandName, ExecutionContext, ExecutionInterruption,
        InterruptionSafetyClass,
    };

    #[cfg(windows)]
    #[test]
    fn status_keeps_the_query_result_if_the_agent_directory_is_still_busy() {
        use std::os::windows::fs::OpenOptionsExt;

        let work = tempfile::tempdir().unwrap();
        let result =
            ExecutionContext::cli(CommandName::Status).with_private_read(work.path(), |read| {
                // Держим файл до возврата ответа, чтобы Windows отказала в удалении.
                let path = read.read_dir.as_ref().unwrap().join("busy");
                Ok(std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .share_mode(0)
                    .open(path)
                    .unwrap())
            });
        drop(result.expect("the answer survives a cleanup failure"));
    }

    /// Второй сигнал командной строки действует, пока жив его страж, и сработавший токен не
    /// переживает стража, в каком бы порядке стражи ни уходили.
    #[test]
    fn a_second_signal_lives_only_as_long_as_its_guard() {
        // Свой стек, а не общий: стражи соседних тестов его не трогают.
        let stack: &'static super::InsistenceStack = Box::leak(Box::default());
        let outer_token = CancellationToken::new();
        let outer = stack.enter(outer_token.clone());
        let inner_token = CancellationToken::new();
        let inner = stack.enter(inner_token.clone());
        inner_token.cancel();
        assert!(stack.current().is_cancelled());

        drop(outer);
        assert!(
            stack.current().is_cancelled(),
            "the newest guard stays in force"
        );
        drop(inner);
        assert!(
            !stack.current().is_cancelled(),
            "a fired token leaves with its guard"
        );
    }

    #[test]
    fn the_first_session_endpoint_is_shared_by_context_clones() {
        use crate::domain::capability::{SessionEndpoint, SessionMode};

        let context = ExecutionContext::cli(CommandName::Build);
        let clone = context.clone();
        assert_eq!(context.opened_session(), None);
        assert_eq!(clone.opened_session(), None);
        let first = SessionEndpoint {
            mode: SessionMode::Attached,
            address: "127.0.0.1:1545".into(),
            live: None,
        };
        clone.note_session(first.clone());
        context.note_session(SessionEndpoint {
            mode: SessionMode::Managed,
            address: "127.0.0.1:1546".into(),
            live: None,
        });
        assert_eq!(context.opened_session(), Some(first.clone()));
        assert_eq!(clone.opened_session(), Some(first.clone()));
        assert_eq!(context.clone().opened_session(), Some(first));
        assert_eq!(
            ExecutionContext::cli(CommandName::Build).opened_session(),
            None
        );
    }

    /// Живой ли был агент, узнаётся в конце сессии и дописывается в тот же слот, который делят
    /// клоны контекста (`INV.WIRE.A-RECEIPT-SAYS-WHETHER-THE-AGENT-WAS-LIVE`).
    #[test]
    fn the_live_agent_receipt_lands_in_the_same_session_slot() {
        use crate::domain::capability::{
            LiveAgentReason, LiveAgentReceipt, SessionEndpoint, SessionMode,
        };

        let context = ExecutionContext::cli(CommandName::Build);
        let live = LiveAgentReceipt {
            reused: true,
            holders: Vec::new(),
            kept: false,
            reason: Some(LiveAgentReason::Removed),
        };
        context.note_live(live.clone());
        assert_eq!(
            context.opened_session(),
            None,
            "no session, nothing to note"
        );
        context.note_session(SessionEndpoint {
            mode: SessionMode::Managed,
            address: "127.0.0.1:1546".into(),
            live: None,
        });
        context.clone().note_live(live.clone());
        assert_eq!(context.opened_session().unwrap().live, Some(Box::new(live)));
    }

    /// Команда называет только те глобальные ключи, что меняют цель, и каждое значение
    /// переживает оболочку POSIX: пробел, кавычка и обратная косая черта не дробят слово.
    #[cfg(not(windows))]
    #[test]
    fn a_command_line_names_the_global_keys_of_the_target() {
        assert_eq!(
            CommandLineTarget::default().command("pull main --force"),
            "v8-runner pull main --force"
        );
        let elsewhere = CommandLineTarget {
            config: Some(PathBuf::from("/srv/it's mine/v8project.yaml")),
            infobase: Some(AdvisedInfobase::Name("staging".to_owned())),
            workdir: Some(PathBuf::from(r"/var/C:\work")),
        };
        assert_eq!(
            elsewhere.command("pull main --force"),
            r"v8-runner --config '/srv/it'\''s mine/v8project.yaml' --infobase staging --workdir '/var/C:\work' pull main --force"
        );
    }

    /// На Windows совет выполняют PowerShell и `cmd`: значение с пробелом — в двойных
    /// кавычках, которые понимают обе оболочки, обратная косая черта — обычный знак пути.
    #[cfg(windows)]
    #[test]
    fn a_command_line_names_the_global_keys_of_the_target() {
        let elsewhere = CommandLineTarget {
            config: Some(PathBuf::from(r"C:\it's mine\v8project.yaml")),
            infobase: Some(AdvisedInfobase::Name("staging".to_owned())),
            workdir: Some(PathBuf::from(r"C:\work")),
        };
        assert_eq!(
            elsewhere.command("pull main --force"),
            r#"v8-runner --config "C:\it's mine\v8project.yaml" --infobase staging --workdir C:\work pull main --force"#
        );
    }

    /// Строка соединения несёт адрес чужой базы и параметры, которых загрузчик не знает, и
    /// совет её не повторяет: просит то же значение `--infobase` словами.
    #[test]
    fn an_advice_never_repeats_a_connection_string() {
        let target = CommandLineTarget {
            config: Some(PathBuf::from("/srv/project/v8project.yaml")),
            infobase: Some(AdvisedInfobase::SameConnection),
            workdir: None,
        };
        let advice = ExecutionContext::cli(CommandName::Dump)
            .with_command_line(target)
            .advised_pull_force("main");
        assert!(!advice.contains("--infobase "), "{advice}");
        assert!(
            advice.contains("with the same `--infobase` value"),
            "{advice}"
        );
    }

    /// Путь конфига не разрешился — готовой команды с `--config` нет, и совет называет
    /// каталог проекта местом запуска.
    #[test]
    fn an_advice_without_a_config_path_names_the_project_directory() {
        let cli = ExecutionContext::cli(CommandName::Dump).advised_pull_force("main");
        assert_eq!(
            cli,
            "`v8-runner pull main --force` from the project directory"
        );
    }

    #[test]
    fn the_cli_context_carries_the_edt_timeout_and_cancellation() {
        let cancellation = CancellationToken::new();
        let context = ExecutionContext::cli(CommandName::Build)
            .with_edt_timeout(Some(Duration::from_secs(5)))
            .with_cancellation(cancellation.clone());

        assert_eq!(context.command(), CommandName::Build);
        assert_eq!(context.edt_timeout(), Some(Duration::from_secs(5)));
        assert_eq!(context.interruption(), None);
        cancellation.cancel();
        assert_eq!(
            context.interruption(),
            Some(ExecutionInterruption::Cancelled)
        );
    }

    /// DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE, and the guard against bringing one back.
    ///
    /// `ExecutionContext` has no deadline to set, so a step's policy can only ever carry the
    /// cap that step itself declared. A step that declares none runs until it reaches a
    /// terminal outcome. Should anyone reintroduce a command budget, they have to add a way
    /// to put it here first, and this assertion is what it collides with.
    #[test]
    fn a_step_policy_carries_the_steps_own_cap_and_nothing_above_it() {
        let context = ExecutionContext::cli(CommandName::Build);

        let declared = context.process_policy(
            InterruptionSafetyClass::GracefulThenKill,
            Some(Duration::from_millis(100)),
        );
        assert_eq!(declared.timeout, Some(Duration::from_millis(100)));
        assert_eq!(declared.safety, ProcessInterruptionSafety::GracefulThenKill);

        let undeclared =
            context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None);
        assert_eq!(
            undeclared.timeout, None,
            "a step that declares no cap must not inherit one from the command"
        );
    }

    #[test]
    fn the_operators_interrupt_is_the_only_command_boundary_interruption() {
        let cancellation = CancellationToken::new();
        let context =
            ExecutionContext::cli(CommandName::Test).with_cancellation(cancellation.clone());

        assert_eq!(context.interruption(), None);
        cancellation.cancel();
        assert_eq!(
            context.interruption(),
            Some(ExecutionInterruption::Cancelled)
        );
    }

    #[test]
    fn no_process_critical_phase_reports_deferred_cancellation() {
        let cancellation = CancellationToken::new();
        let context =
            ExecutionContext::cli(CommandName::Artifacts).with_cancellation(cancellation.clone());

        let result = context
            .run_no_process_critical_phase(|| {
                cancellation.cancel();
                Ok::<_, ()>("published")
            })
            .expect("critical phase");

        assert_eq!(result.value, "published");
        assert_eq!(
            result.deferred_interruption,
            Some(ExecutionInterruption::Cancelled)
        );
    }
}
