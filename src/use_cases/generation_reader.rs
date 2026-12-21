//! Поколение конфигурации, прочитанное процессом платформы: Конфигуратором
//! (`/GetConfigGenerationID`) или `ibcmd config generation-id`.
//!
//! Единственный такой читатель: его зовут `push` перед загрузкой и после неё, `pull` до и
//! после выгрузки, `status`, а `apply` и `reset` — инструментом записи набора
//! ([`read_by_record_tool`]). У агента поколение читает его сессия
//! (`agent_session::generation_id`). Что ответ значит для обмена, решает
//! `exchange_guard::predict`.
//!
//! Здесь же — признак непринятого для отката и обмена ([`read_unapplied`]): тот же процесс
//! сохраняет основную конфигурацию и конфигурацию базы данных в файлы.

use std::path::{Path, PathBuf};

use crate::config::model::AppConfig;
use crate::domain::capability::Provider;
use crate::platform::designer::DesignerDsl;
use crate::platform::locator::UtilityType;
use crate::platform::process::ProcessRunner;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::{AppError, EnvironmentLayer};
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;

/// Процесс, который спрашивает поколение.
pub(crate) enum GenerationProcess<'a> {
    /// Конфигуратор пишет ответ в `/Out`; `log_file` — этот файл.
    Designer {
        binary: &'a Path,
        runner: &'a dyn ProcessRunner,
        log_file: PathBuf,
    },
    /// `ibcmd` отвечает в stdout.
    Ibcmd {
        binary: &'a Path,
        runner: &'a dyn ProcessRunner,
    },
}

/// Поколение основной конфигурации или расширения `extension`; `None` — ответа нет. После
/// отмены процесс не запускается: ответа нет. `process` собирается только после проверки
/// отмены — его файлы и каталоги после отмены не создаются.
pub(crate) fn read_generation<'a>(
    context: &ExecutionContext,
    config: &AppConfig,
    process: impl FnOnce() -> Result<GenerationProcess<'a>, AppError>,
    extension: Option<&str>,
) -> Result<Option<String>, AppError> {
    if crate::use_cases::interruption::pending_interruption_error(
        context,
        "the configuration generation",
    )
    .is_some()
    {
        return Ok(None);
    }
    match process()? {
        GenerationProcess::Designer {
            binary,
            runner,
            log_file,
        } => DesignerDsl::new(
            binary.to_path_buf(),
            config.v8_connection(),
            runner,
            Some(log_file),
            context.process_policy(InterruptionSafetyClass::GracefulThenKill, None),
        )
        .config_generation_id(extension)
        .map_err(AppError::from),
        GenerationProcess::Ibcmd { binary, runner } => build_ibcmd_dsl(
            context,
            config,
            binary,
            runner,
            InterruptionSafetyClass::GracefulThenKill,
        )?
        .config_generation_id(extension)
        .map_err(AppError::from),
    }
}

/// Исполнитель команды: инструмент и найденная им утилита.
#[derive(Clone, Copy)]
pub(crate) struct LocatedTool<'a> {
    pub(crate) provider: Provider,
    pub(crate) binary: Option<&'a Path>,
}

impl<'a> LocatedTool<'a> {
    /// Утилита исполнителя; не найдена до работы — ошибка сценария.
    pub(crate) fn path(self, context: &ExecutionContext) -> Result<&'a Path, AppError> {
        self.binary.ok_or_else(|| {
            AppError::Runtime(format!(
                "{} was not located before the {}",
                self.provider,
                context.command().as_str()
            ))
        })
    }
}

/// Поколение инструментом `tool` — тем, что сделал запись набора: токены разных инструментов
/// несравнимы. Свой инструмент исполнителя спрашивает сам; Конфигуратор и `ibcmd` ищутся,
/// если исполнитель другой, и ненайденный — нет ответа. Агент здесь не спрашивается: его
/// поколение читает сессия, которую держит исполнитель-агент, а у другого исполнителя
/// ответа агента нет. `None` — ответа нет; `name` — имя файла `/Out` Конфигуратора.
pub(crate) fn read_by_record_tool(
    context: &ExecutionContext,
    config: &AppConfig,
    tool: Provider,
    executor: LocatedTool<'_>,
    utilities: &mut PlatformUtilities,
    name: &str,
    extension: Option<&str>,
) -> Result<Option<String>, AppError> {
    /// Инструмент записи, который отвечает процессом платформы.
    #[derive(Clone, Copy)]
    enum Process {
        Designer,
        Ibcmd,
    }
    let (process, utility) = match tool {
        Provider::Designer => (Process::Designer, UtilityType::V8),
        Provider::Ibcmd => (Process::Ibcmd, UtilityType::Ibcmd),
        Provider::Agent | Provider::IbcmdRs | Provider::Webinst => return Ok(None),
    };
    let binary = if tool == executor.provider {
        executor.path(context)?.to_path_buf()
    } else {
        match utilities.locate(utility) {
            Ok(location) => location.path,
            // Нет выпуска формата исходников — отказ команды, а не молчание инструмента.
            Err(error) if error.platform_release().is_some() => return Err(error.into()),
            Err(error) => {
                tracing::debug!(%error, %tool, "the tool of the generation record is not found");
                return Ok(None);
            }
        }
    };
    let runner = utilities.runner_for(utility);
    read_generation(
        context,
        config,
        || {
            Ok(match process {
                Process::Ibcmd => GenerationProcess::Ibcmd {
                    binary: &binary,
                    runner,
                },
                Process::Designer => GenerationProcess::Designer {
                    binary: &binary,
                    runner,
                    log_file: designer_log_file(config, name)?,
                },
            })
        },
        extension,
    )
}

/// Ответ инструмента записи о поколении набора.
pub(crate) enum RecordToolAnswer {
    Token(String),
    /// Ответа нет; строка — почему: утилиты нет, агент не подключился, инструмент не ответил.
    NoAnswer(String),
}

/// Поколение инструментом записи `tool`, когда набор грузит другой исполнитель и токены у
/// набора несравнимы (расширение, кластер, автономный сервер; #559). Конфигуратор и `ibcmd`
/// ищутся в `utilities` и отвечают процессом; агенту открывается своя сессия на одно чтение и
/// сразу отпускается. Зовут его до первого чтения и до сессии самого загрузчика: занятая им
/// файловая база другому инструменту не отвечает. Отмена — ошибка, всё остальное без
/// токена — [`RecordToolAnswer::NoAnswer`] с причиной.
pub(crate) fn read_with_record_tool(
    context: &ExecutionContext,
    config: &AppConfig,
    utilities: &mut PlatformUtilities,
    tool: Provider,
    name: &str,
    extension: Option<&str>,
) -> Result<RecordToolAnswer, AppError> {
    // Отмена — отмена, а не молчание инструмента: иначе она стала бы отказом сверки.
    let cancelled = || {
        crate::use_cases::interruption::pending_interruption_error(
            context,
            "the configuration generation",
        )
    };
    if let Some(error) = cancelled() {
        return Err(error);
    }
    let answer = |token: Option<String>| match token {
        Some(token) => Ok(RecordToolAnswer::Token(token)),
        None => match cancelled() {
            Some(error) => Err(error),
            None => Ok(RecordToolAnswer::NoAnswer(format!(
                "{tool} gave no configuration generation"
            ))),
        },
    };
    let process = match tool {
        Provider::Designer => UtilityType::V8,
        Provider::Ibcmd => UtilityType::Ibcmd,
        Provider::Agent => {
            let needs_v8 = config.infobase.standalone.is_none()
                && !matches!(
                    config.tools.designer_agent.mode(),
                    Ok(crate::config::model::DesignerAgentMode::Attached { .. })
                );
            let v8 = if needs_v8 {
                match utilities.locate(UtilityType::V8) {
                    Ok(location) => Some(location.path),
                    Err(error) if error.platform_release().is_some() => return Err(error.into()),
                    Err(error) => {
                        return Ok(RecordToolAnswer::NoAnswer(format!(
                            "the agent cannot start: {error}"
                        )))
                    }
                }
            } else {
                None
            };
            let wait = crate::use_cases::agent_session::wait_policy(context);
            let connected =
                crate::use_cases::agent_session::transcript_log(config, name).and_then(|log| {
                    crate::use_cases::agent_session::connect(
                        context,
                        config,
                        utilities,
                        v8.as_deref(),
                        log,
                        &wait,
                        None,
                    )
                });
            let mut handle = match connected {
                Ok(handle) => handle,
                Err(error) if error.cancellation().is_some() => return Err(error),
                Err(error) => {
                    return Ok(RecordToolAnswer::NoAnswer(format!(
                        "the agent could not be reached: {error}"
                    )))
                }
            };
            let token =
                crate::use_cases::agent_session::generation_id(&mut handle, extension, &wait);
            handle.finish(context, &wait);
            return match token {
                Ok(token) => Ok(RecordToolAnswer::Token(token)),
                Err(error) if error.cancellation().is_some() => Err(error),
                Err(error) => Ok(RecordToolAnswer::NoAnswer(format!(
                    "the agent gave no configuration generation: {error}"
                ))),
            };
        }
        Provider::IbcmdRs | Provider::Webinst => {
            return Ok(RecordToolAnswer::NoAnswer(format!(
                "{tool} gives no configuration generation"
            )))
        }
    };
    let binary = match utilities.locate(process) {
        Ok(location) => location.path,
        // Нет выпуска формата исходников — отказ команды: «инструмент не ответил» стало бы
        // отказом сверки `non_fast_forward` и спрятало бы настоящую причину.
        Err(error) if error.platform_release().is_some() => return Err(error.into()),
        Err(error) => {
            return Ok(RecordToolAnswer::NoAnswer(format!(
                "{tool} is not found: {error}"
            )))
        }
    };
    // Процесс не застанет базу подключённой к живому агенту (#644).
    crate::use_cases::agent_session::release_live_connections(
        config,
        context.command().as_str(),
        None,
    );
    let runner = utilities.runner_for(process);
    let read = read_generation(
        context,
        config,
        || {
            Ok(match tool {
                Provider::Ibcmd => GenerationProcess::Ibcmd {
                    binary: &binary,
                    runner,
                },
                _ => GenerationProcess::Designer {
                    binary: &binary,
                    runner,
                    log_file: designer_log_file(config, name)?,
                },
            })
        },
        extension,
    );
    match read {
        Ok(token) => answer(token),
        Err(error) => record_tool_failure(tool, error),
    }
}

fn record_tool_failure(tool: Provider, error: AppError) -> Result<RecordToolAnswer, AppError> {
    // Вопрос `ibcmd` о пользователе базы — не «нет ответа»: иначе сверка поколения назвала
    // бы его расхождением и спрятала причину.
    if error.file_access_was_refused()
        || error.cancellation().is_some()
        || error.environment_layer() == Some(EnvironmentLayer::InfobaseUser)
    {
        return Err(error);
    }
    Ok(RecordToolAnswer::NoAnswer(format!(
        "{tool} gave no configuration generation: {error}"
    )))
}

#[test]
fn generation_failure_preserves_infobase_user() {
    let error = AppError::environment_at(EnvironmentLayer::InfobaseUser, "user?");
    assert!(matches!(record_tool_failure(Provider::Ibcmd, error),
        Err(error) if error.environment_layer() == Some(EnvironmentLayer::InfobaseUser)));
}

/// Applied-generation evidence from the extension inventory, independent of the loaded token.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppliedExtensionState {
    Confirmed,
    Contradicted,
    Unavailable,
}

#[cfg(windows)]
pub(crate) fn ibcmd_applied_extension(
    dsl: &crate::platform::ibcmd::IbcmdDsl<'_>,
    extension: &str,
    generation: &str,
) -> Result<AppliedExtensionState, AppError> {
    let result = dsl.infobase_extension_list()?;
    if result.process.outcome().is_err() {
        return Ok(AppliedExtensionState::Unavailable);
    }
    let output = result.process.stdout.replace("\r\n", "\n");
    Ok(compare_applied_extension(&output, extension, generation))
}

#[cfg(any(windows, test))]
fn compare_applied_extension(
    output: &str,
    extension: &str,
    generation: &str,
) -> AppliedExtensionState {
    use crate::platform::extension_inventory::parse_extension_inventory;
    use crate::use_cases::extension_identity::extension_name_key;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use AppliedExtensionState::{Confirmed, Contradicted, Unavailable};

    let Ok(entries) = parse_extension_inventory(output) else {
        return Unavailable;
    };
    let wanted = extension_name_key(extension);
    let mut matches = entries
        .iter()
        .filter(|entry| extension_name_key(&entry.name) == wanted);
    let Some(entry) = matches.next().filter(|entry| entry.active) else {
        return Contradicted;
    };
    if matches.next().is_some() {
        return Contradicted;
    }
    let Ok(bytes) = STANDARD.decode(&entry.hash_sum) else {
        return Unavailable;
    };
    if bytes.len() != 20 || generation.len() != 40 {
        return Unavailable;
    }
    let matches = bytes
        .iter()
        .zip(generation.as_bytes().as_chunks::<2>().0)
        .all(|(&byte, pair)| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                == Some(byte)
        });
    if matches {
        Confirmed
    } else {
        Contradicted
    }
}

#[cfg(test)]
#[test]
fn ibcmd_extension_applied_hash_requires_unique_active_matching_record() {
    use AppliedExtensionState::{Confirmed, Contradicted, Unavailable};

    let token = "11".repeat(20);
    let row = "name: Tests\nversion: \nactive: yes\npurpose: add-on\nsafe-mode: yes\nsecurity-profile-name: \nunsafe-action-protection: yes\nused-in-distributed-infobase: no\nscope: infobase\nhash-sum: ERERERERERERERERERERERERERE=\n";
    assert_eq!(compare_applied_extension(row, "tests", &token), Confirmed);
    assert_eq!(
        compare_applied_extension(row, "tests", &"22".repeat(20)),
        Contradicted
    );
    let inactive = row.replace("active: yes", "active: no");
    assert_eq!(
        compare_applied_extension(&inactive, "tests", &token),
        Contradicted
    );
    assert_eq!(
        compare_applied_extension(&format!("{row}\n{row}"), "tests", &token),
        Contradicted
    );
    assert_eq!(
        compare_applied_extension("unparseable", "tests", &token),
        Unavailable
    );
}

/// Есть ли непринятое: основная конфигурация (или расширение `extension`) отличается от
/// конфигурации базы данных. Признак — побайтное неравенство двух сохранений: `/DumpCfg` и
/// `/DumpDBCfg` у Конфигуратора, `config save` и `config save --db` у `ibcmd` (замер #412:
/// у принятой базы сохранения равны и детерминированы, у непринятой расходятся). Ошибка
/// называет, почему ответа нет: отмена, отказ сохранения или нечитаемый файл.
pub(crate) fn read_unapplied<'a>(
    context: &ExecutionContext,
    config: &AppConfig,
    process: impl FnOnce() -> Result<GenerationProcess<'a>, AppError>,
    extension: Option<&str>,
) -> Result<bool, AppError> {
    let interrupted = || {
        crate::use_cases::interruption::pending_interruption_error(context, "the unapplied check")
            .map_or(Ok(()), Err)
    };
    let saved = |label: &str, outcome: Result<(), std::num::NonZeroI32>| {
        outcome
            .map_err(|code| AppError::Runtime(format!("the {label} save exited with code {code}")))
    };
    interrupted()?;
    // Сохранения — полная конфигурация: каталог закрыт для других пользователей.
    let dir = crate::support::temp::private_temp_dir(&config.work_path, "unapplied-")
        .map_err(|error| AppError::Runtime(format!("failed to create temp dir: {error}")))?;
    let main = dir.path().join("main.cf");
    let database = dir.path().join("database.cf");
    match process()? {
        GenerationProcess::Designer {
            binary,
            runner,
            log_file,
        } => {
            let dsl = DesignerDsl::new(
                binary.to_path_buf(),
                config.v8_connection(),
                runner,
                Some(log_file),
                context.process_policy(InterruptionSafetyClass::GracefulThenKill, None),
            );
            let first = dsl.dump_cfg(&main, extension).map_err(AppError::from)?;
            saved("configuration", first.process.outcome())?;
            interrupted()?;
            let second = dsl
                .dump_db_cfg(&database, extension)
                .map_err(AppError::from)?;
            saved("database configuration", second.process.outcome())?;
        }
        GenerationProcess::Ibcmd { binary, runner } => {
            let dsl = build_ibcmd_dsl(
                context,
                config,
                binary,
                runner,
                InterruptionSafetyClass::GracefulThenKill,
            )?;
            let first = dsl
                .config_save(&main, false, extension)
                .map_err(AppError::from)?;
            saved("configuration", first.process.outcome())?;
            interrupted()?;
            let second = dsl
                .config_save(&database, true, extension)
                .map_err(AppError::from)?;
            saved("database configuration", second.process.outcome())?;
        }
    }
    let differ = files_differ(&main, &database)
        .map_err(|error| AppError::Runtime(format!("failed to compare the saves: {error}")));
    let closed = dir
        .close()
        .map_err(|error| AppError::Runtime(format!("failed to remove the saves: {error}")));
    let differ = differ?;
    closed?;
    Ok(differ)
}

/// Побайтное неравенство файлов: длины, затем блоки — сохранения бывают в сотни мегабайт.
fn files_differ(left: &Path, right: &Path) -> std::io::Result<bool> {
    use std::io::Read;

    if std::fs::metadata(left)?.len() != std::fs::metadata(right)?.len() {
        return Ok(true);
    }
    let mut left = std::io::BufReader::new(std::fs::File::open(left)?);
    let mut right = std::io::BufReader::new(std::fs::File::open(right)?);
    let mut left_block = vec![0u8; 64 * 1024];
    let mut right_block = vec![0u8; 64 * 1024];
    loop {
        let read = left.read(&mut left_block)?;
        if read == 0 {
            return Ok(false);
        }
        right.read_exact(&mut right_block[..read])?;
        if left_block[..read] != right_block[..read] {
            return Ok(true);
        }
    }
}

/// Файл `/Out` Конфигуратора для чтения поколения под журналами платформы.
pub(crate) fn designer_log_file(config: &AppConfig, name: &str) -> Result<PathBuf, AppError> {
    crate::support::temp::platform_logs_dir(&config.work_path)
        .map(|dir| dir.join(format!("{name}.log")))
        .map_err(|error| AppError::Runtime(format!("failed to create platform logs dir: {error}")))
}
