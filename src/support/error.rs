use crate::config::loader::ConfigLoadError;
use crate::platform::agent::AgentError;
use crate::platform::designer::DesignerError;
use crate::platform::download::DownloadError;
use crate::platform::edt::EdtError;
use crate::platform::edt_session::EdtSessionError;
use crate::platform::enterprise::EnterpriseError;
use crate::platform::ibcmd::IbcmdError;
use crate::platform::interactive::InteractiveProcessError;
use crate::platform::locator::LocatorError;
use crate::platform::process::ProcessError;
use thiserror::Error;

/// Почему операция здесь не выполняется. Род отказа один — `capability`, — а причина
/// различает случаи, которые сайт называет разными словами: предмет не тот навсегда, цель
/// не та, или раннер пока не умеет.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityReason {
    /// Операция здесь не выполняется, и точнее сказать нечего.
    Unavailable,
    /// Предмет не тот, и другим он не станет.
    #[allow(
        dead_code,
        reason = "код заведён в наборе; производитель приходит со своей задачей"
    )]
    Subject,
    /// Не для этой цели.
    Target,
    /// Пока не умеет.
    #[allow(
        dead_code,
        reason = "код заведён в наборе; последний производитель снят с #208, следующий приходит со своей задачей"
    )]
    Soon,
}

/// Отказ по возможности: причина и текст человеку.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityRefusal {
    pub reason: CapabilityReason,
    pub message: String,
}

impl std::fmt::Display for CapabilityRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Какой слой окружения отказал у `environment_unavailable`. Набор закрыт и едет в отказе
/// полем `layer` (`INV.WIRE.AN-ENVIRONMENT-REFUSAL-NAMES-ITS-LAYER`): по нему потребитель
/// решает, не читая прозы. Отказ, слой которого не определён, поля не несёт.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentLayer {
    /// Агент отверг вход с учётными данными пользователя базы. Так же отвечает агент без
    /// лицензии платформы (замер 8.5.4.1878).
    InfobaseUser,
    /// Точка входа агента не ответила, SSH-рукопожатие не прошло или ключ хоста не тот.
    AgentEndpoint,
    /// Агент не поднялся: запуск, порт, срок подъёма, хранитель живого агента.
    AgentStart,
    /// Утилиты платформы нет, она не той версии или не выбрана.
    Platform,
}

/// Отказ окружения: слой, если он определён, и текст человеку.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentRefusal {
    pub layer: Option<EnvironmentLayer>,
    pub message: String,
    cause: EnvironmentCause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnvironmentCause {
    General,
    FileServerUnverified,
}

impl std::fmt::Display for EnvironmentRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Где команду остановила отмена. Код и род отказа от этого не зависят — отмена одна, — а
/// ответ, который пишет прерывание, называет по нему фазу.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelledAt {
    /// На безопасной точке: команда сама проверила отмену между шагами или исполнитель ещё
    /// не получил её работы — процесс не запущен, команда запроса не отправлена. Работа
    /// команды не оборвана.
    Boundary,
    /// Посреди работы исполнителя: запущенный процесс снят или ответ на отправленную
    /// команду брошен.
    Work,
}

impl CancelledAt {
    /// Отмена, заставшая исполнителя: оборвана работа, только если она была передана.
    pub const fn after(delivered: bool) -> Self {
        if delivered {
            Self::Work
        } else {
            Self::Boundary
        }
    }
}

#[derive(Debug, Error)]
pub enum AppError {
    #[error("capability unavailable: {0}")]
    CapabilityUnavailable(CapabilityRefusal),

    #[error("environment unavailable: {0}")]
    EnvironmentUnavailable(EnvironmentRefusal),

    #[error("workspace busy: {0}")]
    WorkspaceBusy(String),

    /// Файловую базу держит другая команда раннера: занято, можно повторить.
    #[error("infobase busy: {0}")]
    InfobaseBusy(String),

    #[error("cancelled: {message}")]
    Cancelled { message: String, at: CancelledAt },

    /// Отказ, который сценарий собрал целиком — род, текст, следующий шаг, поколения, — и
    /// который проходит сквозь исполнителя, отвечающего `AppError`. Производитель — сверка
    /// поколения перед загрузкой (`use_cases::exchange_guard`): отказ `non_fast_forward`
    /// и его следующий шаг строит только он. Текст без метки рода: её ставит транспорт.
    #[error("{}", .0.message())]
    Refused(Box<crate::use_cases::result::UseCaseError>),

    #[error("timed out: {0}")]
    TimedOut(String),

    #[error("invalid platform output: {0}")]
    InvalidOutput(String),

    #[error("validation error: {0}")]
    Validation(String),

    #[error("validation error: {0}")]
    ValidationIbcmd(#[source] IbcmdError),

    #[error("validation error: {context}; {source}")]
    ValidationIbcmdContext {
        context: String,
        #[source]
        source: IbcmdError,
    },

    /// The loader rejected the source load before dispatching it to the platform.
    #[error("runtime error: {0}")]
    SourceLoadNotStarted(String),

    #[error("runtime error: {0}")]
    Runtime(String),

    #[error("platform error: {0}")]
    Platform(String),

    /// Второй сигнал бросил ожидание команды чужого агента: конец её не наблюдался, и
    /// отменой это не является (`INV.USE-CASES.AN-ATTACHED-AGENT-ANSWERS-CANCELLED-AFTER-ITS-COMMAND-ENDS`).
    #[error("agent command abandoned: {0}")]
    AgentAbandoned(String),

    #[error("platform error: {0}")]
    PlatformDesigner(#[source] DesignerError),

    #[error("platform error: {context}; {source}")]
    PlatformDesignerContext {
        context: String,
        #[source]
        source: DesignerError,
    },

    #[error("platform error: {0}")]
    PlatformLocator(#[from] LocatorError),

    #[error("platform error: {0}")]
    PlatformProcess(#[from] ProcessError),

    #[error("platform error: {context}; {source}")]
    PlatformLocatorContext {
        context: String,
        #[source]
        source: LocatorError,
    },

    #[error("platform error: {context}; {source}")]
    PlatformProcessContext {
        context: String,
        #[source]
        source: ProcessError,
    },

    #[error("platform error: {0}")]
    PlatformEdt(#[source] EdtError),

    #[error("platform error: {context}; {source}")]
    PlatformEdtContext {
        context: String,
        #[source]
        source: EdtError,
    },

    #[error("platform error: {0}")]
    PlatformEdtSession(#[source] EdtSessionError),

    #[error("platform error: {context}; {source}")]
    PlatformEdtSessionContext {
        context: String,
        #[source]
        source: EdtSessionError,
    },

    #[error(transparent)]
    Config(#[from] ConfigLoadError),

    #[error("validation error: {context}; {source}")]
    ConfigContext {
        context: String,
        #[source]
        source: ConfigLoadError,
    },
}

impl AppError {
    /// Отказ по возможности без уточнения причины.
    pub fn capability(message: impl Into<String>) -> Self {
        Self::capability_for(CapabilityReason::Unavailable, message)
    }

    /// Отказ по возможности с названной причиной: её видит и код отказа в конверте.
    pub fn capability_for(reason: CapabilityReason, message: impl Into<String>) -> Self {
        Self::CapabilityUnavailable(CapabilityRefusal {
            reason,
            message: message.into(),
        })
    }

    /// Отказ окружения, слой которого не определён.
    pub fn environment(message: impl Into<String>) -> Self {
        Self::EnvironmentUnavailable(EnvironmentRefusal {
            layer: None,
            message: message.into(),
            cause: EnvironmentCause::General,
        })
    }

    /// Отказ окружения с названным слоем: его видит поле `layer` отказа.
    pub fn environment_at(layer: EnvironmentLayer, message: impl Into<String>) -> Self {
        Self::EnvironmentUnavailable(EnvironmentRefusal {
            layer: Some(layer),
            message: message.into(),
            cause: EnvironmentCause::General,
        })
    }

    /// Вызов платформы не начался: файловая база занята или прямой доступ не удалось проверить.
    pub(crate) fn file_access_was_refused(&self) -> bool {
        matches!(
            self,
            Self::InfobaseBusy(_)
                | Self::EnvironmentUnavailable(EnvironmentRefusal {
                    cause: EnvironmentCause::FileServerUnverified,
                    ..
                })
        )
    }

    /// Слой окружения, который отказал, если он определён. Утилиты нет или она не той
    /// версии — слой `platform` по самому виду отказа; у отсутствующего выпуска формата
    /// исходников свой код и слоя нет.
    pub fn environment_layer(&self) -> Option<EnvironmentLayer> {
        match self {
            Self::EnvironmentUnavailable(refusal) => refusal.layer,
            Self::PlatformLocator(source) | Self::PlatformLocatorContext { source, .. } => source
                .platform_release()
                .is_none()
                .then_some(EnvironmentLayer::Platform),
            // Прочие виды — не `environment_unavailable`: слоя у них нет. Перечислены поимённо,
            // чтобы новый вид рода `environment` не остался без решения о слое молча.
            Self::CapabilityUnavailable(_)
            | Self::WorkspaceBusy(_)
            | Self::InfobaseBusy(_)
            | Self::Cancelled { .. }
            | Self::Refused(_)
            | Self::TimedOut(_)
            | Self::InvalidOutput(_)
            | Self::Validation(_)
            | Self::ValidationIbcmd(_)
            | Self::ValidationIbcmdContext { .. }
            | Self::SourceLoadNotStarted(_)
            | Self::Runtime(_)
            | Self::Platform(_)
            | Self::AgentAbandoned(_)
            | Self::PlatformDesigner(_)
            | Self::PlatformDesignerContext { .. }
            | Self::PlatformProcess(_)
            | Self::PlatformProcessContext { .. }
            | Self::PlatformEdt(_)
            | Self::PlatformEdtContext { .. }
            | Self::PlatformEdtSession(_)
            | Self::PlatformEdtSessionContext { .. }
            | Self::Config(_)
            | Self::ConfigContext { .. } => None,
        }
    }

    /// Отказ выпуска формата исходников, если это он: ему положено дойти до ответа как есть
    /// (`INV.PLATFORM.A-MISSING-RELEASE-OF-THE-SOURCES-FORMAT-IS-REFUSED`).
    pub const fn platform_release(
        &self,
    ) -> Option<&crate::platform::locator::PlatformReleaseMissing> {
        match self {
            Self::PlatformLocator(source) | Self::PlatformLocatorContext { source, .. } => {
                source.platform_release()
            }
            _ => None,
        }
    }

    /// Отмена ли это и где она остановила команду — по самой ошибке, а не по сигналу:
    /// сигнал, пришедший во время чужого отказа, отказа отменой не делает. Здесь и только
    /// здесь отмена узнаётся, как бы глубоко платформа её ни завернула. Истёкший срок —
    /// не отмена.
    pub fn cancellation(&self) -> Option<CancelledAt> {
        match self {
            Self::Cancelled { at, .. } => Some(*at),
            Self::PlatformProcess(source) | Self::PlatformProcessContext { source, .. } => {
                process_cancellation(source)
            }
            Self::PlatformDesigner(source) | Self::PlatformDesignerContext { source, .. } => {
                match source {
                    DesignerError::Spawn(error) => process_cancellation(error),
                    DesignerError::ConnectionForm(_)
                    | DesignerError::StaleLogCleanup { .. }
                    | DesignerError::DirectGateNotReady(_) => None,
                }
            }
            Self::ValidationIbcmd(source) | Self::ValidationIbcmdContext { source, .. } => {
                match source {
                    IbcmdError::Spawn(error) => process_cancellation(error),
                    IbcmdError::MissingServerDbmsField(_)
                    | IbcmdError::DirectoryWipingExport
                    | IbcmdError::FileServedByIbsrv { .. }
                    | IbcmdError::FileServerUnverified { .. }
                    | IbcmdError::SnapshotBusy { .. }
                    | IbcmdError::SnapshotProbe { .. }
                    | IbcmdError::SnapshotUnsupported
                    | IbcmdError::PartialImportCommandLineTooLong { .. }
                    | IbcmdError::UnansweredQuestion { .. } => None,
                }
            }
            Self::PlatformEdt(source) | Self::PlatformEdtContext { source, .. } => match source {
                EdtError::Spawn(error) => process_cancellation(error),
                EdtError::Interactive(error) => interactive_cancellation(error),
                EdtError::SharedSession(error) => session_cancellation(error),
                EdtError::PrepareWorkspace { .. } => None,
            },
            Self::PlatformEdtSession(source) | Self::PlatformEdtSessionContext { source, .. } => {
                session_cancellation(source)
            }
            Self::CapabilityUnavailable(_)
            | Self::Refused(_)
            | Self::EnvironmentUnavailable(_)
            | Self::WorkspaceBusy(_)
            | Self::InfobaseBusy(_)
            | Self::TimedOut(_)
            | Self::InvalidOutput(_)
            | Self::Validation(_)
            | Self::Runtime(_)
            | Self::SourceLoadNotStarted(_)
            | Self::Platform(_)
            // Брошенная команда чужого агента — не отмена: её конец не наблюдался.
            | Self::AgentAbandoned(_)
            | Self::PlatformLocator(_)
            | Self::PlatformLocatorContext { .. }
            | Self::Config(_)
            | Self::ConfigContext { .. } => None,
        }
    }

    pub fn with_context(self, context: impl Into<String>) -> Self {
        let context = context.into();
        match self {
            // Причина переживает уточнение текста: иначе `target` молча становится общим.
            Self::CapabilityUnavailable(refusal) => {
                Self::CapabilityUnavailable(CapabilityRefusal {
                    reason: refusal.reason,
                    message: format!("{context}; {}", refusal.message),
                })
            }
            // Слой переживает уточнение текста так же: иначе `push; agent at …` его теряет.
            Self::EnvironmentUnavailable(refusal) => {
                Self::EnvironmentUnavailable(EnvironmentRefusal {
                    message: format!("{context}; {}", refusal.message),
                    ..refusal
                })
            }
            Self::WorkspaceBusy(message) => Self::WorkspaceBusy(format!("{context}; {message}")),
            Self::InfobaseBusy(message) => Self::InfobaseBusy(format!("{context}; {message}")),
            Self::Refused(refusal) => Self::Refused(Box::new(refusal.with_context(context))),
            Self::Cancelled { message, at } => Self::Cancelled {
                message: format!("{context}; {message}"),
                at,
            },
            Self::TimedOut(message) => Self::TimedOut(format!("{context}; {message}")),
            Self::AgentAbandoned(message) => Self::AgentAbandoned(format!("{context}; {message}")),
            Self::InvalidOutput(message) => Self::InvalidOutput(format!("{context}; {message}")),
            Self::Validation(message) => Self::Validation(format!("{context}; {message}")),
            Self::ValidationIbcmd(source) => Self::ValidationIbcmdContext { context, source },
            Self::ValidationIbcmdContext {
                context: existing,
                source,
            } => Self::ValidationIbcmdContext {
                context: format!("{context}; {existing}"),
                source,
            },
            Self::Runtime(message) => Self::Runtime(format!("{context}; {message}")),
            Self::SourceLoadNotStarted(message) => {
                Self::SourceLoadNotStarted(format!("{context}; {message}"))
            }
            Self::Platform(message) => Self::Platform(format!("{context}; {message}")),
            Self::PlatformDesigner(source) => Self::PlatformDesignerContext { context, source },
            Self::PlatformDesignerContext {
                context: existing,
                source,
            } => Self::PlatformDesignerContext {
                context: format!("{context}; {existing}"),
                source,
            },
            Self::PlatformLocator(source) => Self::PlatformLocatorContext { context, source },
            Self::PlatformProcess(source) => Self::PlatformProcessContext { context, source },
            Self::PlatformEdt(source) => Self::PlatformEdtContext { context, source },
            Self::PlatformEdtSession(source) => Self::PlatformEdtSessionContext { context, source },
            Self::PlatformLocatorContext {
                context: existing,
                source,
            } => Self::PlatformLocatorContext {
                context: format!("{context}; {existing}"),
                source,
            },
            Self::PlatformProcessContext {
                context: existing,
                source,
            } => Self::PlatformProcessContext {
                context: format!("{context}; {existing}"),
                source,
            },
            Self::PlatformEdtContext {
                context: existing,
                source,
            } => Self::PlatformEdtContext {
                context: format!("{context}; {existing}"),
                source,
            },
            Self::PlatformEdtSessionContext {
                context: existing,
                source,
            } => Self::PlatformEdtSessionContext {
                context: format!("{context}; {existing}"),
                source,
            },
            Self::Config(source) => Self::ConfigContext { context, source },
            Self::ConfigContext {
                context: existing,
                source,
            } => Self::ConfigContext {
                context: format!("{context}; {existing}"),
                source,
            },
        }
    }
}

fn process_cancellation(error: &ProcessError) -> Option<CancelledAt> {
    match error {
        ProcessError::Cancelled { delivered, .. } => Some(CancelledAt::after(*delivered)),
        ProcessError::SpawnFailed { .. }
        | ProcessError::StartupCheckFailed { .. }
        | ProcessError::OutputReadFailed { .. }
        | ProcessError::InterruptedEndUnconfirmed { .. }
        | ProcessError::ExitedEarly { .. }
        | ProcessError::StdoutLogIo { .. }
        | ProcessError::StderrLogIo { .. }
        | ProcessError::TimedOut { .. }
        | ProcessError::ManagedSpawnUnsupported { .. }
        | ProcessError::RepeatedQuestion { .. }
        | ProcessError::UnexpressiblePath { .. } => None,
    }
}

fn interactive_cancellation(error: &InteractiveProcessError) -> Option<CancelledAt> {
    match error {
        InteractiveProcessError::CommandCancelled { delivered, .. } => {
            Some(CancelledAt::after(*delivered))
        }
        InteractiveProcessError::SpawnFailed { .. }
        | InteractiveProcessError::MissingStdin { .. }
        | InteractiveProcessError::MissingStdout { .. }
        | InteractiveProcessError::MissingStderr { .. }
        | InteractiveProcessError::StartupTimeout { .. }
        | InteractiveProcessError::CommandTimeout { .. }
        | InteractiveProcessError::ProcessExited { .. }
        | InteractiveProcessError::Poisoned
        | InteractiveProcessError::Terminated
        | InteractiveProcessError::StdinWriteFailed { .. }
        | InteractiveProcessError::StdinFlushFailed { .. }
        | InteractiveProcessError::StreamReadFailed { .. }
        | InteractiveProcessError::WaitFailed { .. }
        | InteractiveProcessError::KillFailed { .. } => None,
    }
}

fn session_cancellation(error: &EdtSessionError) -> Option<CancelledAt> {
    match error {
        EdtSessionError::QueuedCancelled => Some(CancelledAt::Boundary),
        EdtSessionError::RunningCancelled { delivered } => Some(CancelledAt::after(*delivered)),
        EdtSessionError::QueueFull
        | EdtSessionError::QueuedTimeout
        | EdtSessionError::RunningTimeout
        | EdtSessionError::StartupFailed { .. }
        | EdtSessionError::SessionFailed { .. }
        | EdtSessionError::DrainedByRestartOrShutdown { .. }
        | EdtSessionError::InternalFailure { .. } => None,
    }
}

impl From<IbcmdError> for AppError {
    fn from(error: IbcmdError) -> Self {
        match error {
            IbcmdError::FileServedByIbsrv { .. } | IbcmdError::SnapshotBusy { .. } => {
                Self::InfobaseBusy(error.to_string())
            }
            IbcmdError::FileServerUnverified { .. } => {
                Self::EnvironmentUnavailable(EnvironmentRefusal {
                    layer: Some(EnvironmentLayer::Platform),
                    message: error.to_string(),
                    cause: EnvironmentCause::FileServerUnverified,
                })
            }
            IbcmdError::SnapshotProbe { .. } => Self::environment(error.to_string()),
            IbcmdError::SnapshotUnsupported => {
                Self::capability_for(CapabilityReason::Target, error.to_string())
            }
            IbcmdError::MissingServerDbmsField(_) => Self::ValidationIbcmd(error),
            IbcmdError::Spawn(error) => Self::PlatformProcess(error),
            IbcmdError::DirectoryWipingExport => Self::Runtime(error.to_string()),
            IbcmdError::PartialImportCommandLineTooLong { .. } => {
                Self::SourceLoadNotStarted(error.to_string())
            }
            // Слой — пользователь базы, как у агента, отвергшего вход
            // (`INV.WIRE.AN-ENVIRONMENT-REFUSAL-NAMES-ITS-LAYER`).
            IbcmdError::UnansweredQuestion { .. } => {
                Self::environment_at(EnvironmentLayer::InfobaseUser, error.to_string())
            }
        }
    }
}

impl From<DesignerError> for AppError {
    fn from(error: DesignerError) -> Self {
        match error {
            DesignerError::StaleLogCleanup { .. } => Self::PlatformDesigner(error),
            DesignerError::ConnectionForm(_) => Self::Validation(error.to_string()),
            DesignerError::DirectGateNotReady(_) => Self::environment(error.to_string()),
            DesignerError::Spawn(error) => Self::PlatformProcess(error),
        }
    }
}

impl From<EdtError> for AppError {
    fn from(error: EdtError) -> Self {
        match error {
            EdtError::Spawn(error) => Self::PlatformProcess(error),
            error @ EdtError::PrepareWorkspace { .. } => Self::PlatformEdt(error),
            error @ EdtError::Interactive(_) => Self::PlatformEdt(error),
            error @ EdtError::SharedSession(_) => Self::PlatformEdt(error),
        }
    }
}

impl From<EdtSessionError> for AppError {
    fn from(error: EdtSessionError) -> Self {
        Self::PlatformEdtSession(error)
    }
}

impl From<EnterpriseError> for AppError {
    fn from(error: EnterpriseError) -> Self {
        match error {
            EnterpriseError::Spawn(error) => Self::PlatformProcess(error),
        }
    }
}

/// Отказы агента раскладываются по родам раннера: среда, срок, отмена, платформа.
impl From<AgentError> for AppError {
    fn from(error: AgentError) -> Self {
        match error {
            AgentError::TimedOut { .. } => Self::TimedOut(error.to_string()),
            AgentError::Cancelled { delivered, .. } => Self::Cancelled {
                message: error.to_string(),
                at: CancelledAt::after(delivered),
            },
            // Команда, которую агенту не отдали, работы не несёт: отмена — на границе.
            AgentError::NotSent { .. } => Self::Cancelled {
                message: error.to_string(),
                at: CancelledAt::Boundary,
            },
            AgentError::Abandoned { .. } => Self::AgentAbandoned(error.to_string()),
            AgentError::Command {
                error_type: crate::platform::agent::AgentErrorType::AdministrationAccessRightRequired,
                ..
            } => Self::environment_at(
                EnvironmentLayer::InfobaseUser,
                format!("the infobase user needs administrative rights: {error}"),
            ),
            AgentError::Command { .. }
            | AgentError::Canceled { .. }
            | AgentError::Question { .. }
            | AgentError::NoTerminalMessage { .. }
            | AgentError::SessionClosed { .. }
            | AgentError::Transport { .. }
            | AgentError::UserDirUnknown { .. }
            | AgentError::UnsafeEntryName { .. }
            | AgentError::Exchange { .. }
            | AgentError::SftpStatus { .. } => Self::Platform(error.to_string()),
            // Ответ, который не читается как массив сообщений, — неверный вывод инструмента,
            // а не отказ платформы: отказом платформа отвечает сообщением `error`.
            AgentError::InvalidReply { .. } => Self::InvalidOutput(error.to_string()),
            AgentError::Workspace { .. } => Self::Runtime(error.to_string()),
            // Отказы окружения называют слой, который отказал
            // (`INV.WIRE.AN-ENVIRONMENT-REFUSAL-NAMES-ITS-LAYER`).
            AgentError::AuthenticationRejected { .. } => {
                Self::environment_at(EnvironmentLayer::InfobaseUser, error.to_string())
            }
            AgentError::Unreachable { .. }
            | AgentError::Handshake { .. }
            // Тот же род, что и отвергнутые учётные данные: сервер ответил, но работать
            // с этой точкой входа как объявлено нельзя.
            | AgentError::HostKeyRejected { .. }
            | AgentError::ForeignAgentOnPort { .. }
            | AgentError::Channel { .. } => {
                Self::environment_at(EnvironmentLayer::AgentEndpoint, error.to_string())
            }
            AgentError::HostKeyPathNotReadable { .. }
            | AgentError::PortTaken { .. }
            | AgentError::NoFreePort { .. }
            | AgentError::Launch(_)
            | AgentError::StartupTimedOut { .. }
            | AgentError::ExitedBeforeSession { .. }
            | AgentError::LiveAgentGone { .. }
            | AgentError::Keeper { .. }
            | AgentError::KeeperUnreachable { .. } => {
                Self::environment_at(EnvironmentLayer::AgentStart, error.to_string())
            }
        }
    }
}

/// Отмена загрузки — отмена на границе: исполнителя у загрузки нет, а файлы ложатся на
/// место только после неё, так что оборванной работы она не оставляет. Прочие отказы
/// загрузки — отказы выполнения.
impl From<DownloadError> for AppError {
    fn from(error: DownloadError) -> Self {
        match error {
            DownloadError::Cancelled => Self::Cancelled {
                message: error.to_string(),
                at: CancelledAt::Boundary,
            },
            DownloadError::Client(_)
            | DownloadError::Request { .. }
            | DownloadError::Status { .. }
            | DownloadError::Read { .. }
            | DownloadError::ResponseTooLarge { .. }
            | DownloadError::TimedOut { .. }
            | DownloadError::InvalidUtf8(_)
            | DownloadError::InsecureScheme { .. }
            | DownloadError::UnusableUrl { .. }
            | DownloadError::Runtime(_) => Self::Runtime(error.to_string()),
        }
    }
}

/// Отказ с цепочкой причин через `: `: для ошибок, которые держат отказ ОС источником, а не
/// в своём тексте.
pub fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{AppError, CancelledAt};
    use crate::platform::agent::AgentError;
    use crate::platform::designer::DesignerError;
    use crate::platform::download::DownloadError;
    use crate::platform::edt::EdtError;
    use crate::platform::edt_session::EdtSessionError;
    use crate::platform::ibcmd::IbcmdError;
    use crate::platform::interactive::InteractiveProcessError;
    use crate::platform::process::ProcessError;

    fn process(delivered: bool) -> ProcessError {
        ProcessError::Cancelled {
            cmd: "1cv8 DESIGNER".to_owned(),
            delivered,
        }
    }

    /// Отмену узнаёт сама ошибка, как глубоко её ни завернули, и называет, где она остановила
    /// команду: оборвана работа исполнителя, только если он её получил.
    #[test]
    fn a_cancellation_is_recognised_through_every_wrapper() {
        for delivered in [true, false] {
            let at = Some(CancelledAt::after(delivered));
            let cases = [
                AppError::PlatformProcess(process(delivered)),
                AppError::PlatformProcess(process(delivered)).with_context("export failed"),
                AppError::from(DesignerError::Spawn(process(delivered))),
                AppError::PlatformDesigner(DesignerError::Spawn(process(delivered))),
                AppError::from(IbcmdError::Spawn(process(delivered))),
                AppError::ValidationIbcmd(IbcmdError::Spawn(process(delivered))),
                AppError::from(EdtError::Spawn(process(delivered))),
                AppError::PlatformEdt(EdtError::Interactive(
                    InteractiveProcessError::CommandCancelled {
                        command: "export".to_owned(),
                        stdout: String::new(),
                        stderr: String::new(),
                        delivered,
                    },
                )),
                AppError::PlatformEdt(EdtError::SharedSession(EdtSessionError::RunningCancelled {
                    delivered,
                })),
                AppError::from(EdtSessionError::RunningCancelled { delivered })
                    .with_context("syntax"),
                AppError::from(AgentError::Cancelled {
                    command: "load-config".to_owned(),
                    delivered,
                }),
            ];
            for error in cases {
                assert_eq!(error.cancellation(), at, "{error:?}");
            }
        }
        for error in [
            AppError::Cancelled {
                message: "safe point".to_owned(),
                at: CancelledAt::Boundary,
            }
            .with_context("dump"),
            AppError::from(EdtSessionError::QueuedCancelled),
            AppError::from(DownloadError::Cancelled),
            AppError::from(AgentError::NotSent {
                command: "restore-ib".to_owned(),
            }),
        ] {
            assert_eq!(
                error.cancellation(),
                Some(CancelledAt::Boundary),
                "{error:?}"
            );
        }
    }

    /// Истёкший срок — не отмена, и прочий отказ, пришедший при ожидающей отмене, — тоже.
    #[test]
    fn a_timeout_or_an_unrelated_failure_is_not_a_cancellation() {
        for error in [
            AppError::PlatformProcess(ProcessError::TimedOut {
                cmd: "1cv8 DESIGNER".to_owned(),
                timeout_ms: 100,
            }),
            AppError::from(AgentError::TimedOut {
                command: "dump-config".to_owned(),
                timeout_ms: 100,
            }),
            AppError::from(EdtSessionError::RunningTimeout),
            AppError::from(EdtSessionError::QueuedTimeout),
            AppError::PlatformEdt(EdtError::Interactive(
                InteractiveProcessError::CommandTimeout {
                    command: "export".to_owned(),
                    timeout_ms: 100,
                    stdout: String::new(),
                    stderr: String::new(),
                },
            )),
            AppError::from(DownloadError::TimedOut { timeout_ms: 100 }),
            AppError::Runtime("publication failed".to_owned()),
            AppError::from(AgentError::Canceled {
                message: "the agent cancelled the command itself".to_owned(),
            }),
        ] {
            assert_eq!(error.cancellation(), None, "{error:?}");
        }
    }

    /// Нечитаемый ответ агента — неверный вывод инструмента; разобранный отказ агента,
    /// ответ без итога и закрытая без ответа сессия — отказ платформы.
    #[test]
    fn an_unreadable_agent_reply_is_invalid_output_and_an_agent_refusal_is_a_platform_failure() {
        use crate::platform::agent::AgentErrorType;
        let invalid = AppError::from(AgentError::InvalidReply {
            restored: false,
            detail: "expected value".to_owned(),
            head: "Успешно".to_owned(),
        });
        assert!(matches!(invalid, AppError::InvalidOutput(_)), "{invalid:?}");
        for error in [
            AgentError::Command {
                error_type: AgentErrorType::InfoBaseNotFound,
                message: String::new(),
            },
            AgentError::NoTerminalMessage { count: 1 },
            AgentError::SessionClosed {
                endpoint: "127.0.0.1:1543".to_owned(),
                stderr: String::new(),
            },
        ] {
            let mapped = AppError::from(error);
            assert!(matches!(mapped, AppError::Platform(_)), "{mapped:?}");
        }
    }
}
