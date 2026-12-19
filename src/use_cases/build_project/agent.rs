//! Сборка через агентский shell Конфигуратора: одна сессия на команду.
//!
//! Загрузка исходников и обновление конфигурации базы — два шага одного разговора,
//! а не два процесса; наборы исходников идут друг за другом в той же сессии. Агент
//! читает только внутри своего `AgentBaseDir`, поэтому каталог набора выставляется
//! ему символической ссылкой. Поколение конфигурации у агента спрашивает сверка
//! координатора — до загрузки и после неё — тем же разговором.

use super::coordinator::SourceSetLoader;
use super::helpers::apply_subject;
use super::*;
use crate::change_detection::runner_dirs::RunnerDirs;
use crate::domain::progress::ProgressPhase;
use crate::platform::agent::{WaitPolicy, CONNECT_COMMAND, DISCONNECT_COMMAND};
use crate::platform::locator::UtilityLocation;
use crate::support::error::{CancelledAt, EnvironmentLayer};
use crate::use_cases::agent_session::{
    argument, collect_into_dir, connect, expose_dir, generation_id, make_output_dir, run_command,
    run_critical, run_id, tidy, transcript_log, unstage, wait_policy, write_bytes, AgentHandle,
    EarlyAgent, EarlySession, Exchange,
};
use crate::use_cases::interruption::Deferrals;

/// Живой агент, которого `push` поднимает в начале команды, пока идёт разбор изменений (#574):
/// только без `--dry-run`, у исходников Конфигуратора, по изменившемуся и если агент ведёт
/// цепочку такого объёма. Формат каждого набора сверяется с платформой заранее: набор, формат
/// которого новее, отказывает до запуска платформы
/// (`INV.USE-CASES.A-LOAD-FROM-A-NEWER-FORMAT-IS-REFUSED-BEFORE-THE-PLATFORM-STARTS`), и такая
/// отправка агента заранее не поднимает. Агент подключается к базе, пока идёт разбор (#644);
/// ошибка прогноза стоит поднятого и подключённого живого агента, который живёт по обычным
/// правилам.
pub(super) fn start_early(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BuildArgs,
) -> Option<EarlyAgent> {
    if args.dry_run || config.format != SourceFormat::Designer || args.load.is_whole() {
        return None;
    }
    let (plan, _) = config.provider_plan_sized(Operation::Build, OperationSize::ByChanges);
    if plan.candidates().first() != Some(&Provider::Agent) {
        return None;
    }
    let location = PlatformUtilities::from_config(config)
        .locate(UtilityType::V8)
        .ok()?;
    let platform = crate::platform::locator::platform_version_of(location.utility, &location.path);
    let inventory = SourceSetInventory::new(config);
    let source_sets = selected_ordered_source_sets(&inventory, args.source_set.as_deref()).ok()?;
    let contexts = source_sets
        .iter()
        .filter(|source_set| !source_set.purpose.is_external())
        .map(|source_set| {
            let set = inventory.designer_context(&source_set.name)?;
            crate::use_cases::version_file::check_load_format(set, platform.as_ref()).ok()?;
            Some(set)
        })
        .collect::<Option<Vec<_>>>()?;
    EarlyAgent::start(
        context,
        config,
        &location.path,
        early_session(context, config, args.load, &contexts),
    )
}

/// Подключать ли агента к базе, пока идёт разбор. Нет, если поколение какого-то набора до
/// загрузки спросит другой инструмент своим процессом (#653): подключённый агент держал бы
/// файловую базу, а прочесть вместо `ibcmd` загруженное, но не применённое расширение он не
/// может — отдаёт применённое, как пакетный Конфигуратор (замер #653). Такой агент поднимается
/// без подключения, и подключает его сессия команды, открытая после сверки. Наборы берутся
/// все выбранные: какие из них грузятся, скажет только разбор.
fn early_session(
    context: &ExecutionContext,
    config: &AppConfig,
    mode: PushMode,
    sets: &[&SourceSetContext],
) -> EarlySession {
    if crate::use_cases::exchange_guard::GenerationGate::new(context, config, mode)
        .asks_the_record_tool(sets, Provider::Agent)
    {
        EarlySession::AfterRecordCheck
    } else {
        EarlySession::Later
    }
}

pub(super) struct AgentLoader {
    utilities: PlatformUtilities,
    /// Управляемому агенту нужна платформа на этой машине; чужому — ничего.
    managed: bool,
    location: Option<UtilityLocation>,
    /// Сессия и её политика ожидания живут вместе: политика несёт абсолютный срок
    /// команды, и сессия без неё означала бы ожидание без срока.
    session: Option<(AgentHandle, WaitPolicy)>,
    run: String,
    /// Живой агент, поднятый в начале команды и подключённый к базе без сессии (#574, #644):
    /// сессия берёт его, когда разбор нашёл работу; не взятый отпускается вместе с загрузчиком.
    early: Option<EarlyAgent>,
}

impl AgentLoader {
    pub(super) fn new(config: &AppConfig, early: Option<EarlyAgent>) -> Self {
        Self {
            early,
            utilities: PlatformUtilities::from_config(config),
            // Платформа нужна только управляемому агенту; чужой агент и шлюз
            // автономного сервера поднимает не раннер.
            managed: config.infobase.standalone.is_none()
                && !matches!(
                    config.tools.designer_agent.mode(),
                    Ok(crate::config::model::DesignerAgentMode::Attached { .. })
                ),
            location: None,
            session: None,
            run: run_id(),
        }
    }

    /// Сессия открывается перед первой настоящей загрузкой и живёт до конца команды.
    fn handle(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
    ) -> Result<(&mut AgentHandle, WaitPolicy), AppError> {
        if self.session.is_none() {
            let wait = wait_policy(context);
            let transcript = transcript_log(config, "build")?;
            crate::use_cases::progress::log_live_stage(
                ProgressPhase::Session,
                None,
                "agent:",
                "[агент] opening the Designer agent session",
            );
            let handle = connect(
                context,
                config,
                &mut self.utilities,
                self.location.as_ref().map(|found| found.path.as_path()),
                transcript,
                &wait,
                self.early.take(),
            )
            .map_err(|error| self.opening_refusal(context, config, error))?;
            self.session = Some((handle, wait));
        }
        let (handle, wait) = self
            .session
            .as_mut()
            .expect("agent session was just opened");
        Ok((handle, wait.clone()))
    }

    pub(super) fn finish(
        self,
        context: &ExecutionContext,
        outcome: UseCaseResult<BuildResult>,
    ) -> UseCaseResult<BuildResult> {
        if let Some((handle, wait)) = self.session {
            handle.finish(context, &wait);
        }
        let mut result = outcome?;
        if let Some(early) = self.early {
            let started = Instant::now();
            early.finish_unused_push();
            result.duration_ms += started.elapsed().as_millis() as u64;
            if let Some(error) = crate::use_cases::interruption::pending_interruption_error(
                context,
                "while waiting for the early agent connection",
            ) {
                result.ok = false;
                return Err(BuildExecutionFailure::with_payload(error, result));
            }
        }
        Ok(result)
    }

    pub(super) fn opening_refusal(
        &self,
        context: &ExecutionContext,
        config: &AppConfig,
        error: AppError,
    ) -> AppError {
        // The local agent returns the same SSH rejection when a Designer holds the file base.
        // Check the OS lock after the failed launch, when that agent can no longer hold it.
        if self.managed && error.environment_layer() == Some(EnvironmentLayer::InfobaseUser) {
            crate::use_cases::apply::sessions::designer_busy_at_load(context, config, error)
        } else {
            error
        }
    }
}

impl SourceSetLoader for AgentLoader {
    fn locate(&mut self) -> Result<(), AppError> {
        if self.managed && self.location.is_none() {
            self.location = Some(self.utilities.locate(UtilityType::V8)?);
        }
        Ok(())
    }

    fn tool(&self) -> Provider {
        Provider::Agent
    }

    fn installed_extensions(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
    ) -> Result<Vec<String>, AppError> {
        self.locate()?;
        let (handle, wait) = self.handle(context, config)?;
        crate::use_cases::installed_extensions::read_installed_extensions(
            context,
            config,
            crate::domain::capability::Operation::Build,
            crate::use_cases::installed_extensions::InventorySource::OpenAgent {
                handle,
                wait: &wait,
            },
        )
    }

    /// Поколение спрашивается в той же сессии, что и загрузка: она открывается здесь, если
    /// её ещё нет. После отмены сессия команд запроса не отдаёт и отвечает отменой.
    fn read_generation(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
        source_set: &SourceSetConfig,
        _step_index: usize,
    ) -> Result<Option<String>, AppError> {
        let (handle, wait) = self.handle(context, config)?;
        generation_id(
            handle,
            extension_name(context, config, source_set)?.as_deref(),
            &wait,
        )
        .map(Some)
    }

    fn load(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
        source_set: &SourceSetConfig,
        source_context: &SourceSetContext,
        step_index: usize,
        partial_paths: Option<&[PathBuf]>,
        commit: &StepCommit,
        apply: ApplyPolicy,
        attempted: &mut bool,
    ) -> Result<Loaded, AppError> {
        // Всё, что идёт после отложенной отмены, — провал следующей команды, безопасная
        // точка, фиксация состояния, — выходит через учёт, который её называет.
        // Версия формата сверяется до сессии: формат новее платформы — отказ. Версию
        // платформы раннер знает только у своего агента.
        let platform = self.location.as_ref().and_then(|location| {
            crate::platform::locator::platform_version_of(location.utility, &location.path)
        });
        let format_notice =
            crate::use_cases::version_file::check_load_format(source_context, platform.as_ref())?;
        collecting_deferrals(|deferrals| {
            if let Some(error) = interruption_before_safe_point(
                context,
                format!("build load for source-set '{}'", source_set.name),
            ) {
                return Err(error);
            }
            let run = self.run.clone();
            let (handle, wait) = self.handle(context, config)?;
            let exchange = handle.exchange(config)?;
            let relative = format!("build/{run}/{step_index:02}-{}", source_set.name);
            // Keep the local directory alive while the agent follows its link.
            // SFTP sends verified buffers, including required module descriptors.
            let local;
            let remote;
            let (exposed, root, partial_paths) = match &exchange {
                Exchange::Dir(user_dir) => {
                    local = LoadInputs::selected(context, config, source_context, partial_paths)?;
                    let exposed =
                        expose_dir(user_dir, &relative, local.root(), RunnerDirs::of(config))
                            .inspect_err(|_| unstage(handle, &exchange, &relative))?;
                    (exposed, local.root(), local.partial_paths())
                }
                Exchange::Sftp => {
                    if partial_paths.is_none() {
                        make_output_dir(handle, &exchange, &relative)?;
                    }
                    remote = inputs::send_selected(
                        context,
                        source_context,
                        partial_paths,
                        |name, bytes| {
                            write_bytes(handle, &exchange, &format!("{relative}/{name}"), bytes)
                        },
                    )
                    .inspect_err(|_| unstage(handle, &exchange, &relative))?;
                    (relative, source_context.path(), remote.as_deref())
                }
            };
            crate::use_cases::extension_identity::check_load_target(context, source_set, root)
                .inspect_err(|_| unstage(handle, &exchange, &exposed))?;
            let extension_name = extension_name(context, config, source_set)?;
            let extension = extension_name.as_deref();

            let outcome = load_and_update(
                context,
                config,
                handle,
                &wait,
                &exchange,
                &exposed,
                source_set,
                root,
                extension,
                partial_paths,
                apply,
                deferrals,
                attempted,
            );
            unstage(handle, &exchange, &exposed);
            let apply = outcome?;

            if apply.applied() {
                commit_step_state(context, source_context, &config.work_path, commit)?;
            }
            Ok(apply)
        })
        .map(|(apply, mut warnings)| {
            warnings.extend(format_notice);
            Loaded { warnings, apply }
        })
    }

    fn dump_version_file(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
        source_set: &SourceSetConfig,
        _step_index: usize,
        into: &Path,
    ) -> Result<(), AppError> {
        let run = self.run.clone();
        let (handle, wait) = self.handle(context, config)?;
        let exchange = handle.exchange(config)?;
        // Опись пишется в каталог пользователя агента и уходит к раннеру в `into`, в каталог
        // набора — никогда (#646).
        let relative = format!("dump-info/{run}-{}", source_set.name);
        make_output_dir(handle, &exchange, &relative)?;
        let mut command = format!(
            "config dump-config-to-files --dir={} --config-dump-info-only",
            argument(&relative)
        );
        if let Some(extension) = extension_name(context, config, source_set)?.as_deref() {
            command.push_str(&format!(" --extension={}", argument(extension)));
        }
        let dumped = handle
            .run(&command, &wait)
            .map_err(AppError::from)
            .and_then(|reply| reply.outcome().map(|_| ()).map_err(AppError::from));
        let collected = dumped
            .as_ref()
            .ok()
            .map(|_| collect_into_dir(handle, &exchange, &relative, into));
        tidy(handle, &exchange, &relative);
        dumped?;
        collected.transpose().map(|_| ())
    }

    fn apply_only(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
        source_set: &SourceSetConfig,
        _step_index: usize,
        deferrals: &mut Deferrals,
    ) -> Result<(), AppError> {
        let (handle, wait) = self.handle(context, config)?;
        crate::use_cases::apply::act::apply(
            context,
            config,
            crate::use_cases::apply::act::Applier::Agent {
                handle,
                wait: &wait,
            },
            &apply_subject(
                source_set,
                extension_name(context, config, source_set)?.as_deref(),
            ),
            deferrals,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn load_and_update(
    context: &ExecutionContext,
    config: &AppConfig,
    handle: &mut AgentHandle,
    wait: &WaitPolicy,
    exchange: &Exchange,
    exposed: &str,
    source_set: &SourceSetConfig,
    root: &Path,
    extension: Option<&str>,
    partial_paths: Option<&[PathBuf]>,
    apply: ApplyPolicy,
    deferrals: &mut Deferrals,
    attempted: &mut bool,
) -> Result<AfterLoad, AppError> {
    // Обе команды меняют базу: загрузка переписывает конфигурацию, а `update-db-cfg`
    // перестраивает таблицы; загрузка идёт через `run_critical`, применение — через
    // владельца акта (`apply::act`), который зовёт тот же `run_critical`.
    // Без `--update-config-dump-info`: файл версий раннер держит у себя, а не в каталоге
    // загрузки (#646).
    let mut load = format!("config load-config-from-files --dir={}", argument(exposed));
    if let Some(paths) = partial_paths {
        // Список относительных путей — тот же файл, что для Конфигуратора, только
        // лежит в каталоге пользователя агента; пути в нём — относительно каталога
        // загрузки.
        let list_relative = format!("{exposed}.list.txt");
        let list = partial_load::selected_list_file_bytes(paths, root).map_err(|error| {
            AppError::SourceLoadNotStarted(format!("failed to write partial load list: {error}"))
        })?;
        write_bytes(handle, exchange, &list_relative, &list)
            .inspect_err(|_| tidy(handle, exchange, &list_relative))?;
        load.push_str(&format!(
            " --partial --list-file={}",
            argument(&list_relative)
        ));
        log_timeline_stage(
            &source_set.name,
            ProgressPhase::Load,
            "[агент] Загрузка изменений в базу",
            TimelineStageStatus::Running,
        );
    } else {
        log_timeline_stage(
            &source_set.name,
            ProgressPhase::Load,
            "[агент] Загрузка в базу",
            TimelineStageStatus::Running,
        );
    }
    if let Some(extension) = extension {
        load.push_str(&format!(" --extension={}", argument(extension)));
    }
    let loaded = match interruption_before_safe_point(context, "before agent import".into()) {
        Some(error) => Err(error),
        None => {
            let outcome = run_critical(handle, "load", &load, wait, deferrals);
            // Cancellation can still win between the safe point and the agent send.
            *attempted = !matches!(
                &outcome,
                Err(error) if error.cancellation() == Some(CancelledAt::Boundary)
            );
            outcome
        }
    };
    if partial_paths.is_some() {
        tidy(handle, exchange, &format!("{exposed}.list.txt"));
    }
    loaded?;

    if apply == ApplyPolicy::Defer {
        return Ok(AfterLoad::Deferred);
    }
    // Полная загрузка завершена. Перед применением основной конфигурации
    // меняем только подключение к ИБ, сохраняя сессию и замки команды.
    if partial_paths.is_none() && extension.is_none() {
        for command in [DISCONNECT_COMMAND, CONNECT_COMMAND] {
            if let Err(error) = run_command(handle, command, wait) {
                return Ok(AfterLoad::Failed(
                    error.with_context(format!("agent {command} before apply")),
                ));
            }
        }
    }
    Ok(
        match crate::use_cases::apply::act::apply(
            context,
            config,
            crate::use_cases::apply::act::Applier::Agent { handle, wait },
            &apply_subject(
                source_set,
                extension_name(context, config, source_set)?.as_deref(),
            ),
            deferrals,
        ) {
            Ok(()) => AfterLoad::Applied,
            Err(error) => AfterLoad::Failed(error),
        },
    )
}
