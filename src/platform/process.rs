use std::borrow::Cow;
use std::num::NonZeroI32;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use thiserror::Error;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::platform::secrets::render_masked_command;

mod capture;
pub(crate) mod command_file;
mod terminal;

const EXECUTABLE_BUSY_MAX_RETRIES: usize = 5;
const EXECUTABLE_BUSY_RETRY_DELAY: Duration = Duration::from_millis(10);
#[cfg(any(windows, test))]
const WINDOWS_ERROR_INVALID_HANDLE: i32 = 6;
/// Строка журнала, с которой раннер откладывает прерывание критического процесса или
/// критической команды агента.
pub(crate) const CRITICAL_INTERRUPTION_DEFERRED: &str =
    "interruption requested during critical process phase; waiting for terminal outcome";

/// Request for launching an external utility.
#[derive(Debug, Clone)]
pub struct ProcessRequest {
    /// Absolute path to the executable to run.
    pub program: PathBuf,
    /// Command-line arguments passed to the executable.
    pub args: Vec<String>,
    /// Optional working directory for the child process.
    pub workdir: Option<PathBuf>,
    /// Optional path where runner-captured stdout is mirrored.
    pub stdout_log_path: Option<PathBuf>,
    /// Optional path where runner-captured stderr is mirrored.
    pub stderr_log_path: Option<PathBuf>,
    /// Optional grace period used by `spawn()` to detect immediate startup failures.
    pub startup_probe: Option<Duration>,
    /// Indexes of `args` already encoded for the program's own command-line parser.
    /// On Windows they are appended verbatim (`raw_arg`), because the platform's
    /// `""` quoting differs from the MSVC rules `Command::arg` applies; elsewhere
    /// they pass as ordinary arguments.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub windows_verbatim_args: Vec<usize>,
}

/// Result of a completed `run()` invocation.
#[derive(Debug, Clone)]
pub struct ProcessResult {
    /// Child exit code.
    pub exit_code: i32,
    /// Captured stdout, see [`decode_output`].
    pub stdout: String,
    /// Captured stderr, see [`decode_output`].
    pub stderr: String,
    /// Command-boundary interruption observed while the child was running.
    pub interruption: Option<ProcessInterruption>,
}

impl ProcessResult {
    /// Исход утилиты по её коду выхода: ноль — утилита сообщила удачу, любой другой код —
    /// отказ, и код идёт с ним уликой для текста ответа. Код читает этот слой, а сценарий
    /// получает исход (INV.PLATFORM.EXIT-CODES-ARE-READ-IN-THE-PLATFORM-LAYER).
    pub fn outcome(&self) -> Result<(), NonZeroI32> {
        match NonZeroI32::new(self.exit_code) {
            None => Ok(()),
            Some(code) => Err(code),
        }
    }
}

/// Result of a detached `spawn()` invocation.
#[derive(Debug, Clone)]
pub struct SpawnResult {
    /// Operating system process identifier.
    pub pid: u32,
    /// Binary that was used to start the process.
    pub binary: PathBuf,
}

/// Managed process handle used while the caller still needs a cleanup boundary.
pub struct ManagedSpawnResult {
    result: SpawnResult,
    child: Option<SpawnedChild>,
    rendered_command: String,
    /// Стал ли этот процесс работой команды: его запуск отметил работу. Процесс самой
    /// платформы — агент — работой не становится.
    delivered: bool,
}

/// Managed spawn lifecycle behaviour used by current callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedSpawnMode {
    Detached,
    Wait,
    /// Как `Wait`, но процесс умирает вместе с этим процессом, даже если тот снят
    /// (`INV.PLATFORM.A-LIVE-AGENT-DIES-WITH-ITS-KEEPER`). На Windows этот процесс входит в свой
    /// Job с kill-on-close, и потомки рождаются в нём. На Linux у потомка стоит
    /// `PR_SET_PDEATHSIG`: сигнал приходит, когда кончается вызвавший поток, поэтому звать этот
    /// режим можно только из потока, живущего столько же, сколько процесс. На macOS механизма
    /// нет (записанный разрыв): потомок переживает этот процесс.
    Tied,
}

impl ManagedSpawnResult {
    /// Operating system process identifier.
    pub fn pid(&self) -> u32 {
        self.result.pid
    }

    /// Binary that was used to start the process.
    pub fn binary(&self) -> &PathBuf {
        &self.result.binary
    }

    /// Convert the managed handle into a detached result after external checks succeed.
    pub fn detach(mut self) -> SpawnResult {
        let result = self.result.clone();
        self.child.take();
        result
    }

    /// Состояние выхода, если процесс уже завершился сам; `None` — ещё работает, ручки нет
    /// или ожидание не ответило (это пишется в журнал).
    pub fn exited(&mut self) -> Option<std::process::ExitStatus> {
        let spawned = self.child.as_mut()?;
        match spawned.child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(
                    pid = self.result.pid,
                    "failed to poll the managed process: {error}"
                );
                None
            }
        }
    }

    /// Terminate the managed process and wait for it to exit.
    pub fn terminate(mut self) {
        if let Some(mut spawned) = self.child.take() {
            terminate_child_group_gracefully(&mut spawned, Duration::from_millis(250));
            let _ = spawned.child.wait();
        }
    }

    /// Снимает процесс со всеми потомками сразу и не ждёт его выхода
    /// (`INV.PLATFORM.A-MANAGED-AGENT-IS-RELEASED-AND-REMOVED`). На Windows снимается
    /// job-объект процесса (`TerminateJobObject`): система доводит снятие всего дерева сама, а
    /// ручки закрываются тут же. На Unix группа получает `SIGKILL` без мягкой паузы, и
    /// ожидание только подбирает снятого лидера, чтобы он не остался зомби.
    pub fn remove(mut self) {
        if let Some(mut spawned) = self.child.take() {
            remove_child_group(&mut spawned);
        }
    }

    /// Снимает процесс по отмене команды и называет это отменой: ошибка несёт, был ли
    /// процесс работой команды.
    #[must_use]
    pub fn cancel(self) -> ProcessError {
        let error = ProcessError::Cancelled {
            cmd: self.rendered_command.clone(),
            delivered: self.delivered,
        };
        self.terminate();
        error
    }

    /// Waits for a managed client and guarantees process-group cleanup at timeout.
    pub fn wait_for_exit(
        mut self,
        policy: &ProcessExecutionPolicy,
    ) -> Result<ManagedProcessOutcome, ProcessError> {
        let mut spawned = self
            .child
            .take()
            .ok_or_else(|| ProcessError::StartupCheckFailed {
                cmd: self.rendered_command.clone(),
                source: std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "managed child missing",
                ),
            })?;
        let started = std::time::Instant::now();
        loop {
            if let Some(status) =
                spawned
                    .child
                    .try_wait()
                    .map_err(|source| ProcessError::StartupCheckFailed {
                        cmd: self.rendered_command.clone(),
                        source,
                    })?
            {
                return Ok(ManagedProcessOutcome {
                    exit_code: Some(status.code().unwrap_or(-1)),
                    timed_out: false,
                });
            }
            if policy.cancellation.is_cancelled() {
                terminate_child_group_gracefully(&mut spawned, policy.graceful_shutdown_timeout);
                confirm_interrupted_exit(&mut spawned, &self.rendered_command)?;
                return Err(ProcessError::Cancelled {
                    cmd: self.rendered_command.clone(),
                    delivered: self.delivered,
                });
            }
            if policy
                .timeout
                .is_some_and(|timeout| started.elapsed() >= timeout)
            {
                terminate_child_group_gracefully(&mut spawned, policy.graceful_shutdown_timeout);
                confirm_interrupted_exit(&mut spawned, &self.rendered_command)?;
                return Ok(ManagedProcessOutcome {
                    exit_code: None,
                    timed_out: true,
                });
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Terminal state returned by an explicitly managed wait boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedProcessOutcome {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

impl Drop for ManagedSpawnResult {
    fn drop(&mut self) {
        if let Some(mut spawned) = self.child.take() {
            terminate_child_group_gracefully(&mut spawned, Duration::from_millis(250));
            let _ = spawned.child.wait();
        }
    }
}

/// Safety class applied by the process runner when interruption arrives mid-flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessInterruptionSafety {
    Interruptible,
    GracefulThenKill,
    CriticalNonAbortable,
}

/// Normalized interruption reason shared across timeout and cancellation paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessInterruptionReason {
    Cancelled,
    TimedOut,
}

/// How the runner handled the interruption after it arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessInterruptionAction {
    Deferred,
}

/// Metadata preserved when the runner observes interruption during process execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessInterruption {
    pub reason: ProcessInterruptionReason,
    pub action: ProcessInterruptionAction,
}

impl ProcessInterruption {
    /// Прерывание, которое критическая фаза отложила до своего исхода.
    pub fn deferred(reason: ProcessInterruptionReason) -> Self {
        Self {
            reason,
            action: ProcessInterruptionAction::Deferred,
        }
    }
}

/// Получил ли исполнитель работу этой команды. Отмечает её платформа в тот миг, когда работа
/// передаётся: запущен процесс, который выполняет запрос, или работающей сессии отдана
/// команда запроса. Подъём сессии и её служебные команды отметки не ставят. Читает её
/// сценарий, когда собирает ответ; клоны делят одну отметку.
///
/// Шаг самой платформы — служебная команда сессии, ожидание выхода агента — отметки не
/// несёт вовсе: носитель держит `Option<WorkGiven>`, и `None` у него значит «не работа
/// команды». `Default` нет нарочно: отметка, созданная мимо команды, молча теряла бы работу.
#[derive(Debug, Clone)]
pub struct WorkGiven {
    given: std::sync::Arc<std::sync::atomic::AtomicBool>,
    command_work_path: Option<PathBuf>,
}

impl WorkGiven {
    /// Opt into 1C command files for this launch only, preserving the shared work mark.
    pub(crate) fn for_platform(&self, work: &std::path::Path) -> Self {
        Self {
            command_work_path: Some(work.to_owned()),
            ..self.clone()
        }
    }

    /// Отметка одной команды: её заводит контекст команды.
    pub(crate) fn for_command() -> Self {
        Self {
            given: Default::default(),
            command_work_path: None,
        }
    }

    /// Работа передана исполнителю.
    pub(crate) fn mark_work_given(&self) {
        self.given.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn given(&self) -> bool {
        self.given.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Пробы прямого шлюза, которые эта команда уже прошла
/// (`INV.PLATFORM.READINESS-IS-PROBED-NOT-INFERRED`). Ключ — Конфигуратор, адрес и реквизиты
/// ИБ; отказ пробы не запоминается. Общая на команду, как [`WorkGiven`]: политику, собранную
/// мимо контекста команды, проба не минует.
#[derive(Debug, Clone, Default)]
pub struct GateProbes(std::sync::Arc<std::sync::Mutex<std::collections::HashSet<u64>>>);

impl GateProbes {
    /// Память одной команды: её заводит контекст команды.
    pub(crate) fn for_command() -> Self {
        Self::default()
    }

    /// Проба с этим ключом уже прошла в этой команде.
    pub(in crate::platform) fn passed(&self, key: u64) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&key)
    }

    /// Проба с этим ключом прошла.
    pub(in crate::platform) fn record(&self, key: u64) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key);
    }
}

/// Сколько снимаемый процесс ждёт мягкого завершения, прежде чем его убьют.
const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(250);

/// Shared execution policy passed from transport-neutral command context into the runner.
#[derive(Debug, Clone)]
pub struct ProcessExecutionPolicy {
    pub timeout: Option<Duration>,
    pub cancellation: CancellationToken,
    pub safety: ProcessInterruptionSafety,
    pub graceful_shutdown_timeout: Duration,
    /// Куда отметить, что процесс запущен: запуск разового процесса — работа команды.
    /// `None` — у шага самой платформы, который работой команды не является; объявить так
    /// шаг может только платформа: поле за её пределами не видно.
    pub(in crate::platform) work: Option<WorkGiven>,
    /// Снимать ли процесс, который с самого начала повторяет один вопрос на закрытом вводе
    /// (`INV.PLATFORM.A-REPEATED-IBCMD-QUESTION-IS-AN-INFOBASE-USER-REFUSAL`).
    /// Ставит адаптер утилиты, которая так спрашивает, — [`Self::stopping_a_repeated_question`].
    pub(in crate::platform) stops_a_repeated_question: bool,
    /// Пробы прямого шлюза, пройденные командой.
    pub(in crate::platform) gate_probes: GateProbes,
    pub(in crate::platform) command_work_path: Option<PathBuf>,
}

/// Только для тестов: в работе политику строит контекст команды, и отметка работы у неё
/// своя, а не пустая.
#[cfg(test)]
impl Default for ProcessExecutionPolicy {
    fn default() -> Self {
        Self::new(
            None,
            CancellationToken::new(),
            ProcessInterruptionSafety::Interruptible,
            WorkGiven::for_command(),
        )
    }
}

impl ProcessExecutionPolicy {
    /// Opt into 1C command files for this launch only, preserving the shared work mark.
    pub(crate) fn for_platform(&self, work: &std::path::Path) -> Self {
        Self {
            command_work_path: Some(work.to_owned()),
            ..self.clone()
        }
    }

    /// Политика шага команды: запуск процесса под ней — работа команды.
    pub fn new(
        timeout: Option<Duration>,
        cancellation: CancellationToken,
        safety: ProcessInterruptionSafety,
        work: WorkGiven,
    ) -> Self {
        Self {
            timeout,
            cancellation,
            safety,
            graceful_shutdown_timeout: GRACEFUL_SHUTDOWN_TIMEOUT,
            work: Some(work),
            stops_a_repeated_question: false,
            gate_probes: GateProbes::for_command(),
            command_work_path: None,
        }
    }

    /// Та же политика с памятью проб шлюза своей команды.
    pub(crate) fn with_gate_probes(self, gate_probes: GateProbes) -> Self {
        Self {
            gate_probes,
            ..self
        }
    }

    /// Политика шага самой платформы — ожидания выхода агента: работы команды он не
    /// отмечает.
    pub(in crate::platform) fn platform_step(
        timeout: Option<Duration>,
        cancellation: CancellationToken,
        safety: ProcessInterruptionSafety,
    ) -> Self {
        Self {
            timeout,
            cancellation,
            safety,
            graceful_shutdown_timeout: GRACEFUL_SHUTDOWN_TIMEOUT,
            work: None,
            stops_a_repeated_question: false,
            gate_probes: GateProbes::for_command(),
            command_work_path: None,
        }
    }

    /// Та же политика для служебной команды платформы — перехода интерактивной сессии в
    /// рабочее пространство: работы команды она не отмечает.
    pub(in crate::platform) fn without_work(&self) -> Self {
        Self {
            work: None,
            ..self.clone()
        }
    }

    /// Та же политика для команды, которая базу только читает: критическая фаза — запись, а
    /// чтение отмена снимает (INV.USE-CASES.A-DATABASE-WRITE-IS-A-CRITICAL-PHASE). Под
    /// критической политикой чтение снимается мягко — SIGTERM, затем kill; защищённее своего
    /// класса оно не становится. Отмена, предел и отметка работы у него те же.
    pub(in crate::platform) fn for_reading(&self) -> Self {
        let safety = match self.safety {
            ProcessInterruptionSafety::Interruptible => ProcessInterruptionSafety::Interruptible,
            ProcessInterruptionSafety::GracefulThenKill
            | ProcessInterruptionSafety::CriticalNonAbortable => {
                ProcessInterruptionSafety::GracefulThenKill
            }
        };
        Self {
            safety,
            ..self.clone()
        }
    }

    /// Та же политика для утилиты, которая на закрытом вводе спрашивает без конца: процесс,
    /// который с самого начала вывода только повторяет один вопрос, снимается сразу, каков бы
    /// ни был его класс прерывания, и ответ — [`ProcessError::RepeatedQuestion`]. Такой процесс
    /// ещё ничего не сделал: он ждёт ответа, которого раннер не даст.
    pub(in crate::platform) fn stopping_a_repeated_question(&self) -> Self {
        Self {
            stops_a_repeated_question: true,
            ..self.clone()
        }
    }

    /// Двойник исполнителя в тестах сценариев отмечает работу, как настоящий, едва
    /// «запустил» процесс.
    #[cfg(test)]
    pub(crate) fn mark_started_for_test(&self) {
        if let Some(work) = &self.work {
            work.mark_work_given();
        }
    }
}

/// Runner-level process execution failures.
#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("failed to spawn process '{cmd}': {source}")]
    SpawnFailed { cmd: String, source: std::io::Error },

    #[error("failed to observe process startup '{cmd}': {source}")]
    StartupCheckFailed { cmd: String, source: std::io::Error },

    #[error("failed to read process output '{cmd}': {source}")]
    OutputReadFailed { cmd: String, source: std::io::Error },

    /// Процесс снимали по отмене или пределу, но его конец так и не подтвердился: ожидание
    /// отказало и после жёсткого снятия. Это не отмена и не истёкший предел — прерывания,
    /// которого не видели, ответ не называет.
    #[error("the end of the interrupted process '{cmd}' was not confirmed: {source}")]
    InterruptedEndUnconfirmed { cmd: String, source: std::io::Error },

    #[error("process exited before startup completed '{cmd}' (exit {exit_code})")]
    ExitedEarly { cmd: String, exit_code: i32 },

    #[error("failed to write stdout log '{path}': {source}")]
    StdoutLogIo {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("failed to write stderr log '{path}': {source}")]
    StderrLogIo {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("process cancelled '{cmd}' before reaching a safe completion point")]
    Cancelled {
        cmd: String,
        /// Успел ли запуск стать работой команды: процесс запущен под её отметкой работы.
        /// Отказ до запуска и шаг самой платформы работы не несут — они на границе.
        delivered: bool,
    },

    #[error("process timed out '{cmd}' after {timeout_ms}ms")]
    TimedOut { cmd: String, timeout_ms: u64 },

    /// Процесс с самого начала только повторял один вопрос на закрытом вводе и снят: ответа,
    /// которого он ждёт, раннер не даёт. `question` — повторённый кусок вывода, улика человеку.
    #[error("process '{cmd}' kept asking \"{question}\" on its closed input and was stopped")]
    RepeatedQuestion { cmd: String, question: String },

    #[error("managed process spawn is not supported for '{cmd}'")]
    ManagedSpawnUnsupported { cmd: String },

    /// Путь аргумента не выразить без приставки `\\?\`: процесс не запускался
    /// (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`).
    #[error("refused to start '{cmd}': {source}")]
    UnexpressiblePath {
        cmd: String,
        #[source]
        source: crate::support::path::UnexpressiblePath,
    },
}

/// Ввод для процесса с захватом потоков. Значения могут быть паролями.
pub enum CapturedInput<'a> {
    Immediate(&'a [u8]),
    /// Данные отправляются после точного совпадения первой строки stdout с приглашением.
    AfterStdoutLine {
        bytes: &'a [u8],
        prompts: &'static [&'static str],
    },
}

/// Boundary for synchronous and detached process execution.
pub trait ProcessRunner {
    /// Execute a process under the caller's execution policy.
    ///
    /// Right after the process has started, the implementation marks `policy.work` when
    /// there is one: a started request process is the command's work, whatever happens to
    /// it later. A run refused before the start marks nothing.
    ///
    /// No default: an implementation must answer for the whole policy, not just its
    /// timeout. Since a command carries no deadline
    /// (DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE), `policy.timeout` is `None` at most call
    /// sites, and a default that fell through to `run` would silently drop the operator's
    /// interrupt and the interruption safety class — the one thing that still ends a run.
    fn run_with_policy(
        &self,
        request: &ProcessRequest,
        policy: &ProcessExecutionPolicy,
    ) -> Result<ProcessResult, ProcessError>;

    /// Run an already confirmed destructive operation in a private terminal.
    /// The terminal answers only the platform's `[y/n]` prompt, once.
    fn run_with_terminal_confirmation(
        &self,
        request: &ProcessRequest,
        _policy: &ProcessExecutionPolicy,
    ) -> Result<ProcessResult, ProcessError> {
        Err(ProcessError::SpawnFailed {
            cmd: render_command(request),
            source: std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "terminal confirmation is not supported by this runner",
            ),
        })
    }

    /// Execute a captured process and send bytes to stdin before closing the pipe.
    /// Input stays separate from the request so it cannot appear in command diagnostics.
    fn run_with_input(
        &self,
        request: &ProcessRequest,
        policy: &ProcessExecutionPolicy,
        input: CapturedInput<'_>,
    ) -> Result<ProcessResult, ProcessError> {
        let _ = (policy, input);
        Err(ProcessError::SpawnFailed {
            cmd: render_command(request),
            source: std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "captured process input is not supported by this runner",
            ),
        })
    }

    /// Start a process in fire-and-forget mode without waiting for completion. A process
    /// that passed its startup probe is the command's work: the implementation marks `work`.
    fn spawn(
        &self,
        request: &ProcessRequest,
        work: &WorkGiven,
    ) -> Result<SpawnResult, ProcessError>;

    /// Start a process and keep a handle until the caller detaches or terminates it. The
    /// implementation marks `work`, when there is one, once the process has passed its
    /// startup probe: a client that exits inside the probe is a start that failed. A
    /// session's own process comes without it.
    fn spawn_managed(
        &self,
        request: &ProcessRequest,
        mode: ManagedSpawnMode,
        work: Option<&WorkGiven>,
    ) -> Result<ManagedSpawnResult, ProcessError> {
        let _ = (mode, work);
        Err(ProcessError::ManagedSpawnUnsupported {
            cmd: render_command(request),
        })
    }
}

impl ProcessExecutor {
    /// Запуск службы стенда: она переживает выход раннера, вне его Job, со своей скрытой консолью,
    /// без унаследованных дескрипторов, вывод в журнал. Единственный путь запуска такого процесса
    /// (`INV.PLATFORM.A-SERVICE-OUTLIVES-THE-RUNNER`).
    pub fn spawn_service(
        &self,
        request: &crate::platform::service::ServiceRequest,
        work: &WorkGiven,
    ) -> Result<u32, crate::platform::service::ServiceSpawnError> {
        debug!(program = %request.program.display(), "starting a service");
        let pid = crate::platform::service::spawn_hidden(request)?;
        work.mark_work_given();
        Ok(pid)
    }
}

/// Standard subprocess runner backed by `std::process::Command`.
pub struct ProcessExecutor;

impl ProcessRunner for ProcessExecutor {
    fn run_with_terminal_confirmation(
        &self,
        request: &ProcessRequest,
        policy: &ProcessExecutionPolicy,
    ) -> Result<ProcessResult, ProcessError> {
        let rendered = render_command(request);
        let line = crate::support::path::child_line(&request.args, request.workdir.as_deref())
            .map_err(|source| ProcessError::UnexpressiblePath {
                cmd: rendered.clone(),
                source,
            })?;
        let mut normalized = request.clone();
        normalized.args = line.args.into_iter().map(Cow::into_owned).collect();
        normalized.workdir = line.workdir.map(Cow::into_owned);
        terminal::run(&normalized, policy)
    }

    fn run_with_policy(
        &self,
        request: &ProcessRequest,
        policy: &ProcessExecutionPolicy,
    ) -> Result<ProcessResult, ProcessError> {
        self.run_internal(request, policy, None)
    }

    fn run_with_input(
        &self,
        request: &ProcessRequest,
        policy: &ProcessExecutionPolicy,
        input: CapturedInput<'_>,
    ) -> Result<ProcessResult, ProcessError> {
        self.run_internal(request, policy, Some(input))
    }

    fn spawn(
        &self,
        request: &ProcessRequest,
        work: &WorkGiven,
    ) -> Result<SpawnResult, ProcessError> {
        let rendered_command = render_command(request);
        debug!(command = rendered_command.as_str(), "spawning process");
        let spawned = spawn_checked_child(
            request,
            IoKind::Detached,
            work.command_work_path.as_deref(),
            &rendered_command,
        )?;
        work.mark_work_given();
        let pid = spawned.child.id();

        debug!(command = rendered_command.as_str(), pid, "process started");
        Ok(SpawnResult {
            pid,
            binary: request.program.clone(),
        })
    }

    fn spawn_managed(
        &self,
        request: &ProcessRequest,
        mode: ManagedSpawnMode,
        work: Option<&WorkGiven>,
    ) -> Result<ManagedSpawnResult, ProcessError> {
        let rendered_command = render_command(request);
        debug!(
            command = rendered_command.as_str(),
            "spawning managed process"
        );
        let io_mode = match mode {
            ManagedSpawnMode::Detached => IoKind::ManagedDetached,
            ManagedSpawnMode::Wait => IoKind::ManagedWait,
            ManagedSpawnMode::Tied => {
                #[cfg(windows)]
                children_die_with_this_process().map_err(|source| ProcessError::SpawnFailed {
                    cmd: rendered_command.clone(),
                    source,
                })?;
                IoKind::ManagedTied
            }
        };
        let spawned = spawn_checked_child(
            request,
            io_mode,
            work.and_then(|w| w.command_work_path.as_deref()),
            &rendered_command,
        )?;
        if let Some(work) = work {
            work.mark_work_given();
        }
        let pid = spawned.child.id();

        debug!(
            command = rendered_command.as_str(),
            pid, "managed process started"
        );
        Ok(ManagedSpawnResult {
            result: SpawnResult {
                pid,
                binary: request.program.clone(),
            },
            child: Some(spawned),
            rendered_command,
            delivered: work.is_some(),
        })
    }
}

impl ProcessExecutor {
    fn run_internal(
        &self,
        request: &ProcessRequest,
        policy: &ProcessExecutionPolicy,
        input: Option<CapturedInput<'_>>,
    ) -> Result<ProcessResult, ProcessError> {
        let rendered_command = render_command(request);
        debug!(
            command = rendered_command.as_str(),
            timeout_ms = policy.timeout.map(|value| value.as_millis() as u64),
            safety = ?policy.safety,
            "running process"
        );
        if policy.cancellation.is_cancelled() {
            return Err(ProcessError::Cancelled {
                cmd: rendered_command,
                delivered: false,
            });
        }
        if policy.timeout.is_some_and(|timeout| timeout.is_zero()) {
            return Err(ProcessError::TimedOut {
                cmd: rendered_command,
                timeout_ms: 0,
            });
        }
        use IoKind as ProcessIoMode;
        let kind = if input.is_some() {
            ProcessIoMode::CapturedWithInput
        } else {
            ProcessIoMode::Captured
        }; // The input pipe stays independent of the 1C command file.
        let io_mode = self::ProcessIoMode {
            kind,
            work_path: policy.command_work_path.as_deref(),
        };
        let spawned = spawn_command(request, io_mode, &rendered_command)?;
        if let Some(work) = &policy.work {
            work.mark_work_given();
        }
        let output = wait_for_output(spawned, &rendered_command, policy, input)?;
        debug!(
            command = rendered_command.as_str(),
            exit_code = output.status.code().unwrap_or(-1),
            stdout_bytes = output.stdout.total(),
            stderr_bytes = output.stderr.total(),
            "process finished"
        );
        let (stdout, stderr) = (output.stdout.finish(), output.stderr.finish());

        if let Some(path) = &request.stdout_log_path {
            std::fs::write(path, stdout.bytes()).map_err(|source| ProcessError::StdoutLogIo {
                path: path.clone(),
                source,
            })?;
        }

        if let Some(path) = &request.stderr_log_path {
            std::fs::write(path, stderr.bytes()).map_err(|source| ProcessError::StderrLogIo {
                path: path.clone(),
                source,
            })?;
        }

        Ok(ProcessResult {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: stdout.decode(),
            stderr: stderr.decode(),
            interruption: output.interruption,
        })
    }
}

/// Text of a child's stream. A Windows console utility such as `ibcmd` writes in the OEM code
/// page even into a pipe, so bytes that are not UTF-8 are read in that page.
fn decode_output(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| decode_legacy_output(error.as_bytes()))
}

#[cfg(windows)]
fn decode_legacy_output(bytes: &[u8]) -> String {
    decode_in_code_page(bytes, windows_sys::Win32::Globalization::CP_OEMCP)
}

#[cfg(windows)]
fn decode_in_code_page(bytes: &[u8], code_page: u32) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;

    let Ok(length) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    // SAFETY: the pointer and length describe `bytes`; a null output asks only for the size.
    let needed = unsafe {
        MultiByteToWideChar(
            code_page,
            0,
            bytes.as_ptr(),
            length,
            std::ptr::null_mut(),
            0,
        )
    };
    let mut wide = vec![0u16; usize::try_from(needed).unwrap_or(0)];
    if wide.is_empty() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    // SAFETY: `wide` holds exactly `needed` UTF-16 units, as the call above reported.
    let written = unsafe {
        MultiByteToWideChar(
            code_page,
            0,
            bytes.as_ptr(),
            length,
            wide.as_mut_ptr(),
            needed,
        )
    };
    wide.truncate(usize::try_from(written).unwrap_or(0));
    String::from_utf16_lossy(&wide)
}

#[cfg(not(windows))]
fn decode_legacy_output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[derive(Debug, Clone, Copy)]
pub(super) enum IoKind {
    Detached,
    #[cfg(any(unix, windows))]
    UnicaOwnedDetached,
    ManagedDetached,
    ManagedWait,
    /// Процесс, привязанный к жизни раннера; stderr без указанного журнала закрыт.
    ManagedTied,
    Captured,
    CapturedWithInput,
}

impl IoKind {
    const fn requires_standard_handle_isolation(self) -> bool {
        match self {
            Self::Detached | Self::ManagedDetached => true,
            #[cfg(any(unix, windows))]
            Self::UnicaOwnedDetached => true,
            Self::ManagedWait | Self::ManagedTied | Self::Captured | Self::CapturedWithInput => {
                false
            }
        }
    }

    fn with_client_owner(self) -> std::io::Result<Self> {
        if !matches!(self, Self::Detached) {
            return Ok(self);
        }
        let Some(owner) = std::env::var_os("V8_RUNNER_CLIENT_OWNER") else {
            return Ok(self);
        };
        // This private opt-in trusts the caller to retain and release the tree.
        // Group/Job membership is a prerequisite, not caller identity attestation.
        if owner != "unica" {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "unsupported V8_RUNNER_CLIENT_OWNER value",
            ));
        }
        #[cfg(unix)]
        {
            // The host owns this isolated group until it accepts the launch
            // result. Keeping the client in it also covers abrupt runner death.
            // SAFETY: these process identity queries have no pointer arguments.
            if unsafe { libc::getpgrp() != libc::getpid() } {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Unica client ownership requires an isolated runner process group",
                ));
            }
            Ok(Self::UnicaOwnedDetached)
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::JobObjects::IsProcessInJob;
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let mut in_job = 0;
            // SAFETY: the pseudo-handle refers to this process, null asks about
            // any containing job, and in_job is a writable BOOL output.
            if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) }
                == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if in_job == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Unica client ownership requires the runner to belong to a Job Object",
                ));
            }
            Ok(Self::UnicaOwnedDetached)
        }
        #[cfg(not(any(unix, windows)))]
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Unica client ownership is unsupported on this platform",
            ))
        }
    }
}

struct SpawnedChild {
    #[cfg(windows)]
    _command_file: Option<Box<command_file::CommandFile>>,
    child: ChildHandle,
    io_mode: IoKind,
}

pub(super) enum ChildHandle {
    Standard(std::process::Child),
    #[cfg(windows)]
    Wrapped(Box<dyn process_wrap::std::ChildWrapper>),
}

impl ChildHandle {
    fn id(&self) -> u32 {
        match self {
            Self::Standard(child) => child.id(),
            #[cfg(windows)]
            Self::Wrapped(child) => child.id(),
        }
    }

    pub(super) fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self {
            Self::Standard(child) => child.try_wait(),
            #[cfg(windows)]
            Self::Wrapped(child) => child.try_wait(),
        }
    }

    pub(super) fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match self {
            Self::Standard(child) => child.wait(),
            #[cfg(windows)]
            Self::Wrapped(child) => child.wait(),
        }
    }

    /// Ожидание конца снимаемого процесса. Тестовый шов `REFUSED_INTERRUPTED_WAITS` может
    /// заставить его отказать, как отказал бы `waitpid`.
    fn wait_interrupted(&mut self) -> std::io::Result<std::process::ExitStatus> {
        match refused_interrupted_wait() {
            Some(error) => Err(error),
            None => self.wait(),
        }
    }

    /// Опрос снимаемого процесса, с тем же тестовым швом, что у `wait_interrupted`.
    #[cfg(unix)]
    fn try_wait_interrupted(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match refused_interrupted_wait() {
            Some(error) => Err(error),
            None => self.try_wait(),
        }
    }

    #[cfg(not(unix))]
    fn start_kill(&mut self) -> std::io::Result<()> {
        match self {
            Self::Standard(child) => child.kill(),
            #[cfg(windows)]
            Self::Wrapped(child) => child.start_kill(),
        }
    }

    pub(super) fn stdin(&mut self) -> &mut Option<std::process::ChildStdin> {
        match self {
            Self::Standard(child) => &mut child.stdin,
            #[cfg(windows)]
            Self::Wrapped(child) => child.stdin(),
        }
    }

    pub(super) fn stdout(&mut self) -> &mut Option<std::process::ChildStdout> {
        match self {
            Self::Standard(child) => &mut child.stdout,
            #[cfg(windows)]
            Self::Wrapped(child) => child.stdout(),
        }
    }

    pub(super) fn stderr(&mut self) -> &mut Option<std::process::ChildStderr> {
        match self {
            Self::Standard(child) => &mut child.stderr,
            #[cfg(windows)]
            Self::Wrapped(child) => child.stderr(),
        }
    }
}

fn spawn_checked_child(
    request: &ProcessRequest,
    io_mode: IoKind,
    work_path: Option<&std::path::Path>,
    rendered_command: &str,
) -> Result<SpawnedChild, ProcessError> {
    let mut spawned = spawn_command(
        request,
        ProcessIoMode {
            kind: io_mode,
            work_path,
        },
        rendered_command,
    )?;

    if let Some(startup_probe) = request.startup_probe {
        std::thread::sleep(startup_probe);
        #[cfg(all(test, windows))]
        tests::before_startup_observation(&mut spawned.child);
        if let Some(status) = startup_probe_status(&mut spawned).map_err(|source| {
            ProcessError::StartupCheckFailed {
                cmd: rendered_command.to_owned(),
                source,
            }
        })? {
            warn!(
                command = rendered_command,
                exit_code = status.code().unwrap_or(-1),
                "process exited during startup probe"
            );
            #[cfg(not(unix))]
            if matches!(
                spawned.io_mode,
                IoKind::ManagedDetached | IoKind::ManagedWait | IoKind::ManagedTied
            ) {
                terminate_child_group_gracefully(&mut spawned, Duration::from_millis(250));
                let _ = spawned.child.wait();
            }
            return Err(ProcessError::ExitedEarly {
                cmd: rendered_command.to_owned(),
                exit_code: status.code().unwrap_or(-1),
            });
        }
    }

    Ok(spawned)
}

#[cfg(unix)]
fn startup_probe_status(
    spawned: &mut SpawnedChild,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    if matches!(spawned.io_mode, IoKind::UnicaOwnedDetached) {
        // This child shares the host-owned runner group. Unica retains and
        // cleans that group on failure; the child PID is not a process-group ID.
        return spawned.child.try_wait();
    }
    let pid = spawned.child.id();
    loop {
        // This module is the sole wait owner until startup returns. WNOWAIT
        // keeps its leader unreaped until the final group signal; it is not a
        // lock against an unrelated process-wide child reaper. An observation
        // error gives no authority to signal a numeric PGID.
        // SAFETY: zero is a valid initial value for the waitid output buffer.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: info is writable and pid identifies the child owned by spawned.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == -1 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        // SAFETY: waitid initialized the siginfo output on success.
        if unsafe { info.si_pid() } == 0 {
            return Ok(None);
        }
        // SAFETY: the unreaped leader still reserves this exact process group.
        if unsafe { libc::kill(-(pid as i32), libc::SIGKILL) } == -1 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                // Darwin can report EPERM for a zombie-only group. Preserve the
                // observed early exit, but do not claim descendant cleanup.
                warn!(pid, %error, "startup failed; process-group cleanup could not be confirmed");
            }
        }
        return spawned.child.wait().map(Some);
    }
}

#[cfg(not(unix))]
fn startup_probe_status(
    spawned: &mut SpawnedChild,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    spawned.child.try_wait()
}

#[derive(Clone, Copy)]
struct ProcessIoMode<'a> {
    kind: IoKind,
    work_path: Option<&'a std::path::Path>,
}

impl ProcessIoMode<'_> {
    fn with_client_owner(self) -> std::io::Result<Self> {
        Ok(Self {
            kind: self.kind.with_client_owner()?,
            ..self
        })
    }
}

fn spawn_command(
    request: &ProcessRequest,
    io_mode: ProcessIoMode,
    rendered_command: &str,
) -> Result<SpawnedChild, ProcessError> {
    let io_mode = io_mode
        .with_client_owner()
        .map_err(|source| ProcessError::SpawnFailed {
            cmd: rendered_command.to_owned(),
            source,
        })?;
    for attempt in 0..=EXECUTABLE_BUSY_MAX_RETRIES {
        if io_mode.kind.requires_standard_handle_isolation() {
            isolate_inherited_standard_handles().map_err(|source| ProcessError::SpawnFailed {
                cmd: rendered_command.to_owned(),
                source,
            })?;
        }
        let cmd = build_command(request, io_mode, rendered_command)?;
        match spawn_child(cmd, io_mode) {
            Ok(child) => return Ok(child),
            Err(source) if is_executable_busy(&source) && attempt < EXECUTABLE_BUSY_MAX_RETRIES => {
                warn!(
                    command = rendered_command,
                    attempt = attempt + 1,
                    max_retries = EXECUTABLE_BUSY_MAX_RETRIES,
                    delay_ms = EXECUTABLE_BUSY_RETRY_DELAY.as_millis() as u64,
                    "spawn hit executable-busy race, retrying"
                );
                std::thread::sleep(EXECUTABLE_BUSY_RETRY_DELAY);
            }
            Err(source) => {
                return Err(ProcessError::SpawnFailed {
                    cmd: rendered_command.to_owned(),
                    source,
                });
            }
        }
    }

    unreachable!("spawn loop must return on success or final error");
}

/// Снимает наследование с собственных стандартных дескрипторов перед запуском
/// отсоединённого ребёнка.
///
/// `Stdio::null()` подменяет потоки ребёнка, но не мешает наследоваться второй,
/// наследуемой копии дескриптора самого раннера: отсоединённый клиент 1С держал бы
/// конвейер stdout обёртки открытым после выхода раннера.
///
/// Отвергнутые замены. `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` — правильный список
/// разрешённого в Win32, но `spawn_with_attributes` и `inherit_handles` в Rust
/// нестабильны, а свой `CreateProcessW` повторил бы кавычки командной строки,
/// окружение, рабочий каталог, поиск исполняемого файла, владение дескрипторами ребёнка
/// и работу с Job Object. Снять наследование на время и вернуть обратно — гонка с
/// одновременным созданием процессов, а сбой возврата после старта ребёнка уже нечем
/// обработать. Поэтому снятие постоянное: повторный вызов ничего не меняет.
#[cfg(windows)]
fn isolate_inherited_standard_handles() -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    for standard_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: `standard_handle` is one of the three constants accepted by GetStdHandle.
        let handle = unsafe { GetStdHandle(standard_handle) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }

        // SAFETY: the value is passed back to Win32 without dereferencing; stale handles are
        // reported as errors, and changing the inherit flag does not transfer ownership.
        if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
            let error = std::io::Error::last_os_error();
            if is_invalid_standard_handle_error(&error) {
                continue;
            }
            return Err(error);
        }
    }

    Ok(())
}

#[cfg(any(windows, test))]
fn is_invalid_standard_handle_error(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(WINDOWS_ERROR_INVALID_HANDLE)
}

#[cfg(not(windows))]
fn isolate_inherited_standard_handles() -> std::io::Result<()> {
    Ok(())
}

fn spawn_child(prepared: PreparedCommand, options: ProcessIoMode) -> std::io::Result<SpawnedChild> {
    let io_mode = options.kind;
    let PreparedCommand { cmd, command_file } = prepared;
    let child = spawn_native(cmd, io_mode)?;
    #[cfg(unix)]
    drop(command_file);
    let spawned = SpawnedChild {
        child,
        io_mode,
        #[cfg(windows)]
        _command_file: command_file.map(Box::new),
    };
    #[cfg(windows)]
    let mut spawned = spawned;
    #[cfg(windows)]
    if let Some(file) = &mut spawned._command_file {
        if let Err(error) = file.watch(spawned.child.id()) {
            let _ = spawned.child.start_kill();
            let _ = spawned.child.wait();
            return Err(error);
        }
    }
    Ok(spawned)
}
fn spawn_native(mut cmd: Command, io_mode: IoKind) -> std::io::Result<ChildHandle> {
    #[cfg(windows)]
    {
        if matches!(
            io_mode,
            IoKind::ManagedDetached | IoKind::ManagedWait | IoKind::ManagedTied
        ) {
            use process_wrap::std::{CommandWrap, JobObject};

            let mut wrapped = CommandWrap::from(cmd);
            wrapped.wrap(JobObject);
            // Только после `JobObject`: см. `OwnProcessGroupInJob`.
            wrapped.wrap(OwnProcessGroupInJob);
            return wrapped.spawn().map(ChildHandle::Wrapped);
        }
    }

    let _ = io_mode;
    cmd.spawn().map(ChildHandle::Standard)
}

#[cfg(windows)]
fn append_args(cmd: &mut Command, args: &[Cow<'_, str>], raw: &[usize]) {
    use std::os::windows::process::CommandExt;
    let native = windows_1c_values(args);
    for (index, arg) in args.iter().enumerate() {
        if raw.contains(&index) {
            cmd.raw_arg(arg.as_ref());
        } else if arg.contains('"') && native.contains(&index) {
            // 1C reads the command line itself and expects a doubled inner quote.
            cmd.raw_arg(super::connection::quote_1c_argument(arg));
        } else {
            cmd.arg(arg.as_ref());
        }
    }
}

#[cfg(windows)]
fn windows_1c_values(args: &[Cow<'_, str>]) -> Vec<usize> {
    let Some((mode, parameters)) = args.split_first() else {
        return Vec::new();
    };
    if !matches!(mode.as_ref(), "DESIGNER" | "ENTERPRISE") {
        return Vec::new();
    }
    // Only the connection prefix belongs to the builder. Consume values in pairs:
    // even a user name can itself look like a switch.
    let mut values = Vec::new();
    let start = 1 + parameters
        .iter()
        .take_while(|arg| {
            matches!(
                arg.as_ref(),
                "/DisableStartupDialogs" | "/DisableStartupMessages"
            )
        })
        .count();
    let mut prefix = args.iter().enumerate().skip(start);
    while let Some((_, flag)) = prefix.next() {
        let Some(key) = flag.strip_prefix(['/', '-']) else {
            break;
        };
        let key = key.to_ascii_lowercase();
        if mode == "DESIGNER" && !matches!(key.as_str(), "s" | "ibconnectionstring") {
            match super::connection::raw_option_takes_value(&key) {
                Some(false) => continue,
                Some(true) => {}
                None => break,
            }
        }
        let Some((index, _)) = prefix.next() else {
            break;
        };
        if key == "ibconnectionstring"
            || (mode == "DESIGNER" && matches!(key.as_str(), "n" | "p" | "uc"))
        {
            values.push(index);
        }
        if mode != "DESIGNER" {
            break;
        }
    }
    values
}

#[cfg(not(windows))]
fn append_args(cmd: &mut Command, args: &[Cow<'_, str>], _raw: &[usize]) {
    cmd.args(args.iter().map(AsRef::<str>::as_ref));
}

/// Keep the transport alive for as long as the command can be spawned.
struct PreparedCommand {
    cmd: Command,
    command_file: Option<command_file::CommandFile>,
}
impl std::ops::Deref for PreparedCommand {
    type Target = Command;
    fn deref(&self) -> &Command {
        &self.cmd
    }
}
impl std::ops::DerefMut for PreparedCommand {
    fn deref_mut(&mut self) -> &mut Command {
        &mut self.cmd
    }
}

fn build_command(
    request: &ProcessRequest,
    options: ProcessIoMode,
    rendered_command: &str,
) -> Result<PreparedCommand, ProcessError> {
    use IoKind as ProcessIoMode;
    let io_mode = options.kind;
    // Процесс получает пути без приставки `\\?\`
    // (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`).
    let line = crate::support::path::child_line(&request.args, request.workdir.as_deref())
        .map_err(|source| ProcessError::UnexpressiblePath {
            cmd: rendered_command.to_owned(),
            source,
        })?;
    let mut cmd = Command::new(&request.program);
    cmd.env_remove(crate::platform::secrets::MAINTENANCE_CODE_ENV);
    cmd.env_remove(crate::platform::secrets::REPOSITORY_PASSWORD_ENV);
    // This private host/runner protocol must never become a child's launch policy.
    cmd.env_remove("V8_RUNNER_CLIENT_OWNER");

    if let Some(workdir) = &line.workdir {
        cmd.current_dir(workdir);
    }
    cmd.stdin(if matches!(io_mode, ProcessIoMode::CapturedWithInput) {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    match io_mode {
        ProcessIoMode::Detached => {
            cmd.stdout(Stdio::null());
            cmd.stderr(Stdio::null());
            set_child_process_group(&mut cmd);
        }
        #[cfg(any(unix, windows))]
        ProcessIoMode::UnicaOwnedDetached => {
            cmd.stdout(Stdio::null());
            cmd.stderr(Stdio::null());
        }
        ProcessIoMode::ManagedDetached => {
            cmd.stdout(Stdio::null());
            cmd.stderr(Stdio::null());
            set_child_process_group(&mut cmd);
        }
        ProcessIoMode::ManagedWait | ProcessIoMode::ManagedTied => {
            if matches!(io_mode, ProcessIoMode::ManagedTied) {
                die_with_parent(&mut cmd);
            }
            cmd.stdout(Stdio::null());
            let stderr = match &request.stderr_log_path {
                Some(path) => {
                    let file = std::fs::File::create(path).map_err(|source| {
                        ProcessError::StderrLogIo {
                            path: path.clone(),
                            source,
                        }
                    })?;
                    Stdio::from(file)
                }
                None if matches!(io_mode, ProcessIoMode::ManagedTied) => Stdio::null(),
                None => {
                    return Err(ProcessError::StderrLogIo {
                        path: PathBuf::new(),
                        source: std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "stderr log path is required",
                        ),
                    });
                }
            };
            cmd.stderr(stderr);
            set_child_process_group(&mut cmd);
        }
        ProcessIoMode::Captured | ProcessIoMode::CapturedWithInput => {
            cmd.stdout(Stdio::piped());
            cmd.stderr(Stdio::piped());
            set_child_process_group(&mut cmd);
        }
    }
    let command_file = if let Some(work) = options
        .work_path
        .filter(|_| super::secrets::has_credentials(&request.args))
    {
        Some(
            command_file::prepare(
                work,
                &mut cmd,
                &line.args,
                &request.windows_verbatim_args,
                io_mode,
            )
            .map_err(|source| ProcessError::SpawnFailed {
                cmd: rendered_command.to_owned(),
                source,
            })?,
        )
    } else {
        append_args(&mut cmd, &line.args, &request.windows_verbatim_args);
        None
    };
    Ok(PreparedCommand { cmd, command_file })
}

/// Потомок раннера получает свою группу процессов: сигнал или событие консоли, посланные
/// группе раннера, достаются только раннеру, а потомка снимает раннер по своим правилам
/// отмены. На Unix это `setpgid(0, 0)`, на Windows — [`outside_the_runner_process_group`];
/// потомку в job-объекте флаг ставит [`OwnProcessGroupInJob`], потому что `JobObject` флаги
/// `Command` заменяет.
fn set_child_process_group(cmd: &mut Command) {
    #[cfg(windows)]
    outside_the_runner_process_group(cmd);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = cmd;
    }
}

/// Флаг запуска потомка в своей группе процессов консоли Windows.
#[cfg(windows)]
const OWN_PROCESS_GROUP: u32 = windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

/// Windows: консольный потомок раннера рождается в своей группе процессов
/// (`CREATE_NEW_PROCESS_GROUP`). `GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid раннера)`
/// получает вся группа раннера, а обработчик потомка по умолчанию снял бы его сразу, мимо
/// решения раннера об отмене, — в том числе посреди записи базы
/// (`INV.PLATFORM.A-CONSOLE-CHILD-IS-OUTSIDE-THE-RUNNER-PROCESS-GROUP`). Побочное действие
/// флага — `Ctrl+C` в новой группе выключен; раннер событий консоли потомкам не шлёт, а снимает
/// их сам: через job-объект, `taskkill` или `TerminateProcess`. Единственный владелец флага:
/// так запускаются потомки из этого модуля, `git` и интерактивные сеансы EDT.
///
/// `Command::creation_flags` заменяет флаги, а не добавляет: это единственный флаг запуска,
/// который ставят на эти `Command`. Кому понадобится ещё один, задаёт оба здесь.
#[cfg(windows)]
pub(in crate::platform) fn outside_the_runner_process_group(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(OWN_PROCESS_GROUP);
}

/// Помощник очистки переживает выход раннера и не открывает окно консоли.
#[cfg(windows)]
fn command_file_helper() -> std::io::Result<Command> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let mut command = Command::new(std::env::current_exe()?);
    command.creation_flags(OWN_PROCESS_GROUP | CREATE_NO_WINDOW);
    Ok(command)
}

/// Своя группа процессов для потомка в job-объекте `process_wrap`. `JobObject::pre_spawn`
/// заменяет флаги запуска на `CREATE_SUSPENDED`, а флаги `CreationFlags` в `process-wrap` 9.1
/// до него не доходят: перед запуском обёртки вынуты из `CommandWrap`, и `get_wrap` их не
/// находит. Поэтому эта обёртка регистрируется после `JobObject` и ставит оба флага сама.
/// Поток потомка `JobObject` возобновляет в `wrap_child`, не видя `CreationFlags` с
/// `CREATE_SUSPENDED`, — так и остаётся, ведь эта обёртка не `CreationFlags`.
/// Проверено на `process-wrap` 9.1.0; при его обновлении — перепроверить.
#[cfg(windows)]
#[derive(Debug, Clone, Copy)]
struct OwnProcessGroupInJob;

#[cfg(windows)]
impl process_wrap::std::CommandWrapper for OwnProcessGroupInJob {
    fn pre_spawn(
        &mut self,
        command: &mut Command,
        _core: &process_wrap::std::CommandWrap,
    ) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;
        command.creation_flags(CREATE_SUSPENDED | OWN_PROCESS_GROUP);
        Ok(())
    }
}

/// Linux: потомок получает `SIGKILL`, когда кончается поток, который его запустил
/// (`PR_SET_PDEATHSIG`). Родитель мог умереть до `prctl`: тогда потомок уже усыновлён, и
/// запуск отказывает, а не оставляет его жить.
#[cfg(target_os = "linux")]
fn die_with_parent(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `getpid` takes nothing and cannot fail.
    let parent = unsafe { libc::getpid() };
    // SAFETY: between `fork` and `exec` only async-signal-safe `prctl` and `getppid` run; no
    // memory is allocated.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::other(
                    "the parent died before the child started",
                ));
            }
            Ok(())
        });
    }
}

/// Windows ties the child through the Job of this process
/// ([`children_die_with_this_process`]); macOS has no mechanism (a recorded gap).
#[cfg(not(target_os = "linux"))]
fn die_with_parent(_cmd: &mut Command) {}

/// Windows: этот процесс входит в свой Job с kill-on-close, и все его потомки рождаются в нём.
/// Дескриптор Job держит только этот процесс, поэтому, когда он кончается любым путём, система
/// закрывает Job и снимает потомков. Вызывается один раз; повтор ничего не меняет.
#[cfg(windows)]
fn children_die_with_this_process() -> std::io::Result<()> {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    static TIED: OnceLock<Result<usize, i32>> = OnceLock::new();
    let tied = TIED.get_or_init(|| {
        let last = || std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
        // SAFETY: no name and default security; the result is checked.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(last());
        }
        // SAFETY: a zeroed structure is a valid value of this C type.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `job` is open; the size matches the buffer; the pseudo handle of this
        // process needs no closing. The Job handle stays open for the life of the process on
        // purpose: closing it is what kills the children.
        let assigned = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
                && AssignProcessToJobObject(job, GetCurrentProcess()) != 0
        };
        if assigned {
            Ok(job as usize)
        } else {
            Err(last())
        }
    });
    tied.map(|_| ()).map_err(std::io::Error::from_raw_os_error)
}

fn is_executable_busy(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        matches!(error.raw_os_error(), Some(libc::ETXTBSY))
            || error.kind() == std::io::ErrorKind::ExecutableFileBusy
    }

    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

/// Шлюз SSH может сначала спрашивать о доверии ключу хоста. Реквизиты базы
/// разблокирует только первое приглашение аутентификации, принятое целиком.
struct InputGate {
    signal: mpsc::Sender<()>,
    prompts: &'static [&'static str],
    first_line: Vec<u8>,
}

struct BeforeInput<R> {
    stream: R,
    gate: Option<InputGate>,
}

impl<R: std::io::Read> std::io::Read for BeforeInput<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        const MAX_PROMPT_LEN: usize = 4096;
        let count = self.stream.read(buffer)?;
        if let Some(mut gate) = self.gate.take() {
            let chunk = &buffer[..count];
            let end = chunk.iter().position(|&byte| byte == b'\n');
            let part = &chunk[..end.unwrap_or(count)];
            if count > 0 && gate.first_line.len() + part.len() <= MAX_PROMPT_LEN {
                gate.first_line.extend_from_slice(part);
                if end.is_none() {
                    self.gate = Some(gate);
                } else if gate
                    .prompts
                    .contains(&decode_output(gate.first_line).trim_end_matches('\r'))
                {
                    let _ = gate.signal.send(());
                }
            }
        }
        Ok(count)
    }
}

fn begin_input(child: &mut ChildHandle, input: CapturedInput<'_>) -> Option<InputGate> {
    let mut stdin = child
        .stdin()
        .take()
        .expect("captured input mode creates a stdin pipe");
    let (bytes, receiver, gate) = match input {
        CapturedInput::Immediate(bytes) => (bytes, None, None),
        CapturedInput::AfterStdoutLine { bytes, prompts } => {
            let (signal, receiver) = mpsc::channel();
            let gate = InputGate {
                signal,
                prompts,
                first_line: Vec::new(),
            };
            (bytes, Some(receiver), Some(gate))
        }
    };
    let bytes = bytes.to_vec();
    // Запись может заблокироваться на полной трубе. Отдельный поток не задерживает
    // ожидание отмены. Закрытую трубу инструмент мог оставить после своего ответа.
    std::thread::spawn(move || {
        use std::io::Write;

        if receiver.is_none_or(|ready| ready.recv().is_ok()) {
            let _ = stdin.write_all(&bytes);
        }
    });
    gate
}

fn wait_for_output(
    mut spawned: SpawnedChild,
    rendered_command: &str,
    policy: &ProcessExecutionPolicy,
    input: Option<CapturedInput<'_>>,
) -> Result<ObservedOutput, ProcessError> {
    let stdout = spawned
        .child
        .stdout()
        .take()
        .ok_or_else(|| ProcessError::StartupCheckFailed {
            cmd: rendered_command.to_owned(),
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdout pipe missing"),
        })?;
    let stderr = spawned
        .child
        .stderr()
        .take()
        .ok_or_else(|| ProcessError::StartupCheckFailed {
            cmd: rendered_command.to_owned(),
            source: std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stderr pipe missing"),
        })?;
    // Вывод держится в пределе, а вопрос ищут оба потока: утилита вольна спрашивать в любом.
    let question = capture::QuestionSlot::default();
    let watched = |slot: &capture::QuestionSlot| {
        policy
            .stops_a_repeated_question
            .then(|| std::sync::Arc::clone(slot))
    };
    let (stdout_question, stderr_question) = (watched(&question), watched(&question));
    let sensitive_input = input.is_some();
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    struct FinishCapture(Arc<AtomicBool>);
    impl Drop for FinishCapture {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let finish = FinishCapture(Arc::new(AtomicBool::new(false)));
    let stdout = BeforeInput {
        stream: capture::PipeSnapshot::new(stdout, Arc::clone(&finish.0)),
        gate: input.and_then(|input| begin_input(&mut spawned.child, input)),
    };
    let stderr = capture::PipeSnapshot::new(stderr, Arc::clone(&finish.0));
    let stdout_reader =
        std::thread::spawn(move || capture::read_stream(stdout, stdout_question.as_ref()));
    let stderr_reader =
        std::thread::spawn(move || capture::read_stream(stderr, stderr_question.as_ref()));

    let start = std::time::Instant::now();
    let mut observed_interruption: Option<ProcessInterruptionReason> = None;
    loop {
        if let Some(status) =
            spawned
                .child
                .try_wait()
                .map_err(|source| ProcessError::StartupCheckFailed {
                    cmd: rendered_command.to_owned(),
                    source,
                })?
        {
            drop(finish);
            let stdout = stdout_reader.join();
            let stderr = stderr_reader.join();
            let checked =
                |stream: std::thread::Result<std::io::Result<capture::CapturedStream>>| {
                    stream
                        .unwrap_or_else(|_| {
                            Err(std::io::Error::other("process output reader panicked"))
                        })
                        .map_err(|source| ProcessError::OutputReadFailed {
                            cmd: rendered_command.to_owned(),
                            source,
                        })
                };
            return match observed_interruption {
                Some(ProcessInterruptionReason::Cancelled)
                    if policy.safety != ProcessInterruptionSafety::CriticalNonAbortable =>
                {
                    Err(ProcessError::Cancelled {
                        cmd: rendered_command.to_owned(),
                        delivered: policy.work.is_some(),
                    })
                }
                Some(ProcessInterruptionReason::TimedOut)
                    if policy.safety != ProcessInterruptionSafety::CriticalNonAbortable =>
                {
                    Err(ProcessError::TimedOut {
                        cmd: rendered_command.to_owned(),
                        timeout_ms: policy.timeout.unwrap_or_default().as_millis() as u64,
                    })
                }
                reason => Ok(ObservedOutput {
                    status,
                    stdout: checked(stdout)?,
                    stderr: checked(stderr)?,
                    interruption: reason.map(ProcessInterruption::deferred),
                }),
            };
        }

        if let Some(asked) = question.get() {
            // Вопрос сильнее отложенного прерывания: процесс снимает сам раннер, и ответ
            // называет вопрос, а не отмену.
            let question = if sensitive_input {
                "***".to_owned()
            } else {
                decode_output(asked.clone())
            };
            warn!(
                command = rendered_command,
                question = question.as_str(),
                "the process keeps asking a question on its closed input; stopping it"
            );
            terminate_child_group(&mut spawned);
            confirm_interrupted_exit(&mut spawned, rendered_command)?;
            drop(finish);
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            return Err(ProcessError::RepeatedQuestion {
                cmd: rendered_command.to_owned(),
                question,
            });
        }

        if observed_interruption.is_none() {
            if policy.cancellation.is_cancelled() {
                observed_interruption = Some(ProcessInterruptionReason::Cancelled);
                if let Some(error) = interrupt_child(
                    &mut spawned,
                    rendered_command,
                    policy,
                    ProcessInterruptionReason::Cancelled,
                )? {
                    drop(finish);
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(error);
                }
            } else if let Some(limit) = policy.timeout {
                if start.elapsed() >= limit {
                    observed_interruption = Some(ProcessInterruptionReason::TimedOut);
                    if let Some(error) = interrupt_child(
                        &mut spawned,
                        rendered_command,
                        policy,
                        ProcessInterruptionReason::TimedOut,
                    )? {
                        drop(finish);
                        let _ = stdout_reader.join();
                        let _ = stderr_reader.join();
                        return Err(error);
                    }
                }
            }
        }

        std::thread::sleep(Duration::from_millis(10));
    }
}

struct ObservedOutput {
    status: std::process::ExitStatus,
    stdout: capture::CapturedStream,
    stderr: capture::CapturedStream,
    interruption: Option<ProcessInterruption>,
}

fn interrupt_child(
    spawned: &mut SpawnedChild,
    rendered_command: &str,
    policy: &ProcessExecutionPolicy,
    reason: ProcessInterruptionReason,
) -> Result<Option<ProcessError>, ProcessError> {
    match policy.safety {
        ProcessInterruptionSafety::CriticalNonAbortable => {
            warn!(
                command = rendered_command,
                reason = ?reason,
                "{}",
                CRITICAL_INTERRUPTION_DEFERRED
            );
            return Ok(None);
        }
        ProcessInterruptionSafety::Interruptible => terminate_child_group(spawned),
        ProcessInterruptionSafety::GracefulThenKill => {
            terminate_child_group_gracefully(spawned, policy.graceful_shutdown_timeout);
        }
    }
    answer_after_confirmed_end(spawned, rendered_command, policy, reason).map(Some)
}

/// Ответ снятого процесса: прерывание он называет, только когда конец процесса подтверждён.
fn answer_after_confirmed_end(
    spawned: &mut SpawnedChild,
    rendered_command: &str,
    policy: &ProcessExecutionPolicy,
    reason: ProcessInterruptionReason,
) -> Result<ProcessError, ProcessError> {
    confirm_interrupted_exit(spawned, rendered_command)?;
    Ok(process_error_from_reason(rendered_command, policy, reason))
}

/// Подтверждает конец снятого процесса, прежде чем ответ назовёт прерывание.
///
/// `ECHILD` — конец подтверждён: лидера подобрал кто-то другой (например, при `SIGCHLD`,
/// игнорируемом по наследству от родителя). Бинарник раннера такое игнорирование снимает при
/// старте (`restore_default_child_signal`), но ветка остаётся защитой: подобрать лидера может
/// и чужой `waitpid` в том же процессе, а исполнитель работает и там, где `main` раннера не
/// выполнялся, — например, в процессе тестов. Его номер уже не наш, и повторный сигнал по нему
/// мог бы попасть в чужую группу (INV.PLATFORM.DETACHED-CLIENT-OWNERSHIP). Прочая ошибка
/// ожидания конца не подтверждает, но и процесс не подобран: номер держит хотя бы зомби, так
/// что процесс снимается жёстко и ожидается снова. Если и это ожидание отказало, ответ —
/// неподтверждённый конец, а не отмена и не истёкший предел.
fn confirm_interrupted_exit(
    spawned: &mut SpawnedChild,
    rendered_command: &str,
) -> Result<(), ProcessError> {
    let error = match spawned.child.wait_interrupted() {
        Ok(_) => return Ok(()),
        Err(error) if reaped_elsewhere(&error) => return Ok(()),
        Err(error) => error,
    };
    warn!(
        command = rendered_command,
        %error,
        "waiting for the interrupted process failed; killing it and waiting again"
    );
    terminate_child_group(spawned);
    match spawned.child.wait_interrupted() {
        Ok(_) => Ok(()),
        Err(error) if reaped_elsewhere(&error) => Ok(()),
        Err(source) => Err(ProcessError::InterruptedEndUnconfirmed {
            cmd: rendered_command.to_owned(),
            source,
        }),
    }
}

/// Возвращает `SIGCHLD` к действию по умолчанию, отменяя игнорирование, унаследованное от
/// родителя через exec (INV.PLATFORM.THE-RUNNER-STARTS-WITH-DEFAULT-SIGCHLD). При
/// игнорируемом `SIGCHLD` ядро само подбирает потомков, и их ожидание отвечает `ECHILD`
/// вместо кода выхода.
///
/// Действие сигнала общее для всего процесса, поэтому вызывается один раз, первым шагом
/// `main`, пока поток один и ни один потомок ещё не запущен.
#[cfg(unix)]
pub(crate) fn restore_default_child_signal() -> std::io::Result<()> {
    // SAFETY: `SIG_DFL` installs no handler code, so no Rust state is touched from a signal
    // context; the call only changes the process-wide disposition of `SIGCHLD`.
    let previous = unsafe { libc::signal(libc::SIGCHLD, libc::SIG_DFL) };
    if previous == libc::SIG_ERR {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// `ECHILD`: процесс подобрал кто-то другой, и его номер уже не наш — конец его подтверждён,
/// а сигнал по сохранённому номеру запрещён. Единственный владелец этого признака в модуле
/// платформы.
pub(in crate::platform) fn reaped_elsewhere(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ECHILD)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

#[cfg(test)]
thread_local! {
    /// Тестовый шов: сколько следующих ожиданий снимаемого процесса на этом потоке
    /// отказывают.
    static REFUSED_INTERRUPTED_WAITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn refused_interrupted_wait() -> Option<std::io::Error> {
    #[cfg(test)]
    {
        let refused = REFUSED_INTERRUPTED_WAITS.with(|left| {
            let count = left.get();
            left.set(count.saturating_sub(1));
            count > 0
        });
        if refused {
            return Some(std::io::Error::other("wait refused by the test"));
        }
    }
    None
}

/// Процесс уже запущен: отмена обрывает работу команды, если он был ею.
fn process_error_from_reason(
    rendered_command: &str,
    policy: &ProcessExecutionPolicy,
    reason: ProcessInterruptionReason,
) -> ProcessError {
    match reason {
        ProcessInterruptionReason::Cancelled => ProcessError::Cancelled {
            cmd: rendered_command.to_owned(),
            delivered: policy.work.is_some(),
        },
        ProcessInterruptionReason::TimedOut => ProcessError::TimedOut {
            cmd: rendered_command.to_owned(),
            timeout_ms: policy.timeout.unwrap_or_default().as_millis() as u64,
        },
    }
}

fn terminate_child_group(spawned: &mut SpawnedChild) {
    #[cfg(windows)]
    {
        terminate_windows_process_tree(spawned.child.id());
        let _ = spawned.child.start_kill();
    }

    #[cfg(unix)]
    {
        terminate_unix_process_group(spawned.child.id() as i32, libc::SIGKILL);
    }

    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = spawned.child.start_kill();
    }
}

/// Снятие без ожидания выхода: см. [`ManagedSpawnResult::remove`].
fn remove_child_group(spawned: &mut SpawnedChild) {
    #[cfg(windows)]
    {
        // Управляемый процесс на Windows рождается в своём job-объекте, и его снятие
        // асинхронно: ждать конца дерева не нужно. Без job-объекта (или если система отказала)
        // дерево снимается прежним путём.
        if let Err(error) = spawned.child.start_kill() {
            tracing::debug!(
                pid = spawned.child.id(),
                %error,
                "the job of the managed process was not terminated; terminating its tree"
            );
            terminate_windows_process_tree(spawned.child.id());
        }
    }

    #[cfg(unix)]
    {
        terminate_unix_process_group(spawned.child.id() as i32, libc::SIGKILL);
        let _ = spawned.child.wait();
    }

    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = spawned.child.start_kill();
    }
}

fn terminate_child_group_gracefully(spawned: &mut SpawnedChild, timeout: Duration) {
    #[cfg(windows)]
    {
        let _ = timeout;
        terminate_windows_process_tree(spawned.child.id());
        let _ = spawned.child.start_kill();
    }

    #[cfg(unix)]
    {
        let pgid = spawned.child.id() as i32;
        terminate_unix_process_group(pgid, libc::SIGTERM);

        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            match spawned.child.try_wait_interrupted() {
                // Лидера подобрал кто-то другой: конец его подтверждён, а номер уже не наш, и
                // жёсткий сигнал по нему запрещён.
                Err(error) if reaped_elsewhere(&error) => return,
                // Опрос отказал иначе: конец группы не подтверждён, лидер не подобран и держит
                // номер, так что группу снимают жёстко.
                Err(_) => break,
                Ok(_) if !unix_process_group_exists(pgid) => return,
                Ok(_) => {}
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        terminate_child_group(spawned);
    }

    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = timeout;
        let _ = spawned.child.start_kill();
    }
}

#[cfg(unix)]
fn terminate_unix_process_group(pgid: i32, signal: i32) {
    unsafe {
        let _ = libc::kill(-pgid, signal);
    }
}

#[cfg(unix)]
fn unix_process_group_exists(pgid: i32) -> bool {
    unsafe {
        if libc::kill(-pgid, 0) == 0 {
            return true;
        }
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn terminate_windows_process_tree(pid: u32) {
    let mut taskkill = Command::new("taskkill");
    // Повторный `CTRL_BREAK` оператора во время снятия не обрывает само снятие.
    outside_the_runner_process_group(&mut taskkill);
    let _ = taskkill
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(all(not(unix), not(windows)))]
fn terminate_windows_process_tree(pid: u32) {
    let _ = pid;
}

/// Показ команды для отказа и журнала. Секреты маскирует
/// [`crate::platform::secrets`] — единственный владелец правила. Аргумент показан таким, каким
/// его получит процесс: без приставки `\\?\` у пути. Аргумент, который процесс не получит,
/// показан как есть — его называет отказ запуска.
fn render_command(request: &ProcessRequest) -> String {
    match crate::support::path::child_line(&request.args, None) {
        Ok(line) => render_masked_command(
            &request.program,
            &line
                .args
                .into_iter()
                .map(Cow::into_owned)
                .collect::<Vec<_>>(),
        ),
        Err(_) => render_masked_command(&request.program, &request.args),
    }
}

/// Тестовая отметка: раннер отложил прерывание критического процесса. Тест ждёт её, а не
/// отсчёта времени, прежде чем отпустить подставной процесс. Снаружи модуля её не видно:
/// рукопожатие с ней ведёт [`HeldCommand::interrupt_during`].
#[cfg(all(test, unix))]
#[derive(Clone, Default)]
struct DeferralWatch(std::sync::Arc<std::sync::atomic::AtomicBool>);

#[cfg(all(test, unix))]
impl DeferralWatch {
    fn observed(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Выполняет `operation` на этом потоке и отмечает строку журнала об отложенном
    /// прерывании. Процесс ждёт раннер на вызывающем потоке, поэтому подписчика хватает.
    fn during<T>(&self, operation: impl FnOnce() -> T) -> T {
        let subscriber = tracing_subscriber::fmt()
            .with_writer(self.clone())
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, operation)
    }
}

#[cfg(all(test, unix))]
impl std::io::Write for DeferralWatch {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if String::from_utf8_lossy(buf).contains(CRITICAL_INTERRUPTION_DEFERRED) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for DeferralWatch {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Команда подставной программы, которую тест держит: начавшись, она отмечается файлом и
/// ждёт, пока её не отпустят. Порядок «отмена пришла во время записи, запись кончилась,
/// когда раннер уже отложил отмену» задают рукопожатия, а не отсчёт времени.
#[cfg(all(test, unix))]
pub(crate) struct HeldCommand {
    started: PathBuf,
    release: PathBuf,
}

#[cfg(all(test, unix))]
impl HeldCommand {
    pub(crate) fn in_dir(dir: &std::path::Path) -> Self {
        Self::with_markers(dir.join("held-started"), dir.join("held-release"))
    }

    /// Команда скрипта, который тест пишет целиком: начавшись, она создаёт `started` и ждёт,
    /// пока не появится `release`.
    pub(crate) fn with_markers(started: PathBuf, release: PathBuf) -> Self {
        Self { started, release }
    }

    /// Ветка sh-скрипта с аргументами в `$args`: команда, в которой есть `pattern`,
    /// отмечается, ждёт отпуска и выходит с `exit_code`.
    pub(crate) fn script_branch(&self, pattern: &str, exit_code: i32) -> String {
        format!(
            "if printf '%s' \"$args\" | grep -F -q -- '{pattern}'; then\n\
               : > '{started}'\n\
               waited=0\n\
               while [ ! -e '{release}' ] && [ \"$waited\" -lt 300 ]; do\n\
                 sleep 0.1\n\
                 waited=$((waited + 1))\n\
               done\n\
               exit {exit_code}\n\
             fi\n",
            started = self.started.display(),
            release = self.release.display(),
        )
    }

    /// Выполняет `run` на этом потоке, пока оператор отменяет команду: дождаться её начала,
    /// отменить `cancellation`, дождаться, пока раннер отложит отмену, и отпустить команду.
    /// Отсрочку раннер должен записать на этом же потоке — отметку слушает подписчик потока.
    /// Тест падает, если команда не началась или раннер отсрочки так и не записал.
    #[track_caller]
    pub(crate) fn interrupt_during<T>(
        &self,
        cancellation: CancellationToken,
        run: impl FnOnce() -> T,
    ) -> T {
        let watch = DeferralWatch::default();
        let operator = {
            let started = self.started.clone();
            let release = self.release.clone();
            let watch = watch.clone();
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(30);
                let began = wait_until(deadline, || started.exists());
                cancellation.cancel();
                let deferred = wait_until(deadline, || watch.observed());
                std::fs::write(&release, "").expect("release the held command");
                (began, deferred)
            })
        };
        let outcome = watch.during(run);
        let (began, deferred) = operator
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        assert!(began, "the held command never started");
        assert!(
            deferred,
            "the runner never logged that it deferred the cancellation"
        );
        outcome
    }

    /// Оператор для некритической команды — [`cancel_when_started`] по отметке её начала.
    pub(crate) fn cancel_when_started(
        &self,
        cancellation: CancellationToken,
    ) -> std::thread::JoinHandle<bool> {
        cancel_when_started(&self.started, cancellation)
    }
}

/// Оператор теста: дождаться, пока команда отметится файлом `started`, и отменить. Команду он
/// не отпускает — отмена снимает её сама. Поток отвечает, дождался ли он отметки.
#[cfg(test)]
pub(crate) fn cancel_when_started(
    started: &std::path::Path,
    cancellation: CancellationToken,
) -> std::thread::JoinHandle<bool> {
    let started = started.to_path_buf();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let appeared = wait_until(deadline, || started.exists());
        cancellation.cancel();
        appeared
    })
}

/// Ждёт, пока `condition` не станет верным или не выйдет `deadline`; отвечает, дождался ли.
#[cfg(test)]
fn wait_until(deadline: std::time::Instant, condition: impl Fn() -> bool) -> bool {
    while !condition() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    condition()
}

#[cfg(test)]
mod tests {
    #[test]
    fn utf8_output_is_kept_as_written() {
        assert_eq!(
            super::decode_output("Справочник1".as_bytes().to_vec()),
            "Справочник1"
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_oem_refusal_and_a_utf8_refusal_keep_the_same_diagnostic() {
        let oem = [
            142, 226, 170, 160, 167, 32, 162, 174, 32, 162, 229, 174, 164, 165,
        ];
        let expected = "Отказ во входе";
        assert_eq!(super::decode_in_code_page(&oem, 866), expected);
        assert_eq!(super::decode_output(expected.as_bytes().to_vec()), expected);
    }

    /// The bytes `ibcmd` wrote on Windows for `modified: Catalog.Справочник1`.
    #[cfg(windows)]
    #[test]
    fn output_outside_utf8_is_read_in_the_given_code_page() {
        let bytes = [
            b"modified: Catalog.".as_slice(),
            &[0x91, 0xAF, 0xE0, 0xA0, 0xA2, 0xAE, 0xE7, 0xAD, 0xA8, 0xAA],
            b"1",
        ]
        .concat();
        assert_eq!(
            super::decode_in_code_page(&bytes, 866),
            "modified: Catalog.Справочник1"
        );
    }

    use super::{
        is_invalid_standard_handle_error, render_command, CapturedInput, IoKind, ManagedSpawnMode,
        ProcessError, ProcessExecutionPolicy, ProcessExecutor, ProcessInterruptionAction,
        ProcessInterruptionReason, ProcessInterruptionSafety, ProcessRequest, ProcessResult,
        ProcessRunner, WorkGiven, WINDOWS_ERROR_INVALID_HANDLE,
    };
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    /// Удача — только нулевой код; любой другой, отрицательный тоже, — отказ со своим кодом.
    #[test]
    fn the_exit_code_becomes_an_outcome_here() {
        let finished = |exit_code| ProcessResult {
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            interruption: None,
        };

        assert_eq!(finished(0).outcome(), Ok(()));
        for code in [1, 101, 255, -1] {
            assert_eq!(
                finished(code).outcome().map_err(std::num::NonZeroI32::get),
                Err(code)
            );
        }
    }

    #[test]
    fn ignores_only_windows_invalid_handle_errors() {
        let invalid_handle = std::io::Error::from_raw_os_error(WINDOWS_ERROR_INVALID_HANDLE);
        let access_denied = std::io::Error::from_raw_os_error(5);

        assert!(is_invalid_standard_handle_error(&invalid_handle));
        assert!(!is_invalid_standard_handle_error(&access_denied));
    }

    #[test]
    fn detached_modes_require_standard_handle_isolation() {
        assert!(IoKind::Detached.requires_standard_handle_isolation());
        assert!(IoKind::ManagedDetached.requires_standard_handle_isolation());
        assert!(!IoKind::Captured.requires_standard_handle_isolation());
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    fn gave_work(policy: &ProcessExecutionPolicy) -> bool {
        policy.work.as_ref().is_some_and(WorkGiven::given)
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn captured_parent_exit_does_not_wait_for_descendant() {
        use super::{wait_for_output, ChildHandle, SpawnedChild};
        use std::process::Stdio;

        const ROLE: &str = "V8_RUNNER_CAPTURE_PARENT_EXIT_TEST";
        const RELEASE: &str = "V8_RUNNER_CAPTURE_PARENT_EXIT_RELEASE";
        let exe = std::env::current_exe().unwrap();
        let name = "platform::process::tests::captured_parent_exit_does_not_wait_for_descendant";
        if let Ok(role) = std::env::var(ROLE) {
            let release = PathBuf::from(std::env::var_os(RELEASE).unwrap());
            if role == "descendant" {
                let deadline = std::time::Instant::now() + Duration::from_secs(8);
                while !release.exists() && std::time::Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(20));
                }
                std::process::exit(0);
            }
            let mut descendant = std::process::Command::new(exe);
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut descendant, 0);
            let _descendant = descendant
                .args(["--exact", name, "--nocapture"])
                .env(ROLE, "descendant")
                .stdin(std::process::Stdio::null())
                .spawn()
                .unwrap();
            println!("stdout before parent exit");
            eprintln!("stderr before parent exit");
            std::process::exit(0);
        }

        let dir = tempdir().unwrap();
        let release = dir.path().join("release");
        let mut command = std::process::Command::new(exe);
        command.args(["--exact", name, "--nocapture"]);
        command.env(ROLE, "parent").env(RELEASE, &release);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = command.spawn().unwrap();
        let spawned = SpawnedChild {
            #[cfg(windows)]
            _command_file: None,
            child: ChildHandle::Standard(child),
            io_mode: IoKind::Captured,
        };
        let start = std::time::Instant::now();
        let captured = wait_for_output(spawned, name, &ProcessExecutionPolicy::default(), None);
        fs::write(release, "").unwrap();
        let captured = captured.unwrap();
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(captured
            .stdout
            .finish()
            .decode()
            .contains("stdout before parent exit"));
        assert!(captured
            .stderr
            .finish()
            .decode()
            .contains("stderr before parent exit"));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn captured_prompt_sends_input_only_after_the_matching_line() {
        use super::{wait_for_output, CapturedInput, ChildHandle, SpawnedChild};
        use std::process::Stdio;

        const PROMPT: &str = "credentials:";
        const NAME: &str =
            "platform::process::tests::captured_prompt_sends_input_only_after_the_matching_line";
        #[cfg(windows)]
        let dir = tempdir().unwrap();
        for (prompts, expected) in [
            (&[PROMPT][..], "received:requested"),
            (&["other:"][..], "received:\n"),
        ] {
            #[cfg(unix)]
            let mut command = {
                let mut command = std::process::Command::new("/bin/sh");
                command.args([
                    "-c",
                    "echo credentials:; IFS= read -r value; printf 'received:%s\\n' \"$value\"",
                ]);
                command
            };
            #[cfg(windows)]
            let mut command = {
                let script = dir.path().join("prompt.cmd");
                fs::write(&script, "@echo off\r\nset \"value=\"\r\necho credentials:\r\nset /p value=\r\necho received:%value%\r\n").unwrap();
                let mut command = std::process::Command::new("cmd.exe");
                command
                    .current_dir(dir.path())
                    .args(["/d", "/c", "prompt.cmd"]);
                command
            };
            let child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let spawned = SpawnedChild {
                #[cfg(windows)]
                _command_file: None,
                child: ChildHandle::Standard(child),
                io_mode: IoKind::CapturedWithInput,
            };
            let policy = ProcessExecutionPolicy {
                timeout: Some(Duration::from_secs(4)),
                ..ProcessExecutionPolicy::default()
            };
            let output = wait_for_output(
                spawned,
                NAME,
                &policy,
                Some(CapturedInput::AfterStdoutLine {
                    bytes: b"requested\n",
                    prompts,
                }),
            )
            .unwrap();
            let stdout = output.stdout.finish().decode().replace("\r\n", "\n");
            assert!(stdout.contains(expected), "{stdout:?}");
        }
    }

    #[cfg(any(unix, windows))]
    fn plain_request(program: PathBuf) -> ProcessRequest {
        ProcessRequest {
            program,
            args: vec![],
            workdir: None,
            stdout_log_path: None,
            stderr_log_path: None,
            startup_probe: None,
            windows_verbatim_args: Vec::new(),
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    #[ignore = "subprocess fixture"]
    fn child_reads_standard_input() {
        use std::io::Read;

        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input).unwrap();
        println!("input=<{input}>");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn captured_stdin_transfers_utf8_and_closes_the_pipe() {
        let mut request = plain_request(std::env::current_exe().unwrap());
        request.args = [
            "--exact",
            "platform::process::tests::child_reads_standard_input",
            "--ignored",
            "--nocapture",
        ]
        .map(str::to_owned)
        .to_vec();
        let policy = ProcessExecutionPolicy {
            timeout: Some(Duration::from_secs(5)),
            ..Default::default()
        };
        let input = "Администратор\nпароль\n";

        let result = ProcessExecutor
            .run_with_input(
                &request,
                &policy,
                CapturedInput::Immediate(input.as_bytes()),
            )
            .expect("deliver input");
        assert_eq!(result.outcome(), Ok(()));
        assert!(result.stdout.contains(&format!("input=<{input}>")));

        let result = ProcessExecutor.run_with_policy(&request, &policy).unwrap();
        assert_eq!(result.outcome(), Ok(()));
        assert!(result.stdout.contains("input=<>"));
    }

    #[cfg(unix)]
    #[test]
    fn captured_stdin_does_not_block_cancellation() {
        let root = tempdir().unwrap();
        let mut request = plain_request(PathBuf::from("sh"));
        request.args = ["-c", "touch started; exec sleep 30"]
            .map(str::to_owned)
            .to_vec();
        request.workdir = Some(root.path().to_path_buf());
        let policy = ProcessExecutionPolicy {
            timeout: Some(Duration::from_secs(5)),
            ..Default::default()
        };
        let operator =
            super::cancel_when_started(&root.path().join("started"), policy.cancellation.clone());
        let input = vec![0; 1 << 20];

        let result =
            ProcessExecutor.run_with_input(&request, &policy, CapturedInput::Immediate(&input));
        assert!(operator.join().unwrap());
        assert!(matches!(
            result,
            Err(ProcessError::Cancelled {
                delivered: true,
                ..
            })
        ));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn only_a_parent_tied_process_may_omit_its_stderr_log() {
        let request = plain_request(PathBuf::from("fixture"));
        assert!(super::build_command(
            &request,
            super::ProcessIoMode {
                kind: IoKind::ManagedTied,
                work_path: None
            },
            "fixture"
        )
        .is_ok());
        assert!(matches!(
            super::build_command(
                &request,
                super::ProcessIoMode {
                    kind: IoKind::ManagedWait,
                    work_path: None
                },
                "fixture"
            ),
            Err(ProcessError::StderrLogIo { .. })
        ));
    }

    #[test]
    fn input_waits_for_a_matching_first_line_and_never_answers_host_confirmation() {
        use std::io::{Cursor, Read};
        use std::sync::mpsc;

        for (output, accepted) in [
            ("Authentication required\nUsername: ", true),
            ("Trust this host? [y/n]: ", false),
            ("Error connecting\nAuthentication required\n", false),
        ] {
            let (signal, ready) = mpsc::channel();
            let mut reader = super::BeforeInput {
                stream: Cursor::new(output),
                gate: Some(super::InputGate {
                    signal,
                    prompts: &["Authentication required"],
                    first_line: Vec::new(),
                }),
            };
            let mut captured = Vec::new();
            let mut buffer = [0; 3];
            loop {
                let read = reader.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                captured.extend_from_slice(&buffer[..read]);
            }
            assert_eq!(captured, output.as_bytes());
            assert_eq!(ready.try_recv().is_ok(), accepted);
        }
    }

    /// Путь доходит до процесса без приставки `\\?\`, в том числе внутри значения, а путь тома
    /// без буквы отказывает до запуска
    /// (`INV.PLATFORM.A-PROCESS-ARGUMENT-NAMES-A-PATH-WITHOUT-THE-VERBATIM-PREFIX`).
    #[cfg(windows)]
    #[test]
    fn a_process_receives_paths_without_the_verbatim_prefix() {
        let mut request = plain_request(PathBuf::from("cmd.exe"));
        request.args = vec![
            "/d".into(),
            "/c".into(),
            "echo".into(),
            r"\\?\C:\Каталог\конфигурация.cf".into(),
            r"File=\\?\UNC\srv\share\ib".into(),
        ];
        let output = super::build_command(
            &request,
            super::ProcessIoMode {
                kind: super::IoKind::Captured,
                work_path: None,
            },
            "",
        )
        .expect("command")
        .output()
        .expect("cmd runs");
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(!printed.contains(r"\\?\"), "{printed}");
        assert!(printed.contains(r"File=\\srv\share\ib"), "{printed}");

        request.args = vec![r"\\?\Volume{0b2c1f4e-1111-2222-3333-444455556666}\x.cf".into()];
        let refused = super::build_command(
            &request,
            super::ProcessIoMode {
                kind: super::IoKind::Captured,
                work_path: None,
            },
            "cmd",
        )
        .err()
        .expect("a volume path is refused before the start");
        assert!(
            matches!(&refused, ProcessError::UnexpressiblePath { source, .. }
                if source.path.contains("Volume{")),
            "{refused}"
        );
    }

    /// A verbatim argument reaches the child's command line exactly as encoded:
    /// `cmd /c echo` prints its raw tail, so `""` survives instead of MSVC `\"`.
    #[cfg(windows)]
    #[test]
    fn windows_verbatim_args_reach_the_child_command_line_unescaped() {
        let encoded = "\"x\"\" /Execute \"\"evil.epf\"";
        let mut request = plain_request(PathBuf::from("cmd.exe"));
        request.args = vec!["/d".into(), "/c".into(), "echo".into(), encoded.into()];
        request.windows_verbatim_args = vec![3];
        let output = super::build_command(
            &request,
            super::ProcessIoMode {
                kind: super::IoKind::Captured,
                work_path: None,
            },
            "",
        )
        .expect("command")
        .output()
        .expect("cmd runs");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim_end(), encoded);

        request.windows_verbatim_args.clear();
        let output = super::build_command(
            &request,
            super::ProcessIoMode {
                kind: super::IoKind::Captured,
                work_path: None,
            },
            "",
        )
        .expect("command")
        .output()
        .expect("cmd runs");
        assert_ne!(
            String::from_utf8_lossy(&output.stdout).trim_end(),
            encoded,
            "without the verbatim mark std quoting rewrites the argument"
        );
    }

    #[cfg(windows)]
    #[test]
    fn designer_quotes_only_credentials_in_the_connection_prefix() {
        let mut echo = std::process::Command::new("cmd.exe");
        echo.args(["/d", "/c", "echo"]);
        let args = [
            "DESIGNER",
            "/S",
            "server",
            "/UC",
            r#"entry "code""#,
            "/N",
            r#"user "name""#,
            "/P",
            r#"pass "word""#,
            "/Out",
            "log",
        ]
        .map(std::borrow::Cow::Borrowed);
        super::append_args(&mut echo, &args, &[]);
        let output = echo.output().expect("cmd runs");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim_end(),
            r#"DESIGNER /S server /UC "entry ""code""" /N "user ""name""" /P "pass ""word""" /Out log"#
        );
        let later = ["DESIGNER", "/F", "base", "/N", "/P", "/Out", "/P", "later"]
            .map(std::borrow::Cow::Borrowed);
        assert_eq!(super::windows_1c_values(&later), [4]);
        let localized = [
            "DESIGNER", "/F", "ib", "/L", "ru", "/WA+", "/N", "name", "/P", "password",
        ]
        .map(std::borrow::Cow::Borrowed);
        assert_eq!(super::windows_1c_values(&localized), [7, 9]);
        for flag in ["/s", "-f"] {
            let raw = [
                "DESIGNER", flag, "base", "/WA-", "/N", "name", "/P", "password",
            ]
            .map(std::borrow::Cow::Borrowed);
            assert_eq!(super::windows_1c_values(&raw), [5, 7]);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_quoted_ibconnectionstring_reaches_the_windows_platform_with_doubled_quotes() {
        let mut echo = std::process::Command::new("cmd.exe");
        echo.args(["/d", "/c", "echo"]);
        let args = [
            "DESIGNER",
            "/DisableStartupDialogs",
            "/DisableStartupMessages",
            "/IBConnectionString",
            r#"File="E:\parent;copy\db";Locale=ru;"#,
            "/Out",
            r"E:\scratch\probe.log",
        ]
        .map(std::borrow::Cow::Borrowed);
        super::append_args(&mut echo, &args, &[]);
        let output = echo.output().expect("cmd runs");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim_end(),
            concat!(
                r#"DESIGNER /DisableStartupDialogs /DisableStartupMessages /IBConnectionString "#,
                r#""File=""E:\parent;copy\db"";Locale=ru;" /Out E:\scratch\probe.log"#
            )
        );
        let later_value = ["ENTERPRISE", "/F", r"E:\db", "/P", "/IBConnectionString"]
            .map(std::borrow::Cow::Borrowed);
        assert!(super::windows_1c_values(&later_value).is_empty());
    }

    /// Запущенный процесс — работа команды, чем бы он ни кончился. Отказ до запуска — отмена,
    /// нулевой срок, программа, которую не удалось запустить, — работы не даёт.
    #[cfg(unix)]
    #[test]
    fn only_a_started_process_marks_the_work() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("fails.sh");
        write_script(&script, "exit 3");
        let runner = ProcessExecutor;

        let started = ProcessExecutionPolicy::default();
        let result = runner
            .run_with_policy(&plain_request(script.clone()), &started)
            .expect("the process ran");
        assert_eq!(result.exit_code, 3);
        assert!(gave_work(&started), "a started process got the work");

        let cancelled = ProcessExecutionPolicy::default();
        cancelled.cancellation.cancel();
        let outcome = runner.run_with_policy(&plain_request(script.clone()), &cancelled);
        assert!(
            matches!(
                outcome,
                Err(ProcessError::Cancelled {
                    delivered: false,
                    ..
                })
            ),
            "a refusal before the start delivers nothing: {outcome:?}"
        );
        assert!(
            !gave_work(&cancelled),
            "a cancel before the start gives no work"
        );

        let zero = ProcessExecutionPolicy {
            timeout: Some(Duration::ZERO),
            ..ProcessExecutionPolicy::default()
        };
        let outcome = runner.run_with_policy(&plain_request(script), &zero);
        assert!(
            matches!(outcome, Err(ProcessError::TimedOut { .. })),
            "{outcome:?}"
        );
        assert!(!gave_work(&zero), "a zero timeout refuses before the start");

        let missing = ProcessExecutionPolicy::default();
        let outcome = runner.run_with_policy(&plain_request(dir.path().join("absent")), &missing);
        assert!(
            matches!(outcome, Err(ProcessError::SpawnFailed { .. })),
            "{outcome:?}"
        );
        assert!(
            !gave_work(&missing),
            "a process that could not start got no work"
        );
    }

    /// Процесс, снятый уже после запуска, работу получил. Порядок задан рукопожатием: отмена
    /// приходит, когда скрипт отметился, что запущен.
    #[cfg(unix)]
    #[test]
    fn a_process_cancelled_after_its_start_still_got_the_work() {
        let dir = tempdir().expect("tempdir");
        let started_marker = dir.path().join("started");
        let script = dir.path().join("waits.sh");
        write_script(
            &script,
            &format!(": > '{}'\nsleep 30", started_marker.display()),
        );
        let policy = ProcessExecutionPolicy::default();
        let operator = super::cancel_when_started(&started_marker, policy.cancellation.clone());

        let outcome = ProcessExecutor.run_with_policy(&plain_request(script), &policy);
        assert!(
            operator.join().expect("operator"),
            "the process never started"
        );

        assert!(
            matches!(
                outcome,
                Err(ProcessError::Cancelled {
                    delivered: true,
                    ..
                })
            ),
            "the cancel cut the command's work short: {outcome:?}"
        );
        assert!(
            gave_work(&policy),
            "the process had started before the cancel"
        );
    }

    /// Шаг самой платформы работой команды не является: отмена, снявшая его процесс, работы
    /// не обрывает — ни у разового процесса, ни у управляемого.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_platform_step_delivered_no_work() {
        let dir = tempdir().expect("tempdir");
        let started_marker = dir.path().join("started");
        let script = dir.path().join("waits.sh");
        write_script(
            &script,
            &format!(": > '{}'\nsleep 30", started_marker.display()),
        );
        let policy = ProcessExecutionPolicy::platform_step(
            None,
            CancellationToken::new(),
            ProcessInterruptionSafety::Interruptible,
        );
        let operator = super::cancel_when_started(&started_marker, policy.cancellation.clone());

        let outcome = ProcessExecutor.run_with_policy(&plain_request(script), &policy);
        assert!(
            operator.join().expect("operator"),
            "the process never started"
        );

        assert!(
            matches!(
                outcome,
                Err(ProcessError::Cancelled {
                    delivered: false,
                    ..
                })
            ),
            "{outcome:?}"
        );
    }

    /// Управляемый процесс помнит, стал ли он работой команды: отмена ожидания его выхода
    /// называет это так же, как отмена разового процесса.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_managed_wait_names_whether_the_process_was_the_work() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("waits.sh");
        write_script(&script, "sleep 30");
        for with_work in [true, false] {
            let work = WorkGiven::for_command();
            let request = ProcessRequest {
                stdout_log_path: Some(dir.path().join("stdout.log")),
                stderr_log_path: Some(dir.path().join("stderr.log")),
                ..plain_request(script.clone())
            };
            let managed = ProcessExecutor
                .spawn_managed(&request, ManagedSpawnMode::Wait, with_work.then_some(&work))
                .expect("spawn managed");
            let policy = ProcessExecutionPolicy::default();
            policy.cancellation.cancel();

            let outcome = managed.wait_for_exit(&policy);

            assert!(
                matches!(
                    outcome,
                    Err(ProcessError::Cancelled { delivered, .. }) if delivered == with_work
                ),
                "with work {with_work}: {outcome:?}"
            );
            assert_eq!(work.given(), with_work);
        }
    }

    /// Чтение после записи критической фазой не бывает и защищённее своего класса не
    /// становится; отмена, предел и отметка работы у него те же, что у записи.
    #[test]
    fn a_read_is_never_a_critical_phase() {
        for (safety, read) in [
            (
                ProcessInterruptionSafety::Interruptible,
                ProcessInterruptionSafety::Interruptible,
            ),
            (
                ProcessInterruptionSafety::GracefulThenKill,
                ProcessInterruptionSafety::GracefulThenKill,
            ),
            (
                ProcessInterruptionSafety::CriticalNonAbortable,
                ProcessInterruptionSafety::GracefulThenKill,
            ),
        ] {
            let write = ProcessExecutionPolicy::new(
                Some(Duration::from_secs(7)),
                CancellationToken::new(),
                safety,
                WorkGiven::for_command(),
            );

            let reading = write.for_reading();

            assert_eq!(reading.safety, read, "{safety:?}");
            assert_eq!(reading.timeout, write.timeout, "{safety:?}");
            assert_eq!(
                reading.graceful_shutdown_timeout, write.graceful_shutdown_timeout,
                "{safety:?}"
            );
            write.cancellation.cancel();
            assert!(
                reading.cancellation.is_cancelled(),
                "{safety:?}: the read answers to the command's cancel"
            );
            reading.mark_started_for_test();
            assert!(
                gave_work(&write),
                "{safety:?}: the read marks the command's work"
            );
        }
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create dirs");
        }
        let staged = path.with_extension("tmp");
        fs::write(&staged, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(&staged);
        fs::rename(&staged, path).expect("rename script");
    }

    #[cfg(unix)]
    #[test]
    fn run_captures_output_and_mirrors_logs() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("echo.sh");
        let stdout_log = dir.path().join("stdout.log");
        let stderr_log = dir.path().join("stderr.log");
        write_script(&script, "echo hello\nprintf 'oops\\n' >&2\nexit 3");

        let runner = ProcessExecutor;
        let result = runner
            .run_with_policy(
                &ProcessRequest {
                    program: script,
                    args: vec![],
                    workdir: None,
                    stdout_log_path: Some(stdout_log.clone()),
                    stderr_log_path: Some(stderr_log.clone()),
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                &ProcessExecutionPolicy::default(),
            )
            .expect("run");

        assert_eq!(result.exit_code, 3);
        assert_eq!(result.stdout.trim(), "hello");
        assert_eq!(result.stderr.trim(), "oops");
        assert_eq!(
            fs::read_to_string(stdout_log).expect("stdout log").trim(),
            "hello"
        );
        assert_eq!(
            fs::read_to_string(stderr_log).expect("stderr log").trim(),
            "oops"
        );
    }

    /// Процесс, который с начала вывода только повторяет вопрос на закрытом вводе, снят за
    /// секунды, даже под критической политикой, а его группа ушла; без признака у политики
    /// раннер его не трогает, но держит вывод в пределе
    /// (`INV.PLATFORM.A-REPEATED-IBCMD-QUESTION-IS-AN-INFOBASE-USER-REFUSAL`).
    #[cfg(unix)]
    #[test]
    fn a_process_repeating_a_question_on_closed_input_is_stopped() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("asks.sh");
        let child_pid = dir.path().join("child.pid");
        write_script(
            &script,
            &format!(
                "echo $$ > '{}'\nprintf 'Для выполнения операции требуется аутентификация\\n'\nwhile :; do printf 'Имя пользователя: '; done",
                child_pid.display()
            ),
        );
        let policy = ProcessExecutionPolicy {
            safety: ProcessInterruptionSafety::CriticalNonAbortable,
            ..ProcessExecutionPolicy::default()
        }
        .stopping_a_repeated_question();

        let started = std::time::Instant::now();
        let outcome = ProcessExecutor.run_with_policy(&plain_request(script), &policy);

        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        match outcome {
            Err(ProcessError::RepeatedQuestion { question, .. }) => {
                assert_eq!(question, "Имя пользователя: ");
            }
            other => panic!("the question was not stopped: {other:?}"),
        }
        let pid: i32 = fs::read_to_string(&child_pid)
            .expect("child pid")
            .trim()
            .parse()
            .expect("pid");
        // SAFETY: signal 0 only probes whether the process exists.
        assert!(
            super::wait_until(
                std::time::Instant::now() + Duration::from_secs(5),
                || unsafe { libc::kill(pid, 0) != 0 }
            ),
            "the asking process is gone with its group"
        );
    }

    /// Без признака у политики повторённый вопрос не снимается: признак ставит адаптер
    /// утилиты, а не исполнитель за всех.
    #[cfg(unix)]
    #[test]
    fn a_repeated_question_is_left_alone_without_the_policy_mark() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("asks-a-while.sh");
        write_script(
            &script,
            "i=0; while [ $i -lt 40000 ]; do printf 'Имя пользователя: '; i=$((i+1)); done; exit 7",
        );
        let result = ProcessExecutor
            .run_with_policy(&plain_request(script), &ProcessExecutionPolicy::default())
            .expect("an unmarked run waits for the end");
        assert_eq!(result.exit_code, 7);
        assert!(result.stdout.starts_with("Имя пользователя: "));
    }

    #[test]
    fn render_command_masks_ibcmd_password_flags() {
        let rendered = render_command(&ProcessRequest {
            program: Path::new("/tmp/ibcmd").to_path_buf(),
            args: vec![
                "--user".to_owned(),
                "admin".to_owned(),
                "/N".to_owned(),
                "operator".to_owned(),
                "/p".to_owned(),
                "secret".to_owned(),
                "--database-user=postgres".to_owned(),
                "--DATABASE-password=pg-secret".to_owned(),
                "-p=legacy-secret".to_owned(),
                "--target-db-pwd".to_owned(),
                "target-secret".to_owned(),
            ],
            workdir: None,
            stdout_log_path: None,
            stderr_log_path: None,
            startup_probe: None,
            windows_verbatim_args: Vec::new(),
        });

        assert!(rendered.contains("--user ***"));
        assert!(rendered.contains("/N ***"));
        assert!(rendered.contains("/p ***"));
        assert!(rendered.contains("--database-user=***"));
        assert!(rendered.contains("--DATABASE-password=***"));
        assert!(rendered.contains("-p=***"));
        assert!(rendered.contains("--target-db-pwd ***"));
        assert!(!rendered.contains("admin"));
        assert!(!rendered.contains("operator"));
        assert!(!rendered.contains("postgres"));
        assert!(!rendered.contains("secret"));
        assert!(!rendered.contains("pg-secret"));
        assert!(!rendered.contains("legacy-secret"));
        assert!(!rendered.contains("target-secret"));
    }

    /// Пароль внутри строки соединения приезжает одним аргументом, и до 16.09.2026
    /// показ команды печатал его целиком — а этот показ уходит в текст отказа и в
    /// журнал. Читаемым остаётся всё, что не секрет: адрес сервера и имя базы.
    #[test]
    fn render_command_masks_the_password_inside_a_connection_string() {
        let rendered = render_command(&ProcessRequest {
            program: PathBuf::from("1cv8c"),
            args: vec![
                "/IBConnectionString".to_owned(),
                "Srvr=host;Ref=base;Usr=alice;Pwd=secret".to_owned(),
            ],
            workdir: None,
            stdout_log_path: None,
            stderr_log_path: None,
            startup_probe: None,
            windows_verbatim_args: Vec::new(),
        });

        assert_eq!(
            rendered,
            "1cv8c /IBConnectionString Srvr=host;Ref=base;Usr=***;Pwd=***"
        );
    }

    /// Строка соединения приезжает и склеенной с ключом, и с закавыченным паролем,
    /// внутри которого есть `;`. Ни одна из этих форм не должна показать пароль.
    #[test]
    fn render_command_masks_the_password_in_every_connection_string_form() {
        for (arg, password) in [
            (
                "/IBConnectionString=File=/tmp/ib;usr=alice;PWD=secret",
                "secret",
            ),
            (
                "/IBConnectionStringSrvr=host;Ref=base;Usr=alice;Pwd=secret",
                "secret",
            ),
            ("File=/tmp/ib;Usr=alice;Pwd=\"sec;ret\";Ref=base", "sec;ret"),
            ("\"Srvr=host;Ref=base;Usr=alice;Pwd=secret\"", "secret"),
        ] {
            let rendered = render_command(&ProcessRequest {
                program: PathBuf::from("1cv8c"),
                args: vec![arg.to_owned()],
                workdir: None,
                stdout_log_path: None,
                stderr_log_path: None,
                startup_probe: None,
                windows_verbatim_args: Vec::new(),
            });

            assert!(!rendered.contains(password), "{arg} -> {rendered}");
            assert!(!rendered.contains("alice"), "{arg} -> {rendered}");
        }
    }

    /// `/WSP` — пароль пользователя веб-сервера, и до 16.09.2026 его не знал ни один
    /// из двух маскировщиков. В argv он попадает через `--raw-key`.
    #[test]
    fn render_command_masks_the_web_server_password() {
        let rendered = render_command(&ProcessRequest {
            program: PathBuf::from("1cv8c"),
            args: vec![
                "/WSN".to_owned(),
                "alice".to_owned(),
                "/WSP".to_owned(),
                "secret".to_owned(),
            ],
            workdir: None,
            stdout_log_path: None,
            stderr_log_path: None,
            startup_probe: None,
            windows_verbatim_args: Vec::new(),
        });

        assert_eq!(rendered, "1cv8c /WSN *** /WSP ***");
    }

    #[cfg(unix)]
    struct DetachedFixturePeer(std::os::unix::net::UnixStream);

    #[cfg(unix)]
    impl std::io::Read for DetachedFixturePeer {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            use std::os::fd::AsRawFd;
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Err(std::io::ErrorKind::TimedOut.into());
                }
                let mut descriptor = libc::pollfd {
                    fd: self.0.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: descriptor describes a live, owned socket and is writable.
                let result =
                    unsafe { libc::poll(&mut descriptor, 1, remaining.as_millis().max(1) as i32) };
                if result == -1 {
                    let error = std::io::Error::last_os_error();
                    if error.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error);
                }
                if result == 0 {
                    return Err(std::io::ErrorKind::TimedOut.into());
                }
                return self.0.read(buffer);
            }
        }
    }

    #[cfg(unix)]
    impl Drop for DetachedFixturePeer {
        fn drop(&mut self) {
            use std::io::Write;
            let _ = self.0.write_all(b"stop");
            let _ = self.0.shutdown(std::net::Shutdown::Both);
        }
    }

    #[cfg(unix)]
    struct RetainedTestWrapper(Option<std::process::Child>);

    #[cfg(unix)]
    impl Drop for RetainedTestWrapper {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                // This guard never reaps before signalling: Child still reserves the PID.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
            }
        }
    }

    #[cfg(unix)]
    fn accept_detached_fixture(listener: &std::os::unix::net::UnixListener) -> DetachedFixturePeer {
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // Darwin may refuse timeout options once the peer has
                    // closed. poll bounds reads without mutating socket options.
                    stream.set_nonblocking(true).unwrap();
                    return DetachedFixturePeer(stream);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "fixture did not connect"
                    );
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept fixture: {error}"),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "subprocess fixture invoked explicitly by detached lifecycle tests"]
    fn detached_lifecycle_client_fixture() {
        use std::io::{Read, Write};
        let root = PathBuf::from(std::env::var_os("V8_RUNNER_DETACHED_FIXTURE_ROOT").unwrap());
        let mut stream = std::os::unix::net::UnixStream::connect(root.join("s")).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(std::env::var_os("V8_RUNNER_CLIENT_OWNER").is_none());
        fs::write(root.join("ready"), b"ready").unwrap();
        let mut message = [0; 4];
        while stream.read_exact(&mut message).is_ok() {
            if &message == b"ping" {
                if stream.write_all(b"pong").is_err() {
                    break;
                }
            } else {
                break;
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn detached_spawn_survives_wrapper_exit_and_group_cleanup() {
        use std::io::{Read, Write};
        use std::os::unix::process::CommandExt;
        const TEST: &str =
            "platform::process::tests::detached_spawn_survives_wrapper_exit_and_group_cleanup";
        if std::env::var_os("V8_RUNNER_DETACHED_WRAPPER").is_some() {
            let work = WorkGiven::for_command();
            let mut request = plain_request(std::env::current_exe().unwrap());
            request.args = vec![
                "--exact".into(),
                "platform::process::tests::detached_lifecycle_client_fixture".into(),
                "--ignored".into(),
            ];
            request.startup_probe = Some(Duration::from_millis(250));
            ProcessExecutor
                .spawn(&request, &work)
                .expect("successful detached startup");
            assert!(work.given());
            return;
        }
        // Keep the socket path below the macOS sockaddr_un length limit.
        let dir = tempfile::Builder::new()
            .prefix("v8d")
            .tempdir_in("/tmp")
            .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.path().join("s")).unwrap();
        let helper = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env("V8_RUNNER_DETACHED_WRAPPER", "1")
            .env_remove("V8_RUNNER_CLIENT_OWNER")
            .env("V8_RUNNER_DETACHED_FIXTURE_ROOT", dir.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut wrapper = RetainedTestWrapper(Some(helper));
        let mut peer = accept_detached_fixture(&listener);
        let pid = wrapper.0.as_ref().unwrap().id();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // Observe exit without relinquishing PID/PGID authority.
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if result == -1
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            assert_eq!(result, 0, "waitid: {}", std::io::Error::last_os_error());
            // SAFETY: successful waitid initialized info; WNOHANG leaves si_pid zero while running.
            if unsafe { info.si_pid() } == pid as i32 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "wrapper failed to exit"
            );
            thread::sleep(Duration::from_millis(10));
        }
        // Unica cleans the runner group after normal exit, before reaping its leader.
        // SAFETY: WNOWAIT retained our exact wrapper leader, reserving this PGID.
        let signalled = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        if signalled == -1 {
            let error = std::io::Error::last_os_error();
            // Darwin reports EPERM when only the retained zombie remains in the group.
            assert!(
                cfg!(target_vendor = "apple") && error.raw_os_error() == Some(libc::EPERM),
                "wrapper group cleanup failed: {error}"
            );
        }
        assert!(wrapper.0.take().unwrap().wait().unwrap().success());
        peer.0
            .write_all(b"ping")
            .expect("detached child must survive wrapper cleanup");
        let mut reply = [0; 4];
        peer.read_exact(&mut reply)
            .expect("detached child must answer AFTER wrapper cleanup");
        assert_eq!(&reply, b"pong");
    }

    #[cfg(unix)]
    #[test]
    fn detached_client_dies_with_wrapper_before_startup_handoff() {
        use std::io::{Read, Write};
        use std::os::unix::process::CommandExt;
        const TEST: &str =
            "platform::process::tests::detached_client_dies_with_wrapper_before_startup_handoff";
        if std::env::var_os("V8_RUNNER_PREHANDOFF_WRAPPER").is_some() {
            let root = PathBuf::from(std::env::var_os("V8_RUNNER_DETACHED_FIXTURE_ROOT").unwrap());
            let work = WorkGiven::for_command();
            let mut request = plain_request(std::env::current_exe().unwrap());
            request.args = vec![
                "--exact".into(),
                "platform::process::tests::detached_lifecycle_client_fixture".into(),
                "--ignored".into(),
            ];
            request.startup_probe = Some(Duration::from_secs(30));
            ProcessExecutor
                .spawn(&request, &work)
                .expect("startup probe must finish before handoff");
            fs::write(root.join("handed-off"), b"receipt returned").unwrap();
            return;
        }

        let dir = tempfile::Builder::new()
            .prefix("v8p")
            .tempdir_in("/tmp")
            .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.path().join("s")).unwrap();
        let helper = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env("V8_RUNNER_PREHANDOFF_WRAPPER", "1")
            .env("V8_RUNNER_CLIENT_OWNER", "unica")
            .env("V8_RUNNER_DETACHED_FIXTURE_ROOT", dir.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut wrapper = RetainedTestWrapper(Some(helper));
        // The socket handshake proves that spawn happened. The 30-second probe
        // has not returned a receipt, so ownership has not been handed off.
        let mut peer = accept_detached_fixture(&listener);
        assert!(!dir.path().join("handed-off").exists());
        let pid = wrapper.0.as_ref().unwrap().id();
        // SAFETY: this test is the sole wait owner and has not reaped the wrapper.
        // The signal targets only the wrapper's dedicated process group.
        assert_eq!(
            unsafe { libc::kill(-(pid as i32), libc::SIGKILL) },
            0,
            "wrapper group cleanup failed: {}",
            std::io::Error::last_os_error()
        );
        let status = wrapper.0.take().unwrap().wait().unwrap();
        assert!(
            !status.success(),
            "wrapper unexpectedly completed the probe"
        );
        assert!(!dir.path().join("handed-off").exists());

        // Linux can report ECONNRESET when the killed peer closes with this
        // ping unread. Both EOF and reset prove closure; data and timeout do not.
        let _ = peer.0.write_all(b"ping");
        let mut reply = [0; 4];
        let received = peer.read(&mut reply);
        assert!(
            matches!(&received, Ok(0))
                || matches!(&received, Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset),
            "client must close its socket before startup handoff: {received:?}; reply: {reply:?}"
        );
        // Peer Drop sends stop even when the assertion fails, so the detached
        // counterexample is cleaned up without signalling a numeric client PID.
    }

    #[cfg(unix)]
    #[test]
    fn unica_owned_client_survives_handoff_and_failed_start_waits_for_host_cleanup() {
        use std::io::{Read, Write};
        use std::os::unix::process::CommandExt;
        const TEST: &str = "platform::process::tests::unica_owned_client_survives_handoff_and_failed_start_waits_for_host_cleanup";
        if let Some(case) = std::env::var_os("V8_RUNNER_OWNER_FIXTURE") {
            let root = PathBuf::from(std::env::var_os("V8_RUNNER_DETACHED_FIXTURE_ROOT").unwrap());
            let work = WorkGiven::for_command();
            if case == "failure" {
                let error = ProcessExecutor
                    .spawn(&failed_detached_fixture_request(&root), &work)
                    .unwrap_err();
                assert!(matches!(
                    error,
                    ProcessError::ExitedEarly { exit_code: 7, .. }
                ));
                assert!(!work.given());
            } else {
                let mut request = plain_request(std::env::current_exe().unwrap());
                request.args = vec![
                    "--exact".into(),
                    "platform::process::tests::detached_lifecycle_client_fixture".into(),
                    "--ignored".into(),
                ];
                request.startup_probe = Some(Duration::from_millis(250));
                ProcessExecutor.spawn(&request, &work).unwrap();
                assert!(work.given());
            }
            fs::write(root.join("receipt"), case.to_string_lossy().as_bytes()).unwrap();
            return;
        }

        for case in ["success", "failure"] {
            let dir = tempfile::Builder::new()
                .prefix("v8o")
                .tempdir_in("/tmp")
                .unwrap();
            let listener = std::os::unix::net::UnixListener::bind(dir.path().join("s")).unwrap();
            let helper = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST])
                .env("V8_RUNNER_OWNER_FIXTURE", case)
                .env("V8_RUNNER_CLIENT_OWNER", "unica")
                .env("V8_RUNNER_DETACHED_FIXTURE_ROOT", dir.path())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::inherit())
                .process_group(0)
                .spawn()
                .unwrap();
            let mut wrapper = RetainedTestWrapper(Some(helper));
            let mut peer = accept_detached_fixture(&listener);
            let pid = wrapper.0.as_ref().unwrap().id();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                // SAFETY: the output is writable; this test alone owns the wrapper wait.
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        pid,
                        &mut info,
                        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                    )
                };
                assert_eq!(
                    result,
                    0,
                    "waitid failed: {}",
                    std::io::Error::last_os_error()
                );
                if unsafe { info.si_pid() } != 0 {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "wrapper did not finish"
                );
                thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(
                fs::read_to_string(dir.path().join("receipt")).unwrap(),
                case
            );
            assert_eq!(fs::read(dir.path().join("ready")).unwrap(), b"ready");
            peer.0.write_all(b"ping").unwrap();
            let mut reply = [0; 4];
            peer.read_exact(&mut reply).unwrap();
            assert_eq!(
                &reply, b"pong",
                "runner must not clean the host-owned group"
            );
            if case == "failure" {
                // SAFETY: the wrapper has not been reaped and the test is its sole wait owner.
                assert_eq!(unsafe { libc::kill(-(pid as i32), libc::SIGKILL) }, 0);
                assert!(wrapper.0.take().unwrap().wait().unwrap().success());
                assert_eq!(
                    peer.read(&mut reply).unwrap(),
                    0,
                    "host cleans failed launch"
                );
            } else {
                // The host accepts the receipt and disarms cleanup before reaping.
                assert!(wrapper.0.take().unwrap().wait().unwrap().success());
                drop(wrapper);
                peer.0.write_all(b"ping").unwrap();
                peer.read_exact(&mut reply).unwrap();
                assert_eq!(&reply, b"pong", "handed-off client must survive owner drop");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn client_owner_rejects_unknown_value_and_unisolated_runner_before_spawn() {
        use std::os::unix::process::CommandExt;
        const TEST: &str = "platform::process::tests::client_owner_rejects_unknown_value_and_unisolated_runner_before_spawn";
        if std::env::var_os("V8_RUNNER_OWNER_REFUSAL_FIXTURE").is_some() {
            let work = WorkGiven::for_command();
            let mut request = plain_request(std::env::current_exe().unwrap());
            request.args = vec!["--list".into()];
            let error = ProcessExecutor.spawn(&request, &work).unwrap_err();
            let ProcessError::SpawnFailed { source, .. } = error else {
                panic!("unexpected refusal: {error}");
            };
            assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
            assert!(!work.given());
            return;
        }
        for owner in ["unica", "unsupported", ""] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", TEST])
                .env("V8_RUNNER_OWNER_REFUSAL_FIXTURE", "1")
                .env("V8_RUNNER_CLIENT_OWNER", owner);
            if owner != "unica" {
                command.process_group(0);
            }
            assert!(command.status().unwrap().success(), "owner={owner:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn detached_spawn_cleans_descendant_when_startup_probe_fails() {
        assert_failed_detached_start_cleans_descendant(false);
    }

    #[cfg(unix)]
    #[test]
    fn managed_spawn_cleans_live_descendant_when_startup_probe_fails() {
        assert_failed_detached_start_cleans_descendant(true);
    }

    #[cfg(unix)]
    fn assert_failed_detached_start_cleans_descendant(managed: bool) {
        use std::io::Read;
        let dir = tempfile::Builder::new()
            .prefix("v8f")
            .tempdir_in("/tmp")
            .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.path().join("s")).unwrap();
        let request = failed_detached_fixture_request(dir.path());
        let work = WorkGiven::for_command();
        let result = if managed {
            ProcessExecutor
                .spawn_managed(&request, ManagedSpawnMode::Detached, Some(&work))
                .map(|child| {
                    child.terminate();
                })
        } else {
            ProcessExecutor.spawn(&request, &work).map(|_| ())
        };
        // Always acquire cleanup before assertions, including unexpected successful startup.
        let mut peer = accept_detached_fixture(&listener);
        assert!(
            matches!(result, Err(ProcessError::ExitedEarly { exit_code: 7, .. })),
            "{result:?}"
        );
        assert!(!work.given(), "failed startup must not transfer ownership");
        let mut byte = [0];
        assert_eq!(
            peer.read(&mut byte)
                .expect("failed startup must close descendant connection"),
            0,
            "failed startup must terminate the descendant, not only its exited parent"
        );
    }

    #[cfg(unix)]
    fn failed_detached_fixture_request(root: &Path) -> ProcessRequest {
        // Positional arguments avoid interpolating executable or temporary paths into shell code.
        ProcessRequest {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(),
                "export V8_RUNNER_DETACHED_FIXTURE_ROOT=\"$2\"; \"$1\" --exact platform::process::tests::detached_lifecycle_client_fixture --ignored & attempt=0; while [ ! -f \"$2/ready\" ]; do attempt=$((attempt + 1)); [ \"$attempt\" -lt 500 ] || exit 8; sleep 0.01; done; exit 7".into(),
                "fixture".into(), std::env::current_exe().unwrap().display().to_string(), root.display().to_string()],
            workdir: None, stdout_log_path: None, stderr_log_path: None,
            startup_probe: Some(Duration::from_secs(2)),
            windows_verbatim_args: Vec::new(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn startup_observation_error_preserves_descendant_after_leader_was_reaped() {
        use std::io::{Read, Write};
        let dir = tempfile::Builder::new()
            .prefix("v8e")
            .tempdir_in("/tmp")
            .unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.path().join("s")).unwrap();
        let request = failed_detached_fixture_request(dir.path());
        let mut spawned = super::spawn_command(
            &request,
            super::ProcessIoMode {
                kind: IoKind::Detached,
                work_path: None,
            },
            "fixture",
        )
        .expect("spawn process whose ownership will be lost");
        let mut peer = accept_detached_fixture(&listener);
        assert_eq!(spawned.child.wait().unwrap().code(), Some(7));
        // Deliberately reap first: this is real lost wait authority, without an injection seam.
        let error =
            super::startup_probe_status(&mut spawned).expect_err("leader was already reaped");
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD));
        peer.0.write_all(b"ping").unwrap();
        let mut reply = [0; 4];
        peer.read_exact(&mut reply)
            .expect("observer error must not signal a stale process group");
        assert_eq!(&reply, b"pong");
    }

    /// Лидера снимаемого процесса подобрал кто-то другой, пока его жива группа: потомок,
    /// глухой к SIGTERM, держит её. `ECHILD` подтверждает конец лидера — ответ отмена, и
    /// по сохранённому номеру не уходит больше ни одного сигнала: потомок жив.
    /// `Interruptible` шлёт свой SIGKILL до ожидания, когда о подборе ещё не известно, поэтому
    /// у него проверяется путь после сигнала — подтверждение конца; `GracefulThenKill`
    /// проходит снятие целиком — мягкий цикл и подтверждение.
    #[cfg(unix)]
    #[test]
    fn an_interruption_after_the_leader_was_reaped_elsewhere_signals_nothing_more() {
        use std::io::{Read, Write};
        for safety in [
            ProcessInterruptionSafety::Interruptible,
            ProcessInterruptionSafety::GracefulThenKill,
        ] {
            let dir = tempfile::Builder::new()
                .prefix("v8r")
                .tempdir_in("/tmp")
                .unwrap();
            let listener = std::os::unix::net::UnixListener::bind(dir.path().join("s")).unwrap();
            let mut request = failed_detached_fixture_request(dir.path());
            // Игнорируемый сигнал наследуется через exec: потомок переживает мягкое снятие.
            request.args[1] = format!("trap '' TERM; {}", request.args[1]);
            request.startup_probe = None;
            let mut spawned = super::spawn_command(
                &request,
                super::ProcessIoMode {
                    kind: IoKind::Detached,
                    work_path: None,
                },
                "fixture",
            )
            .expect("spawn the leader of a group its descendant holds");
            let mut peer = accept_detached_fixture(&listener);
            let pid = spawned.child.id() as libc::pid_t;
            let mut status = 0;
            // Подбирает не исполнитель: так ведёт себя чужой подборщик процесса.
            assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
            assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 7);
            let policy = ProcessExecutionPolicy::new(
                None,
                CancellationToken::new(),
                safety,
                WorkGiven::for_command(),
            );

            let answer = match safety {
                ProcessInterruptionSafety::Interruptible => super::answer_after_confirmed_end(
                    &mut spawned,
                    "fixture",
                    &policy,
                    ProcessInterruptionReason::Cancelled,
                )
                .map(Some),
                ProcessInterruptionSafety::GracefulThenKill
                | ProcessInterruptionSafety::CriticalNonAbortable => super::interrupt_child(
                    &mut spawned,
                    "fixture",
                    &policy,
                    ProcessInterruptionReason::Cancelled,
                ),
            };

            assert!(
                matches!(answer, Ok(Some(ProcessError::Cancelled { .. }))),
                "{safety:?}: a confirmed end answers as a cancellation: {answer:?}"
            );
            peer.0.write_all(b"ping").unwrap();
            let mut reply = [0; 4];
            peer.read_exact(&mut reply).unwrap_or_else(|error| {
                panic!("{safety:?}: no signal may follow a reaped leader: {error}")
            });
            assert_eq!(&reply, b"pong");
        }
    }

    #[cfg(unix)]
    #[test]
    fn spawn_returns_pid_and_binary_without_waiting() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("sleep.sh");
        write_script(&script, "sleep 0.1");

        let runner = ProcessExecutor;
        let work = WorkGiven::for_command();
        let result = runner
            .spawn(&plain_request(script.clone()), &work)
            .expect("spawn");

        assert!(result.pid > 0);
        assert_eq!(result.binary, script);
        assert!(work.given(), "a started process is the command's work");
    }

    #[cfg(unix)]
    #[test]
    fn spawn_detects_immediate_exit_when_probe_is_requested() {
        let false_binary = PathBuf::from("/usr/bin/false");
        assert!(false_binary.exists(), "/usr/bin/false must exist on Unix");

        let runner = ProcessExecutor;
        let work = WorkGiven::for_command();
        let err = runner
            .spawn(
                &ProcessRequest {
                    program: false_binary,
                    args: vec![],
                    workdir: None,
                    stdout_log_path: None,
                    stderr_log_path: None,
                    startup_probe: Some(Duration::from_millis(250)),
                    windows_verbatim_args: Vec::new(),
                },
                &work,
            )
            .expect_err("expected early exit");

        assert!(
            matches!(err, ProcessError::ExitedEarly { exit_code: 1, .. }),
            "{err:?}"
        );
        assert!(
            !work.given(),
            "a process that failed its startup probe did not start"
        );
    }

    /// Клиент, запущенный с ручкой, — тоже работа команды: отметку ставит платформа, как
    /// только процесс прошёл пробу старта.
    #[cfg(unix)]
    #[test]
    fn a_managed_process_marks_the_work_once_started() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("client.sh");
        write_script(&script, "sleep 30");
        let work = WorkGiven::for_command();

        let managed = ProcessExecutor
            .spawn_managed(
                &plain_request(script),
                ManagedSpawnMode::Detached,
                Some(&work),
            )
            .expect("spawn managed");
        let started = work.given();
        managed.terminate();

        assert!(started, "a started client is the command's work");
    }

    /// Снятие без ожидания (#637): процесс, глухой к мягкому снятию, снимается сразу, без
    /// мягкой паузы, и подобран — не остаётся ни живым, ни зомби; потомок группы снят с ним.
    #[cfg(unix)]
    #[test]
    fn removing_a_managed_process_kills_its_group_at_once_without_a_graceful_wait() {
        let dir = tempdir().expect("tempdir");
        let pid_file = dir.path().join("pid");
        let child_pid_file = dir.path().join("child.pid");
        let heard = dir.path().join("heard-term");
        let script = dir.path().join("deaf.sh");
        write_script(
            &script,
            &format!(
                "trap 'touch \"{}\"' TERM\nsleep 30 &\necho $! > '{}'\necho $$ > '{}'\nwhile :; do wait $!; done",
                heard.display(),
                child_pid_file.display(),
                pid_file.display()
            ),
        );
        // Ожидающему режиму нужен журнал stderr: без него запуск отказывает раньше процесса.
        let request = ProcessRequest {
            stderr_log_path: Some(dir.path().join("stderr.log")),
            ..plain_request(script)
        };
        let managed = ProcessExecutor
            .spawn_managed(&request, ManagedSpawnMode::Wait, None)
            .expect("spawn managed");
        let pid = read_pid(&pid_file);
        let child_pid = read_pid(&child_pid_file);

        // Оболочка ждёт потомка встроенным `wait`, и ловушка `TERM` сработала бы сразу: мягкое
        // снятие оставило бы метку. Порог — мягкая пауза прежнего пути (250 мс); `SIGKILL` с
        // подбором укладывается в миллисекунды.
        let began = std::time::Instant::now();
        managed.remove();
        let took = began.elapsed();

        assert!(
            took < Duration::from_millis(250),
            "removal waited for a graceful exit: {took:?}"
        );
        assert!(
            !process_exists(pid),
            "the process was left running or unreaped"
        );
        assert!(
            wait_for_process_exit(child_pid, Duration::from_secs(2)),
            "the child of the group was left running"
        );
        assert!(
            !heard.exists(),
            "removal asked the process to exit instead of removing it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn spawn_managed_cleans_process_group_when_startup_probe_detects_early_exit() {
        let dir = tempdir().expect("tempdir");
        let child_pid_path = dir.path().join("child.pid");
        let script = format!(
            "sleep 30 &\nprintf '%s' \"$!\" > '{}'\nexit 0",
            child_pid_path.display()
        );

        let runner = ProcessExecutor;
        let work = WorkGiven::for_command();
        let err = match runner.spawn_managed(
            &ProcessRequest {
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".to_owned(), script],
                workdir: None,
                stdout_log_path: None,
                stderr_log_path: None,
                startup_probe: Some(Duration::from_secs(2)),
                windows_verbatim_args: Vec::new(),
            },
            ManagedSpawnMode::Detached,
            Some(&work),
        ) {
            Ok(managed) => {
                managed.terminate();
                panic!("expected managed startup probe to detect early exit");
            }
            Err(error) => error,
        };

        assert!(matches!(err, ProcessError::ExitedEarly { .. }), "{err:?}");
        assert!(!work.given(), "an early exit is a start that failed");
        let child_pid = read_pid(&child_pid_path);
        if !wait_for_process_exit(child_pid, Duration::from_secs(5)) {
            unsafe {
                let _ = libc::kill(child_pid, libc::SIGKILL);
            }
            panic!("managed startup failure should terminate process group child {child_pid}");
        }
    }

    #[cfg(windows)]
    mod windows_client_owner {
        use super::*;
        use std::io::{self, Read, Write};
        use std::net::{Shutdown, TcpListener, TcpStream};
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, TerminateJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            CreateEventW, GetCurrentProcess, OpenEventW, OpenProcess, SetEvent,
            WaitForSingleObject, EVENT_MODIFY_STATE, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE,
        };

        const CASE: &str = "V8_RUNNER_WINDOWS_OWNER_CASE";
        const ADDRESS: &str = "V8_RUNNER_WINDOWS_OWNER_ADDRESS";
        const READY_EVENT: &str = "V8_RUNNER_WINDOWS_OWNER_READY_EVENT";
        const RECEIPT: &str = "V8_RUNNER_WINDOWS_OWNER_RECEIPT";
        const CLIENT_TEST: &str = "platform::process::tests::windows_client_owner::client_fixture";

        struct HostJob(Option<OwnedHandle>);

        impl Drop for HostJob {
            fn drop(&mut self) {
                if let Some(job) = &self.0 {
                    // This exact retained Job owns the fixture tree; never kill by a sampled PID.
                    unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
                }
            }
        }

        struct Wrapper(std::process::Child);

        impl Drop for Wrapper {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        struct Peer(TcpStream);

        impl Drop for Peer {
            fn drop(&mut self) {
                let _ = self.0.write_all(b"stop");
                let _ = self.0.shutdown(Shutdown::Both);
            }
        }

        fn owned_handle(handle: std::os::windows::io::RawHandle) -> OwnedHandle {
            assert!(
                !handle.is_null(),
                "Windows fixture API: {}",
                io::Error::last_os_error()
            );
            // The successful creation/open call transfers this handle to this guard exactly once.
            unsafe { OwnedHandle::from_raw_handle(handle) }
        }

        fn wide(value: &str) -> Vec<u16> {
            value.encode_utf16().chain(std::iter::once(0)).collect()
        }

        fn wait(handle: &impl AsRawHandle) {
            assert_eq!(
                unsafe { WaitForSingleObject(handle.as_raw_handle(), 10_000) },
                WAIT_OBJECT_0
            );
        }

        fn ping(peer: &mut Peer) {
            peer.0.write_all(b"ping").expect("ping client");
            let mut reply = [0; 4];
            peer.0
                .read_exact(&mut reply)
                .expect("client replies after host release");
            assert_eq!(&reply, b"pong");
        }

        #[test]
        #[ignore = "subprocess fixture"]
        fn client_fixture() {
            assert!(std::env::var_os("V8_RUNNER_CLIENT_OWNER").is_none());
            let mut in_job = 0;
            assert_ne!(
                unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) },
                0
            );
            assert_ne!(in_job, 0, "client inherits the host Job");
            let mut socket = TcpStream::connect(std::env::var(ADDRESS).expect("fixture address"))
                .expect("connect host");
            socket
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("bound fixture lifetime");
            socket
                .set_write_timeout(Some(Duration::from_secs(2)))
                .expect("bound fixture writes");
            socket
                .write_all(&std::process::id().to_le_bytes())
                .expect("send client identity");
            let event_name = wide(&std::env::var(READY_EVENT).expect("fixture ready event"));
            let event =
                owned_handle(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr()) });
            assert_ne!(unsafe { SetEvent(event.as_raw_handle()) }, 0);
            loop {
                let mut message = [0; 4];
                if socket.read_exact(&mut message).is_err() || &message == b"stop" {
                    return;
                }
                assert_eq!(&message, b"ping");
                if socket.write_all(b"pong").is_err() {
                    return;
                }
            }
        }

        #[test]
        fn host_job_terminates_client_before_startup_handoff() {
            exercise("startup", "platform::process::tests::windows_client_owner::host_job_terminates_client_before_startup_handoff");
        }

        #[test]
        fn released_host_job_preserves_client_after_runner_exit() {
            exercise("handoff", "platform::process::tests::windows_client_owner::released_host_job_preserves_client_after_runner_exit");
        }

        fn exercise(case: &str, test_name: &str) {
            if std::env::var(CASE).as_deref() == Ok(case) {
                // Host must assign this runner to its Job before real owner-mode admission.
                let mut start = [0; 2];
                io::stdin()
                    .read_exact(&mut start)
                    .expect("host admission barrier");
                assert_eq!(&start, b"go");
                let work = WorkGiven::for_command();
                let spawned = ProcessExecutor
                    .spawn(
                        &ProcessRequest {
                            program: std::env::current_exe().expect("test executable"),
                            args: vec![
                                "--exact".into(),
                                CLIENT_TEST.into(),
                                "--ignored".into(),
                                "--nocapture".into(),
                            ],
                            workdir: None,
                            stdout_log_path: None,
                            stderr_log_path: None,
                            startup_probe: Some(Duration::from_secs(if case == "startup" {
                                30
                            } else {
                                1
                            })),
                            windows_verbatim_args: Vec::new(),
                        },
                        &work,
                    )
                    .expect("real owner-mode spawn");
                assert!(work.given());
                fs::write(
                    std::env::var_os(RECEIPT).expect("receipt path"),
                    spawned.pid.to_string(),
                )
                .expect("publish successful handoff receipt");
                return;
            }

            let dir = tempdir().expect("fixture directory");
            let receipt = dir.path().join("receipt");
            let listener = TcpListener::bind("127.0.0.1:0").expect("fixture listener");
            listener
                .set_nonblocking(true)
                .expect("accept only after ready event");
            let event_name = format!("Local\\v8-runner-owner-{}", uuid::Uuid::new_v4());
            let encoded_event_name = wide(&event_name);
            let event = owned_handle(unsafe {
                CreateEventW(std::ptr::null(), 1, 0, encoded_event_name.as_ptr())
            });
            // Deliberately no KILL_ON_JOB_CLOSE: successful release must preserve the client.
            let mut job = HostJob(Some(owned_handle(unsafe {
                CreateJobObjectW(std::ptr::null(), std::ptr::null())
            })));
            let mut wrapper = Wrapper(
                std::process::Command::new(std::env::current_exe().expect("test executable"))
                    .args(["--exact", test_name, "--nocapture"])
                    .env(CASE, case)
                    .env("V8_RUNNER_CLIENT_OWNER", "unica")
                    .env(
                        ADDRESS,
                        listener.local_addr().expect("listener address").to_string(),
                    )
                    .env(READY_EVENT, event_name)
                    .env(RECEIPT, &receipt)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::inherit())
                    .spawn()
                    .expect("runner wrapper"),
            );
            let job_handle = job.0.as_ref().expect("owned host job").as_raw_handle();
            assert_ne!(
                unsafe { AssignProcessToJobObject(job_handle, wrapper.0.as_raw_handle()) },
                0,
                "assign runner to host Job: {}",
                io::Error::last_os_error()
            );
            wrapper
                .0
                .stdin
                .take()
                .expect("start barrier")
                .write_all(b"go")
                .expect("admit runner");
            wait(&event);
            let mut peer = Peer(
                listener
                    .accept()
                    .expect("client connected before ready event")
                    .0,
            );
            // Winsock inherits the listener's nonblocking mode. Timeout options
            // only bound blocking reads; reset the accepted socket explicitly.
            peer.0
                .set_nonblocking(false)
                .expect("blocking fixture protocol after ready event");
            peer.0
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("bound host reads");
            peer.0
                .set_write_timeout(Some(Duration::from_secs(2)))
                .expect("bound host writes");
            let mut pid = [0; 4];
            peer.0.read_exact(&mut pid).expect("client PID");
            let pid = u32::from_le_bytes(pid);
            let client = owned_handle(unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    pid,
                )
            });
            let mut in_host_job = 0;
            assert_ne!(
                unsafe { IsProcessInJob(client.as_raw_handle(), job_handle, &mut in_host_job) },
                0
            );
            assert_ne!(
                in_host_job, 0,
                "real runner client must remain in the exact host Job"
            );
            if case == "startup" {
                assert!(
                    !receipt.exists(),
                    "client ready while spawn has not returned a receipt"
                );
                assert_ne!(unsafe { TerminateJobObject(job_handle, 1) }, 0);
                wait(&client);
                wait(&wrapper.0);
                assert!(!receipt.exists(), "host teardown precedes handoff");
                // A signaled retained process handle proves termination even if TCP reports reset.
            } else {
                wait(&wrapper.0);
                assert!(wrapper.0.wait().expect("runner exit").success());
                assert_eq!(
                    fs::read_to_string(&receipt).expect("handoff receipt"),
                    pid.to_string()
                );
                drop(wrapper);
                drop(job.0.take()); // Explicit successful host release; no termination on drop.
                ping(&mut peer);
                drop(peer);
                wait(&client);
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn detached_child_does_not_hold_redirected_stdout_open() {
        assert_redirected_stdout_reaches_eof(
            RedirectedStdoutSpawnMode::Detached,
            "V8_RUNNER_WINDOWS_STDIO_ISOLATION_DETACHED_HELPER",
            "platform::process::tests::detached_child_does_not_hold_redirected_stdout_open",
        );
    }

    #[cfg(windows)]
    #[test]
    fn managed_detached_child_does_not_hold_redirected_stdout_open() {
        assert_redirected_stdout_reaches_eof(
            RedirectedStdoutSpawnMode::ManagedDetached,
            "V8_RUNNER_WINDOWS_STDIO_ISOLATION_MANAGED_HELPER",
            "platform::process::tests::managed_detached_child_does_not_hold_redirected_stdout_open",
        );
    }

    #[cfg(windows)]
    #[derive(Debug, Clone, Copy)]
    enum RedirectedStdoutSpawnMode {
        Detached,
        ManagedDetached,
    }

    #[cfg(windows)]
    fn assert_redirected_stdout_reaches_eof(
        spawn_mode: RedirectedStdoutSpawnMode,
        helper_env: &str,
        test_name: &str,
    ) {
        const PID_FILE_ENV: &str = "V8_RUNNER_WINDOWS_STDIO_ISOLATION_PID_FILE";

        if std::env::var_os(helper_env).is_some() {
            let pid_file = PathBuf::from(
                std::env::var_os(PID_FILE_ENV).expect("helper PID file environment variable"),
            );
            let request = ProcessRequest {
                program: PathBuf::from("powershell.exe"),
                args: vec![
                    "-NoProfile".to_owned(),
                    "-Command".to_owned(),
                    "Start-Sleep -Seconds 30".to_owned(),
                ],
                workdir: None,
                stdout_log_path: None,
                stderr_log_path: None,
                startup_probe: None,
                windows_verbatim_args: Vec::new(),
            };
            let pid = match spawn_mode {
                RedirectedStdoutSpawnMode::Detached => {
                    ProcessExecutor
                        .spawn(&request, &WorkGiven::for_command())
                        .expect("spawn detached helper child")
                        .pid
                }
                RedirectedStdoutSpawnMode::ManagedDetached => {
                    ProcessExecutor
                        .spawn_managed(&request, ManagedSpawnMode::Detached, None)
                        .expect("spawn managed-detached helper child")
                        .detach()
                        .pid
                }
            };
            fs::write(pid_file, pid.to_string()).expect("write detached child PID");
            return;
        }

        let dir = tempdir().expect("tempdir");
        let pid_file = dir.path().join("detached-child.pid");
        let mut helper = std::process::Command::new(
            std::env::current_exe().expect("current unit-test executable"),
        )
        .args(["--exact", test_name, "--nocapture"])
        .env(helper_env, "1")
        .env(PID_FILE_ENV, &pid_file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn test helper");
        let mut stdout = helper.stdout.take().expect("helper stdout pipe");
        let (eof_sender, eof_receiver) = std::sync::mpsc::channel();
        let reader = thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = std::io::Read::read_to_end(&mut stdout, &mut bytes).map(|_| bytes);
            let _ = eof_sender.send(result);
        });

        let detached_pid = read_pid(&pid_file);
        let eof_before_cleanup = eof_receiver.recv_timeout(Duration::from_secs(2));
        let detached_child_was_alive = process_exists(detached_pid);

        let cleanup_status = terminate_windows_process_tree_for_test(detached_pid);
        let eof_after_cleanup = if eof_before_cleanup.is_err() {
            Some(eof_receiver.recv_timeout(Duration::from_secs(2)))
        } else {
            None
        };
        let helper_status = wait_for_test_child_exit(&mut helper, Duration::from_secs(2));
        if matches!(&helper_status, Ok(None)) {
            let _ = helper.kill();
        }
        drop(reader);

        assert!(
            matches!(&cleanup_status, Ok(status) if status.success()),
            "detached process tree cleanup must succeed: {cleanup_status:?}"
        );
        assert!(
            matches!(&helper_status, Ok(Some(status)) if status.success()),
            "test helper must exit successfully within the deadline: {helper_status:?}"
        );
        assert!(
            detached_child_was_alive,
            "detached child must still be alive when stdout reaches EOF"
        );
        assert!(
            matches!(eof_before_cleanup, Ok(Ok(_))),
            "redirected stdout did not reach EOF before detached child cleanup: {eof_before_cleanup:?}; post-cleanup result: {eof_after_cleanup:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn spawn_managed_terminates_windows_job_descendants() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("spawn-child.ps1");
        let child_pid_path = dir.path().join("child.pid");
        fs::write(
            &script,
            format!(
                "$child = Start-Process -FilePath powershell.exe -WindowStyle Hidden -ArgumentList @('-NoProfile','-Command','Start-Sleep -Seconds 30') -PassThru\nSet-Content -LiteralPath {} -Value $child.Id\nStart-Sleep -Seconds 30\n",
                powershell_literal(&child_pid_path)
            ),
        )
        .expect("write script");

        let runner = ProcessExecutor;
        let managed = runner
            .spawn_managed(
                &ProcessRequest {
                    program: PathBuf::from("powershell.exe"),
                    args: vec![
                        "-NoProfile".to_owned(),
                        "-ExecutionPolicy".to_owned(),
                        "Bypass".to_owned(),
                        "-File".to_owned(),
                        script.display().to_string(),
                    ],
                    workdir: None,
                    stdout_log_path: None,
                    stderr_log_path: None,
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                ManagedSpawnMode::Detached,
                None,
            )
            .expect("spawn managed");

        let child_pid = read_pid(&child_pid_path);
        managed.terminate();
        if !wait_for_process_exit(child_pid, Duration::from_secs(2)) {
            let cleanup = terminate_windows_process_tree_for_test(child_pid);
            panic!(
                "managed termination should terminate Windows job child {child_pid}; fallback cleanup: {cleanup:?}"
            );
        }
    }

    /// Снятие без ожидания (#637): job-объект управляемого процесса снимается целиком — и сам
    /// процесс, и его потомок — без `taskkill` и без ожидания выхода.
    #[cfg(windows)]
    #[test]
    fn removing_a_managed_process_ends_its_whole_job_without_waiting() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("spawn-child.ps1");
        let child_pid_path = dir.path().join("child.pid");
        fs::write(
            &script,
            format!(
                "$child = Start-Process -FilePath powershell.exe -WindowStyle Hidden -ArgumentList @('-NoProfile','-Command','Start-Sleep -Seconds 30') -PassThru\nSet-Content -LiteralPath {} -Value $child.Id\nStart-Sleep -Seconds 30\n",
                powershell_literal(&child_pid_path)
            ),
        )
        .expect("write script");
        let managed = ProcessExecutor
            .spawn_managed(
                &ProcessRequest {
                    program: PathBuf::from("powershell.exe"),
                    args: vec![
                        "-NoProfile".to_owned(),
                        "-ExecutionPolicy".to_owned(),
                        "Bypass".to_owned(),
                        "-File".to_owned(),
                        script.display().to_string(),
                    ],
                    workdir: None,
                    stdout_log_path: None,
                    stderr_log_path: Some(dir.path().join("stderr.log")),
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                ManagedSpawnMode::Wait,
                None,
            )
            .expect("spawn managed");
        let pid = managed.pid();
        let child_pid = read_pid(&child_pid_path);

        managed.remove();

        for (who, pid) in [("process", pid), ("child", child_pid)] {
            if !wait_for_process_exit(pid, Duration::from_secs(5)) {
                let cleanup = terminate_windows_process_tree_for_test(pid);
                panic!("the managed {who} {pid} was left running; fallback cleanup: {cleanup:?}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn spawn_managed_cleans_windows_job_when_startup_probe_detects_early_exit() {
        windows_startup_probe::exercise();
    }

    #[cfg(windows)]
    pub(super) use windows_startup_probe::before_startup_observation;

    #[cfg(windows)]
    mod windows_startup_probe {
        use super::*;
        use crate::platform::process::ChildHandle;
        use std::cell::{OnceCell, RefCell};
        use std::io::{self, Read, Write};
        use std::net::{SocketAddr, TcpListener, TcpStream};
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::process::Command;
        use std::rc::Rc;
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };

        const LEADER: &str = "platform::process::tests::windows_startup_probe::leader_fixture";
        const DESCENDANT: &str =
            "platform::process::tests::windows_startup_probe::descendant_fixture";
        const ADDRESS_FILE: &str = "startup-probe-address";
        const OBSERVER_READY: u8 = b'R';
        const SETUP_TIMEOUT_MS: u32 = 10_000;
        const SETUP_TIMEOUT: Duration = Duration::from_millis(SETUP_TIMEOUT_MS as u64);

        type BeforeObservation = Box<dyn FnOnce(&mut ChildHandle)>;

        thread_local! {
            static BEFORE_OBSERVATION: RefCell<Option<BeforeObservation>> = const { RefCell::new(None) };
        }

        pub(in crate::platform::process) fn before_startup_observation(leader: &mut ChildHandle) {
            if let Some(synchronize) = BEFORE_OBSERVATION.with(|hook| hook.take()) {
                synchronize(leader);
            }
        }

        #[test]
        #[ignore = "subprocess fixture"]
        fn leader_fixture() {
            assert!(
                Path::new(ADDRESS_FILE).is_file(),
                "fixture workdir required"
            );
            // The probe must remove this descendant after the leader has already exited.
            let _descendant = Command::new(std::env::current_exe().expect("test executable"))
                .args(["--exact", DESCENDANT, "--ignored"])
                .spawn()
                .expect("spawn fixture descendant");
            std::process::exit(7);
        }

        #[test]
        #[ignore = "subprocess fixture"]
        fn descendant_fixture() {
            let address: SocketAddr = fs::read_to_string(ADDRESS_FILE)
                .expect("fixture address file")
                .parse()
                .expect("fixture address");
            let mut peer = TcpStream::connect_timeout(&address, SETUP_TIMEOUT)
                .expect("connect to fixture observer");
            peer.set_read_timeout(Some(SETUP_TIMEOUT))
                .expect("bound observer handshake");
            let mut ready = [0];
            peer.read_exact(&mut ready)
                .expect("fixture observer is ready");
            assert_eq!(ready, [OBSERVER_READY]);
            peer.set_read_timeout(None).expect("wait for observer EOF");
            peer.write_all(&std::process::id().to_le_bytes())
                .expect("announce live descendant PID");
            // EOF releases the fixture even if its observer panics. A timer here could
            // let the descendant exit before the test observes a missed Job cleanup.
            let _ = io::copy(&mut peer, &mut io::sink());
        }

        pub(super) fn exercise() {
            let dir = tempdir().expect("fixture directory");
            let listener = TcpListener::bind("127.0.0.1:0").expect("fixture listener");
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            fs::write(
                dir.path().join(ADDRESS_FILE),
                listener.local_addr().expect("listener address").to_string(),
            )
            .expect("publish fixture address");

            let mut request = plain_request(std::env::current_exe().expect("test executable"));
            request.args = ["--exact", LEADER, "--ignored"].map(str::to_owned).to_vec();
            request.workdir = Some(dir.path().to_owned());
            request.startup_probe = Some(Duration::ZERO);

            let observed = Rc::new(OnceCell::new());
            let fixture = Rc::clone(&observed);
            BEFORE_OBSERVATION.with(|hook| {
                hook.replace(Some(Box::new(move |leader| {
                    let _ = fixture.set(observe_live_descendant(leader, &listener));
                })));
            });
            let outcome = ProcessExecutor.spawn_managed(&request, ManagedSpawnMode::Detached, None);
            // A spawn error can bypass observation entirely.
            BEFORE_OBSERVATION.with(|hook| hook.take());
            let descendant = observed.get().unwrap_or_else(|| {
                panic!(
                    "startup observation was not reached: {:?}",
                    outcome.as_ref().err()
                );
            });
            let descendant = descendant
                .as_ref()
                .expect("observe live fixture descendant");
            assert!(
                matches!(outcome, Err(ProcessError::ExitedEarly { exit_code: 7, .. })),
                "expected the fixture leader's early exit"
            );
            assert!(
                process_signaled(&descendant.process, 5_000).expect("wait on descendant process"),
                "managed startup failure left Windows job descendant {} alive",
                descendant.pid
            );
        }

        fn observe_live_descendant(
            leader: &mut ChildHandle,
            listener: &TcpListener,
        ) -> io::Result<Descendant> {
            let child = match leader {
                ChildHandle::Standard(child) => child,
                ChildHandle::Wrapped(child) => child.inner_child(),
            };
            let wait_error = match process_signaled(child, SETUP_TIMEOUT_MS) {
                Ok(true) => None,
                Ok(false) => Some(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "fixture leader did not exit",
                )),
                Err(error) => Some(error),
            };
            if let Some(error) = wait_error {
                if let Err(cleanup) = leader.start_kill() {
                    return Err(io::Error::other(format!(
                        "{error}; fixture leader cleanup: {cleanup}"
                    )));
                }
                return Err(error);
            }

            let deadline = std::time::Instant::now() + SETUP_TIMEOUT;
            let mut peer = loop {
                match listener.accept() {
                    Ok((peer, _)) => break peer,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "descendant did not connect",
                            ));
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error),
                }
            };
            peer.set_nonblocking(false)?;
            peer.set_read_timeout(Some(SETUP_TIMEOUT))?;
            peer.write_all(&[OBSERVER_READY])?;
            let mut pid = [0; 4];
            peer.read_exact(&mut pid)?;
            let pid = u32::from_le_bytes(pid);
            if pid == 0 {
                return Err(io::Error::other("fixture reported an invalid PID"));
            }
            // SAFETY: OpenProcess returns a new handle with wait-only access.
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let descendant = Descendant {
                peer: Some(peer),
                // SAFETY: the successful OpenProcess call transferred ownership.
                process: unsafe { OwnedHandle::from_raw_handle(handle) },
                pid,
            };
            if process_signaled(&descendant.process, 0)? {
                return Err(io::Error::other("fixture descendant was already dead"));
            }
            Ok(descendant)
        }

        struct Descendant {
            peer: Option<TcpStream>,
            process: OwnedHandle,
            pid: u32,
        }

        impl Drop for Descendant {
            fn drop(&mut self) {
                drop(self.peer.take());
                let _ = process_signaled(&self.process, SETUP_TIMEOUT_MS);
            }
        }

        fn process_signaled(process: &impl AsRawHandle, timeout_ms: u32) -> io::Result<bool> {
            // SAFETY: the owner keeps this process handle valid throughout the wait.
            match unsafe { WaitForSingleObject(process.as_raw_handle(), timeout_ms) } {
                WAIT_OBJECT_0 => Ok(true),
                WAIT_TIMEOUT => Ok(false),
                _ => Err(io::Error::last_os_error()),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_surfaces_stdout_log_write_failures_separately() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("echo.sh");
        write_script(&script, "echo hello");

        let runner = ProcessExecutor;
        let err = runner
            .run_with_policy(
                &ProcessRequest {
                    program: script,
                    args: vec![],
                    workdir: None,
                    stdout_log_path: Some(dir.path().join("missing").join("stdout.log")),
                    stderr_log_path: None,
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                &ProcessExecutionPolicy::default(),
            )
            .expect_err("expected log write failure");

        assert!(matches!(err, ProcessError::StdoutLogIo { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn run_with_timeout_returns_timeout_error() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("sleep.sh");
        write_script(&script, "sleep 2");

        let runner = ProcessExecutor;
        let err = runner
            .run_with_policy(
                &ProcessRequest {
                    program: script,
                    args: vec![],
                    workdir: None,
                    stdout_log_path: None,
                    stderr_log_path: None,
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                &ProcessExecutionPolicy::new(
                    Some(Duration::from_millis(100)),
                    CancellationToken::new(),
                    ProcessInterruptionSafety::Interruptible,
                    crate::platform::process::WorkGiven::for_command(),
                ),
            )
            .expect_err("expected timeout");

        assert!(matches!(err, ProcessError::TimedOut { .. }));
    }

    /// Статус прерывания приходит, когда процесс уже подобран: ответ «отменено» или «предел
    /// истёк» при живом процессе врал бы, что работа прекращена. Подобранный процесс не
    /// отвечает на нулевой сигнал, а зомби ещё отвечал бы.
    #[cfg(unix)]
    #[test]
    fn an_interrupted_process_is_reaped_before_the_answer() {
        for safety in [
            ProcessInterruptionSafety::Interruptible,
            ProcessInterruptionSafety::GracefulThenKill,
        ] {
            for by_timeout in [true, false] {
                let dir = tempdir().expect("tempdir");
                let pid_file = dir.path().join("pid");
                let script = dir.path().join("sleep.sh");
                write_script(
                    &script,
                    &format!("echo $$ > '{}'\nexec sleep 10", pid_file.display()),
                );
                let cancellation = CancellationToken::new();
                let timeout = by_timeout.then_some(Duration::from_secs(3));
                let canceller = (!by_timeout).then(|| {
                    let cancellation = cancellation.clone();
                    let pid_file = pid_file.clone();
                    // Отмена приходит, когда процесс записал номер, и в любом случае: иначе
                    // тест ждал бы конца `sleep` и падал бы не там.
                    thread::spawn(move || {
                        let deadline = std::time::Instant::now() + Duration::from_secs(5);
                        while std::time::Instant::now() < deadline
                            && fs::read_to_string(&pid_file)
                                .ok()
                                .and_then(|text| text.trim().parse::<i32>().ok())
                                .is_none()
                        {
                            thread::sleep(Duration::from_millis(10));
                        }
                        cancellation.cancel();
                    })
                });

                let err = ProcessExecutor
                    .run_with_policy(
                        &ProcessRequest {
                            program: script,
                            args: vec![],
                            workdir: None,
                            stdout_log_path: None,
                            stderr_log_path: None,
                            startup_probe: None,
                            windows_verbatim_args: Vec::new(),
                        },
                        &ProcessExecutionPolicy::new(
                            timeout,
                            cancellation,
                            safety,
                            crate::platform::process::WorkGiven::for_command(),
                        ),
                    )
                    .expect_err("the process must be interrupted");
                if let Some(canceller) = canceller {
                    canceller.join().expect("canceller");
                }

                let expected = if by_timeout {
                    matches!(err, ProcessError::TimedOut { .. })
                } else {
                    matches!(err, ProcessError::Cancelled { .. })
                };
                assert!(expected, "{safety:?}, by timeout {by_timeout}: {err:?}");
                let pid = read_pid(&pid_file);
                assert!(
                    !process_exists(pid),
                    "{safety:?}, by timeout {by_timeout}: the interrupted process {pid} is still there"
                );
            }
        }
    }

    /// Отказ ожидания не подтверждает конец снятого процесса. Отказал один опрос — процесс
    /// снимается жёстко, подбирается повторным ожиданием, и только тогда ответ — отмена.
    /// Отказывает и повторное ожидание — ответ не называет прерывания, которого не видел.
    ///
    /// Какой путь покрывает каждый случай:
    /// - `Interruptible`, один отказ: после SIGKILL группе отказывает первое ожидание в
    ///   `confirm_interrupted_exit`; повторный SIGKILL и второе ожидание подтверждают конец.
    /// - `Interruptible`, все отказы: отказывают оба ожидания в `confirm_interrupted_exit` —
    ///   ответ `InterruptedEndUnconfirmed`.
    /// - `GracefulThenKill`, один отказ: отказывает опрос мягкого цикла в
    ///   `terminate_child_group_gracefully`, цикл прерывается жёстким снятием группы, и первое
    ///   же ожидание в `confirm_interrupted_exit` конец подтверждает.
    /// - `GracefulThenKill`, все отказы: отказывают опрос мягкого цикла и оба ожидания в
    ///   `confirm_interrupted_exit` — ответ `InterruptedEndUnconfirmed`.
    #[cfg(unix)]
    #[test]
    fn an_interruption_answers_only_after_a_confirmed_end() {
        for safety in [
            ProcessInterruptionSafety::Interruptible,
            ProcessInterruptionSafety::GracefulThenKill,
        ] {
            for refused_waits in [1, usize::MAX] {
                let dir = tempdir().expect("tempdir");
                let pid_file = dir.path().join("pid");
                let script = dir.path().join("sleep.sh");
                // Мягкое снятие процесс не слышит: снять его может только жёсткое.
                write_script(
                    &script,
                    &format!(
                        "trap '' TERM\necho $$ > '{}'\nexec sleep 30",
                        pid_file.display()
                    ),
                );
                let cancellation = CancellationToken::new();
                let canceller = {
                    let cancellation = cancellation.clone();
                    let pid_file = pid_file.clone();
                    thread::spawn(move || {
                        let deadline = std::time::Instant::now() + Duration::from_secs(5);
                        while std::time::Instant::now() < deadline && !pid_file.exists() {
                            thread::sleep(Duration::from_millis(10));
                        }
                        cancellation.cancel();
                    })
                };
                super::REFUSED_INTERRUPTED_WAITS.with(|left| left.set(refused_waits));

                let started = std::time::Instant::now();
                let err = ProcessExecutor
                    .run_with_policy(
                        &ProcessRequest {
                            program: script,
                            args: vec![],
                            workdir: None,
                            stdout_log_path: None,
                            stderr_log_path: None,
                            startup_probe: None,
                            windows_verbatim_args: Vec::new(),
                        },
                        &ProcessExecutionPolicy::new(
                            None,
                            cancellation,
                            safety,
                            WorkGiven::for_command(),
                        ),
                    )
                    .expect_err("the process must be interrupted");
                super::REFUSED_INTERRUPTED_WAITS.with(|left| left.set(0));
                canceller.join().expect("canceller");
                let case = format!("{safety:?}, refused waits {refused_waits}");

                assert!(
                    started.elapsed() < Duration::from_secs(15),
                    "{case}: the process was killed, not waited out"
                );
                let pid = read_pid(&pid_file);
                if refused_waits == 1 {
                    assert!(
                        matches!(err, ProcessError::Cancelled { .. }),
                        "{case}: {err:?}"
                    );
                    assert!(
                        !process_exists(pid),
                        "{case}: the interrupted process {pid} is still there"
                    );
                } else {
                    assert!(
                        matches!(err, ProcessError::InterruptedEndUnconfirmed { .. }),
                        "{case}: an unconfirmed end is not a cancellation: {err:?}"
                    );
                    // Процесс снят жёстко, но не подобран: подбирает его тест.
                    unsafe {
                        libc::waitpid(pid, std::ptr::null_mut(), 0);
                    }
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_with_policy_cancels_interruptible_process() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("sleep.sh");
        write_script(&script, "sleep 2");
        let cancellation = CancellationToken::new();
        let cancellation_clone = cancellation.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            cancellation_clone.cancel();
        });

        let runner = ProcessExecutor;
        let err = runner
            .run_with_policy(
                &ProcessRequest {
                    program: script,
                    args: vec![],
                    workdir: None,
                    stdout_log_path: None,
                    stderr_log_path: None,
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                &ProcessExecutionPolicy::new(
                    None,
                    cancellation,
                    ProcessInterruptionSafety::Interruptible,
                    crate::platform::process::WorkGiven::for_command(),
                ),
            )
            .expect_err("expected cancellation");

        assert!(matches!(err, ProcessError::Cancelled { .. }));
    }

    /// `SIGCHLD`, игнорируемый по наследству от родителя, подбирает снятый процесс без
    /// исполнителя, и его ожидание отвечает `ECHILD`. Это подтверждённый конец: ответ — отмена.
    /// Игнорирование `SIGCHLD` действует на весь процесс и сломало бы соседние тесты, поэтому
    /// случай идёт в отдельном процессе тестов, который получает его так же, как раннер, —
    /// унаследованным через exec.
    #[cfg(unix)]
    #[test]
    fn an_interruption_is_a_cancellation_when_sigchld_is_ignored_by_inheritance() {
        use std::os::unix::process::CommandExt;
        const TEST: &str = "platform::process::tests::an_interruption_is_a_cancellation_when_sigchld_is_ignored_by_inheritance";
        const CASE: &str = "V8_RUNNER_SIGCHLD_IGNORED_CASE";
        if std::env::var_os(CASE).is_some() {
            // SAFETY: reading the disposition by setting the same one back changes nothing.
            let inherited = unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
            assert_eq!(
                inherited,
                libc::SIG_IGN,
                "SIGCHLD must be ignored by inheritance"
            );
            for safety in [
                ProcessInterruptionSafety::Interruptible,
                ProcessInterruptionSafety::GracefulThenKill,
            ] {
                let dir = tempdir().expect("tempdir");
                let script = dir.path().join("sleep.sh");
                write_script(&script, "exec sleep 30");
                let cancellation = CancellationToken::new();
                let canceller = {
                    let cancellation = cancellation.clone();
                    thread::spawn(move || {
                        thread::sleep(Duration::from_millis(100));
                        cancellation.cancel();
                    })
                };
                let started = std::time::Instant::now();
                let err = ProcessExecutor
                    .run_with_policy(
                        &plain_request(script),
                        &ProcessExecutionPolicy::new(
                            None,
                            cancellation,
                            safety,
                            WorkGiven::for_command(),
                        ),
                    )
                    .expect_err("the process must be interrupted");
                canceller.join().expect("canceller");
                assert!(
                    matches!(err, ProcessError::Cancelled { .. }),
                    "{safety:?}: {err:?}"
                );
                assert!(
                    started.elapsed() < Duration::from_secs(15),
                    "{safety:?}: the process was killed, not waited out"
                );
            }
            return;
        }
        let mut case = std::process::Command::new(std::env::current_exe().unwrap());
        case.args(["--exact", TEST, "--nocapture"])
            .env(CASE, "1")
            .stdin(std::process::Stdio::null());
        // SAFETY: signal is async-signal-safe; the disposition survives exec like a parent's.
        unsafe {
            case.pre_exec(|| {
                if libc::signal(libc::SIGCHLD, libc::SIG_IGN) == libc::SIG_ERR {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let output = case.output().expect("run the case with SIGCHLD ignored");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "status {:?}\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_with_policy_defers_timeout_for_critical_process() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("sleep.sh");
        write_script(&script, "sleep 0.1\nprintf 'done\\n'");

        let runner = ProcessExecutor;
        let result = runner
            .run_with_policy(
                &ProcessRequest {
                    program: script,
                    args: vec![],
                    workdir: None,
                    stdout_log_path: None,
                    stderr_log_path: None,
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                &ProcessExecutionPolicy::new(
                    Some(Duration::from_millis(10)),
                    CancellationToken::new(),
                    ProcessInterruptionSafety::CriticalNonAbortable,
                    crate::platform::process::WorkGiven::for_command(),
                ),
            )
            .expect("critical process must reach terminal success");

        assert_eq!(result.exit_code, 0);
        assert_eq!(
            result.interruption,
            Some(super::ProcessInterruption {
                reason: ProcessInterruptionReason::TimedOut,
                action: ProcessInterruptionAction::Deferred,
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_handles_large_stdout_without_deadlock() {
        let dir = tempdir().expect("tempdir");
        let script = dir.path().join("large.sh");
        write_script(
            &script,
            "i=0\nwhile [ \"$i\" -lt 20000 ]; do\n  printf 'line%05d\\n' \"$i\"\n  i=$((i+1))\ndone\nexit 0",
        );

        let runner = ProcessExecutor;
        let result = runner
            .run_with_policy(
                &ProcessRequest {
                    program: script,
                    args: vec![],
                    workdir: None,
                    stdout_log_path: None,
                    stderr_log_path: None,
                    startup_probe: None,
                    windows_verbatim_args: Vec::new(),
                },
                &ProcessExecutionPolicy::default(),
            )
            .expect("run");

        assert_eq!(result.exit_code, 0);
        assert!(result.stdout.contains("line19999"));
    }

    #[cfg(unix)]
    fn read_pid(path: &Path) -> i32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while std::time::Instant::now() < deadline {
            // Оболочка создаёт файл раньше, чем пишет в него номер: пустой ещё не записан.
            if let Some(pid) = fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("child pid file was not written: {}", path.display());
    }

    #[cfg(unix)]
    fn process_exists(pid: i32) -> bool {
        // An unreaped zombie still exists here: the tests also check that a child is reaped.
        u32::try_from(pid).is_ok_and(crate::support::machine::is_process_alive)
    }

    #[cfg(unix)]
    fn wait_for_process_exit(pid: i32, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if !process_exists(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        !process_exists(pid)
    }

    #[cfg(windows)]
    fn read_pid(path: &Path) -> u32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            // The helper creates the file before it writes the PID: an empty read is not yet an answer.
            if let Some(pid) = fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("child pid file was not written: {}", path.display());
    }

    #[cfg(windows)]
    fn process_exists(pid: u32) -> bool {
        crate::support::machine::is_process_alive(pid)
    }

    #[cfg(windows)]
    fn wait_for_process_exit(pid: u32, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if !process_exists(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        !process_exists(pid)
    }

    #[cfg(windows)]
    fn wait_for_test_child_exit(
        child: &mut std::process::Child,
        timeout: Duration,
    ) -> std::io::Result<Option<std::process::ExitStatus>> {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status));
            }
            thread::sleep(Duration::from_millis(25));
        }
        child.try_wait()
    }

    #[cfg(windows)]
    fn terminate_windows_process_tree_for_test(
        pid: u32,
    ) -> std::io::Result<std::process::ExitStatus> {
        std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    }

    #[cfg(windows)]
    fn powershell_literal(path: &Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', "''"))
    }

    /// `CTRL_BREAK`, посланный группе раннера, не доходит до его потомка в job-объекте
    /// (`ManagedWait`, `ManagedDetached`, `ManagedTied`): тот возглавляет свою группу
    /// процессов консоли (`INV.PLATFORM.A-CONSOLE-CHILD-IS-OUTSIDE-THE-RUNNER-PROCESS-GROUP`).
    /// Раннера играет вложенный процесс тестов в своей группе: он запускает потомка, переживает
    /// событие и снимает потомка прежними путями — `terminate` (`taskkill` дерева) или `remove`
    /// (`TerminateJobObject`).
    #[cfg(windows)]
    mod windows_process_group {
        use std::fs;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::os::windows::process::CommandExt;
        use std::path::{Path, PathBuf};
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        use tempfile::tempdir;
        use windows_sys::core::BOOL;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Console::{
            AllocConsole, GenerateConsoleCtrlEvent, GetConsoleWindow, SetConsoleCtrlHandler,
            CTRL_BREAK_EVENT,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, CREATE_NEW_PROCESS_GROUP, PROCESS_SYNCHRONIZE,
        };

        use crate::platform::process::{
            ManagedSpawnMode, ProcessExecutor, ProcessRequest, ProcessRunner,
        };

        const TEST: &str =
            "platform::process::tests::windows_process_group::a_ctrl_break_to_the_runner_group_misses_its_managed_child";
        const CHILD: &str =
            "platform::process::tests::windows_process_group::console_child_fixture";
        const RUNNER_MODE: &str = "V8_RUNNER_PROCESS_GROUP_RUNNER_MODE";
        const RUNNER_DIR: &str = "V8_RUNNER_PROCESS_GROUP_RUNNER_DIR";
        /// Отметки в каталоге раннера и в рабочем каталоге потомка.
        const READY: &str = "ready";
        const CONSOLE_EVENT: &str = "console-event";
        const DONE: &str = "done";
        const CHILD_DIR: &str = "child";

        static EVENT_MARKER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

        unsafe extern "system" fn record_console_event(_kind: u32) -> BOOL {
            if let Some(marker) = EVENT_MARKER.get() {
                let _ = fs::write(marker, "received");
            }
            1
        }

        /// Событие консоли этот процесс переживает и отмечает файлом `marker`.
        fn record_console_events(marker: PathBuf) {
            EVENT_MARKER.set(marker).expect("one console event marker");
            // SAFETY: the handler is a plain function that lives for the whole process.
            let installed = unsafe { SetConsoleCtrlHandler(Some(record_console_event), 1) };
            assert_ne!(installed, 0, "{}", std::io::Error::last_os_error());
        }

        /// Консольный потомок: отмечает событие консоли в рабочем каталоге, переживая его, и
        /// ждёт, пока раннер его не снимет.
        #[test]
        #[ignore = "subprocess fixture"]
        fn console_child_fixture() {
            let dir = std::env::current_dir().expect("fixture directory");
            record_console_events(dir.join(CONSOLE_EVENT));
            fs::write(dir.join(READY), "").expect("ready marker");
            std::thread::sleep(Duration::from_secs(60));
        }

        #[test]
        fn a_ctrl_break_to_the_runner_group_misses_its_managed_child() {
            if let Some(mode) = std::env::var_os(RUNNER_MODE) {
                let dir = PathBuf::from(std::env::var_os(RUNNER_DIR).expect("runner directory"));
                run_as_runner(&mode.to_string_lossy(), &dir);
                return;
            }
            // Событие доходит только до процессов той же консоли; у теста без консоли её
            // заводят. Консоль без окна (так у CI) `AllocConsole` отвергает отказом доступа —
            // она уже есть, поэтому его итог не проверяется. Сам тест в группу раннера не
            // входит и события не получает.
            // SAFETY: calls without pointer arguments on this test process's own console.
            unsafe {
                if GetConsoleWindow().is_null() {
                    AllocConsole();
                }
            }
            for mode in ["wait", "detached", "tied"] {
                let dir = tempdir().expect("fixture directory");
                let child_dir = dir.path().join(CHILD_DIR);
                fs::create_dir(&child_dir).expect("child directory");
                let mut runner = RunnerGuard(
                    std::process::Command::new(std::env::current_exe().expect("test executable"))
                        .args(["--exact", TEST, "--nocapture"])
                        .env(RUNNER_MODE, mode)
                        .env(RUNNER_DIR, dir.path())
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(CREATE_NEW_PROCESS_GROUP)
                        .spawn()
                        .expect("spawn the runner"),
                );
                assert!(
                    wait_for(&child_dir.join(READY)),
                    "{mode}: the console child never got ready"
                );

                // SAFETY: no pointer arguments; the runner's group is its pid.
                let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, runner.0.id()) };
                assert_ne!(sent, 0, "{}", std::io::Error::last_os_error());
                assert!(
                    wait_for(&dir.path().join(CONSOLE_EVENT)),
                    "{mode}: the runner never received the CTRL_BREAK"
                );
                // Событие приходит всей группе разом: потомку в группе раннера хватило бы
                // этой паузы, чтобы его отметить.
                std::thread::sleep(Duration::from_millis(500));
                assert!(
                    !child_dir.join(CONSOLE_EVENT).exists(),
                    "{mode}: the managed child received the CTRL_BREAK sent to the runner's group"
                );

                fs::write(dir.path().join(DONE), "").expect("let the runner end its child");
                let deadline = Instant::now() + Duration::from_secs(30);
                let status = loop {
                    if let Some(status) = runner.0.try_wait().expect("wait the runner") {
                        break status;
                    }
                    assert!(Instant::now() < deadline, "{mode}: the runner never ended");
                    std::thread::sleep(Duration::from_millis(20));
                };
                assert!(
                    status.success(),
                    "{mode}: the runner did not end its managed child"
                );
            }
        }

        /// Вложенный процесс тестов в роли раннера: запускает потомка в job-объекте, переживает
        /// `CTRL_BREAK` и снимает потомка. Падает, если снятие потомка не завершило.
        fn run_as_runner(mode: &str, dir: &Path) {
            record_console_events(dir.join(CONSOLE_EVENT));
            let mode = match mode {
                "wait" => ManagedSpawnMode::Wait,
                "detached" => ManagedSpawnMode::Detached,
                "tied" => ManagedSpawnMode::Tied,
                other => panic!("unknown managed mode {other}"),
            };
            let request = ProcessRequest {
                program: std::env::current_exe().expect("test executable"),
                args: vec![
                    "--exact".into(),
                    CHILD.into(),
                    "--ignored".into(),
                    "--nocapture".into(),
                ],
                workdir: Some(dir.join(CHILD_DIR)),
                stdout_log_path: None,
                stderr_log_path: Some(dir.join("stderr.log")),
                startup_probe: None,
                windows_verbatim_args: Vec::new(),
            };
            let child = ProcessExecutor
                .spawn_managed(&request, mode, None)
                .expect("spawn the managed console child");
            let pid = child.pid();
            // SAFETY: a plain open by PID while the managed handle still holds the child, so the
            // number cannot be reused; the handle is owned right below.
            let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            assert!(!process.is_null(), "{}", std::io::Error::last_os_error());
            // SAFETY: the successful open transfers this handle to the guard exactly once.
            let process = unsafe { OwnedHandle::from_raw_handle(process) };
            assert!(
                wait_for(&dir.join(DONE)),
                "the test never let the runner go"
            );
            match mode {
                ManagedSpawnMode::Detached => child.remove(),
                ManagedSpawnMode::Wait | ManagedSpawnMode::Tied => child.terminate(),
            }
            // SAFETY: the handle is open and owned by `process`.
            let ended = unsafe { WaitForSingleObject(process.as_raw_handle(), 10_000) };
            assert_eq!(
                ended, WAIT_OBJECT_0,
                "terminate/remove did not end the managed child"
            );
        }

        struct RunnerGuard(std::process::Child);

        impl Drop for RunnerGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        fn wait_for(path: &Path) -> bool {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !path.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            path.exists()
        }
    }
}
