//! `status`: изменения исходников по памяти, поколение и состав расширений каждой базы.
//! Сверяет поколение тем же способом, что `push`. Память ИБ не изменяет.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use crate::change_detection::analyzer::{self, AnalysisOutcome};
use crate::config::model::{AppConfig, SourceFormat};
use crate::domain::capability::{Operation, Provider, ProviderReceipt};
use crate::domain::change_detection::ChangeDetection;
use crate::domain::extensions::ExtensionInventoryEntry;
use crate::domain::source_set::SourceSetContext;
use crate::domain::status::{
    BaseGeneration, ExtensionsStatus, InfobaseStatus, InstalledExtensionStatus, MemoryState,
    RecordedGeneration, SourceSetStatus,
};
use crate::platform::agent::WaitPolicy;
use crate::platform::locator::UtilityType;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::use_cases::agent_session::{
    connect, generation_id, transcript_log, wait_policy, AgentHandle, GenerationRecord, TokenScope,
};
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::exchange_guard::{
    extension_generation_blocker, memory_of, predict, recorded_generation, token_scope,
};
use crate::use_cases::extension_identity::{extension_name_key, resolved_extension_name};
use crate::use_cases::extension_inventory::{
    read_in_agent_session, read_installed, InventoryInSession,
};
use crate::use_cases::generation_reader::{designer_log_file, read_generation, GenerationProcess};
use crate::use_cases::infobase_lock::file_infobase_dir;
use crate::use_cases::source_inventory::SourceSetInventory;

impl From<GenerationRecord> for RecordedGeneration {
    fn from(record: GenerationRecord) -> Self {
        Self {
            token: record.token,
            tool: record.tool,
            after: record.after,
            applied: record.applied,
            recorded_at: record.recorded_at,
        }
    }
}

/// Один контекст хранит полученный состав исходников для всех баз проекта.
pub(crate) fn local_status(
    context: &ExecutionContext,
    config: &AppConfig,
) -> Result<Vec<InfobaseStatus>, AppError> {
    if config.has_selected_infobase() {
        return Ok(vec![from_memory(context, config, true)?]);
    }
    let mut target = config.clone();
    config
        .infobases
        .iter()
        .map(|(name, base)| {
            target.infobase_name = Some(name.clone());
            target.infobase = base.clone();
            from_memory(
                context,
                &target,
                name == crate::config::model::DEFAULT_INFOBASE_NAME,
            )
        })
        .collect()
}

/// Ответ по памяти под `workPath`: платформа не запускается.
fn from_memory(
    execution: &ExecutionContext,
    config: &AppConfig,
    selected: bool,
) -> Result<InfobaseStatus, AppError> {
    interrupted(execution, "during source analysis")?;
    let base_path = crate::support::path::absolute_from_current_dir(&config.base_path)
        .unwrap_or_else(|_| config.base_path.clone());
    let inventory = SourceSetInventory::new(config);
    let sets: Vec<_> = inventory
        .configuration_packages()
        .into_iter()
        .filter_map(|(set, _)| {
            let context = inventory.designer_context(&set.name)?;
            let memory = memory_of(context, &config.work_path);
            let sources = match config.format {
                SourceFormat::Designer => Some(context),
                SourceFormat::Edt => inventory.edt_context(&set.name),
            };
            Some((set, context, memory, sources))
        })
        .collect();
    // Для базы без памяти нет сравнения и запроса состава.
    let compared: Vec<SourceSetContext> = sets
        .iter()
        .filter(|(_, _, memory, _)| *memory == MemoryState::Remembered)
        .filter_map(|(_, _, _, sources)| sources.cloned())
        .collect();
    let mut analyses = changed_files(execution, config, &compared)?;
    let source_sets = sets
        .into_iter()
        .map(|(set, context, memory, sources)| {
            let (changed_files, detection) =
                match sources.filter(|_| memory == MemoryState::Remembered) {
                    Some(sources) => analyses.remove(sources.name()).unwrap_or((None, None)),
                    None => (None, None),
                };
            Ok(SourceSetStatus {
                name: set.name.clone(),
                purpose: set.purpose,
                memory,
                recorded: recorded_generation(context).map(Into::into),
                changed_files,
                detection,
                base: None,
            })
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    interrupted(execution, "during source analysis")?;
    Ok(InfobaseStatus {
        name: config.infobase_name.clone(),
        selected,
        kind: config.target_kind(),
        // Память привязана к адресу с хешем пути; человеку показывается сам путь.
        address: match file_infobase_dir(config) {
            Some(dir) => Some(format!("file:{}", dir.display())),
            None => config.infobase_memory_address(&base_path),
        },
        source_sets,
        provider: None,
        extensions: None,
    })
}

/// Сколько файлов каждого набора изменилось с последнего чтения и каким путём это найдено, по
/// имени набора; анализ памяти не пишет. Число `None` — сравнить не с чем: памяти нет или
/// хранилище не читается.
#[allow(clippy::type_complexity)]
fn changed_files(
    execution: &ExecutionContext,
    config: &AppConfig,
    contexts: &[SourceSetContext],
) -> Result<HashMap<String, (Option<u64>, Option<ChangeDetection>)>, AppError> {
    if contexts.is_empty() {
        return Ok(HashMap::new());
    }
    let analyses = crate::use_cases::source_changes::analyze(
        execution,
        contexts,
        &config.work_path,
        None,
        config.format == SourceFormat::Designer,
    )?;
    interrupted(execution, "during source analysis")?;
    analyses
        .into_iter()
        .map(|analysis| {
            let changed = match analysis.outcome {
                Ok(AnalysisOutcome::NoChanges) => Some(0),
                Ok(AnalysisOutcome::Changes { changes, .. }) => Some(changes.len() as u64),
                Err(analyzer::ChangeDetectionError::Interrupted) => {
                    return Err(AppError::Runtime(
                        "source analysis interrupted without a command cancellation".to_owned(),
                    ))
                }
                Ok(AnalysisOutcome::Fallback) | Err(_) => None,
            };
            Ok((
                analysis.context.name().to_owned(),
                (changed, analysis.detection),
            ))
        })
        .collect()
}

/// Отмена между вопросами к платформе: безопасная точка, после которой вопросов нет.
fn interrupted(context: &ExecutionContext, place: &str) -> Result<(), AppError> {
    match crate::use_cases::interruption::pending_interruption_error(context, place) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// То, что знает только платформа: поколение и состав расширений.
pub(crate) fn read_platform(
    context: &ExecutionContext,
    config: &AppConfig,
    status: &mut InfobaseStatus,
) -> Result<(), AppError> {
    interrupted(context, "before reading the infobase")?;
    match context.with_private_read(&config.work_path, |read| query(read, config, status)) {
        // Как и отказ допуска, недоступность рабочего каталога касается только этой ИБ.
        Err(AppError::Runtime(reason)) => {
            status.mark_unavailable(reason);
            Ok(())
        }
        result => result,
    }
}

fn query(
    context: &ExecutionContext,
    config: &AppConfig,
    status: &mut InfobaseStatus,
) -> Result<(), AppError> {
    let inventory = SourceSetInventory::new(config);
    let packages = inventory.configuration_packages();
    let mut project = Vec::new();
    let phase = Instant::now();
    let has_extensions = packages.iter().any(|(_, name)| name.is_some());
    let asker = Asker::open(context, config, has_extensions);
    let (tool, mut asker) = match asker {
        Ok(asker) => (Some(asker.tool), Ok(asker)),
        Err((tool, error)) => (tool, Err(error)),
    };
    tracing::debug!(
        ?tool,
        duration_ms = phase.elapsed().as_millis(),
        "status prepare generation executor"
    );
    let mut outcome = Ok(());
    let mut deferred = Vec::new();
    for set in &mut status.source_sets {
        if let Err(error) = interrupted(context, "the configuration generation") {
            outcome = Err(error);
            break;
        }
        let Some((declared, extension)) = packages
            .iter()
            .find(|(declared, _)| declared.name == set.name)
        else {
            continue;
        };
        let memory = inventory.designer_context(&declared.name);
        let record = memory.and_then(recorded_generation);
        let scope = memory.map_or(TokenScope::OwnTool, |context| token_scope(config, context));
        // Поколение и опись относятся к одному имени в ИБ. Память остаётся у набора.
        let resolved;
        let extension = if tool == Some(Provider::Ibcmd) && config.format == SourceFormat::Designer
        {
            resolved = match resolved_extension_name(config, declared) {
                Ok(name) => name,
                Err(error) => {
                    set.recorded = record.map(Into::into);
                    set.base = Some(BaseGeneration::unanswered(tool, &error.to_string()));
                    continue;
                }
            };
            resolved.as_deref()
        } else {
            *extension
        };
        if let Some(name) = extension {
            project.push((extension_name_key(name), declared.name.as_str()));
        }
        // Два читателя файловой базы не должны удерживать её одновременно.
        // Сохраняем именно запись, по которой выбран инструмент проверки.
        if let (Some(tool), Some(saved)) = (tool, record.as_ref()) {
            if asker.is_ok()
                && scope == TokenScope::FileMain
                && TokenScope::measured(saved.tool)
                && !scope.compares(saved.tool, tool)
            {
                deferred.push((set, saved.clone()));
                continue;
            }
        }
        let extension_refusal = extension
            .and(tool)
            .and_then(|tool| extension_generation_blocker(tool, record.as_ref()));
        let phase = Instant::now();
        let generation = if let Some(reason) = extension_refusal {
            BaseGeneration::unanswered(tool, reason)
        } else {
            match asker.as_mut() {
                Ok(asker) => base_generation(
                    tool,
                    asker
                        .read(context, config, extension)
                        .as_ref()
                        .map(Option::as_deref),
                    record.as_ref(),
                    scope,
                ),
                Err(error) if extension.is_some() => {
                    BaseGeneration::unanswered(tool, &error.to_string())
                }
                Err(error) => base_generation(tool, Err(&*error), record.as_ref(), scope),
            }
        };
        tracing::debug!(?tool, source_set = %set.name, duration_ms = phase.elapsed().as_millis(), "status generation");
        // В ответ идёт именно та запись, по которой посчитан прогноз.
        set.recorded = record.map(Into::into);
        set.base = Some(generation);
    }
    // Агент поколения отдаёт и состав расширений в той же сессии, без второго процесса
    // платформы (#631).
    let phase = Instant::now();
    let in_session = match (&outcome, asker.as_mut()) {
        (Ok(()), Ok(asker)) => match interrupted(context, "the extension inventory") {
            Ok(()) => asker.extensions(config),
            Err(error) => {
                outcome = Err(error);
                None
            }
        },
        _ => None,
    };
    let mut inventory_ms = phase.elapsed().as_millis();
    // Иначе состав может открыть свою сессию. Снимаем квитанцию поколения после завершения
    // её сессии и до запроса состава.
    let phase = Instant::now();
    let provider = asker.ok().map(|asker| asker.close(context));
    tracing::debug!(
        ?tool,
        duration_ms = phase.elapsed().as_millis(),
        "status finish generation executor"
    );
    outcome?;
    if !deferred.is_empty() {
        use super::generation_reader::RecordToolAnswer;
        let mut utilities = PlatformUtilities::from_config(config);
        for (set, record) in deferred {
            let reader = Some(record.tool);
            let result = super::exchange_guard::read_for_comparison(
                context,
                config,
                &mut utilities,
                &record,
                TokenScope::FileMain,
                &format!("status-{}-record-generation", set.name),
                None,
            );
            set.base = Some(match result {
                Ok(RecordToolAnswer::Token(token)) => base_generation(
                    reader,
                    Ok(Some(&token)),
                    Some(&record),
                    TokenScope::FileMain,
                ),
                Ok(RecordToolAnswer::NoAnswer(reason)) => {
                    BaseGeneration::unanswered(reader, &reason)
                }
                Err(error) if error.cancellation().is_some() => return Err(error),
                Err(error) => BaseGeneration::unanswered(reader, &error.to_string()),
            });
            set.recorded = Some(record.into());
        }
    }
    let (mut receipt, read) = match in_session {
        Some(InventoryInSession { receipt, read }) => (Some(receipt), read),
        None => {
            interrupted(context, "the extension inventory")?;
            let phase = Instant::now();
            let inventory = read_installed(context, config);
            inventory_ms = phase.elapsed().as_millis();
            inventory
        }
    };
    if let Some(agent) = receipt
        .as_mut()
        .filter(|r| r.selected == Some(Provider::Agent))
    {
        agent.endpoint = context.opened_session();
    }
    let extension_tool = receipt.as_ref().and_then(|provider| provider.selected);
    let extensions = extensions_status(config, &project, receipt, read);
    tracing::debug!(tool = ?extension_tool, duration_ms = inventory_ms, "status extension inventory");
    status.extensions = Some(extensions);
    status.provider = provider;
    interrupted(context, "after reading the infobase")
}

/// Ответ о поколении набора и та же сверка с записью, что сделает `push`.
fn base_generation(
    tool: Option<Provider>,
    answer: Result<Option<&str>, &AppError>,
    record: Option<&GenerationRecord>,
    scope: TokenScope,
) -> BaseGeneration {
    let (token, reason) = match answer {
        Ok(Some(token)) => (Some(token.to_owned()), None),
        Ok(None) => (
            None,
            Some("the tool gave no configuration generation".to_owned()),
        ),
        Err(error) => (None, Some(error.to_string())),
    };
    let comparison = predict(record, tool.zip(token.as_deref()), scope);
    BaseGeneration {
        tool,
        token,
        comparison,
        reason,
    }
}

/// Состав расширений базы рядом с наборами расширений проекта. Имена 1С регистр не
/// различают: сопоставление без регистра, как у `pull --all`.
fn extensions_status(
    config: &AppConfig,
    project: &[(String, &str)],
    provider: Option<ProviderReceipt>,
    read: Result<Vec<ExtensionInventoryEntry>, AppError>,
) -> ExtensionsStatus {
    let installed = match read {
        Ok(installed) => installed,
        Err(error) => {
            return ExtensionsStatus {
                provider,
                installed: None,
                missing_in_base: None,
                reason: Some(error.to_string()),
            }
        }
    };
    let tool = config
        .tools
        .client_mcp
        .extension
        .as_ref()
        .map(|tool| extension_name_key(&tool.name));
    let installed: Vec<(String, _)> = installed
        .into_iter()
        .map(|extension| (extension_name_key(extension.name()), extension))
        .collect();
    let missing_in_base = project
        .iter()
        .filter(|(key, _)| !installed.iter().any(|(installed, _)| installed == key))
        .map(|(_, set)| (*set).to_owned())
        .collect();
    ExtensionsStatus {
        provider,
        installed: Some(
            installed
                .into_iter()
                .map(|(key, extension)| {
                    let (name, active) = match extension {
                        ExtensionInventoryEntry::Full(extension) => {
                            (extension.name, Some(extension.active))
                        }
                        ExtensionInventoryEntry::NameOnly { name } => (name, None),
                    };
                    InstalledExtensionStatus {
                        source_set: project
                            .iter()
                            .find(|(project, _)| *project == key)
                            .map(|(_, set)| (*set).to_owned()),
                        tool: tool.as_deref() == Some(key.as_str()),
                        active,
                        name,
                    }
                })
                .collect(),
        ),
        missing_in_base: Some(missing_in_base),
        reason: None,
    }
}

/// Кто спрашивает поколение: исполнитель `push` для этой базы, одна сессия агента на
/// базу. Процесс платформы зовёт общий читатель (`generation_reader`).
struct Asker {
    tool: Provider,
    how: How,
    receipt: ProviderReceipt,
}

enum How {
    Designer {
        binary: PathBuf,
        utilities: PlatformUtilities,
    },
    Ibcmd {
        binary: PathBuf,
        utilities: PlatformUtilities,
    },
    Agent {
        /// Сессия крупнее процесса утилиты, поэтому лежит в куче.
        handle: Box<AgentHandle>,
        wait: WaitPolicy,
    },
}

impl Asker {
    /// Исполнитель `push`, готовый спросить поколение. Отказ — исполнитель и почему ответа не
    /// будет: исполнителя нет или `push` этим исполнителем такой проект не грузит.
    fn open(
        context: &ExecutionContext,
        config: &AppConfig,
        has_extensions: bool,
    ) -> Result<Self, (Option<Provider>, AppError)> {
        if let Some(error) = crate::use_cases::build_project::unsupported_push_executor(config) {
            return Err((Some(config.selected_provider(Operation::Build)), error));
        }
        let mut utilities = PlatformUtilities::from_config(config);
        let mut plan = config.provider_plan(Operation::Build);
        // В ИБ может быть неприменённая загрузка даже при чистых исходниках.
        if has_extensions {
            config.prefer_loaded_extension_generation(&mut plan);
        }
        let selected = crate::use_cases::provider_selection::select_from(
            Some(context),
            config,
            &mut utilities,
            Operation::Build,
            plan,
        )
        .map_err(|(error, _)| (None, error))?;
        let tool = selected.provider;
        let how = match (tool, selected.location) {
            (Provider::Designer, Some(location)) => How::Designer {
                binary: location.path,
                utilities,
            },
            (Provider::Ibcmd, Some(location)) => How::Ibcmd {
                binary: location.path,
                utilities,
            },
            (Provider::Agent, location) => {
                let wait = wait_policy(context);
                let handle = transcript_log(config, &format!("status-{}", uuid::Uuid::new_v4()))
                    .and_then(|log| {
                        connect(
                            context,
                            config,
                            location.as_ref().map(|location| location.path.as_path()),
                            log,
                            &wait,
                            None,
                        )
                    })
                    .map_err(|error| (Some(tool), error))?;
                How::Agent {
                    handle: Box::new(handle),
                    wait,
                }
            }
            (other, _) => {
                return Err((
                    Some(other),
                    crate::use_cases::unimplemented_provider(Operation::Build, other),
                ))
            }
        };
        Ok(Self {
            tool,
            how,
            receipt: selected.receipt,
        })
    }

    /// Поколение основной конфигурации или расширения `extension`; `None` — ответа нет.
    fn read(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
        extension: Option<&str>,
    ) -> Result<Option<String>, AppError> {
        match &mut self.how {
            How::Designer { binary, utilities } => read_generation(
                context,
                config,
                || {
                    Ok(GenerationProcess::Designer {
                        binary,
                        runner: utilities.runner_for(UtilityType::V8),
                        log_file: designer_log_file(
                            config,
                            &format!("status-generation-{}", uuid::Uuid::new_v4()),
                        )?,
                    })
                },
                extension,
            ),
            How::Ibcmd { binary, utilities } => read_generation(
                context,
                config,
                || {
                    Ok(GenerationProcess::Ibcmd {
                        binary,
                        runner: utilities.runner_for(UtilityType::Ibcmd),
                    })
                },
                extension,
            ),
            How::Agent { handle, wait } => generation_id(handle, extension, wait).map(Some),
        }
    }

    /// Состав расширений в сессии агента поколения, если план `extensions` берёт агента;
    /// `None` — исполнитель поколения не агент или план назначил другого.
    fn extensions(&mut self, config: &AppConfig) -> Option<InventoryInSession> {
        match &mut self.how {
            How::Agent { handle, wait } => read_in_agent_session(config, handle, wait),
            How::Designer { .. } | How::Ibcmd { .. } => None,
        }
    }

    fn close(mut self, context: &ExecutionContext) -> ProviderReceipt {
        if let How::Agent { handle, wait } = self.how {
            handle.finish(context, &wait);
            self.receipt.endpoint = context.opened_session();
        }
        self.receipt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::status::{GenerationAfter, GenerationVerdict};

    fn record(tool: Provider, token: &str) -> GenerationRecord {
        GenerationRecord {
            token: token.to_owned(),
            tool,
            after: GenerationAfter::Build,
            merge_baseline: None,
            applied: true,
            recorded_at: "2026-10-06T00:00:00Z".to_owned(),
            identity: "pair".to_owned(),
        }
    }

    /// Сверка ответа с записью идёт только внутри одного инструмента, как у `push`; ответа
    /// нет — нет и сверки, записи нет — сравнивать не с чем.
    #[test]
    fn the_verdict_compares_within_the_tool_of_the_record() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let designer = record(Provider::Designer, &a);
        let failure = AppError::capability("no executor".to_owned());
        let cases = [
            (
                Some(Provider::Designer),
                Ok(Some(a.as_str())),
                Some(&designer),
                GenerationVerdict::Unchanged,
            ),
            (
                Some(Provider::Designer),
                Ok(Some(b.as_str())),
                Some(&designer),
                GenerationVerdict::MovedAhead,
            ),
            (
                Some(Provider::Ibcmd),
                Ok(Some(b.as_str())),
                Some(&designer),
                GenerationVerdict::OtherTool,
            ),
            (
                Some(Provider::Designer),
                Ok(None),
                Some(&designer),
                GenerationVerdict::NoAnswer,
            ),
            (
                None,
                Err(&failure),
                Some(&designer),
                GenerationVerdict::NoAnswer,
            ),
            (
                Some(Provider::Designer),
                Ok(Some(a.as_str())),
                None,
                GenerationVerdict::NoRecord,
            ),
        ];
        for (tool, answer, record, expected) in cases {
            assert_eq!(
                base_generation(tool, answer, record, TokenScope::OwnTool).comparison,
                expected
            );
        }
        // Конфигуратор и агент сравнимы. Ответ ibcmd за них не решает.
        for (token, expected) in [
            (a.as_str(), GenerationVerdict::Unchanged),
            (b.as_str(), GenerationVerdict::MovedAhead),
        ] {
            assert_eq!(
                base_generation(
                    Some(Provider::Agent),
                    Ok(Some(token)),
                    Some(&designer),
                    TokenScope::FileMain
                )
                .comparison,
                expected
            );
            assert_eq!(
                base_generation(
                    Some(Provider::Ibcmd),
                    Ok(Some(token)),
                    Some(&designer),
                    TokenScope::FileMain
                )
                .comparison,
                GenerationVerdict::OtherTool
            );
        }
        assert_eq!(
            base_generation(
                Some(Provider::Designer),
                Ok(None),
                Some(&designer),
                TokenScope::OwnTool
            )
            .reason
            .as_deref(),
            Some("the tool gave no configuration generation")
        );
    }
}
