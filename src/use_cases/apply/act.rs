//! Акт применения: основная конфигурация (или расширение) становится конфигурацией базы
//! данных. Владелец один на все пути, которые его делают, — `push` (Конфигуратор, `ibcmd`,
//! агент), расширение-инструмент и команда `apply`: точка безопасности перед ним, класс
//! прерывания `CriticalNonAbortable`, учёт отложенной отмены и проверка итога
//! (`INV.CLI.APPLY-IS-A-SEPARATE-STEP`, `INV.USE-CASES.A-DATABASE-WRITE-IS-A-CRITICAL-PHASE`).
//!
//! Вне владельца остаются два применения, и это решение, а не недосмотр:
//!
//! - `upload` (`load_artifact.rs`) применяет пакет в своей грамматике шагов
//!   `ExecutionOutcome`: его точка безопасности (`SafePointCancel`), признак
//!   `update_db_cfg_ran` и текст шага — часть формы `upload`, и перевод их на этого
//!   владельца поменял бы форму ответа, а не только код;
//! - `infobase create` (`init_project.rs`) собирает новую базу: у `ibcmd` загрузка и
//!   применение — одна команда `infobase create --import --apply`, у Конфигуратора база ещё
//!   ничья, и отложенной отмене там нечего защищать — сеансов нет.
//!
//! Политику чужих сеансов (`push`/`apply --sessions`, #211) владелец берёт из контекста
//! команды ([`super::sessions`]), и все пути получают её разом: отказ, при котором базу держат,
//! становится `infobase_sessions` или `infobase_designer_busy`, а `--sessions force` у сервера
//! повторяет применение с ключом завершения сеансов исполнителя — только когда признак говорит,
//! что держат сеансы. Отказ по другой причине возвращается как есть, и сеансы никто не трогает.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::sessions::{self, SessionsPolicy};
use crate::config::model::AppConfig;
use crate::domain::capability::TargetKind;
use crate::domain::progress::ProgressPhase;
use crate::domain::sessions::{SessionEntry, SessionsOutcome};
use crate::platform::agent::{AgentError, AgentErrorType, WaitPolicy};
use crate::platform::designer::DesignerDsl;
use crate::platform::process::ProcessRunner;
use crate::platform::session_list::SessionTerminate;
use crate::support::error::AppError;
use crate::use_cases::agent_session::{
    argument, critical_failure, run_critical_typed, AgentHandle,
};
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;
use crate::use_cases::ibcmd_diagnostics::ensure_succeeded;
use crate::use_cases::interruption::{self, Deferrals};
use crate::use_cases::progress::StageAttempts;

/// Чем применяется: процесс платформы или команда в открытой сессии агента. Процессы
/// владелец строит сам — с классом прерывания критической фазы.
pub(crate) enum Applier<'a> {
    /// `1cv8 DESIGNER /UpdateDBCfg [-Extension X] -Dynamic-`; журнал платформы — `log_file`.
    Designer {
        binary: &'a Path,
        runner: &'a dyn ProcessRunner,
        log_file: PathBuf,
    },
    /// `ibcmd config apply [--extension X] --force --dynamic=disable`.
    Ibcmd {
        binary: &'a Path,
        runner: &'a dyn ProcessRunner,
    },
    /// `config update-db-cfg [--extension=X] --dynamic-disable` в сессии агента.
    Agent {
        handle: &'a mut AgentHandle,
        wait: &'a WaitPolicy,
    },
}

/// Род того, что применяется.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubjectKind {
    SourceSet,
    /// Расширение-инструмент клиентского MCP.
    ToolExtension,
}

impl SubjectKind {
    /// Имя рода в текстах отказа.
    const fn as_str(self) -> &'static str {
        match self {
            Self::SourceSet => "source-set",
            Self::ToolExtension => "tool extension",
        }
    }
}

/// Что применяется: набор исходников или расширение-инструмент.
pub(crate) struct Subject<'a> {
    pub(crate) kind: SubjectKind,
    pub(crate) name: &'a str,
    /// Имя расширения; `None` — основная конфигурация.
    pub(crate) extension: Option<&'a str>,
    /// Метка строки живой ленты.
    pub(crate) timeline: &'a str,
}

/// Применяет основную конфигурацию предмета к конфигурации базы данных. Отмена, замеченная
/// до запуска, останавливает здесь — до записи в базу; начатое применение доходит до конца,
/// а отмена, которую оно отложило, попадает в `deferrals` раньше проверки итога.
///
/// При force освобождаем выбранную ИБ перед применением. Без него только объясняем отказ.
pub(crate) fn apply(
    context: &ExecutionContext,
    config: &AppConfig,
    applier: Applier<'_>,
    subject: &Subject<'_>,
    deferrals: &mut Deferrals,
) -> Result<(), AppError> {
    let server_sessions =
        || crate::use_cases::managed_stand::awake_server_sessions(context, config);
    let mut update = |applier, code: Option<&str>| {
        apply_with(
            context,
            config,
            applier,
            subject,
            deferrals,
            &server_sessions,
            code,
        )
    };
    if let SessionsPolicy::Force { message } = context.sessions().policy() {
        let administered = match config.target_kind() {
            TargetKind::Cluster => true,
            TargetKind::Standalone => config
                .infobase
                .standalone
                .as_ref()
                .is_some_and(|s| s.managed.is_some() || s.gate.is_some()),
            TargetKind::File => false,
        };
        if administered {
            before_apply(context, subject, &applier)?;
            return crate::use_cases::sessions::with_update_sessions(
                context,
                config,
                message,
                |code| update(applier, code),
            );
        }
    }
    update(applier, None)
}

fn before_apply(
    context: &ExecutionContext,
    subject: &Subject<'_>,
    applier: &Applier<'_>,
) -> Result<(), AppError> {
    let verb = match applier {
        Applier::Ibcmd { .. } => "ibcmd apply",
        Applier::Designer { .. } | Applier::Agent { .. } => "update_db_cfg",
    };
    let step = format!("{verb} for {} '{}'", subject.kind.as_str(), subject.name);
    interruption::interruption_before_safe_point(context, step).map_or(Ok(()), Err)
}

fn apply_with(
    context: &ExecutionContext,
    config: &AppConfig,
    mut applier: Applier<'_>,
    subject: &Subject<'_>,
    deferrals: &mut Deferrals,
    server_sessions: &dyn Fn() -> Option<Vec<SessionEntry>>,
    code: Option<&str>,
) -> Result<(), AppError> {
    before_apply(context, subject, &applier)?;
    let gate = context.sessions();
    let attempts = StageAttempts::new();
    if let SessionsPolicy::Force { message } = gate.policy() {
        if config.target_kind() == TargetKind::File {
            let agent = matches!(applier, Applier::Agent { .. });
            let http = config.infobase.web.is_some()
                && match &applier {
                    Applier::Designer { binary, .. } => supports_http_force(binary),
                    Applier::Agent { handle, .. } => handle
                        .platform_version
                        .as_ref()
                        .is_some_and(|v| (v.major, v.minor, v.patch) >= (8, 5, 4)),
                    Applier::Ibcmd { .. } => false,
                };
            return apply_file(context, config, message, agent, http, |key, policy| {
                before_apply(context, subject, &applier).map_err(Refused::from)?;
                run(
                    context,
                    config,
                    &mut applier,
                    subject,
                    deferrals,
                    policy,
                    &attempts,
                    Some(key),
                )
            });
        }
    }
    // У автономного сервера с одним прямым шлюзом нет списка сеансов и команд по UUID.
    let direct = config
        .infobase
        .standalone
        .as_ref()
        .is_some_and(|s| s.managed.is_none() && s.gate.is_none());
    let policy = match gate.policy() {
        SessionsPolicy::Force { message } if direct => SessionTerminate::Force { message },
        _ => SessionTerminate::Keep,
    };
    let result = run(
        context,
        config,
        &mut applier,
        subject,
        deferrals,
        policy,
        &attempts,
        code,
    );
    if matches!(policy, SessionTerminate::Force { .. }) {
        gate.note(SessionsOutcome {
            terminated: None,
            lock: sessions::session_lock(config),
            message_delivered: false,
            managed_ras: false,
        });
    }
    result.map_err(|r| {
        if r.error.file_access_was_refused() || r.error.cancellation().is_some() {
            return r.error;
        }
        // Прямой доступ ibcmd к БД обходит сервер и его сеансы.
        let listed = || {
            if matches!(applier, Applier::Ibcmd { .. }) {
                None
            } else {
                server_sessions()
            }
        };
        let holder = sessions::holder(config, r.executor, &r.evidence(), &listed);
        if holder.is_none()
            && sessions::restart_heals(config)
            && gate
                .outcome()
                .and_then(|o| o.terminated)
                .is_some_and(|list| !list.is_empty())
        {
            return sessions::restart_refusal(r.error);
        }
        refuse(gate, config, holder, r.error)
    })
}

fn apply_file(
    context: &ExecutionContext,
    config: &AppConfig,
    message: &str,
    agent: bool,
    http_force: bool,
    mut perform: impl FnMut(&str, SessionTerminate<'_>) -> Result<(), Refused>,
) -> Result<(), AppError> {
    use crate::domain::sessions::{SessionLock, SessionLockState};
    use crate::platform::file_base_hold as file;
    let base = config
        .v8_connection()
        .file_infobase_dir(&config.base_path)
        .ok_or_else(|| AppError::Validation("file infobase directory required".into()))?;
    let gate = context.sessions();
    let mut held = None;
    let mut applied = false;
    let result = file::with_session_lock(&base, message, |code| {
        let occupied = || file::sessions_hold(&base).is_ok_and(file::Hold::is_held);
        let mut attempt =
            |policy, unknown, held: &mut Option<sessions::Holder>| match perform(code, policy) {
                Ok(()) => {
                    applied = true;
                    *held = None;
                    gate.note(SessionsOutcome {
                        lock: SessionLock {
                            state: SessionLockState::Own,
                            message: Some(message.to_owned()),
                        },
                        terminated: if unknown { None } else { Some(vec![]) },
                        message_delivered: false,
                        managed_ras: false,
                    });
                    Ok(())
                }
                Err(r) => {
                    *held = sessions::holder(config, r.executor, &r.evidence(), &|| None);
                    Err(r.error)
                }
            };
        // An attached agent itself holds the file. Only its refusal proves contention.
        if agent || !occupied() || file::designer_hold(&base).is_ok_and(file::Hold::is_held) {
            let first = attempt(SessionTerminate::Keep, false, &mut held);
            if !agent
                || !matches!(held, Some(sessions::Holder::Sessions(_)))
                || first
                    .as_ref()
                    .is_err_and(|e| e.cancellation().is_some() || e.file_access_was_refused())
            {
                return first;
            }
        }
        for _ in 0..60 {
            if let Some(error) =
                interruption::interruption_before_safe_point(context, "waiting for file sessions")
            {
                return Err(error);
            }
            if !occupied() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let force = http_force && occupied();
        let policy = if force {
            SessionTerminate::Force { message }
        } else {
            SessionTerminate::Keep
        };
        let result = attempt(policy, force, &mut held);
        if result
            .as_ref()
            .is_err_and(|e| e.cancellation().is_none() && !e.file_access_was_refused())
            && config.infobase.web.as_ref().is_some_and(|w| w.managed)
            && occupied()
            && matches!(held, Some(sessions::Holder::Sessions(_)))
        {
            return crate::use_cases::managed_stand::while_web_stopped(
                context,
                config,
                result,
                || attempt(SessionTerminate::Keep, true, &mut held),
            );
        }
        result
    });
    if applied {
        if let Err(error) = result {
            return gate.after_cleanup(Ok(()), error.to_string());
        }
    }
    result.map_err(|e| {
        if e.cancellation().is_some() || e.file_access_was_refused() {
            e
        } else {
            refuse(gate, config, held, e)
        }
    })
}

fn supports_http_force(binary: &Path) -> bool {
    use crate::platform::locator::{platform_version_of, UtilityType};
    platform_version_of(UtilityType::V8, binary)
        .is_some_and(|v| (v.major, v.minor, v.patch) >= (8, 5, 4))
}

/// Отказ, при котором базу держат, — отказ «базу держат»; иначе — отказ исполнителя как есть.
fn refuse(
    gate: &sessions::SessionsGate,
    config: &AppConfig,
    holder: Option<sessions::Holder>,
    error: AppError,
) -> AppError {
    match holder {
        Some(holder) => sessions::refusal(gate, config, holder, &error),
        None => error,
    }
}

/// Отказ одного запуска исполнителя и то, что из него берёт политика сеансов.
struct Refused {
    error: AppError,
    executor: sessions::Executor,
    /// Текст отказа: `/Out` Конфигуратора, `message` агента. Источник списка, а не признак.
    text: Option<String>,
    /// `error-type` агента.
    agent_error: Option<AgentErrorType>,
    /// Агент ответил вопросом, и раннер ответил «Отмена».
    agent_asked: bool,
}

impl Refused {
    fn process(error: AppError, text: Option<String>) -> Self {
        Self {
            error,
            executor: sessions::Executor::Process,
            text,
            agent_error: None,
            agent_asked: false,
        }
    }

    fn evidence(&self) -> sessions::Evidence<'_> {
        sessions::Evidence {
            text: self.text.as_deref(),
            agent_error: self.agent_error.as_ref(),
            agent_asked: self.agent_asked,
        }
    }
}

impl From<AppError> for Refused {
    fn from(error: AppError) -> Self {
        Self::process(error, None)
    }
}

/// Один запуск исполнителя с данным ключом сеансов.
#[allow(clippy::too_many_arguments)]
fn run(
    context: &ExecutionContext,
    config: &AppConfig,
    applier: &mut Applier<'_>,
    subject: &Subject<'_>,
    deferrals: &mut Deferrals,
    sessions: SessionTerminate<'_>,
    attempts: &StageAttempts,
    code: Option<&str>,
) -> Result<(), Refused> {
    let executor = match applier {
        Applier::Designer { .. } => "Конфигуратор",
        Applier::Ibcmd { .. } => "ibcmd",
        Applier::Agent { .. } => "агент",
    };
    let detail = match subject.kind {
        SubjectKind::ToolExtension => {
            format!("[{executor}] Применение расширения {}", subject.name)
        }
        SubjectKind::SourceSet => format!("[{executor}] Применение изменений"),
    };
    // Каждое повторное применение начинает свою нативную шкалу.
    attempts.log(
        ProgressPhase::UpdateDb,
        subject.timeline,
        &format!("{}:", subject.timeline),
        &detail,
    );
    match applier {
        Applier::Designer {
            binary,
            runner,
            log_file,
        } => {
            let result = DesignerDsl::new(
                binary.to_path_buf(),
                config.v8_connection().for_update(code),
                *runner,
                Some(log_file.clone()),
                context.process_policy(InterruptionSafetyClass::CriticalNonAbortable, None),
            )
            .update_db_cfg(subject.extension, sessions)
            .map_err(AppError::from)?;
            deferrals.note_result("update_db_cfg", &result);
            ensure_succeeded(
                "update_db_cfg",
                subject.kind.as_str(),
                subject.name,
                &result,
            )
            .map_err(|error| Refused::process(error, result.platform_log.clone()))
        }
        Applier::Ibcmd { binary, runner } => {
            let result = build_ibcmd_dsl(
                context,
                config,
                binary,
                *runner,
                InterruptionSafetyClass::CriticalNonAbortable,
            )?
            .config_apply(subject.extension, sessions)
            .map_err(AppError::from)?;
            deferrals.note_result("apply", &result);
            ensure_succeeded("apply", subject.kind.as_str(), subject.name, &result)
                .map_err(Refused::from)
        }
        Applier::Agent { handle, wait } => {
            let command = agent_update_command(subject.extension, sessions);
            let error = match run_critical_typed(handle, "update_db_cfg", &command, wait, deferrals)
            {
                Ok(_) => return Ok(()),
                Err(error) => error,
            };
            let (text, agent_error, agent_asked) = match &error {
                AgentError::Command {
                    error_type,
                    message,
                } => (Some(message.clone()), Some(error_type.clone()), false),
                AgentError::Question { message } => (Some(message.clone()), None, true),
                _ => (None, None, false),
            };
            if agent_asked {
                // Агент ждёт ответа на «Отмена»/«Повторить»: без него следующая строка сессии
                // ушла бы ответом. «Отмена» (`1`) возвращает сессию к командам (замер #211).
                let _ = handle.run("1", wait);
            }
            Err(Refused {
                error: critical_failure("update_db_cfg", error),
                executor: sessions::Executor::Agent,
                text,
                agent_error,
                agent_asked,
            })
        }
    }
}

/// `config update-db-cfg [--extension=X] --dynamic-disable [--session-terminate=force]`.
/// Динамическое обновление запрещено всегда, как у Конфигуратора (`-Dynamic-`) и `ibcmd`
/// (`--dynamic=disable`): без ключа платформа его разрешает
/// (`INV.USE-CASES.A-DB-UPDATE-NEVER-GOES-DYNAMIC`).
fn agent_update_command(extension: Option<&str>, sessions: SessionTerminate<'_>) -> String {
    let mut command = String::from("config update-db-cfg");
    if let Some(extension) = extension {
        // Запись в `String` не отказывает.
        let _ = write!(command, " --extension={}", argument(extension));
    }
    command.push_str(" --dynamic-disable");
    if let SessionTerminate::Force { .. } = sessions {
        command.push_str(" --session-terminate=force");
    }
    command
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use tempfile::tempdir;

    use super::{agent_update_command, apply, apply_with, Applier, Subject, SubjectKind};
    use crate::config::model::{AppConfig, InfobaseConfig, SourceFormat, TestsConfig, ToolsConfig};
    use crate::domain::next_step::NextStep;
    use crate::domain::sessions::{SessionEntry, SessionLockState, SessionsEvidence};
    use crate::platform::process::{
        ProcessError, ProcessExecutionPolicy, ProcessInterruptionSafety, ProcessRequest,
        ProcessResult, ProcessRunner, SpawnResult, WorkGiven,
    };
    use crate::platform::session_list::tests::MEASURED_LIST_RU;
    use crate::platform::session_list::SessionTerminate;
    use crate::use_cases::apply::sessions::{SessionsGate, SessionsPolicy};
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use crate::use_cases::interruption::collecting_deferrals;

    #[derive(Default)]
    struct Recorder {
        calls: Mutex<Vec<(Vec<String>, ProcessInterruptionSafety)>>,
    }

    impl ProcessRunner for Recorder {
        fn run_with_policy(
            &self,
            request: &ProcessRequest,
            policy: &ProcessExecutionPolicy,
        ) -> Result<ProcessResult, ProcessError> {
            policy.mark_started_for_test();
            self.calls
                .lock()
                .expect("calls")
                .push((request.args.clone(), policy.safety));
            Ok(ProcessResult {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
                interruption: None,
            })
        }

        fn spawn(
            &self,
            _request: &ProcessRequest,
            _work: &WorkGiven,
        ) -> Result<SpawnResult, ProcessError> {
            unreachable!("an apply runs to its end")
        }
    }

    fn config(dir: &Path) -> AppConfig {
        AppConfig {
            local_path: dir.join("base").join(".local"),
            base_path: dir.join("base"),
            work_path: dir.join("work"),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: Vec::new(),
            tools: ToolsConfig::default(),
            tests: TestsConfig::default(),
        }
    }

    /// Применение через `ibcmd` держит каталог данных проекта — параллельный запуск в другом
    /// проекте не упрётся в его блокировку (`rc=254`) — и остаётся критической фазой: общий
    /// каталог не снимает класс прерывания записи в базу.
    #[test]
    fn an_ibcmd_apply_holds_the_data_directory_of_the_project_as_a_critical_phase() {
        let dir = tempdir().expect("tempdir");
        let config = config(dir.path());
        let runner = Recorder::default();

        collecting_deferrals(|deferrals| {
            apply(
                &ExecutionContext::cli(CommandName::Apply),
                &config,
                Applier::Ibcmd {
                    binary: &PathBuf::from("/tmp/fake-ibcmd"),
                    runner: &runner,
                },
                &Subject {
                    kind: SubjectKind::SourceSet,
                    name: "main",
                    extension: None,
                    timeline: "main",
                },
                deferrals,
            )
        })
        .expect("applied");

        let calls = runner.calls.lock().expect("calls");
        let [(args, safety)] = calls.as_slice() else {
            panic!("one call expected: {calls:?}");
        };
        let data = config.work_path.join("ibcmd-data");
        assert!(data.is_dir(), "{}", data.display());
        assert_eq!(
            args[..3],
            [
                "infobase".to_owned(),
                "--data".to_owned(),
                data.display().to_string()
            ],
            "{args:?}"
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "config" && pair[1] == "apply"),
            "{args:?}"
        );
        assert_eq!(*safety, ProcessInterruptionSafety::CriticalNonAbortable);
    }

    /// Агент обновляет конфигурацию базы данных только с запретом динамического обновления —
    /// у основной конфигурации и у расширения (`INV.USE-CASES.A-DB-UPDATE-NEVER-GOES-DYNAMIC`).
    #[test]
    fn an_agent_update_always_forbids_dynamic_update() {
        assert_eq!(
            agent_update_command(None, SessionTerminate::Keep),
            "config update-db-cfg --dynamic-disable"
        );
        assert_eq!(
            agent_update_command(Some("ext"), SessionTerminate::Keep),
            "config update-db-cfg --extension=ext --dynamic-disable"
        );
        assert_eq!(
            agent_update_command(None, SessionTerminate::Force { message: "m" }),
            "config update-db-cfg --dynamic-disable --session-terminate=force"
        );
    }

    /// Поддельный Конфигуратор: ответы по очереди — код выхода и текст `/Out`.
    struct Scripted {
        answers: Mutex<Vec<(i32, &'static str)>>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl Scripted {
        fn new(answers: Vec<(i32, &'static str)>) -> Self {
            Self {
                answers: Mutex::new(answers),
                calls: Mutex::default(),
            }
        }

        fn calls(&self) -> Vec<Vec<String>> {
            self.calls.lock().expect("calls").clone()
        }
    }

    impl ProcessRunner for Scripted {
        fn run_with_policy(
            &self,
            request: &ProcessRequest,
            policy: &ProcessExecutionPolicy,
        ) -> Result<ProcessResult, ProcessError> {
            policy.mark_started_for_test();
            self.calls.lock().expect("calls").push(request.args.clone());
            let (exit_code, out) = self.answers.lock().expect("answers").remove(0);
            if let Some(at) = request.args.iter().position(|arg| arg == "/Out") {
                std::fs::write(&request.args[at + 1], out).expect("/Out");
            }
            Ok(ProcessResult {
                exit_code,
                stdout: String::new(),
                stderr: String::new(),
                interruption: None,
            })
        }

        fn spawn(
            &self,
            _request: &ProcessRequest,
            _work: &WorkGiven,
        ) -> Result<SpawnResult, ProcessError> {
            unreachable!("an apply runs to its end")
        }
    }

    fn server_config(dir: &Path) -> AppConfig {
        AppConfig {
            infobase: InfobaseConfig::file("Srvr=host;Ref=ib"),
            ..config(dir)
        }
    }

    fn designer_apply(
        context: &ExecutionContext,
        config: &AppConfig,
        runner: &Scripted,
        dir: &Path,
    ) -> Result<(), crate::support::error::AppError> {
        designer_apply_seeing(context, config, runner, dir, None)
    }

    /// Применение Конфигуратором, когда `rac` кластера раннера называет эти неспящие сеансы.
    fn designer_apply_seeing(
        context: &ExecutionContext,
        config: &AppConfig,
        runner: &Scripted,
        dir: &Path,
        awake: Option<Vec<SessionEntry>>,
    ) -> Result<(), crate::support::error::AppError> {
        std::fs::create_dir_all(dir.join("logs")).expect("logs");
        collecting_deferrals(|deferrals| {
            apply_with(
                context,
                config,
                Applier::Designer {
                    binary: Path::new("1cv8"),
                    runner,
                    log_file: dir.join("logs").join("update.log"),
                },
                &Subject {
                    kind: SubjectKind::SourceSet,
                    name: "main",
                    extension: None,
                    timeline: "main",
                },
                deferrals,
                &|| awake.clone(),
                None,
            )
        })
        .map(|_| ())
    }

    /// Неспящий сеанс тонкого клиента, как его называет `rac session list` (замер #613).
    fn rac_session() -> SessionEntry {
        SessionEntry {
            computer: "w11p-igor".to_owned(),
            application: Some(crate::domain::sessions::ApplicationCode::ThinClient),
            application_title: "1CV8C".to_owned(),
            started: "2026-11-11T13:00:40".to_owned(),
            user: Some("DefUser".to_owned()),
            id: Some("a6c102fc-0000-0000-0000-000000000000".to_owned()),
            number: None,
            from_this_machine: false,
            excluded: false,
        }
    }

    /// Текст `/Out` пакетного Конфигуратора, которому мешало не то, что держат сеансы.
    const OTHER_FAILURE: &str = "Расширение конфигурации не найдено.";

    fn forced(command: &str) -> ExecutionContext {
        ExecutionContext::cli(CommandName::Apply).with_sessions(SessionsGate::new(
            SessionsPolicy::Force {
                message: "bye".to_owned(),
            },
            NextStep::command(command),
        ))
    }

    #[test]
    fn a_direct_standalone_uses_the_native_termination_key_once() {
        let dir = tempdir().expect("tempdir");
        let mut config = server_config(dir.path());
        config.infobase.standalone = Some(crate::config::model::StandaloneConfig {
            managed: None,
            gate: None,
            host_fingerprint: None,
            exchange: None,
        });
        let runner = Scripted::new(vec![
            (0, "29579ceccaf9ef9b04b0e500bc90ab1aec7370ab"),
            (0, ""),
        ]);
        let context = forced("apply");
        designer_apply(&context, &config, &runner, dir.path()).expect("applied");
        let calls = runner.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].iter().any(|arg| arg == "/GetConfigGenerationID"));
        assert!(calls[1].ends_with(&["-SessionTerminate".to_owned(), "force".to_owned()]));
        assert!(context
            .sessions()
            .outcome()
            .expect("outcome")
            .terminated
            .is_none());
    }

    #[test]
    fn http_termination_requires_platform_8_5_4() {
        assert!(!super::supports_http_force(Path::new(
            "8.5.1.1529/bin/1cv8"
        )));
        assert!(super::supports_http_force(Path::new("8.5.4.2028/bin/1cv8")));
        assert!(!super::supports_http_force(Path::new("1cv8")));
    }

    /// Кластер раннера без улики исполнителя: Конфигуратор отказал общим кодом, а `rac` называет
    /// неспящий сеанс — отказ `infobase_sessions` с этим списком, `terminable: true` и `next` с
    /// `--sessions force`; второго запуска без `force` нет.
    #[test]
    fn a_cluster_refusal_without_executor_evidence_names_the_awake_rac_sessions() {
        let dir = tempdir().expect("tempdir");
        let config = server_config(dir.path());
        let runner = Scripted::new(vec![(1, MEASURED_LIST_RU)]);
        let context = ExecutionContext::cli(CommandName::Apply).with_sessions(SessionsGate::new(
            SessionsPolicy::Disable,
            NextStep::command("apply"),
        ));

        let error = designer_apply_seeing(
            &context,
            &config,
            &runner,
            dir.path(),
            Some(vec![rac_session()]),
        )
        .expect_err("refused");

        assert_eq!(runner.calls().len(), 1);
        let refusal = crate::use_cases::result::UseCaseError::from(error);
        assert_eq!(
            refusal.kind(),
            crate::use_cases::result::UseCaseErrorKind::InfobaseSessions
        );
        let sessions = refusal.sessions().expect("sessions");
        assert_eq!(sessions.list, Some(vec![rac_session()]));
        assert!(sessions.terminable);
        assert_eq!(sessions.lock.state, SessionLockState::Unknown);
        let next = refusal.next().expect("next");
        assert_eq!(
            next.keys.get("--sessions").map(String::as_str),
            Some("force")
        );
        assert!(context.sessions().outcome().is_none());
    }

    /// `--sessions force` после отказа не из-за сеансов — улики нет ни у исполнителя, ни у
    /// `rac`: применение не повторяется, ключ завершения платформе не отдаётся, исхода
    /// `sessions` нет, и отказ доходит до команды как есть.
    #[test]
    fn a_forced_apply_refused_for_another_reason_neither_repeats_nor_terminates() {
        let dir = tempdir().expect("tempdir");
        let config = server_config(dir.path());
        let runner = Scripted::new(vec![(1, OTHER_FAILURE)]);
        let context = forced("apply");

        let error = designer_apply_seeing(&context, &config, &runner, dir.path(), None)
            .expect_err("refused");

        let calls = runner.calls();
        assert_eq!(calls.len(), 1, "no second run: {calls:?}");
        assert!(!calls[0].iter().any(|arg| arg == "-SessionTerminate"));
        assert!(
            matches!(error, crate::support::error::AppError::Platform(_)),
            "{error:?}"
        );
        assert!(context.sessions().outcome().is_none(), "nothing terminated");
    }

    /// Признак из списка сервера: `evidence: server_list`, а отказ исполнителя — отдельным полем
    /// `executor_error`; у улики исполнителя — `evidence: executor` без него.
    #[test]
    fn a_refusal_names_where_its_evidence_came_from() {
        let dir = tempdir().expect("tempdir");
        let config = server_config(dir.path());
        let plain = || {
            ExecutionContext::cli(CommandName::Apply).with_sessions(SessionsGate::new(
                SessionsPolicy::Disable,
                NextStep::command("apply"),
            ))
        };
        let runner = Scripted::new(vec![(1, OTHER_FAILURE)]);
        let error = designer_apply_seeing(
            &plain(),
            &config,
            &runner,
            dir.path(),
            Some(vec![rac_session()]),
        )
        .expect_err("refused");
        let refusal = crate::use_cases::result::UseCaseError::from(error);
        let sessions = refusal.sessions().expect("sessions");
        assert_eq!(sessions.evidence, SessionsEvidence::ServerList);
        let executor_error = sessions.executor_error.as_deref().expect("executor_error");
        assert!(executor_error.contains("update_db_cfg"), "{executor_error}");

        let held = crate::use_cases::apply::sessions::refusal(
            &SessionsGate::default(),
            &config,
            crate::use_cases::apply::sessions::Holder::Sessions(None),
            &crate::support::error::AppError::InvalidOutput("exclusive".to_owned()),
        );
        let held = crate::use_cases::result::UseCaseError::from(held);
        let sessions = held.sessions().expect("sessions");
        assert_eq!(sessions.evidence, SessionsEvidence::Executor);
        assert_eq!(sessions.executor_error, None);
    }

    /// Свой `ibsrv` над файловой базой: сеансы завершены ключом, а повтор отказал — отказ с
    /// выходом `standalone restart` (замер #613 на 8.5.4.2028), а исход называет завершённые.
    #[test]
    fn a_failed_retry_on_the_runners_file_ibsrv_names_its_restart() {
        let dir = tempdir().expect("tempdir");
        let mut config = server_config(dir.path());
        config.infobase.standalone = Some(crate::config::model::StandaloneConfig {
            managed: Some(crate::config::model::ManagedServerConfig {
                name: None,
                db_path: Some(dir.path().join("fib")),
            }),
            gate: None,
            host_fingerprint: None,
            exchange: None,
        });
        let runner = Scripted::new(vec![(1, "")]);
        let context = forced("apply");
        context
            .sessions()
            .note(crate::domain::sessions::SessionsOutcome {
                terminated: Some(vec![rac_session()]),
                lock: crate::domain::sessions::SessionLock::unknown(),
                message_delivered: true,
                managed_ras: false,
            });
        let error = designer_apply(&context, &config, &runner, dir.path()).expect_err("refused");
        assert_eq!(runner.calls().len(), 1);
        let refusal = crate::use_cases::result::UseCaseError::from(error);
        assert_eq!(
            refusal.next().map(|next| next.command.as_str()),
            Some("standalone restart")
        );
        let outcome = context.sessions().outcome().expect("outcome");
        assert_eq!(outcome.terminated, Some(vec![rac_session()]));
    }

    /// `ibcmd` с прямым доступом к БД сеансов сервера не видит (замер #613): его отказ при живых
    /// сеансах в списке сервера — отказ `ibcmd` как есть, без второго запуска с ключом и без
    /// исхода `sessions`.
    #[test]
    fn an_ibcmd_refusal_is_never_blamed_on_the_sessions_of_the_server() {
        let dir = tempdir().expect("tempdir");
        let config = server_config(dir.path());
        let runner = Scripted::new(vec![(1, ""), (0, "")]);
        let context = forced("apply");

        let error = collecting_deferrals(|deferrals| {
            apply_with(
                &context,
                &config,
                Applier::Ibcmd {
                    binary: &PathBuf::from("/tmp/fake-ibcmd"),
                    runner: &runner,
                },
                &Subject {
                    kind: SubjectKind::SourceSet,
                    name: "main",
                    extension: None,
                    timeline: "main",
                },
                deferrals,
                &|| Some(vec![rac_session()]),
                None,
            )
        })
        .expect_err("refused");

        let calls = runner.calls();
        assert!(calls.len() <= 1, "no second run: {calls:?}");
        assert!(!calls
            .iter()
            .flatten()
            .any(|arg| arg == "--session-terminate=force"));
        let refusal = crate::use_cases::result::UseCaseError::from(error);
        assert_ne!(
            refusal.kind(),
            crate::use_cases::result::UseCaseErrorKind::InfobaseSessions
        );
        assert!(context.sessions().outcome().is_none());
    }

    /// Без `force` отказ сервера у Конфигуратора без улики `rac` признака «держат сеансы» не
    /// несёт: решать по тексту нельзя, и отказ доходит до команды как отказ платформы, без
    /// второго запуска.
    #[test]
    fn a_server_apply_without_force_keeps_the_platform_refusal() {
        let dir = tempdir().expect("tempdir");
        let config = server_config(dir.path());
        let runner = Scripted::new(vec![(1, MEASURED_LIST_RU)]);

        let error = designer_apply(
            &ExecutionContext::cli(CommandName::Apply),
            &config,
            &runner,
            dir.path(),
        )
        .expect_err("refused");

        assert_eq!(runner.calls().len(), 1);
        assert!(
            matches!(error, crate::support::error::AppError::Platform(_)),
            "{error:?}"
        );
    }

    /// Применение, которому никто не мешал, с `force` называет пустой список завершённых.
    #[test]
    fn a_forced_apply_nobody_held_terminates_nothing() {
        let dir = tempdir().expect("tempdir");
        let mut config = config(dir.path());
        config.infobase = InfobaseConfig::file(format!("File={}", dir.path().display()));
        for local in [None, Some("local-code")] {
            config.infobase.unlock_code = local.map(str::to_owned);
            let runner = Scripted::new(vec![(0, "")]);
            let context = forced("push");

            designer_apply(&context, &config, &runner, dir.path()).expect("applied");

            let calls = runner.calls();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].iter().filter(|arg| *arg == "/UC").count(), 1);
            assert!(!calls[0].iter().any(|arg| arg == "local-code"));
            assert!(!dir.path().join("1Cv8.cdn").exists());
            let outcome = context.sessions().outcome().expect("outcome");
            assert_eq!(outcome.terminated, Some(Vec::new()));
        }
    }

    /// Файловую базу держит сеанс (файл открыт, как его держит клиент на Windows): отказ
    /// `infobase_sessions` со списком из `/Out`, `terminable: false`, и `force` ключа
    /// платформе не передаёт — у файловой базы он сеанс не завершает (замер #211).
    #[cfg(windows)]
    #[test]
    fn a_file_base_held_by_a_session_is_refused_with_its_list_even_with_force() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("ib");
        std::fs::create_dir_all(&base).expect("base");
        std::fs::write(base.join("1Cv8.1CD"), b"db").expect("db");
        let config = AppConfig {
            infobase: InfobaseConfig::file(format!("File={}", base.display())),
            ..config(dir.path())
        };
        let _client = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(base.join("1Cv8.1CD"))
            .expect("client handle");

        let plain = ExecutionContext::cli(CommandName::Apply).with_sessions(SessionsGate::new(
            SessionsPolicy::Disable,
            NextStep::command("apply"),
        ));
        for context in [plain, forced("apply")] {
            let runner = Scripted::new(vec![(1, MEASURED_LIST_RU)]);
            let error =
                designer_apply(&context, &config, &runner, dir.path()).expect_err("refused");

            assert_eq!(runner.calls().len(), 1, "no second run with the key");
            let refusal = crate::use_cases::result::UseCaseError::from(error);
            assert_eq!(
                refusal.kind(),
                crate::use_cases::result::UseCaseErrorKind::InfobaseSessions
            );
            let sessions = refusal.sessions().expect("sessions");
            assert!(!sessions.terminable);
            if matches!(context.sessions().policy(), SessionsPolicy::Disable) {
                assert_eq!(sessions.list.as_ref().map(Vec::len), Some(2));
            } else {
                assert!(!base.join("1Cv8.cdn").exists());
                assert!(runner.calls()[0].iter().any(|arg| arg == "/UC"));
            }
            assert_eq!(sessions.lock.state, SessionLockState::None);
            let next = refusal.next().expect("next");
            assert_eq!(next.command, "apply");
            assert!(
                next.keys.is_empty(),
                "a file base offers no force: {next:?}"
            );
        }
    }

    /// Файловую базу держит Конфигуратор: отдельный отказ без списка и без `force`.
    #[cfg(windows)]
    #[test]
    fn a_file_base_open_in_the_designer_is_refused_as_designer_busy() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("ib");
        std::fs::create_dir_all(&base).expect("base");
        std::fs::write(base.join("1Cv8.1CD"), b"db").expect("db");
        std::fs::write(base.join("1Cv8.cgr"), b"cgr").expect("cgr");
        let config = AppConfig {
            infobase: InfobaseConfig::file(format!("File={}", base.display())),
            ..config(dir.path())
        };
        let _designer = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(base.join("1Cv8.cgr"))
            .expect("designer handle");
        let runner = Scripted::new(vec![(
            1,
            "Ошибка блокировки информационной базы для конфигурирования.",
        )]);

        let error = designer_apply(
            &ExecutionContext::cli(CommandName::Apply).with_sessions(SessionsGate::new(
                SessionsPolicy::Disable,
                NextStep::command("apply"),
            )),
            &config,
            &runner,
            dir.path(),
        )
        .expect_err("refused");

        let refusal = crate::use_cases::result::UseCaseError::from(error);
        assert_eq!(
            refusal.kind(),
            crate::use_cases::result::UseCaseErrorKind::InfobaseDesignerBusy
        );
        let sessions = refusal.sessions().expect("sessions");
        assert_eq!(sessions.list, None);
        assert!(!sessions.terminable);
        assert!(refusal.next().expect("next").keys.is_empty());
    }
}
