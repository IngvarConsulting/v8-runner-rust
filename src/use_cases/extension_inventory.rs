//! Reads and changes the extension composition of the configured infobase.
//!
//! Batch Designer can list extension names on a cluster. The agent and IBCMD
//! also read properties and change extensions.

use crate::use_cases::provider_selection::stamp_session;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::config::model::AppConfig;
use crate::domain::capability::{
    Operation, Provider, ProviderPlan, ProviderReceipt, SkippedProvider,
};
use crate::domain::extensions::{
    ExtensionInventoryEntry, ExtensionInventoryResult, ExtensionSettings, ExtensionsResult,
    ExtensionsStep, InstalledExtension, RequestedInventory,
};
use crate::platform::agent::WaitPolicy;
use crate::platform::extension_inventory::{
    is_extension_identifier, parse_extension_inventory, read_applied_extension_descriptor,
};
use crate::platform::ibcmd::{IbcmdConnection, IbcmdDsl, IbcmdError};
use crate::platform::locator::UtilityType;
use crate::platform::process::ProcessError;
use crate::platform::result::PlatformCommandResult;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::use_cases::agent_session::AgentHandle;
use crate::use_cases::context::{CommandName, ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;
use crate::use_cases::extension_agent::ExtensionAgent;
use crate::use_cases::generation_reader::LocatedTool;
use crate::use_cases::installed_extensions::{read_installed_extensions, InventorySource};
use crate::use_cases::interruption::{self, append_warnings, collecting_deferrals};
use crate::use_cases::provider_selection::{self, SelectedProvider};
use crate::use_cases::request::{ExtensionInventoryRequest, ExtensionInventoryScope};
use crate::use_cases::result::{stamp_dispatch, UseCaseError, UseCaseFailure, UseCaseResult};
use tracing::debug;

/// Единственный выход сценария: `provider_dispatched` ответа ставит отметка работы команды.
pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ExtensionInventoryRequest,
) -> UseCaseResult<ExtensionInventoryResult> {
    stamp_dispatch(
        stamp_session(run_read(context, config, request), context),
        context.work(),
    )
}

fn run_read(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ExtensionInventoryRequest,
) -> UseCaseResult<ExtensionInventoryResult> {
    debug!(
        command = context.command().as_str(),
        "executing extension inventory use case"
    );
    let started = Instant::now();
    // Имя проверяется до подключения и до запуска утилиты: иначе пустое имя доходило
    // до платформы и возвращалось жалобой на перечень, в котором его нет.
    if let ExtensionInventoryScope::Named { name } = &request.scope {
        validate_name(name).map_err(UseCaseFailure::without_payload)?;
    }
    let mut utilities = PlatformUtilities::from_config(config);
    let action = match request.scope {
        ExtensionInventoryScope::All => ExtensionAction::List,
        ExtensionInventoryScope::Named { .. } => ExtensionAction::RequiresAgentOrIbcmd("info"),
    };
    let selected = select_executor(config, &mut utilities, action)
        .map_err(|(error, _receipt)| UseCaseFailure::without_payload(error))?;
    let receipt = selected.receipt;
    let executor = Executor::of(selected.provider, selected.location, config)
        .map_err(UseCaseFailure::without_payload)?;
    if request.dry_run {
        // Reading the composition starts the platform, authenticates and leaves a journal
        // trace, so the read is previewed like any change: the target and the account are
        // named, and nothing is asked of the platform yet.
        return Ok(ExtensionInventoryResult {
            provider: Some(receipt),
            ok: true,
            provider_dispatched: false,
            requested: requested(&request.scope),
            plan: Some(format!(
                "would read {} of {} via {}",
                match &request.scope {
                    ExtensionInventoryScope::All => "every installed extension".to_owned(),
                    ExtensionInventoryScope::Named { name } => format!("extension '{name}'"),
                },
                executor.target_label(config),
                executor.label()
            )),
            extensions: Vec::new(),
            duration_ms: started.elapsed().as_millis() as u64,
        });
    }

    // Открытие сессии и отказ до запуска `ibcmd` работы не дают и отвечают общей формой
    // отказа; всё, что случилось после, отвечает формой чтения: вызывающий узнаёт из неё,
    // что платформа запрос получила.
    let outcome = context.with_private_read(&config.work_path, |read| {
        read_extensions(read, config, request, executor, &utilities)
    });
    let (extensions, failure) = match outcome {
        Ok(extensions) => (extensions, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    let result = ExtensionInventoryResult {
        provider: Some(receipt),
        ok: failure.is_none(),
        provider_dispatched: false,
        requested: requested(&request.scope),
        plan: None,
        extensions,
        duration_ms: started.elapsed().as_millis() as u64,
    };
    match failure {
        None => Ok(result),
        Some(error) => Err(UseCaseFailure::after_possible_work(
            error,
            context.work(),
            || result,
        )),
    }
}

/// Состав расширений базы — для `status` и `upload .cfe`; у имён от Конфигуратора нет
/// активности: тот же выбор исполнителя и то
/// же чтение, что у `extensions list`, без снимков ради префиксов. Квитанция — `None`, если
/// выбор не начинался.
pub(crate) fn read_installed(
    context: &ExecutionContext,
    config: &AppConfig,
) -> (
    Option<ProviderReceipt>,
    Result<Vec<ExtensionInventoryEntry>, AppError>,
) {
    let mut utilities = PlatformUtilities::from_config(config);
    let selected = match select_executor(config, &mut utilities, ExtensionAction::List) {
        Ok(selected) => selected,
        Err((error, receipt)) => return (Some(receipt), Err(error)),
    };
    let read = Executor::of(selected.provider, selected.location, config).and_then(|executor| {
        read_extensions(
            context,
            config,
            &ExtensionInventoryRequest {
                scope: ExtensionInventoryScope::All,
                dry_run: false,
            },
            executor,
            &utilities,
        )
    });
    (Some(selected.receipt), read)
}

/// Состав, прочитанный в сессии агента, которую команда уже держит.
pub(crate) struct InventoryInSession {
    /// Квитанция агента; точку входа ставит вызывающий, когда сессия закрыта.
    pub receipt: ProviderReceipt,
    pub read: Result<Vec<ExtensionInventoryEntry>, AppError>,
}

/// Состав расширений в сессии агента, которую команда уже держит (#631): тем же агентом и
/// без второго процесса платформы, если план `extensions` берёт агента. `None` — не берёт
/// (ключ `providers.extensions` назначил другого), и состав читает свой исполнитель
/// ([`read_installed`]).
pub(crate) fn read_in_agent_session(
    config: &AppConfig,
    handle: &mut AgentHandle,
    wait: &WaitPolicy,
) -> Option<InventoryInSession> {
    let plan = config.provider_plan(Operation::Extensions);
    if plan.first() != Some(Provider::Agent) {
        return None;
    }
    let read = ExtensionAgent::inventory_on(handle, wait, None).map(|extensions| {
        extensions
            .into_iter()
            .map(ExtensionInventoryEntry::Full)
            .collect()
    });
    Some(InventoryInSession {
        receipt: plan.receipt_for(Provider::Agent, Vec::new()),
        read,
    })
}

/// Состав расширений у исполнителя. Ошибка — какой бы она ни была — возвращается как есть:
/// какой формой на неё ответить, решает отметка работы у вызывающего.
fn read_extensions(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ExtensionInventoryRequest,
    executor: Executor,
    utilities: &PlatformUtilities,
) -> Result<Vec<ExtensionInventoryEntry>, AppError> {
    let extensions = match executor {
        Executor::Designer { binary } => {
            let names = read_installed_extensions(
                context,
                config,
                Operation::Extensions,
                InventorySource::Selected {
                    tool: LocatedTool {
                        provider: Provider::Designer,
                        binary: Some(&binary),
                    },
                    utilities,
                },
            )?;
            return Ok(names
                .into_iter()
                .map(|name| ExtensionInventoryEntry::NameOnly { name })
                .collect());
        }
        Executor::Agent { v8 } => {
            let mut agent = ExtensionAgent::open(context, config, v8.as_deref())?;
            let inventory = agent.inventory(match &request.scope {
                ExtensionInventoryScope::All => None,
                ExtensionInventoryScope::Named { name } => Some(name.as_str()),
            });
            agent.close(context);
            let extensions = inventory?;
            ensure_requested_record(&extensions, request)?;
            extensions
        }
        Executor::Ibcmd { binary, .. } => {
            let dsl = build_ibcmd_dsl(
                context,
                config,
                &binary,
                utilities.runner_for(UtilityType::Ibcmd),
                InterruptionSafetyClass::GracefulThenKill,
            )?;
            let subject = inventory_subject(&request.scope);

            let platform_result = match &request.scope {
                ExtensionInventoryScope::All => dsl.infobase_extension_list(),
                ExtensionInventoryScope::Named { name } => dsl.infobase_extension_info(name),
            }
            .map_err(|error| snapshot_dispatch_error(error, "read", &subject))?;

            validate_snapshot_step(&platform_result, "read", &subject)?;
            if let Some(error) = inventory_interrupted(context) {
                return Err(error);
            }
            let mut extensions = read_inventory(&platform_result, request)?;
            // Только list/info запрашивают префиксы применённых расширений.
            if let (CommandName::Extensions, Some(dir)) = (context.command(), &context.read_dir) {
                attest_applied_prefixes(context, dir, request, &dsl, &mut extensions)?;
            }
            extensions
        }
    };
    Ok(extensions
        .into_iter()
        .map(ExtensionInventoryEntry::Full)
        .collect())
}

/// The list/info command omits NamePrefix. Save the *applied database* CFE for
/// every returned record, export its descriptor, then verify the list has not
/// changed while the slower snapshots were read. Never substitute a working
/// configuration export: upload without apply makes that a different state.
fn attest_applied_prefixes(
    context: &ExecutionContext,
    dir: &Path,
    request: &ExtensionInventoryRequest,
    dsl: &IbcmdDsl<'_>,
    extensions: &mut [InstalledExtension],
) -> Result<(), AppError> {
    if extensions.is_empty() {
        return Ok(());
    }
    for (index, extension) in extensions.iter_mut().enumerate() {
        let subject = format!("extension '{}'", extension.name);
        if let Some(error) = inventory_interrupted(context) {
            return Err(error);
        }
        let entry = dir.join(index.to_string());
        let xml = entry.join("xml");
        fs::create_dir_all(&xml).map_err(|error| {
            AppError::Runtime(format!("cannot prepare extension snapshot: {error}"))
        })?;
        let saved = entry.join("applied.cfe");
        let save = dsl
            .config_save(&saved, true, Some(&extension.name))
            .map_err(|error| snapshot_dispatch_error(error, "save", &subject))?;
        validate_snapshot_step(&save, "save", &subject)?;
        if let Some(error) = inventory_interrupted(context) {
            return Err(error);
        }
        let exported = dsl
            .config_export_file(&saved, &xml)
            .map_err(|error| snapshot_dispatch_error(error, "export", &subject))?;
        validate_snapshot_step(&exported, "export", &subject)?;
        if let Some(error) = inventory_interrupted(context) {
            return Err(error);
        }
        let descriptor = read_applied_extension_descriptor(&xml.join("Configuration.xml"))
            .map_err(|error| {
                AppError::InvalidOutput(format!(
                    "invalid applied extension descriptor for '{}': {error}",
                    extension.name
                ))
            })?;
        if !descriptor.name.eq_ignore_ascii_case(&extension.name)
            || descriptor.version != extension.version
            || descriptor.purpose != extension.purpose
        {
            return Err(AppError::InvalidOutput(format!(
                "applied extension '{}' does not agree with the platform inventory",
                extension.name
            )));
        }
        extension.name_prefix = Some(descriptor.name_prefix);
    }

    let subject = inventory_subject(&request.scope);
    let verified = match &request.scope {
        ExtensionInventoryScope::All => dsl.infobase_extension_list(),
        ExtensionInventoryScope::Named { name } => dsl.infobase_extension_info(name),
    }
    .map_err(|error| snapshot_dispatch_error(error, "re-read inventory", &subject))?;
    validate_snapshot_step(&verified, "re-read inventory", &subject)?;
    if let Some(error) = inventory_interrupted(context) {
        return Err(error);
    }
    let verified = read_inventory(&verified, request)?;
    if inventory_identity(extensions)? != inventory_identity(&verified)? {
        return Err(AppError::InvalidOutput(
            "extension inventory changed while reading applied prefixes".to_owned(),
        ));
    }
    Ok(())
}

fn inventory_subject(scope: &ExtensionInventoryScope) -> String {
    match scope {
        ExtensionInventoryScope::All => "all installed extensions".to_owned(),
        ExtensionInventoryScope::Named { name } => format!("extension '{name}'"),
    }
}

/// Отмена между шагами чтения: безопасная точка, после которой чтение не продолжается.
fn inventory_interrupted(context: &ExecutionContext) -> Option<AppError> {
    interruption::pending_interruption_error(context, "while reading the extension inventory")
}

fn snapshot_dispatch_error(error: IbcmdError, step: &str, subject: &str) -> AppError {
    if let IbcmdError::Spawn(ProcessError::TimedOut { timeout_ms, .. }) = error {
        return AppError::TimedOut(format!(
            "extension inventory {step} timed out after {timeout_ms} ms"
        ));
    }
    let error = AppError::from(error);
    // Отмену называет сама ошибка процесса: сигнал, пришедший во время чужого отказа,
    // отказа отменой не делает.
    if error.cancellation().is_some() {
        return error.with_context(format!(
            "extension inventory {step} cancelled for {subject}"
        ));
    }
    // Отказ окружения со слоем — вопрос `ibcmd` о пользователе базы — доходит со своим слоем,
    // а не общим сбоем платформы.
    if matches!(error, AppError::InfobaseBusy(_)) || error.environment_layer().is_some() {
        return error.with_context(format!("extension inventory {step} failed for {subject}"));
    }
    AppError::Platform(format!("extension inventory {step} failed for {subject}"))
}

fn validate_snapshot_step(
    result: &PlatformCommandResult,
    step: &str,
    subject: &str,
) -> Result<(), AppError> {
    // A platform diagnostic may echo connection arguments and passwords.
    result.process.outcome().map_err(|code| {
        AppError::Platform(format!(
            "extension inventory {step} failed for {subject} with exit code {code}"
        ))
    })
}

fn inventory_identity(
    extensions: &[InstalledExtension],
) -> Result<BTreeMap<String, InstalledExtension>, AppError> {
    let mut by_name = BTreeMap::new();
    for extension in extensions {
        let mut without_prefix = extension.clone();
        without_prefix.name_prefix = None;
        if by_name
            .insert(extension.name.to_lowercase(), without_prefix)
            .is_some()
        {
            return Err(AppError::InvalidOutput(
                "platform extension inventory has duplicate names".to_owned(),
            ));
        }
    }
    Ok(by_name)
}

fn requested(scope: &ExtensionInventoryScope) -> RequestedInventory {
    match scope {
        ExtensionInventoryScope::All => RequestedInventory::All,
        ExtensionInventoryScope::Named { name } => RequestedInventory::Named { name: name.clone() },
    }
}

/// Отказ изменения состава через `ibcmd` называет само изменение, код выхода и вывод.
fn validate_change(verb: &str, result: &PlatformCommandResult) -> Result<(), AppError> {
    let Err(code) = result.process.outcome() else {
        return Ok(());
    };
    let mut details = vec![format!(
        "platform extension {verb} failed with exit code {code}"
    )];
    for (label, value) in [
        ("stdout", result.process.stdout.as_str()),
        ("stderr", result.process.stderr.as_str()),
    ] {
        let value = value.trim();
        if !value.is_empty() {
            details.push(format!("{label}: {value}"));
        }
    }
    Err(AppError::Platform(details.join("; ")))
}

/// Reads the inventory, and for a named request proves the record is the one asked for.
///
/// Имя расширения — идентификатор 1С: буква или подчёркивание в начале, дальше буквы,
/// цифры и подчёркивания. Пустая строка и пробелы именем не являются.
/// The platform answers `info --name` with the same record shape as `list`, so without
/// this check a renamed or substituted record would be reported as the requested one.
fn read_inventory(
    result: &PlatformCommandResult,
    request: &ExtensionInventoryRequest,
) -> Result<Vec<InstalledExtension>, AppError> {
    let extensions = parse_extension_inventory(&result.process.stdout).map_err(|error| {
        AppError::InvalidOutput(format!(
            "cannot read the platform extension inventory: {error}"
        ))
    })?;
    ensure_requested_record(&extensions, request)?;
    Ok(extensions)
}

fn ensure_requested_record(
    extensions: &[InstalledExtension],
    request: &ExtensionInventoryRequest,
) -> Result<(), AppError> {
    if let ExtensionInventoryScope::Named { name } = &request.scope {
        if extensions.len() != 1 || !extensions[0].name.eq_ignore_ascii_case(name) {
            return Err(AppError::InvalidOutput(format!(
                "platform did not report exactly the requested extension '{name}'"
            )));
        }
    }
    Ok(())
}

pub(crate) enum ExtensionAction<'a> {
    List,
    CreateFromSet { dry_run: bool },
    RequiresAgentOrIbcmd(&'a str),
}

pub(crate) fn select_executor(
    config: &AppConfig,
    utilities: &mut PlatformUtilities,
    action: ExtensionAction<'_>,
) -> Result<SelectedProvider, (AppError, ProviderReceipt)> {
    let mut plan = config.provider_plan(Operation::Extensions);
    let preview = matches!(action, ExtensionAction::CreateFromSet { dry_run: true });
    let action = match action {
        ExtensionAction::List => {
            return provider_selection::select_from(
                None,
                config,
                utilities,
                Operation::Extensions,
                plan,
            )
        }
        ExtensionAction::CreateFromSet { .. } => {
            config.prefer_loaded_extension_generation(&mut plan);
            "create"
        }
        ExtensionAction::RequiresAgentOrIbcmd(action) => action,
    };
    let skip_designer = || SkippedProvider {
        provider: Provider::Designer,
        reason: designer_refusal(action).to_string(),
    };
    let skipped_designer = match &mut plan {
        ProviderPlan::Override {
            provider: Provider::Designer,
            ..
        } => {
            return Err((
                designer_refusal(action),
                plan.receipt_for_nobody(vec![skip_designer()]),
            ));
        }
        ProviderPlan::Override { .. } => false,
        ProviderPlan::Default { chain } => {
            let contains_designer = chain.contains(&Provider::Designer);
            chain.retain(|provider| *provider != Provider::Designer);
            contains_designer
        }
    };
    let select = if preview {
        provider_selection::locate_from
    } else {
        provider_selection::select_from
    };
    let mut selected = select(None, config, utilities, Operation::Extensions, plan);
    if let (true, Err((_, receipt))) = (skipped_designer, &mut selected) {
        receipt.skipped.push(skip_designer());
    }
    selected
}

pub(crate) fn designer_refusal(action: &str) -> AppError {
    AppError::capability(format!(
        "batch Designer only supports extensions list on a cluster; use the designer agent for extensions {action}"
    ))
}

/// Исполнитель семейства `extensions`: пакетный Конфигуратор — список имён,
/// `ibcmd` — утилита со своим подключением, агент — сессия.
pub(crate) enum Executor {
    Designer {
        binary: PathBuf,
    },
    Ibcmd {
        binary: PathBuf,
        connection: IbcmdConnection,
    },
    /// `v8` — утилита, которой раннер запускает своего агента; у подключённого агента и
    /// шлюза её нет.
    Agent {
        v8: Option<PathBuf>,
    },
}

impl Executor {
    /// Исполнитель по итогу выбора. Подключение `ibcmd` строится здесь и только для
    /// `ibcmd`: с ним приходит требование секции `infobase.dbms`, а агенту, который в СУБД
    /// не ходит, оно не нужно.
    pub(crate) fn of(
        provider: Provider,
        location: Option<crate::platform::locator::UtilityLocation>,
        config: &AppConfig,
    ) -> Result<Self, AppError> {
        match (provider, location) {
            (Provider::Designer, Some(location)) => Ok(Self::Designer {
                binary: location.path,
            }),
            (Provider::Agent, location) => Ok(Self::Agent {
                v8: location.map(|l| l.path),
            }),
            (Provider::Ibcmd, Some(location)) => {
                // `ibcmd` к автономному серверу не ходит: строки у него в матрице нет, и
                // жалоба на секцию `dbms` назвала бы не ту причину.
                if config.infobase.standalone.is_some() {
                    return Err(AppError::Runtime(
                        "ibcmd was selected for a target without a connection string".to_owned(),
                    ));
                }
                Ok(Self::Ibcmd {
                    binary: location.path,
                    connection: IbcmdConnection::from_infobase(&config.infobase)?,
                })
            }
            (provider @ Provider::Ibcmd, None)
            | (provider @ (Provider::Designer | Provider::IbcmdRs | Provider::Webinst), _) => {
                Err(crate::use_cases::unimplemented_provider(
                    crate::domain::capability::Operation::Extensions,
                    provider,
                ))
            }
        }
    }

    pub(crate) fn label(&self) -> String {
        match self {
            Self::Designer { binary } | Self::Ibcmd { binary, .. } => binary.display().to_string(),
            Self::Agent { .. } => "the designer agent".to_owned(),
        }
    }

    /// Цель для превью без секретов: `ibcmd` называет базу так, как пойдёт к ней сам, —
    /// файлом или базой в СУБД; агент — базу, к которой подключится, или шлюз
    /// автономного сервера.
    pub(crate) fn target_label(&self, config: &AppConfig) -> String {
        match self {
            Self::Designer { .. } => config.v8_connection().describe_target(),
            Self::Ibcmd { connection, .. } => connection.describe_target(),
            // Агента автономному серверу назначают только при объявленном SSH-шлюзе
            // (`AppConfig::missing_way`), так что шлюз есть всегда, когда есть секция.
            Self::Agent { .. } => match config
                .infobase
                .standalone
                .as_ref()
                .and_then(|standalone| standalone.gate.as_deref())
            {
                Some(gate) => format!("standalone server at {gate}"),
                None => config.v8_connection().describe_target(),
            },
        }
    }
}

/// Change to the extension composition of the infobase.
///
/// Each variant is one platform command; there is no combined "ensure" shape, because a
/// caller that means create and a caller that means update must fail differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionChangeRequest {
    Set {
        name: String,
        settings: ExtensionSettings,
    },
    Create {
        source_set: Option<String>,
        name: String,
        name_prefix: String,
        synonym: Option<String>,
        purpose: Option<String>,
    },
    Delete {
        name: String,
    },
    SetActive {
        name: String,
        active: bool,
    },
}

impl ExtensionChangeRequest {
    pub(super) fn target(&self) -> &str {
        match self {
            Self::Set { name, .. }
            | Self::Create { name, .. }
            | Self::Delete { name }
            | Self::SetActive { name, .. } => name,
        }
    }

    fn action(&self) -> &'static str {
        match self {
            Self::Set { .. } => "set",
            Self::Create { .. } => "create",
            Self::Delete { .. } => "delete",
            Self::SetActive { active: true, .. } => "activate",
            Self::SetActive { active: false, .. } => "deactivate",
        }
    }
}

pub(crate) fn create_from_set(
    config: &AppConfig,
    alias: &str,
) -> Result<ExtensionChangeRequest, AppError> {
    let set = config
        .source_sets
        .iter()
        .find(|set| {
            set.name == alias && set.purpose == crate::config::model::SourceSetPurpose::Extension
        })
        .ok_or_else(|| AppError::Validation(format!("unknown extension source-set '{alias}'")))?;
    if config.format != crate::config::model::SourceFormat::Designer {
        return Err(AppError::Validation(
            "extensions create --source-set requires Designer Configuration.xml".to_owned(),
        ));
    }
    let path = super::extension_identity::extension_descriptor_path(
        config.format,
        &set.root_in(&config.base_path),
    );
    let descriptor = read_applied_extension_descriptor(&path).map_err(|error| {
        AppError::Validation(format!("cannot create extension from '{alias}': {error}"))
    })?;
    if !is_extension_identifier(&descriptor.name) {
        return Err(AppError::Validation(format!(
            "invalid extension Name in '{alias}'"
        )));
    }
    Ok(ExtensionChangeRequest::Create {
        source_set: Some(alias.to_owned()),
        name: descriptor.name,
        name_prefix: descriptor.name_prefix,
        purpose: Some(descriptor.purpose),
        synonym: None,
    })
}

pub(super) fn create_for_push(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &std::path::Path,
    runner: &dyn crate::platform::process::ProcessRunner,
    request: &ExtensionChangeRequest,
) -> Result<Vec<String>, AppError> {
    let ExtensionChangeRequest::Create {
        name,
        name_prefix,
        synonym,
        purpose,
        ..
    } = request
    else {
        unreachable!("only create requests are prepared by push")
    };
    if let Some(error) =
        interruption::pending_interruption_error(context, "before extension creation")
    {
        return Err(error);
    }
    let dsl = build_ibcmd_dsl(
        context,
        config,
        binary,
        runner,
        InterruptionSafetyClass::CriticalNonAbortable,
    )?;
    collecting_deferrals(|deferrals| {
        let result = dsl.infobase_extension_create(
            name,
            name_prefix,
            synonym.as_deref(),
            purpose.as_deref(),
        )?;
        deferrals.note_result("extension create", &result);
        validate_change("create", &result)
    })
    .map(|(_, warnings)| warnings)
}

fn validate_name(name: &str) -> Result<(), AppError> {
    if !is_extension_identifier(name) {
        return Err(AppError::Validation(
            "--name must be a non-empty 1C identifier".to_owned(),
        ));
    }
    Ok(())
}

/// Не спрашиваем о потере данных, если настройки исключают удаление.
pub(crate) fn validate_delete(config: &AppConfig, name: &str) -> Result<(), AppError> {
    validate_name(name)?;
    if !config
        .provider_plan(Operation::Extensions)
        .candidates()
        .contains(&Provider::Ibcmd)
    {
        return Err(AppError::capability(
            "extensions delete requires ibcmd; agent and designer cannot safely delete extensions"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Applies one change to the extension composition of the configured infobase.
/// Единственный выход сценария: `provider_dispatched` ответа ставит отметка работы команды.
pub fn change(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ExtensionChangeRequest,
    dry_run: bool,
) -> UseCaseResult<ExtensionsResult> {
    stamp_dispatch(
        stamp_session(run_change(context, config, request, dry_run), context),
        context.work(),
    )
}

fn run_change(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ExtensionChangeRequest,
    dry_run: bool,
) -> UseCaseResult<ExtensionsResult> {
    debug!(
        command = context.command().as_str(),
        action = request.action(),
        "executing extension composition change"
    );
    let started = Instant::now();
    let mut utilities = PlatformUtilities::from_config(config);
    let selected = if matches!(request, ExtensionChangeRequest::Delete { .. }) {
        let mut plan = config.provider_plan(Operation::Extensions);
        if let ProviderPlan::Default { chain } = &mut plan {
            chain.retain(|provider| *provider == Provider::Ibcmd);
        }
        provider_selection::select_from(None, config, &mut utilities, Operation::Extensions, plan)
    } else {
        validate_name(request.target()).map_err(UseCaseFailure::without_payload)?;
        let action = match request {
            ExtensionChangeRequest::Create {
                source_set: Some(_),
                ..
            } => ExtensionAction::CreateFromSet { dry_run },
            _ => ExtensionAction::RequiresAgentOrIbcmd(request.action()),
        };
        select_executor(config, &mut utilities, action)
    }
    .map_err(|(error, _receipt)| UseCaseFailure::without_payload(error))?;
    let receipt = selected.receipt;
    let executor = Executor::of(selected.provider, selected.location, config)
        .map_err(UseCaseFailure::without_payload)?;
    if dry_run {
        return Ok(ExtensionsResult {
            provider: Some(receipt),
            ok: true,
            provider_dispatched: false,
            steps: vec![ExtensionsStep {
                target: request.target().to_owned(),
                action: request.action().to_owned(),
                ok: true,
                message: Some(format!(
                    "would {} '{}' in {} via {}",
                    request.action(),
                    request.target(),
                    executor.target_label(config),
                    executor.label()
                )),
                duration_ms: 0,
            }],
            duration_ms: started.elapsed().as_millis() as u64,
        });
    }

    // Подпись действия одна для обоих исполнителей: ею предупреждение называет отмену,
    // которую запись отложила и пережила.
    let action = format!("extension {}", request.action());
    let outcome = collecting_deferrals(|deferrals| match executor {
        Executor::Designer { .. } => Err(designer_refusal(request.action())),
        Executor::Agent { v8 } => {
            let mut agent = ExtensionAgent::open(context, config, v8.as_deref())?;
            let outcome = match request {
                ExtensionChangeRequest::Create {
                    name,
                    name_prefix,
                    synonym,
                    purpose,
                    ..
                } => agent.create(
                    &action,
                    name,
                    name_prefix,
                    synonym.as_deref(),
                    purpose.as_deref(),
                    deferrals,
                ),
                ExtensionChangeRequest::Delete { .. } => unreachable!("deletion requires ibcmd"),
                ExtensionChangeRequest::Set { name, settings } => {
                    agent.set_properties(&action, name, *settings, deferrals)
                }
                ExtensionChangeRequest::SetActive { name, active } => {
                    agent.set_active(&action, name, *active, deferrals)
                }
            };
            agent.close(context);
            outcome
        }
        Executor::Ibcmd { binary, .. } => {
            let dsl = build_ibcmd_dsl(
                context,
                config,
                &binary,
                utilities.runner_for(UtilityType::Ibcmd),
                InterruptionSafetyClass::CriticalNonAbortable,
            )?;
            let platform_result = match request {
                ExtensionChangeRequest::Create {
                    name,
                    name_prefix,
                    synonym,
                    purpose,
                    ..
                } => dsl.infobase_extension_create(
                    name,
                    name_prefix,
                    synonym.as_deref(),
                    purpose.as_deref(),
                ),
                ExtensionChangeRequest::Set { name, settings } => {
                    dsl.infobase_extension_set_properties(name, *settings)
                }
                ExtensionChangeRequest::Delete { name } => {
                    let disabled = dsl.infobase_extension_set_active(name, false)?;
                    deferrals.note_result("extension deactivate", &disabled);
                    validate_change("deactivate", &disabled)?;
                    return dsl.infobase_extension_delete(name).map_err(AppError::from)
                        .and_then(|result| {
                            deferrals.note_result(&action, &result);
                            validate_change("delete", &result)
                        }).map_err(|error| AppError::Runtime(format!(
                            "extension '{name}' was deactivated; deletion was not confirmed: {error}")));
                }
                ExtensionChangeRequest::SetActive { name, active } => {
                    dsl.infobase_extension_set_active(name, *active)
                }
            };
            let result = platform_result.map_err(AppError::from)?;
            deferrals.note_result(&action, &result);
            validate_change(request.action(), &result)
        }
    });

    let step_duration = started.elapsed().as_millis() as u64;
    match outcome {
        // Отмену, которую запись отложила и пережила, называет сообщение шага.
        Ok(((), mut warnings)) => {
            if let ExtensionChangeRequest::Create {
                source_set: Some(alias),
                name,
                ..
            } = request
            {
                if let Err(error) = super::exchange_guard::remember_created_extension(
                    context,
                    config,
                    alias,
                    name,
                    selected.provider,
                ) {
                    warnings.push(format!(
                        "extension created; generation was not confirmed: {error}"
                    ));
                }
            }
            Ok(ExtensionsResult {
                provider: Some(receipt.clone()),
                ok: true,
                provider_dispatched: false,
                steps: vec![ExtensionsStep {
                    target: request.target().to_owned(),
                    action: request.action().to_owned(),
                    ok: true,
                    message: (!warnings.is_empty())
                        .then(|| append_warnings(String::new(), &warnings)),
                    duration_ms: step_duration,
                }],
                duration_ms: started.elapsed().as_millis() as u64,
            })
        }
        Err(error) => {
            let payload = ExtensionsResult {
                provider: Some(receipt.clone()),
                ok: false,
                provider_dispatched: false,
                steps: vec![ExtensionsStep {
                    target: request.target().to_owned(),
                    action: request.action().to_owned(),
                    ok: false,
                    message: Some(error.to_string()),
                    duration_ms: step_duration,
                }],
                duration_ms: started.elapsed().as_millis() as u64,
            };
            Err(UseCaseFailure::with_payload(
                UseCaseError::from(error),
                payload,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{read_inventory, ExtensionChangeRequest};
    use crate::platform::process::ProcessResult;
    use crate::platform::result::PlatformCommandResult;
    use crate::use_cases::request::{ExtensionInventoryRequest, ExtensionInventoryScope};

    #[test]
    fn snapshot_preserves_infobase_user() {
        use crate::support::error::EnvironmentLayer;
        let error = super::snapshot_dispatch_error(
            super::IbcmdError::UnansweredQuestion {
                target: "base".into(),
                question: "user?".into(),
            },
            "read",
            "extensions",
        );
        assert_eq!(
            error.environment_layer(),
            Some(EnvironmentLayer::InfobaseUser)
        );
    }

    fn platform_result(stdout: &str) -> PlatformCommandResult {
        PlatformCommandResult {
            process: ProcessResult {
                exit_code: 0,
                stdout: stdout.to_owned(),
                stderr: String::new(),
                interruption: None,
            },
            platform_log_path: None,
            platform_log: None,
            platform_log_read_error: None,
        }
    }

    /// Изменение состава через `ibcmd`, отложившее отмену: удача называет её в сообщении
    /// шага, а отказ открывает ею свой текст, раньше слов `ibcmd`.
    #[cfg(unix)]
    #[test]
    fn a_change_through_ibcmd_names_the_cancellation_it_deferred() {
        use crate::platform::process::HeldCommand;
        use crate::use_cases::context::{CommandName, ExecutionContext};
        use std::os::unix::fs::PermissionsExt;
        use tokio_util::sync::CancellationToken;

        for (exit_code, ok, wording) in [
            (
                0,
                true,
                "extension create completed successfully after cancellation request",
            ),
            (
                17,
                false,
                "extension create ended after cancellation request",
            ),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let ibcmd = dir.path().join("ibcmd");
            let held = HeldCommand::in_dir(dir.path());
            std::fs::write(
                &ibcmd,
                format!(
                    "#!/bin/sh\nargs=\"$*\"\n{}exit 0\n",
                    held.script_branch("extension create", exit_code)
                ),
            )
            .expect("ibcmd script");
            std::fs::set_permissions(&ibcmd, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
            let config = config_with_ibcmd(dir.path(), &ibcmd);
            let request = ExtensionChangeRequest::Create {
                source_set: None,
                name: "Проба".to_owned(),
                name_prefix: "Пр_".to_owned(),
                synonym: None,
                purpose: None,
            };
            let cancellation = CancellationToken::new();

            let outcome = held.interrupt_during(cancellation.clone(), || {
                super::change(
                    &ExecutionContext::cli(CommandName::Extensions).with_cancellation(cancellation),
                    &config,
                    &request,
                    false,
                )
            });

            let result = match outcome {
                Ok(result) => result,
                Err(failure) => failure.payload.expect("payload"),
            };
            let step = &result.steps[0];
            assert_eq!(step.ok, ok, "{step:?}");
            let message = step.message.as_deref().expect("step message");
            let deferral = message
                .find(wording)
                .unwrap_or_else(|| panic!("the deferral is not named: {message}"));
            if !ok {
                let failure = message
                    .find("platform extension create failed with exit code 17")
                    .unwrap_or_else(|| panic!("the failure is not named: {message}"));
                assert!(deferral < failure, "{message}");
            }
        }
    }

    /// Проект без наборов исходников: состав расширений меняет `ibcmd` из `tools.platform`.
    #[cfg(unix)]
    fn config_with_ibcmd(
        root: &std::path::Path,
        ibcmd: &std::path::Path,
    ) -> crate::config::model::AppConfig {
        use crate::config::model::{
            AppConfig, PlatformToolConfig, SourceFormat, TestsConfig, ToolsConfig,
        };
        AppConfig {
            local_path: root.join(".local"),
            project_file: crate::config::model::default_project_file(),
            base_path: root.to_path_buf(),
            work_path: root.to_path_buf(),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            source_sets: vec![],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: Some(ibcmd.to_path_buf()),
                    strict: false,
                    version: None,
                },
                ..ToolsConfig::default()
            },
            tests: TestsConfig::default(),
        }
    }

    const ONE: &str = "name                         : \"Проба\"\nversion                      : \nactive                       : yes\npurpose                      : add-on\nsafe-mode                    : yes\nsecurity-profile-name        : \nunsafe-action-protection     : yes\nused-in-distributed-infobase : no\nscope                        : infobase\nhash-sum                     : \"9hfFb6YVX2OwLKZaL1L69Eq0Vrg=\"\n";

    #[test]
    fn a_named_read_refuses_a_record_that_is_not_the_requested_one() {
        let request = ExtensionInventoryRequest {
            dry_run: false,
            scope: ExtensionInventoryScope::Named {
                name: "Другая".to_owned(),
            },
        };

        let error = read_inventory(&platform_result(ONE), &request).expect_err("refusal");

        assert!(error.to_string().contains("Другая"), "{error}");
    }

    #[test]
    fn a_named_read_accepts_the_requested_record() {
        let request = ExtensionInventoryRequest {
            dry_run: false,
            scope: ExtensionInventoryScope::Named {
                name: "Проба".to_owned(),
            },
        };

        let extensions = read_inventory(&platform_result(ONE), &request).expect("inventory");

        assert_eq!(extensions.len(), 1);
        assert_eq!(extensions[0].name, "Проба");
    }

    #[test]
    fn a_named_read_refuses_a_second_unrequested_record() {
        let request = ExtensionInventoryRequest {
            dry_run: false,
            scope: ExtensionInventoryScope::Named {
                name: "Проба".to_owned(),
            },
        };
        let extra = ONE.replace("Проба", "Другая");
        let error = read_inventory(&platform_result(&format!("{ONE}\n{extra}")), &request)
            .expect_err("named reply must have exactly one record");
        assert!(error.to_string().contains("exactly"), "{error}");
    }

    #[test]
    fn an_empty_infobase_reads_as_an_empty_inventory() {
        let request = ExtensionInventoryRequest {
            dry_run: false,
            scope: ExtensionInventoryScope::All,
        };

        let extensions = read_inventory(&platform_result(""), &request).expect("inventory");

        assert!(extensions.is_empty());
    }
}
