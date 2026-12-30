use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio_util::sync::CancellationToken;
use tracing::info;

use crate::cli::args::SessionsMode;
use crate::cli::args::{
    ArtifactsArgs, BuildArgs, Command, ConvertArgs, DesignerConfigSyntaxArgs,
    DesignerModulesSyntaxArgs, DirectLaunchOptionsArgs, DistArgs, DumpArgs, ExtensionsArgs,
    ExtensionsCommand, InfobaseArgs, InfobaseCommand, InfobaseConfigurationCommand,
    InfobaseConfigurationExportArgs, InfobaseRestoreArgs, LaunchArgs, LaunchOptionsArgs, LoadArgs,
    PreviousDumpMode, SyntaxArgs, SyntaxTarget, TestArgs, TestLaunchOptionsArgs, TestRunner,
    TestScope, TestVaArgs, TestYaxunitArgs, ToolsArgs, ToolsCommand, ToolsDownloadArgs,
    ToolsDownloadCommand,
};
use crate::cli::output::{
    failure_envelope, pre_dispatch_error_envelope, print_command_use_case_error, with_cli_error,
};
use crate::cli::signal::CliSignalGuard;
use crate::command_envelope::{test_envelope, Envelope};
use crate::config::model::{AppConfig, SourceFormat};
use crate::domain::artifact::{
    ArtifactRef, ArtifactSet, ARTIFACT_ROLE_PACKAGE_FILE, ARTIFACT_ROLE_PLATFORM_LOG,
};
use crate::domain::artifacts::{
    ArtifactBuildMetadata, ArtifactBuildMode, ArtifactsResult, MakeAllResult,
};
use crate::domain::build::{BuildMode, BuildResult};
use crate::domain::capability::ProviderReceipt;
use crate::domain::convert::{ConvertDirection, ConvertResult, ConvertScope};
use crate::domain::dump::{DumpResult, PullAllResult, ReportedDumpMode};
use crate::domain::execution::{
    ExecutionError, ExecutionInterruptionDetails, ExecutionInterruptionKind,
    ExecutionInterruptionPhase, ExecutionOutcome, ExecutionStepStatus, StepResult,
};
use crate::domain::infobase_export::{
    ConfigurationState, ConfigurationSubject, DistRequest, DistResult, DownloadAllResult,
    ExportConfigurationPackageRequest, ExportConfigurationPackageResult,
    ExportInfobaseSnapshotRequest, ExportInfobaseSnapshotResult, InfobaseTransferPhase,
    RestoreInfobaseSnapshotRequest, RestoreInfobaseSnapshotResult, RestoreTargetMode,
    TransferArtifactKind,
};
use crate::domain::init::{InitResult, InitStep, InitStepStatus};
use crate::domain::issue::{Issue, IssueSeverity};
use crate::domain::launch::{LaunchMode, LaunchResult, LaunchVia};
use crate::domain::load::{
    CompatibilityState, LoadExecutionMetadata, LoadMode, LoadResult, LoadTargetKind,
    UploadArtifactType,
};
use crate::domain::next_step::NextStep;
use crate::domain::runner::{
    launch_key_alias_matches, ExecutionPolicy, ExternalEpfWaitOptions, LaunchClientModeRequest,
    LaunchOptions, RunnerKind, RunnerOutputFormat, RunnerProfile,
};
use crate::domain::syntax::{SyntaxCheckResult, SyntaxCheckStatus};
use crate::domain::test::{RetainedPaths, TestReport, TestRunResult, TestStatus, TestTarget};
use crate::domain::tools_download::{
    ToolDownloadTarget, ToolExtensionInstallMode, ToolReleaseChannel, ToolsDownloadResult,
};
use crate::output::presenter::Presenter;
use crate::output::text::{TimelineItem, TimelineStatus};
use crate::support::error::AppError;
use crate::support::path::is_safe_path_segment;
use crate::use_cases::apply::sessions::{self, SessionsGate, SessionsPolicy};
use crate::use_cases::artifacts;
use crate::use_cases::build_project;
use crate::use_cases::check_syntax;
use crate::use_cases::configure_extensions;
use crate::use_cases::context::{shell_word, CommandLineTarget, CommandName, ExecutionContext};
use crate::use_cases::convert_sources;
use crate::use_cases::dump_config;
use crate::use_cases::extension_inventory;
use crate::use_cases::extension_inventory::ExtensionChangeRequest;
use crate::use_cases::infobase_export;
use crate::use_cases::infobase_lock::{BaseAccess, InfobaseLock};
use crate::use_cases::init_project::{self, InitRequest};
use crate::use_cases::interruption::record_cancellation;
use crate::use_cases::launch_app;
use crate::use_cases::load_artifact;
use crate::use_cases::request::{
    effective_test_timeouts, ApplyPolicy, ArtifactsModeRequest, ArtifactsRequest, BuildRequest,
    ClientMcpAddonRequest, ClientMcpMode, ClientMcpOptionsRequest, ConfigureExtensionsRequest,
    ConvertRequest, ConvertScopeRequest, DesignerClientScope, DesignerClientScopes,
    DesignerConfigCheck, DesignerConfigChecks, DesignerConfigSyntaxRequest, DownloadAllRequest,
    DumpModeRequest, DumpRequest, ExtensionInventoryRequest, ExtensionInventoryScope, ForceWayOut,
    LaunchRequest, LaunchTargetRequest, LoadRequest, MakeAllRequest, PullAllRequest, PushMode,
    SyntaxExtensionScope, SyntaxRequest, SyntaxTargetRequest, TestRequest, TestScopeRequest,
    ToolsDownloadRequest,
};
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};
use crate::use_cases::run_tests;
use crate::use_cases::source_inventory::SourceSetInventory;
use crate::use_cases::tools_download;
use crate::use_cases::transport::{
    check_projection, dispatch_with_workspace_boundary, dispatch_with_workspace_lock,
    hold_source_base, BoundaryRefusal,
};

/// Executes a parsed CLI command by mapping it into transport-neutral requests and
/// rendering the resulting command output.
pub fn execute_command(
    config: &AppConfig,
    command: &Command,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
) -> Result<(), UseCaseError> {
    let cancellation = CancellationToken::new();
    let _signal_guard = CliSignalGuard::install(cancellation.clone());
    match command {
        Command::Version => unreachable!("version command is handled outside cli::execute"),
        Command::Cache(_) => unreachable!("cache clean runs without a project"),
        Command::Repo(args) => execute_repo_operation(
            config,
            args,
            command_name(command),
            presenter,
            dry_run,
            cancellation,
        ),
        Command::Bootstrap(_) => unreachable!("handled without a project"),
        Command::Config(_) | Command::ConfigInit(_) => {
            unreachable!("config commands are handled outside cli::execute")
        }
        Command::Download(_) => unreachable!("download is normalised into infobase in app::run"),
        Command::Tools(args) => execute_tools(
            config,
            args,
            required_primary_config_path(command_line.config.clone())?,
            presenter,
            cancellation,
        ),
        Command::Extensions(args) => {
            execute_extensions(config, args, presenter, dry_run, cancellation)
        }
        Command::Build(args) => {
            execute_build(config, args, command_line, presenter, dry_run, cancellation)
        }
        Command::Apply(args) => {
            execute_apply(config, args, command_line, presenter, dry_run, cancellation)
        }
        Command::Reset(args) => {
            execute_reset(config, args, command_line, presenter, dry_run, cancellation)
        }
        Command::Diff(args) => execute_diff(config, args, presenter, cancellation),
        Command::Dist(args) => execute_dist(config, args, presenter, dry_run, cancellation),
        Command::Load(args) => execute_load(config, args, presenter, dry_run, cancellation),
        Command::Test(args) => dispatch_test(config, args, presenter, cancellation),
        Command::Dump(args) => {
            execute_dump(config, args, command_line, presenter, dry_run, cancellation)
        }
        Command::Init(args) => execute_init(config, args, presenter, dry_run, cancellation),
        Command::Infobase(args) => execute_infobase(config, args, presenter, dry_run, cancellation),
        Command::Convert(args) => execute_convert(config, args, presenter, dry_run, cancellation),
        Command::Artifacts(args) => {
            execute_artifacts(config, args, presenter, dry_run, cancellation)
        }
        Command::Syntax(args) => execute_syntax(config, args, presenter, dry_run, cancellation),
        Command::Launch(args) => execute_launch(config, args, presenter, dry_run, cancellation),
        Command::Publish(args) => execute_publish(config, args, presenter, dry_run, cancellation),
        Command::Platforms { .. } => {
            execute_platforms(
                crate::use_cases::platforms::PlatformsScope::Project(config),
                presenter,
            );
            Ok(())
        }
        Command::Standalone(args) => execute_standalone(
            config,
            args.command,
            command_line,
            presenter,
            dry_run,
            cancellation,
        ),
        Command::DebugServer(args) => {
            execute_debug_server(config, args.command, presenter, dry_run, cancellation)
        }
        Command::Sessions(args) => {
            super::sessions::execute(config, &args.command, presenter, cancellation)
        }
        Command::Cluster(args) => execute_cluster(
            config,
            args.command,
            command_line,
            presenter,
            dry_run,
            cancellation,
        ),
        Command::Dbms(args) => execute_dbms(
            config,
            args.command,
            command_line,
            presenter,
            dry_run,
            cancellation,
        ),
        Command::Web(args) => execute_web(
            config,
            web_service_command(&args.command),
            command_line,
            presenter,
            dry_run,
            cancellation,
        ),
        Command::Status(_) => execute_status(config, command_line, presenter, cancellation),
        Command::RemoveBackup(_) => {
            unreachable!("the background removal is handled outside cli::execute")
        }
        Command::Agent(args) => {
            execute_agent(config, &args.command, presenter, dry_run, cancellation)
        }
    }
}

/// `platforms`: установки платформы и выбор раннера. Ничего не пишет и платформу не запускает,
/// поэтому ни рабочего каталога, ни базы не занимает.
pub(crate) fn execute_platforms(
    scope: crate::use_cases::platforms::PlatformsScope<'_>,
    presenter: &Presenter,
) {
    let (result, warnings) = crate::use_cases::platforms::execute(scope);
    if presenter.is_json() {
        let mut envelope =
            Envelope::ok(CommandName::Platforms.as_str(), result.duration_ms, result);
        envelope.warnings = warnings;
        presenter.print_envelope(&envelope);
    } else {
        render_platforms_text(&result, &warnings, presenter);
    }
}

fn render_platforms_text(
    result: &crate::domain::platforms::PlatformsResult,
    warnings: &[String],
    presenter: &Presenter,
) {
    let mut lines: Vec<String> = result
        .installations
        .iter()
        .map(|installation| {
            let components = &installation.components;
            let names: Vec<&str> = [
                (components.designer, "designer"),
                (components.thin_client, "thin client"),
                (components.ibcmd, "ibcmd"),
                (components.web_extension, "web extension"),
            ]
            .into_iter()
            .filter_map(|(present, name)| present.then_some(name))
            .collect();
            format!(
                "{} {} ({})",
                installation.version,
                installation.root.display(),
                if names.is_empty() {
                    "no components".to_owned()
                } else {
                    names.join(", ")
                }
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push("no installed platform found".to_owned());
    }
    if let Some(format) = &result.source_format {
        lines.push(format!(
            "sources format: {} ({}){}",
            format.version.as_deref().unwrap_or("unknown"),
            format.file.display(),
            format
                .release
                .as_deref()
                .map(|release| format!(", written by {release}"))
                .unwrap_or_default()
        ));
    }
    for (name, selected) in [
        ("designer", &result.selected.designer),
        ("thin client", &result.selected.thin_client),
        ("ibcmd", &result.selected.ibcmd),
    ] {
        lines.push(match selected {
            Some(selected) => format!(
                "{name}: {} ({})",
                selected.resolution.path.display(),
                match selected.chosen_by {
                    crate::domain::platforms::PlatformChoice::Version => "tools.platform.version",
                    crate::domain::platforms::PlatformChoice::SourceFormat => "sources format",
                    crate::domain::platforms::PlatformChoice::Newest => "newest",
                }
            ),
            None => format!("{name}: not found"),
        });
    }
    lines.extend(warnings.iter().map(|warning| format!("warning: {warning}")));
    presenter.print_timeline(&[
        TimelineItem::new(TimelineStatus::Succeeded, "platforms").with_detail(lines.join("\n"))
    ]);
}

/// Общий запрос истории заканчивается до первого обращения к платформе.
/// Для каждой базы свой допуск и своя квитанция агента.
fn execute_status(
    config: &AppConfig,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::use_cases::status;
    let started = Instant::now();
    let command = CommandName::Status;
    let context = super::source_history::attach(
        cli_context(config, command, cancellation.clone()).with_command_line(command_line.clone()),
        presenter,
    );
    let mut infobases = with_cli_workspace_lock(
        config,
        presenter,
        command,
        BaseAccess::Untouched,
        context.source_history().is_none(),
        || {
            status::local_status(&context, config)
                .map_err(|error| render_pre_dispatch_error(presenter, command, error))
        },
    )?;
    let mut target = config.clone();
    for base in &mut infobases {
        if let Err(error) =
            crate::config::loader::prepare_status_target(&mut target, base.name.as_deref())
        {
            base.mark_unavailable(error.to_string());
            continue;
        }
        let session = cli_context(&target, command, cancellation.clone());
        match dispatch_under_cli_workspace_lock(
            &target,
            presenter,
            command,
            BaseAccess::Reads,
            || status::read_platform(&session, &target, base),
        ) {
            Ok(result) => {
                result.map_err(|error| render_pre_dispatch_error(presenter, command, error))?
            }
            Err(refusal) => base.mark_unavailable(refusal.error.to_string()),
        }
    }
    let result = crate::domain::status::StatusResult {
        infobases,
        duration_ms: started.elapsed().as_millis() as u64,
    };
    if presenter.is_json() {
        presenter.print_envelope(&Envelope::ok(command.as_str(), result.duration_ms, result));
    } else {
        render_status_text(&result, presenter);
    }
    Ok(())
}

fn render_status_text(result: &crate::domain::status::StatusResult, presenter: &Presenter) {
    use crate::domain::status::{GenerationAfter, GenerationVerdict, MemoryState};

    let items = result
        .infobases
        .iter()
        .map(|base| {
            let title = format!(
                "{}{}",
                base.name.as_deref().unwrap_or("--infobase"),
                if base.selected && result.infobases.len() > 1 {
                    " (selected)"
                } else {
                    ""
                }
            );
            let mut lines = vec![match base.address.as_deref() {
                Some(address) => address.to_owned(),
                None => format!(
                    "{} infobase: its address is not recognized",
                    base.kind.as_str()
                ),
            }];
            for set in &base.source_sets {
                let mut facts = vec![match set.memory {
                    MemoryState::Remembered => "remembered".to_owned(),
                    MemoryState::Missing => {
                        "no memory of the infobase: push is refused, pull first".to_owned()
                    }
                    MemoryState::Foreign => "memory of another infobase or directory".to_owned(),
                    MemoryState::Unreadable => "memory cannot be read".to_owned(),
                    MemoryState::Unbound => "the infobase address cannot be remembered".to_owned(),
                }];
                if let Some(changed) = set.changed_files {
                    facts.push(format!("{changed} file(s) changed"));
                }
                if let Some(recorded) = &set.recorded {
                    facts.push(format!(
                        "generation {} after {} by {} ({})",
                        recorded.token,
                        recorded.after,
                        recorded.tool.as_str(),
                        recorded.recorded_at
                    ));
                }
                if let Some(base) = &set.base {
                    facts.push(match base.comparison {
                        GenerationVerdict::Unchanged => "the infobase is unchanged".to_owned(),
                        GenerationVerdict::MovedAhead => {
                            let token = base.token.as_deref().unwrap_or("?");
                            match set.recorded.as_ref().map(|recorded| recorded.after) {
                                // Тот же совет, что даёт сама отправка (`exchange_guard`).
                                Some(GenerationAfter::FailedBuild) => format!(
                                    "the infobase moved ahead to {token} — if the change is that failed push, push again with --force; if someone else changed the infobase, pull first"
                                ),
                                _ => format!("the infobase moved ahead to {token} — pull first"),
                            }
                        }
                        GenerationVerdict::OtherTool => format!(
                            "the infobase answers {} by another tool: not comparable",
                            base.token.as_deref().unwrap_or("?")
                        ),
                        GenerationVerdict::NoRecord => match &base.token {
                            Some(token) => format!("the infobase answers {token}"),
                            None => format!(
                                "the infobase gave no generation{}",
                                base.reason
                                    .as_deref()
                                    .map(|reason| format!(": {reason}"))
                                    .unwrap_or_default()
                            ),
                        },
                        GenerationVerdict::NoAnswer => format!(
                            "the infobase gave no generation{}",
                            base.reason
                                .as_deref()
                                .map(|reason| format!(": {reason}"))
                                .unwrap_or_default()
                        ),
                    });
                }
                lines.push(format!("{} → {}", set.name, facts.join(" · ")));
            }
            if let Some(extensions) = &base.extensions {
                match (&extensions.installed, &extensions.missing_in_base) {
                    (Some(installed), Some(missing)) => {
                        for extension in installed {
                            lines.push(format!(
                                "{} → {}: {}{}",
                                extension.source_set.as_deref().unwrap_or("—"),
                                extension.name,
                                if extension.tool {
                                    "the client MCP tool extension the runner installs itself"
                                } else if extension.source_set.is_some() {
                                    "installed in the infobase"
                                } else {
                                    "installed in the infobase, not in the project"
                                },
                                match extension.active {
                                    Some(true) => "",
                                    Some(false) => " (inactive)",
                                    None => " (activity unavailable)",
                                }
                            ));
                        }
                        for set in missing {
                            lines.push(format!(
                                "{set} → —: in the project, not installed in the infobase"
                            ));
                        }
                    }
                    _ => lines.push(format!(
                        "extensions not read: {}",
                        extensions.reason.as_deref().unwrap_or("unknown reason")
                    )),
                }
            }
            TimelineItem::new(TimelineStatus::Succeeded, title).with_detail(lines.join("\n"))
        })
        .collect::<Vec<_>>();
    presenter.print_timeline(&items);
}

fn execute_publish(
    config: &AppConfig,
    args: &crate::cli::args::PublishArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::domain::publish::PublishAction;
    use crate::use_cases::publish_infobase::{self, PublishRequest};

    let request = PublishRequest {
        action: if args.delete {
            PublishAction::Delete
        } else {
            PublishAction::Publish
        },
        prepare_debug: args
            .prepare_debug
            .as_deref()
            .map(|url| parse_debugger_url(url, "--prepare-debug"))
            .transpose()
            .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Publish, error))?,
        dry_run,
    };
    let context = cli_context(config, CommandName::Publish, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Publish,
        BaseAccess::Untouched,
        dry_run,
        || match publish_infobase::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Publish.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    render_publish_text(&result, presenter, true, Requested::from_dry_run(dry_run));
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    print_failure(
                        presenter,
                        CommandName::Publish,
                        failure.payload,
                        |result| result.duration_ms,
                        &error,
                    );
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_publish_text(
                            result,
                            presenter,
                            false,
                            Requested::from_dry_run(dry_run),
                        );
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

/// Отказ команды в JSON: с формой команды — её конвертом, без формы — общей формой отказа.
/// Форму отказ несёт, когда исполнитель уже получил работу или команда отвечает предметом.
fn print_failure<T: Serialize>(
    presenter: &Presenter,
    command: CommandName,
    payload: Option<T>,
    duration_ms: impl FnOnce(&T) -> u64,
    error: &UseCaseError,
) {
    match payload {
        Some(result) => presenter.print_envelope(&failure_envelope(
            command.as_str(),
            duration_ms(&result),
            result,
            error,
        )),
        None => presenter.print_envelope(&pre_dispatch_error_envelope(command.as_str(), error)),
    }
}

/// Что просил вызывающий: превью (`--dry-run`) или боевой прогон. Слова превью в ответе
/// берутся отсюда, а не из `provider_dispatched`: признак говорит, получил ли исполнитель
/// работу, а не было ли превью.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Requested {
    Preview,
    Apply,
}

impl Requested {
    pub(crate) fn from_dry_run(dry_run: bool) -> Self {
        if dry_run {
            Self::Preview
        } else {
            Self::Apply
        }
    }
}

fn render_publish_text(
    result: &crate::domain::publish::PublishResult,
    presenter: &Presenter,
    succeeded: bool,
    requested: Requested,
) {
    let verb = match (result.action, result.debug.is_some()) {
        (_, true) => "Web debug preparation",
        (crate::domain::publish::PublishAction::Publish, false) => "Publication",
        (crate::domain::publish::PublishAction::Delete, false) => "Publication removal",
    };
    // «Запланировано» — не стандартный исход, у него своя подпись. Превью называет запрос:
    // `provider_dispatched` говорит о работе исполнителя, а не о превью.
    let planned_label =
        (succeeded && requested == Requested::Preview).then(|| format!("{verb} planned"));
    let mut details = vec![
        format!("server: {}", result.server),
        format!("wsdir: {}", result.wsdir),
        format!("dir: {}", result.dir.display()),
    ];
    if let Some(url) = result.url.as_deref() {
        details.push(format!("url: {url}"));
    }
    if let Some(debug) = &result.debug {
        details.push(format!("IDE debugger: {}", debug.ide_url));
        if let Some(url) = &debug.debugger_url {
            details.push(format!("publication debugger: {url}"));
        }
    }
    if !result.provider_dispatched {
        details.push("provider dispatched: false".to_owned());
    }
    if let Some(plan) = &result.plan {
        details.push(format!("planned program: {}", plan.program.display()));
        details.push(format!("planned args: {}", plan.args.join(" ")));
    }
    append_if_present(
        &mut details,
        result
            .message
            .as_deref()
            .map(|message| bracketed_detail(if succeeded { "status" } else { "error" }, message)),
    );
    append_if_present(
        &mut details,
        result
            .platform_log_path
            .as_deref()
            .map(|path| format!("[diagnostic] platform log -> {}", path.display())),
    );
    details.extend(provider_receipt_details(result.provider.as_ref()));
    match planned_label {
        Some(label) => single_timeline(presenter, timeline_status(succeeded), label, details),
        None => single_timeline_outcome(presenter, timeline_status(succeeded), verb, details),
    }
}

/// Returns the canonical command identifier for a parsed CLI command.
pub fn command_name(command: &Command) -> CommandName {
    match command {
        Command::Version => unreachable!("version command does not map to execution use cases"),
        Command::Bootstrap(_) => CommandName::Bootstrap,
        Command::Cache(_) => CommandName::CacheClean,
        Command::Repo(repo) => {
            use crate::cli::args::RepoCommand;
            match repo {
                RepoCommand::Locks { .. } => CommandName::RepoLocks,
                RepoCommand::Bind { .. } => CommandName::RepoBind,
                RepoCommand::Unbind { .. } => CommandName::RepoUnbind,
                RepoCommand::Lock(_) => CommandName::RepoLock,
                RepoCommand::Unlock(_) => CommandName::RepoUnlock,
                RepoCommand::Commit { .. } => CommandName::RepoCommit,
            }
        }
        Command::Config(_) | Command::ConfigInit(_) => {
            unreachable!("config commands do not map to execution use cases")
        }
        Command::Download(_) => unreachable!("download is normalised into infobase in app::run"),
        Command::Tools(ToolsArgs {
            command: ToolsCommand::Download(_),
        }) => CommandName::ToolsDownload,
        Command::Extensions(_) => CommandName::Extensions,
        Command::Build(_) => CommandName::Build,
        Command::Apply(_) => CommandName::Apply,
        Command::Reset(_) => CommandName::Reset,
        Command::Diff(_) => CommandName::Diff,
        Command::Load(_) => CommandName::Load,
        Command::Dist(_) => CommandName::Dist,
        Command::Test(_) => CommandName::Test,
        Command::Dump(_) => CommandName::Dump,
        Command::Infobase(args) => infobase_command_name(args),
        Command::Init(_) => CommandName::Init,
        Command::Convert(_) => CommandName::Convert,
        Command::Artifacts(_) => CommandName::Artifacts,
        Command::Syntax(_) => CommandName::Syntax,
        Command::Launch(_) => CommandName::Launch,
        Command::Publish(_) => CommandName::Publish,
        Command::Platforms { .. } => CommandName::Platforms,
        Command::Standalone(args) => match args.command.service() {
            crate::cli::args::ServiceCommandArgs::Start => CommandName::StandaloneStart,
            crate::cli::args::ServiceCommandArgs::Status => CommandName::StandaloneStatus,
            crate::cli::args::ServiceCommandArgs::Stop => CommandName::StandaloneStop,
            crate::cli::args::ServiceCommandArgs::Restart => CommandName::StandaloneRestart,
        },
        Command::Sessions(args) => super::sessions::command_name(&args.command),
        Command::Cluster(args) => match args.command.service() {
            crate::cli::args::ServiceCommandArgs::Start => CommandName::ClusterStart,
            crate::cli::args::ServiceCommandArgs::Status => CommandName::ClusterStatus,
            crate::cli::args::ServiceCommandArgs::Stop => CommandName::ClusterStop,
            crate::cli::args::ServiceCommandArgs::Restart => CommandName::ClusterRestart,
        },
        Command::DebugServer(args) => match args.command {
            crate::cli::args::DebugServerCommandArgs::Start { .. } => CommandName::DebugServerStart,
            crate::cli::args::DebugServerCommandArgs::Status { .. } => {
                CommandName::DebugServerStatus
            }
            crate::cli::args::DebugServerCommandArgs::Stop { .. } => CommandName::DebugServerStop,
        },
        Command::Dbms(args) => match args.command {
            crate::cli::args::ServiceCommandArgs::Start => CommandName::DbmsStart,
            crate::cli::args::ServiceCommandArgs::Status => CommandName::DbmsStatus,
            crate::cli::args::ServiceCommandArgs::Stop => CommandName::DbmsStop,
            crate::cli::args::ServiceCommandArgs::Restart => CommandName::DbmsRestart,
        },
        Command::Web(args) => match web_service_command(&args.command) {
            crate::cli::args::ServiceCommandArgs::Start => CommandName::WebStart,
            crate::cli::args::ServiceCommandArgs::Status => CommandName::WebStatus,
            crate::cli::args::ServiceCommandArgs::Stop => CommandName::WebStop,
            crate::cli::args::ServiceCommandArgs::Restart => CommandName::WebRestart,
        },
        Command::Status(_) => CommandName::Status,
        Command::RemoveBackup(_) => {
            unreachable!("the background removal does not map to CLI command names")
        }
        Command::Agent(args) => agent_command_name(&args.command),
    }
}

/// Операция семейства переноса, которую выполняет команда, или `None`, если команда
/// не из этого семейства. По ней настройки проверяют ключ `providers.*` только этой
/// операции.
pub fn infobase_transfer_operation(
    command: &Command,
) -> Option<crate::domain::capability::Operation> {
    use crate::domain::capability::Operation;
    match command {
        Command::Dist(_) => Some(Operation::Dist),
        Command::Infobase(InfobaseArgs { command }) => match command {
            InfobaseCommand::Configuration(crate::cli::args::InfobaseConfigurationArgs {
                command: InfobaseConfigurationCommand::Export(_),
            }) => Some(Operation::ConfigurationExport),
            InfobaseCommand::Dump(_) => Some(Operation::InfobaseDump),
            InfobaseCommand::Restore(_) => Some(Operation::InfobaseRestore),
            InfobaseCommand::Create(_) | InfobaseCommand::Check => None,
        },
        _ => None,
    }
}

fn execute_tools(
    config: &AppConfig,
    args: &ToolsArgs,
    primary_config_path: PathBuf,
    presenter: &Presenter,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    match &args.command {
        ToolsCommand::Download(download) => execute_tools_download(
            config,
            download,
            primary_config_path,
            presenter,
            cancellation,
        ),
    }
}

pub(crate) fn execute_pinned_tools_download(
    cli: &crate::cli::args::Cli,
    args: &ToolsDownloadArgs,
    presenter: &Presenter,
) -> Option<Result<(), UseCaseError>> {
    use crate::domain::tools_download::PinnedTool;
    use crate::use_cases::tools_download::pinned::{self, PinnedToolRequest};

    let (tool, pin, conflicting_options) = match &args.command {
        ToolsDownloadCommand::Yaxunit(args) => {
            (PinnedTool::Yaxunit, &args.pin, args.sources || args.force)
        }
        ToolsDownloadCommand::Vanessa(args) => (
            PinnedTool::Vanessa,
            &args.pin,
            args.prerelease || args.force,
        ),
        ToolsDownloadCommand::ClientMcp(args) => {
            (PinnedTool::ClientMcp, &args.pin, args.sources || args.force)
        }
    };
    if !pin.requested() {
        return None;
    }
    let command = CommandName::ToolsDownload;
    let result = (|| {
        let invalid = |message| UseCaseError::new(UseCaseErrorKind::Validation, message);
        if conflicting_options || cli.infobase.is_some() {
            return Err(invalid(
                "--cache-only cannot be combined with --sources, --force, --prerelease or --infobase",
            ));
        }
        let (true, Some(tag), Some(sha256), Some(workdir)) = (
            pin.cache_only,
            pin.tag.as_deref(),
            pin.sha256.as_deref(),
            cli.workdir.as_deref(),
        ) else {
            return Err(invalid(
                "a pinned download requires --cache-only, --tag, --sha256 and an absolute --workdir",
            ));
        };
        let cancellation = CancellationToken::new();
        let _signal_guard = CliSignalGuard::install(cancellation.clone());
        let context = ExecutionContext::cli(command).with_cancellation(cancellation);
        let started = std::time::Instant::now();
        let receipt = pinned::execute(
            &context,
            &PinnedToolRequest {
                tool,
                tag,
                sha256,
                offline: pin.offline,
                workdir: Path::new(workdir),
            },
        )
        .map_err(UseCaseError::from)?;
        if presenter.is_json() {
            presenter.print_envelope(&Envelope::ok(
                command.as_str(),
                started.elapsed().as_millis() as u64,
                receipt,
            ));
        } else {
            presenter.print_bare(&format!(
                "{} {} -> {}",
                receipt.tool.as_str(),
                receipt.tag,
                receipt.artifact.path.display(),
            ));
        }
        Ok(())
    })();
    if let Err(error) = &result {
        crate::cli::output::print_command_error(
            presenter,
            command.as_str(),
            error,
            error.message(),
        );
    }
    Some(result)
}

fn execute_tools_download(
    config: &AppConfig,
    args: &ToolsDownloadArgs,
    primary_config_path: PathBuf,
    presenter: &Presenter,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = ToolsDownloadRequest {
        config_path: primary_config_path,
        target: map_tools_download_target(args),
        extensions: map_tool_extension_mode(args),
        force: map_tools_download_force(args),
        release: map_tools_download_release(args),
    };
    let context = cli_context(config, CommandName::ToolsDownload, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::ToolsDownload,
        BaseAccess::Untouched,
        // превью у загрузки инструментов нет.
        false,
        || {
            let (result, warnings) = tools_download::execute(&context, config, &request);
            let command = CommandName::ToolsDownload.as_str();
            presenter.note_leading_warnings(command, &warnings);
            match result {
                Ok(result) => {
                    if presenter.is_json() {
                        presenter.print_envelope(&Envelope::ok(
                            command,
                            result.duration_ms,
                            result,
                        ));
                    } else {
                        render_tools_download_text(&result, presenter);
                    }
                    Ok(())
                }
                Err(error) => {
                    if presenter.is_json() {
                        presenter.print_envelope(&pre_dispatch_error_envelope(command, &error));
                    } else {
                        presenter.print_error(&error.to_string());
                    }
                    Err(error)
                }
            }
        },
    )
}

fn required_primary_config_path(
    primary_config_path: Option<PathBuf>,
) -> Result<PathBuf, UseCaseError> {
    primary_config_path.ok_or_else(|| {
        UseCaseError::new(
            UseCaseErrorKind::Validation,
            "this command requires a resolved primary config path",
        )
    })
}

fn execute_extensions(
    config: &AppConfig,
    args: &ExtensionsArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    args.validate_property_options().map_err(|message| {
        render_pre_dispatch_error(
            presenter,
            CommandName::Extensions,
            AppError::Validation(message.to_owned()),
        )
    })?;
    if let Some(command) = &args.command {
        return execute_extension_command(config, command, presenter, dry_run, cancellation);
    }
    let request = map_extensions_request(args, dry_run);
    configure_extensions::resolve_targets(config, &request)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Extensions, error))?;
    let context = cli_context(config, CommandName::Extensions, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Extensions,
        BaseAccess::Writes,
        dry_run,
        || match configure_extensions::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Extensions.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else if dry_run {
                    render_extensions_text(&result, presenter, Requested::Preview);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    print_failure(
                        presenter,
                        CommandName::Extensions,
                        failure.payload,
                        |result| result.duration_ms,
                        &error,
                    );
                } else {
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

/// Dispatches the infobase-side extension family.
///
/// Reads and writes share one workspace lock boundary: the composition can change under
/// a read, and a listing taken across an install would report a half-state.
fn execute_extension_command(
    config: &AppConfig,
    command: &ExtensionsCommand,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    if let ExtensionsCommand::Delete(args) = command {
        let name = &args.name;
        extension_inventory::validate_delete(config, name).map_err(|error| {
            render_pre_dispatch_error(presenter, CommandName::Extensions, error)
        })?;
        if !dry_run {
            eprintln!("Delete extension '{name}'? All its data will be permanently lost. [y/N]");
            let mut answer = String::new();
            if std::io::stdin().read_line(&mut answer).is_err()
                || !answer.trim().eq_ignore_ascii_case("y")
            {
                return Err(render_pre_dispatch_error(
                    presenter,
                    CommandName::Extensions,
                    AppError::Validation(
                        "extension deletion was not confirmed; no changes made".to_owned(),
                    ),
                ));
            }
        }
    }
    let context = cli_context(config, CommandName::Extensions, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Extensions,
        extension_base_access(command),
        // Превью любой подкоманды платформу не поднимает, значит и `workPath` ему не нужен.
        dry_run,
        || match command {
            ExtensionsCommand::List => run_extension_inventory(
                config,
                &context,
                presenter,
                ExtensionInventoryScope::All,
                dry_run,
            ),
            ExtensionsCommand::Info(args) => run_extension_inventory(
                config,
                &context,
                presenter,
                ExtensionInventoryScope::Named {
                    name: args.name.clone(),
                },
                dry_run,
            ),
            ExtensionsCommand::Create(args) => run_extension_change(
                config,
                &context,
                presenter,
                match &args.source_set {
                    Some(alias) => {
                        extension_inventory::create_from_set(config, alias).map_err(|error| {
                            render_pre_dispatch_error(presenter, CommandName::Extensions, error)
                        })?
                    }
                    None => ExtensionChangeRequest::Create {
                        name: args.name.clone().expect("clap requires --name"),
                        name_prefix: args
                            .name_prefix
                            .clone()
                            .expect("clap requires --name-prefix"),
                        synonym: args.synonym.clone(),
                        purpose: args.purpose.clone(),
                        source_set: None,
                    },
                },
                dry_run,
            ),
            ExtensionsCommand::Delete(args) => run_extension_change(
                config,
                &context,
                presenter,
                ExtensionChangeRequest::Delete {
                    name: args.name.clone(),
                },
                dry_run,
            ),
            ExtensionsCommand::Set(args) => run_extension_change(
                config,
                &context,
                presenter,
                ExtensionChangeRequest::Set {
                    name: args.name.clone(),
                    settings: crate::domain::extensions::ExtensionSettings {
                        active: args.active.as_deref().map(|value| value == "yes"),
                        safe_mode: args.safe_mode.as_deref().map(|value| value == "yes"),
                        unsafe_action_protection: args
                            .unsafe_action_protection
                            .as_deref()
                            .map(|value| value == "yes"),
                    },
                },
                dry_run,
            ),
            ExtensionsCommand::Activate(args) => run_extension_change(
                config,
                &context,
                presenter,
                ExtensionChangeRequest::SetActive {
                    name: args.name.clone(),
                    active: args.active == "yes",
                },
                dry_run,
            ),
        },
    )
}

fn run_extension_inventory(
    config: &AppConfig,
    context: &ExecutionContext,
    presenter: &Presenter,
    scope: ExtensionInventoryScope,
    dry_run: bool,
) -> Result<(), UseCaseError> {
    let request = ExtensionInventoryRequest { scope, dry_run };
    match extension_inventory::execute(context, config, &request) {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope::ok(
                    CommandName::Extensions.as_str(),
                    result.duration_ms,
                    result,
                ));
            } else {
                render_extension_inventory_text(&result, presenter);
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                // Отказ после работы исполнителя несёт форму чтения, до неё — общую форму
                // отказа.
                print_failure(
                    presenter,
                    CommandName::Extensions,
                    failure.payload,
                    |result| result.duration_ms,
                    &error,
                );
            } else {
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    }
}

fn run_extension_change(
    config: &AppConfig,
    context: &ExecutionContext,
    presenter: &Presenter,
    request: ExtensionChangeRequest,
    dry_run: bool,
) -> Result<(), UseCaseError> {
    match extension_inventory::change(context, config, &request, dry_run) {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope::ok(
                    CommandName::Extensions.as_str(),
                    result.duration_ms,
                    result,
                ));
            } else {
                render_extensions_text(&result, presenter, Requested::from_dry_run(dry_run));
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                print_failure(
                    presenter,
                    CommandName::Extensions,
                    failure.payload,
                    |result| result.duration_ms,
                    &error,
                );
            } else {
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    }
}

fn render_extension_inventory_text(
    result: &crate::domain::extensions::ExtensionInventoryResult,
    presenter: &Presenter,
) {
    if let Some(plan) = result.plan.as_deref() {
        let requested = match &result.requested {
            crate::domain::extensions::RequestedInventory::All => {
                "requested: every installed extension".to_owned()
            }
            crate::domain::extensions::RequestedInventory::Named { name } => {
                format!("requested: extension '{name}'")
            }
        };
        presenter.print_timeline(&[TimelineItem::new(
            TimelineStatus::Succeeded,
            "Infobase extensions preview",
        )
        .with_detail(format!("{requested}\n{plan}"))]);
        return;
    }
    if result.extensions.is_empty() {
        presenter.print_timeline(&[TimelineItem::new(
            TimelineStatus::Succeeded,
            "Infobase extensions",
        )
        .with_detail("no extensions are installed in the infobase".to_owned())]);
        return;
    }
    let details = result
        .extensions
        .iter()
        .map(|entry| match entry {
            crate::domain::extensions::ExtensionInventoryEntry::NameOnly { name } => {
                format!("{name}: properties unavailable")
            }
            crate::domain::extensions::ExtensionInventoryEntry::Full(extension) => format!(
                "{}: purpose={}, active={}, safe mode={}, unsafe action protection={}, scope={}, version={}, prefix={}, hash={}",
                extension.name,
                extension.purpose,
                extension.active,
                extension.safe_mode,
                extension.unsafe_action_protection,
                extension.scope,
                extension.version.as_deref().unwrap_or("none"),
                extension.name_prefix.as_deref().unwrap_or("unavailable"),
                extension.hash_sum,
            ),
        })
        .collect::<Vec<_>>();
    let mut details = details;
    details.extend(provider_receipt_details(result.provider.as_ref()));
    presenter.print_timeline(&[TimelineItem::new(
        TimelineStatus::Succeeded,
        "Infobase extensions",
    )
    .with_detail(details.join("\n"))]);
}

fn render_extensions_text(
    result: &crate::domain::extensions::ExtensionsResult,
    presenter: &Presenter,
    requested: Requested,
) {
    let details = result
        .steps
        .iter()
        .map(|step| {
            format!(
                "{}: {} -> {}{}",
                step.target,
                step.action,
                // A preview performed nothing, so the step must not read as done.
                match (requested, step.ok) {
                    (Requested::Preview, _) => "planned",
                    (Requested::Apply, true) => "ok",
                    (Requested::Apply, false) => "failed",
                },
                step.message
                    .as_deref()
                    .map(|message| format!(" ({message})"))
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>();
    let status = if result.ok {
        TimelineStatus::Succeeded
    } else {
        TimelineStatus::Failed
    };
    let label = if requested == Requested::Preview {
        "Infobase extension change preview"
    } else {
        "Infobase extension change"
    };
    let mut details = details;
    details.extend(provider_receipt_details(result.provider.as_ref()));
    presenter.print_timeline(&[TimelineItem::new(status, label).with_detail(details.join("\n"))]);
}

fn execute_init(
    config: &AppConfig,
    args: &crate::cli::args::InfobaseCreateArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    #[cfg(windows)]
    let bound = args
        .source_set
        .as_ref()
        .map(|_| {
            init_project::scoped_seed::BoundTarget::bind(config)
                .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Init, error))
        })
        .transpose()?;
    #[cfg(windows)]
    let config = bound.as_ref().map_or(config, |bound| &bound.config);

    let context = cli_context(config, CommandName::Init, cancellation);
    let file_creation = if args.seeds_a_new_file_base() {
        let creation =
            init_project::file_seed::FileCreation::prepare(config, args.input.as_deref())
                .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Init, error))?;
        Some(creation)
    } else {
        None
    };
    #[cfg(not(windows))]
    if !args.trust_extensions.is_empty() {
        return Err(render_pre_dispatch_error(
            presenter,
            CommandName::Init,
            AppError::capability(
                "--trust-extension requires staged file infobase creation on Windows",
            ),
        ));
    }
    let access = if args.source_set.is_some() {
        BaseAccess::CreatesNewFile
    } else {
        BaseAccess::Writes
    };
    let request = InitRequest {
        dry_run,
        from: args.from.clone(),
        recreate: args.recreate,
        file_creation,
        source_set: args.source_set.clone(),
        #[cfg(windows)]
        trust_extensions: args.trust_extensions.clone(),
        #[cfg(windows)]
        logical_target: bound.as_ref().map(|bound| bound.logical.clone()),
    };
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Init,
        access,
        dry_run,
        || {
            // Проверяем занятость источника до замены цели при `--recreate`.
            // Сценарий освобождает замок сразу после проверки снимка.
            let source_lock = match args
                .from
                .as_deref()
                .filter(|_| !dry_run)
                .and_then(|from| init_project::copy::source_config(config, from).ok())
            {
                None => None,
                Some(source) => match hold_source_base(&source, CommandName::Init) {
                    Ok((lock, notes)) => {
                        for note in &notes {
                            presenter.note_leading_warning(note.phase.as_str(), &note.warning);
                        }
                        Some(lock)
                    }
                    Err(refusal) => {
                        print_workspace_refusal(presenter, CommandName::Init, &refusal);
                        return Err(refusal.error);
                    }
                },
            };
            run_init_use_case(&context, config, &request, source_lock, presenter)
        },
    )
}

fn run_init_use_case(
    context: &crate::use_cases::context::ExecutionContext,
    config: &AppConfig,
    request: &InitRequest,
    source_lock: Option<InfobaseLock>,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    match init_project::execute(context, config, request, source_lock) {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope::ok(
                    CommandName::Init.as_str(),
                    result.duration_ms,
                    result,
                ));
            } else {
                render_init_text(&result, presenter);
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                if let Some(result) = failure.payload {
                    presenter.print_envelope(&failure_envelope(
                        CommandName::Init.as_str(),
                        result.duration_ms,
                        result,
                        &error,
                    ));
                }
            } else {
                if let Some(result) = failure.payload.as_ref() {
                    render_init_text(result, presenter);
                }
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    }
}

fn execute_build(
    config: &AppConfig,
    args: &BuildArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = map_build_request(args, dry_run);
    let sessions = sessions_gate(&args.sessions, "push", request.source_set.as_deref())
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Build, error))?;
    // Отказ при чужой памяти советует `pull`/`push` с глобальными ключами этого вызова.
    let context = cli_context(config, CommandName::Build, cancellation)
        .with_command_line(command_line.clone())
        .with_sessions(sessions);
    let context = super::source_history::attach(context, presenter);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Build,
        update_access(&context),
        dry_run,
        || match build_project::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Build.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    render_build_text(&result, presenter, true);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    if let Some(result) = failure.payload {
                        presenter.print_envelope(&failure_envelope(
                            CommandName::Build.as_str(),
                            result.duration_ms,
                            result,
                            &error,
                        ));
                    } else {
                        print_command_use_case_error(presenter, CommandName::Build, &error);
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_build_text(result, presenter, false);
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

fn update_access(context: &ExecutionContext) -> BaseAccess {
    match context.sessions().policy() {
        SessionsPolicy::Force { .. } => BaseAccess::ForcedUpdate,
        SessionsPolicy::Disable => BaseAccess::Writes,
    }
}

fn execute_apply(
    config: &AppConfig,
    args: &crate::cli::args::ApplyArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = crate::use_cases::request::ApplyRequest {
        source_set: args.set.clone(),
        dry_run,
    };
    let sessions = sessions_gate(&args.sessions, "apply", request.source_set.as_deref())
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Apply, error))?;
    let context = cli_context(config, CommandName::Apply, cancellation)
        .with_command_line(command_line.clone())
        .with_sessions(sessions);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Apply,
        update_access(&context),
        dry_run,
        || match crate::use_cases::apply::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Apply.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    render_apply_text(&result, presenter, true);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    if let Some(result) = failure.payload {
                        presenter.print_envelope(&failure_envelope(
                            CommandName::Apply.as_str(),
                            result.duration_ms,
                            result,
                            &error,
                        ));
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_apply_text(result, presenter, false);
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

/// При сбросе берём замок workPath, затем замок файловой базы.
fn execute_reset(
    config: &AppConfig,
    args: &crate::cli::args::ResetArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = crate::use_cases::request::ResetRequest {
        source_set: args.set.clone(),
        dry_run,
    };
    let context = cli_context(config, CommandName::Reset, cancellation)
        .with_command_line(command_line.clone());
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Reset,
        BaseAccess::Writes,
        dry_run,
        || match crate::use_cases::reset::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Reset.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    render_reset_text(&result, presenter, true);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    // Отказ до выбора цели формы не несёт: предмета ещё нет.
                    print_failure(
                        presenter,
                        CommandName::Reset,
                        failure.payload,
                        |result| result.duration_ms,
                        &error,
                    );
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_reset_text(result, presenter, false);
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

/// `dbms` управляет службой под замком стенда, `status` работает без замка.
fn execute_dbms(
    config: &AppConfig,
    action: crate::cli::args::ServiceCommandArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::ServiceCommandArgs as Action;
    use crate::use_cases::managed_stand::{dbms_status, execute_dbms as run, ServiceCommand};

    let (name, command) = match action {
        Action::Start => (CommandName::DbmsStart, ServiceCommand::Start),
        Action::Status => (CommandName::DbmsStatus, ServiceCommand::Status),
        Action::Stop => (CommandName::DbmsStop, ServiceCommand::Stop),
        Action::Restart => (CommandName::DbmsRestart, ServiceCommand::Restart),
    };
    let context = cli_context(config, name, cancellation).with_command_line(command_line.clone());
    let present = |outcome: crate::use_cases::result::UseCaseResult<
        crate::domain::dbms::DbmsResult,
    >| match outcome {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope::ok(name.as_str(), result.duration_ms, result));
            } else {
                render_dbms_text(name, &result, presenter);
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                print_failure(
                    presenter,
                    name,
                    failure.payload,
                    |result| result.duration_ms,
                    &error,
                );
            } else {
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    };
    if command == ServiceCommand::Status {
        return present(dbms_status(&context, config));
    }
    with_cli_workspace_lock(
        config,
        presenter,
        name,
        BaseAccess::Untouched,
        dry_run,
        || present(run(&context, config, command, dry_run)),
    )
}

fn web_service_command(
    args: &crate::cli::args::WebCommandArgs,
) -> crate::cli::args::ServiceCommandArgs {
    match args {
        crate::cli::args::WebCommandArgs::Service(action) => *action,
        crate::cli::args::WebCommandArgs::Publish { .. } => {
            unreachable!("web publish is normalised in canonical_command")
        }
    }
}

fn execute_web(
    config: &AppConfig,
    action: crate::cli::args::ServiceCommandArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::ServiceCommandArgs as Action;
    use crate::use_cases::managed_stand::{execute_web as run, web_status, WebCommand};

    let (name, command) = match action {
        Action::Start => (CommandName::WebStart, Some(WebCommand::Start)),
        Action::Status => (CommandName::WebStatus, None),
        Action::Stop => (CommandName::WebStop, Some(WebCommand::Stop)),
        Action::Restart => (CommandName::WebRestart, Some(WebCommand::Restart)),
    };
    let context = cli_context(config, name, cancellation).with_command_line(command_line.clone());
    let present = |outcome: crate::use_cases::result::UseCaseResult<
        crate::domain::web::WebResult,
    >| match outcome {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope::ok(name.as_str(), result.duration_ms, result));
            } else {
                render_web_text(name, &result, presenter);
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                print_failure(
                    presenter,
                    name,
                    failure.payload,
                    |result| result.duration_ms,
                    &error,
                );
            } else {
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    };
    let Some(command) = command else {
        return present(web_status(&context, config));
    };
    with_cli_workspace_lock(
        config,
        presenter,
        name,
        BaseAccess::Untouched,
        dry_run,
        || present(run(&context, config, command, dry_run)),
    )
}

/// Текст ответа `web`: что сделано, адрес и файлы частного Apache.
fn render_web_text(
    name: CommandName,
    result: &crate::domain::web::WebResult,
    presenter: &Presenter,
) {
    use crate::domain::dbms::{ServiceAction, ServiceState};

    let pid = result
        .pid
        .map(|pid| format!(", pid {pid}"))
        .unwrap_or_default();
    let line = match result.action {
        ServiceAction::Started => format!("started Apache{pid}"),
        ServiceAction::AlreadyRunning => format!("already running for {}{pid}", result.infobase),
        ServiceAction::Stopped => "Apache stopped".to_owned(),
        ServiceAction::NothingToStop => "nothing to stop".to_owned(),
        ServiceAction::Planned => "plan: nothing was started or stopped".to_owned(),
        ServiceAction::Reported => match result.state {
            ServiceState::NotRunning => format!("{}: Apache is not running", result.infobase),
            ServiceState::Starting => format!("{}: Apache is starting", result.infobase),
            ServiceState::StartedByThisCopy => {
                format!(
                    "{}: Apache, started by this working copy{pid}",
                    result.infobase
                )
            }
            ServiceState::Foreign => {
                format!("{}: the port is taken by another process", result.infobase)
            }
        },
    };
    presenter.print_bare(&format!("{}: {line}", name.as_str()));
    let details = [
        ("address", result.address.clone()),
        ("config", Some(result.config_path.display().to_string())),
        ("log", Some(result.log_path.display().to_string())),
        (
            "previous port",
            result.previous_port.map(|port| port.to_string()),
        ),
        (
            "publication",
            result
                .publication_stale
                .then(|| "stale: run publish again".to_owned()),
        ),
    ];
    for (label, value) in details {
        if let Some(value) = value {
            presenter.print_bare(&format!("  {label}: {value}"));
        }
    }
}

fn execute_standalone(
    config: &AppConfig,
    action: crate::cli::args::StandaloneCommandArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::StandaloneCommandArgs as Action;
    use crate::use_cases::managed_stand::{
        execute_standalone as run, standalone_status, StandaloneCommand,
    };

    let (name, command) = match action {
        Action::Start { debug } => (
            CommandName::StandaloneStart,
            StandaloneCommand::Start {
                debug: debug.choice(),
            },
        ),
        Action::Status => (CommandName::StandaloneStatus, StandaloneCommand::Status),
        Action::Stop => (CommandName::StandaloneStop, StandaloneCommand::Stop),
        Action::Restart { debug } => (
            CommandName::StandaloneRestart,
            StandaloneCommand::Restart {
                debug: debug.choice(),
            },
        ),
    };
    let context = cli_context(config, name, cancellation).with_command_line(command_line.clone());
    let present = |outcome: crate::use_cases::result::UseCaseResult<
        crate::domain::standalone::StandaloneResult,
    >| match outcome {
        Ok(mut result) => {
            if presenter.is_json() {
                let warnings = std::mem::take(&mut result.warnings);
                let mut envelope = Envelope::ok(name.as_str(), result.duration_ms, result);
                envelope.warnings = warnings;
                presenter.print_envelope(&envelope);
            } else {
                render_standalone_text(name, &result, presenter);
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                print_failure(
                    presenter,
                    name,
                    failure.payload,
                    |result| result.duration_ms,
                    &error,
                );
            } else {
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    };
    if command == StandaloneCommand::Status {
        return present(standalone_status(&context, config));
    }
    with_cli_workspace_lock(
        config,
        presenter,
        name,
        BaseAccess::Untouched,
        dry_run,
        || present(run(&context, config, command, dry_run)),
    )
}

/// `debug-server start|status|stop`: без замка `workPath` — `stop` отвечает и пока идёт другая
/// команда (`INV.USE-CASES.DEBUG-SERVER-COMMANDS-TAKE-NO-LOCK`).
fn execute_debug_server(
    config: &AppConfig,
    action: crate::cli::args::DebugServerCommandArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::DebugServerCommandArgs as Action;
    use crate::domain::debug_server::{DebugServerPrepareResult, DebugServerRelease};
    use crate::use_cases::managed_stand::{
        debug_server_start, debug_server_status, debug_server_stop,
    };

    let name = match action {
        Action::Start { .. } => CommandName::DebugServerStart,
        Action::Status { .. } => CommandName::DebugServerStatus,
        Action::Stop { .. } => CommandName::DebugServerStop,
    };
    let context = cli_context(config, name, cancellation);
    let outcome = match action {
        Action::Start { owner_pid } => {
            let started = Instant::now();
            match debug_server_start(&context, config, owner_pid, dry_run) {
                Ok(result) => {
                    if presenter.is_json() {
                        presenter.print_envelope(&Envelope::ok(
                            name.as_str(),
                            crate::support::time::elapsed_ms(started),
                            result,
                        ));
                    } else {
                        match result {
                            DebugServerPrepareResult::Planned => {
                                presenter.print_bare("debug-server start: planned");
                            }
                            DebugServerPrepareResult::Prepared {
                                url,
                                infobase_alias,
                                scope,
                                owner,
                                release,
                                ..
                            } => {
                                presenter.print_bare(&format!("url: {url}"));
                                presenter.print_bare(&format!("infobase alias: {infobase_alias}"));
                                presenter.print_bare(&format!("scope: {}", scope.as_str()));
                                presenter.print_bare(&format!("owner: {}", owner.as_str()));
                                if let Some(DebugServerRelease::Stop { session }) = release {
                                    presenter.print_bare(&format!("session: {session}"));
                                }
                            }
                        }
                    }
                    return Ok(());
                }
                Err(failure) => {
                    let error = failure.error;
                    print_command_use_case_error(presenter, name, &error);
                    return Err(error);
                }
            }
        }
        Action::Status { session } => match debug_server_status(&context, config, session) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        name.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    let status = result.status.as_str();
                    presenter.print_bare(&format!("{}: {status}", name.as_str()));
                    if let Some(reason) = result.reason {
                        presenter.print_bare(&format!("reason: {}", reason.as_str()));
                    }
                    if let Some(url) = result.url {
                        presenter.print_bare(&format!("url: {url}"));
                    }
                    if let Some(pid) = result.pid {
                        presenter.print_bare(&format!("pid: {pid}"));
                    }
                }
                return Ok(());
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    print_failure(
                        presenter,
                        name,
                        failure.payload,
                        |result| result.duration_ms,
                        &error,
                    );
                } else {
                    presenter.print_error(&error.to_string());
                }
                return Err(error);
            }
        },
        Action::Stop { session } => debug_server_stop(&context, config, session, dry_run),
    };
    match outcome {
        Ok(mut result) => {
            if presenter.is_json() {
                let warnings = std::mem::take(&mut result.warnings);
                let mut envelope = Envelope::ok(name.as_str(), result.duration_ms, result);
                envelope.warnings = warnings;
                presenter.print_envelope(&envelope);
            } else {
                presenter.print_bare(&debug_server_stop_text(&result));
                for warning in &result.warnings {
                    presenter.print_bare(&format!("warning: {warning}"));
                }
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                print_failure(
                    presenter,
                    name,
                    failure.payload,
                    |result| result.duration_ms,
                    &error,
                );
            } else {
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    }
}

fn debug_server_stop_text(result: &crate::domain::debug_server::DebugServerResult) -> String {
    use crate::domain::debug_server::DebugServerAction;

    match result.action {
        DebugServerAction::Stopped => format!(
            "debug-server stop: the debug server pid {} stopped",
            result.stopped_pid.unwrap_or_default()
        ),
        DebugServerAction::Released => "debug-server stop: lease released".to_owned(),
        DebugServerAction::Planned => "debug-server stop: planned, nothing stopped".to_owned(),
        DebugServerAction::NothingToStop if result.known_session == Some(false) => {
            "debug-server stop: this working copy knows no such lease; nothing to stop".to_owned()
        }
        DebugServerAction::NothingToStop => "debug-server stop: nothing to stop".to_owned(),
    }
}

fn render_standalone_text(
    name: CommandName,
    result: &crate::domain::standalone::StandaloneResult,
    presenter: &Presenter,
) {
    for line in standalone_text(name, result) {
        presenter.print_bare(&line);
    }
}

fn standalone_text(
    name: CommandName,
    result: &crate::domain::standalone::StandaloneResult,
) -> Vec<String> {
    use crate::domain::dbms::{ServiceAction, ServiceState};

    let pid = result
        .pid
        .map(|pid| format!(", pid {pid}"))
        .unwrap_or_default();
    let line = match result.action {
        ServiceAction::Started => format!("started ibsrv{pid}"),
        ServiceAction::AlreadyRunning => format!("already running for {}{pid}", result.infobase),
        ServiceAction::Stopped => format!(
            "ibsrv pid {} stopped",
            result
                .stopped_pid
                .map_or_else(|| "?".to_owned(), |pid| pid.to_string())
        ),
        ServiceAction::NothingToStop => "nothing to stop".to_owned(),
        ServiceAction::Planned => "plan: nothing was started or stopped".to_owned(),
        ServiceAction::Reported => match result.state {
            ServiceState::NotRunning => format!("{}: the server is not running", result.infobase),
            ServiceState::Starting => format!("{}: the server is starting", result.infobase),
            ServiceState::StartedByThisCopy => {
                format!(
                    "{}: standalone server, started by this working copy{pid}",
                    result.infobase
                )
            }
            ServiceState::Foreign => {
                format!(
                    "{}: another process holds a port or the infobase of this server",
                    result.infobase
                )
            }
        },
    };
    let mut lines = vec![format!("{}: {line}", name.as_str())];
    let details = [
        ("direct gate", result.connection.clone()),
        ("ssh gate", result.gate.clone()),
        ("http", result.http.clone()),
        (
            "web client",
            (result.action != ServiceAction::Planned && result.http.is_some()).then(|| {
                if result.http_ready {
                    "ready"
                } else {
                    "not ready"
                }
                .to_owned()
            }),
        ),
        ("debug server", result.debug_url.clone()),
        (
            "data",
            result
                .data_dir
                .as_ref()
                .map(|path| path.display().to_string()),
        ),
        (
            "log",
            result
                .log_path
                .as_ref()
                .map(|path| path.display().to_string()),
        ),
        (
            "occupant",
            result.occupant_pid.map(|pid| format!("process {pid}")),
        ),
        (
            "PostgreSQL stopped",
            result.stopped_dbms_pid.map(|pid| format!("pid {pid}")),
        ),
        (
            "debug server stopped",
            result.stopped_debug_pid.map(|pid| format!("pid {pid}")),
        ),
        (
            "previous port",
            result.previous_port.map(|port| port.to_string()),
        ),
    ];
    for (label, value) in details {
        if let Some(value) = value {
            lines.push(format!("  {label}  {value}"));
        }
    }
    if result.stale_record {
        lines.push("  the recorded process is gone".to_owned());
    }
    lines.extend(
        result
            .warnings
            .iter()
            .map(|warning| format!("warning: {warning}")),
    );
    lines
}

/// Имя команды `agent …`: одно место, где подкоманда становится [`CommandName`].
fn agent_command_name(command: &crate::cli::args::AgentCommand) -> CommandName {
    use crate::cli::args::AgentCommand;
    match command {
        AgentCommand::Hold(_) => CommandName::AgentHold,
        AgentCommand::Release(_) => CommandName::AgentRelease,
        AgentCommand::Stop(_) => CommandName::AgentStop,
        AgentCommand::Status(_) => CommandName::AgentStatus,
        AgentCommand::Keeper(_) => unreachable!("the keeper is handled before config loading"),
    }
}

/// Команды агента работают без замка рабочего каталога. Для `stop` и `status` с `--all`
/// проект не нужен ([`execute_agent_account`]).
fn execute_agent(
    config: &AppConfig,
    command: &crate::cli::args::AgentCommand,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::{AgentCommand, AgentHolderArgs, AgentReleaseArgs};
    use crate::use_cases::live_agent::{self, AgentScope, HolderRequest, ReleaseRequest};

    fn holder(args: &AgentHolderArgs) -> HolderRequest {
        match (args.holder_pid, args.ttl) {
            (Some(pid), _) => HolderRequest::Process {
                pid,
                started_at: args.holder_started_at,
            },
            (None, Some(seconds)) => HolderRequest::Ttl { seconds },
            (None, None) => unreachable!("clap requires --holder-pid or --ttl"),
        }
    }
    fn release_of(args: &AgentReleaseArgs) -> ReleaseRequest {
        match (args.holder_pid, args.ttl) {
            (Some(pid), _) => ReleaseRequest::Process {
                pid,
                started_at: args.holder_started_at,
            },
            (None, true) => ReleaseRequest::Ttl,
            (None, false) => ReleaseRequest::Connection,
        }
    }

    let name = agent_command_name(command);
    let context = cli_context(config, name, cancellation);
    let scope = if agent_needs_no_project(command) {
        AgentScope::Account
    } else {
        AgentScope::Project(config)
    };
    if matches!(command, AgentCommand::Stop(_) | AgentCommand::Status(_)) {
        return execute_agent_scoped(command, presenter, &context, scope);
    }
    with_cli_workspace_lock(
        config,
        presenter,
        name,
        BaseAccess::Untouched,
        dry_run,
        || match command {
            AgentCommand::Hold(args) => present_rows(
                presenter,
                name,
                live_agent::hold(&context, config, &holder(args)),
                |result| result.duration_ms,
                |result| {
                    vec![format!(
                        "{} the live agent {} (keeper pid {}), holders: {}",
                        if result.reused {
                            "holding"
                        } else {
                            "started and holding"
                        },
                        result.key,
                        result.keeper_pid,
                        crate::domain::capability::LiveAgentHolder::list_text(&result.holders)
                    )]
                },
            ),
            AgentCommand::Release(args) => present_rows(
                presenter,
                name,
                live_agent::release(&context, config, &release_of(args)),
                |result| result.duration_ms,
                |result| {
                    vec![if result.released {
                        format!(
                            "released; holders left: {}",
                            crate::domain::capability::LiveAgentHolder::list_text(&result.holders)
                        )
                    } else {
                        "nothing to release".to_owned()
                    }]
                },
            ),
            AgentCommand::Stop(_) | AgentCommand::Status(_) | AgentCommand::Keeper(_) => {
                unreachable!("handled above")
            }
        },
    )
}

/// Команда `agent`, которой проект не нужен: `stop --all` и `status --all` — область учётной
/// записи ОС.
pub(crate) fn agent_needs_no_project(command: &crate::cli::args::AgentCommand) -> bool {
    use crate::cli::args::{AgentCommand, AgentStatusArgs, AgentStopArgs};
    matches!(
        command,
        AgentCommand::Stop(AgentStopArgs { all: true })
            | AgentCommand::Status(AgentStatusArgs { all: true })
    )
}

/// `agent stop --all` и `agent status --all`: без проекта и без замка рабочего каталога.
pub(crate) fn execute_agent_account(
    command: &crate::cli::args::AgentCommand,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    use crate::use_cases::live_agent::AgentScope;

    let cancellation = CancellationToken::new();
    let _signal_guard = CliSignalGuard::install(cancellation.clone());
    let name = agent_command_name(command);
    let context = ExecutionContext::cli(name).with_cancellation(cancellation);
    execute_agent_scoped(command, presenter, &context, AgentScope::Account)
}

/// `agent stop` и `agent status` в своей области: замка рабочего каталога не берут.
fn execute_agent_scoped(
    command: &crate::cli::args::AgentCommand,
    presenter: &Presenter,
    context: &ExecutionContext,
    scope: crate::use_cases::live_agent::AgentScope<'_>,
) -> Result<(), UseCaseError> {
    use crate::cli::args::AgentCommand;
    use crate::use_cases::live_agent;

    let name = agent_command_name(command);
    match command {
        AgentCommand::Stop(_) => present_rows(
            presenter,
            name,
            live_agent::stop(context, scope),
            |result| result.duration_ms,
            render_agent_stop_text,
        ),
        AgentCommand::Status(_) => present_rows(
            presenter,
            name,
            live_agent::status(context, scope),
            |result| result.duration_ms,
            render_agent_status_text,
        ),
        AgentCommand::Hold(_) | AgentCommand::Release(_) | AgentCommand::Keeper(_) => {
            unreachable!("only stop and status go without the workspace lock")
        }
    }
}

fn execute_repo_operation(
    config: &AppConfig,
    args: &crate::cli::args::RepoCommand,
    name: CommandName,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::RepoCommand;
    use crate::domain::repository::Action;
    let (target, action) = match args {
        RepoCommand::Locks { .. } => unreachable!("repo locks runs without a project"),
        RepoCommand::Bind {
            target,
            replace,
            rebind,
        } => (
            target,
            Action::Bind {
                replace: *replace,
                rebind: *rebind,
            },
        ),
        RepoCommand::Unbind { target, force } => (target, Action::Unbind { force: *force }),
        RepoCommand::Lock(s) => (&s.target, Action::Lock(&s.objects)),
        RepoCommand::Unlock(s) => (&s.target, Action::Unlock(&s.objects)),
        RepoCommand::Commit { selection, comment } => (
            &selection.target,
            Action::Commit {
                objects: &selection.objects,
                comment,
            },
        ),
    };
    let context = cli_context(config, name, cancellation);
    with_cli_workspace_lock(config, presenter, name, BaseAccess::Writes, dry_run, || {
        let outcome = crate::use_cases::repo_operations::execute(
            &context,
            config,
            &target.address,
            &target.login,
            action,
            dry_run,
        );
        present_outcome(presenter, name, outcome, |data, presenter, succeeded| {
            if data.dry_run && succeeded {
                let mut plan = format!(
                    "{} {} --login {} [dry run]",
                    name.as_str(),
                    target.address,
                    target.login
                );
                for (enabled, flag) in [
                    (data.replace, " --replace"),
                    (data.rebind, " --rebind"),
                    (data.force, " --force"),
                ] {
                    if enabled {
                        plan.push_str(flag);
                    }
                }
                for object in &data.objects {
                    plan.push_str(&format!(" --object {object}"));
                }
                presenter.print_bare(&plan);
            } else if succeeded {
                presenter.print_bare(&format!("{}: Designer completed", name.as_str()));
            }
            for warning in &data.warnings {
                presenter.print_bare(warning);
            }
            if let Some(locks) = &data.locks {
                for line in repository_lock_lines(locks) {
                    presenter.print_bare(&line);
                }
            }
        })
    })
}

fn repository_lock_lines(locks: &[crate::platform::repository::Lock]) -> Vec<String> {
    if locks.is_empty() {
        return vec!["No repository locks".into()];
    }
    locks
        .iter()
        .map(|row| {
            format!(
                "{}\t{}\t{}\t{}",
                row.name, row.owner, row.captured_at, row.object_id
            )
        })
        .collect()
}

pub(crate) fn execute_cache(
    command: &crate::cli::args::CacheCommand,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    let crate::cli::args::CacheCommand::Clean { apply } = command;
    let cancellation = CancellationToken::new();
    let _signal_guard = CliSignalGuard::install(cancellation.clone());
    let name = CommandName::CacheClean;
    let context = ExecutionContext::cli(name).with_cancellation(cancellation);
    let outcome = crate::use_cases::cache::execute(&context, *apply);
    present_outcome(presenter, name, outcome, |report, presenter, _| {
        let mut bytes = 0;
        for entry in &report.directories {
            let status = if report.dry_run {
                "preview"
            } else if entry.removed {
                "removed"
            } else {
                "retained"
            };
            bytes += entry.bytes;
            presenter.print_bare(&format!(
                "{status}\t{}\t{} bytes",
                entry.path.display(),
                entry.bytes
            ));
        }
        for problem in &report.errors {
            presenter.print_bare(&format!("{}: {}", problem.path.display(), problem.reason));
        }
        let what = if report.dry_run {
            "selected"
        } else {
            "removed"
        };
        presenter.print_bare(&format!(
            "{what}: {bytes} bytes, errors: {}",
            report.errors.len()
        ));
    })
}

pub(crate) fn execute_repo(
    command: &crate::cli::args::RepoCommand,
    dry_run: bool,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    use crate::use_cases::repo_locks;

    let crate::cli::args::RepoCommand::Locks {
        address,
        login,
        platform_version,
        filter_owner,
    } = command
    else {
        unreachable!("only repo locks runs without a project")
    };
    let cancellation = CancellationToken::new();
    let _signal_guard = CliSignalGuard::install(cancellation.clone());
    let name = CommandName::RepoLocks;
    let context = ExecutionContext::cli(name).with_cancellation(cancellation);
    let request = repo_locks::Request {
        address,
        login,
        platform_version,
        filter_owner: filter_owner.as_deref(),
        dry_run,
    };
    present_rows(
        presenter,
        name,
        repo_locks::execute(&context, request),
        |result| result.duration_ms,
        |result| match &result.locks {
            None => vec![format!(
                "repo locks {address} (1C {platform_version}, login {login}, owner {}) [dry run]",
                filter_owner.as_deref().unwrap_or("*")
            )],
            Some(locks) => repository_lock_lines(locks),
        },
    )
}

/// Конверт или строки текста. Отказ сохраняет имя команды.
fn present_rows<T: Serialize>(
    presenter: &Presenter,
    name: CommandName,
    outcome: Result<T, impl Into<UseCaseError>>,
    duration_ms: impl FnOnce(&T) -> u64,
    text: impl FnOnce(&T) -> Vec<String>,
) -> Result<(), UseCaseError> {
    match outcome {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope::ok(
                    name.as_str(),
                    duration_ms(&result),
                    result,
                ));
            } else {
                for line in text(&result) {
                    presenter.print_bare(&line);
                }
            }
            Ok(())
        }
        Err(error) => {
            let error = error.into();
            crate::cli::output::print_command_use_case_error(presenter, name, &error);
            Err(error)
        }
    }
}

fn render_agent_stop_text(result: &crate::domain::live_agent::AgentStopResult) -> Vec<String> {
    if result.stopped.is_empty() && result.refused.is_empty() {
        return vec!["nothing to stop".to_owned()];
    }
    let stopped = result.stopped.iter().map(|agent| {
        if agent.closing {
            format!("the live agent {} stops after its command", agent.key)
        } else {
            format!("stopped the live agent {}", agent.key)
        }
    });
    let refused = result.refused.iter().map(|refusal| {
        format!(
            "the live agent {} was not stopped: {}",
            refusal.key, refusal.message
        )
    });
    stopped.chain(refused).collect()
}

fn render_agent_status_text(result: &crate::domain::live_agent::AgentStatusResult) -> Vec<String> {
    if result.agents.is_empty() {
        return vec!["no live agents".to_owned()];
    }
    result
        .agents
        .iter()
        .map(|agent| {
            let state = match (&agent.busy, agent.connected) {
                (Some(command), _) => format!("busy with '{command}'"),
                (None, true) => "in a command session".to_owned(),
                (None, false) if agent.attached => {
                    format!("idle {} s, connected to the infobase", agent.idle_ms / 1000)
                }
                (None, false) => format!("idle {} s", agent.idle_ms / 1000),
            };
            format!(
                "{}{} on {}: {state}, holders: {}{}",
                agent.key,
                if agent.this_project {
                    " (this project)"
                } else {
                    ""
                },
                agent.infobase.as_deref().unwrap_or("an unknown infobase"),
                crate::domain::capability::LiveAgentHolder::list_text(&agent.holders),
                if agent.closing { ", closing" } else { "" }
            )
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn execute_cluster(
    config: &AppConfig,
    action: crate::cli::args::ClusterCommandArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::ClusterCommandArgs as Action;
    use crate::use_cases::managed_stand::{cluster_status, execute_cluster as run, ClusterCommand};

    let (name, command) = match action {
        Action::Start { new_regport, debug } => (
            CommandName::ClusterStart,
            ClusterCommand::Start {
                new_regport,
                debug: debug.choice(),
            },
        ),
        Action::Status => (CommandName::ClusterStatus, ClusterCommand::Status),
        Action::Stop => (CommandName::ClusterStop, ClusterCommand::Stop),
        Action::Restart { debug } => (
            CommandName::ClusterRestart,
            ClusterCommand::Restart {
                debug: debug.choice(),
            },
        ),
    };
    let context = cli_context(config, name, cancellation).with_command_line(command_line.clone());
    let present = |outcome: crate::use_cases::result::UseCaseResult<
        crate::domain::cluster::ClusterResult,
    >| match outcome {
        Ok(mut result) => {
            if presenter.is_json() {
                let warnings = std::mem::take(&mut result.warnings);
                let mut envelope = Envelope::ok(name.as_str(), result.duration_ms, result);
                envelope.warnings = warnings;
                presenter.print_envelope(&envelope);
            } else {
                render_cluster_text(name, &result, presenter);
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                print_failure(
                    presenter,
                    name,
                    failure.payload,
                    |result| result.duration_ms,
                    &error,
                );
            } else {
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    };
    if command == ClusterCommand::Status {
        return present(cluster_status(&context, config));
    }
    with_cli_workspace_lock(
        config,
        presenter,
        name,
        BaseAccess::Untouched,
        dry_run,
        || present(run(&context, config, command, dry_run)),
    )
}

fn render_cluster_text(
    name: CommandName,
    result: &crate::domain::cluster::ClusterResult,
    presenter: &Presenter,
) {
    use crate::domain::dbms::{ServiceAction, ServiceState};

    let pid = result
        .pid
        .map(|pid| format!(", ragent pid {pid}"))
        .unwrap_or_default();
    let version = result
        .version
        .as_deref()
        .map(|version| format!(" {version}"))
        .unwrap_or_default();
    let pids = |pids: &[u32]| {
        pids.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let line = match result.action {
        ServiceAction::Started => format!("started the cluster{version}{pid}"),
        ServiceAction::AlreadyRunning => format!("already running for {}{pid}", result.infobase),
        ServiceAction::Stopped => {
            let mut stopped = Vec::new();
            if let Some(pid) = result.stopped_pid {
                stopped.push(format!("ragent pid {pid}"));
            }
            if let Some(pid) = result.stopped_ras_pid {
                stopped.push(format!("ras pid {pid}"));
            }
            if !result.stopped_remnant_pids.is_empty() {
                stopped.push(format!("remnants {}", pids(&result.stopped_remnant_pids)));
            }
            format!("{} stopped", stopped.join(", "))
        }
        ServiceAction::NothingToStop => "nothing to stop".to_owned(),
        ServiceAction::Planned => "plan: nothing was started or stopped".to_owned(),
        ServiceAction::Reported => match result.state {
            ServiceState::NotRunning => format!("{}: the cluster is not running", result.infobase),
            ServiceState::Starting => format!("{}: the cluster is starting", result.infobase),
            ServiceState::StartedByThisCopy => format!(
                "{}: cluster{version}, started by this working copy{pid}",
                result.infobase
            ),
            ServiceState::Foreign => format!(
                "{}: another process holds a port of this cluster",
                result.infobase
            ),
        },
    };
    presenter.print_bare(&format!("{}: {line}", name.as_str()));
    let details = [
        ("connection", result.connection.clone()),
        ("agent", result.agent.clone()),
        ("ras", result.ras.clone()),
        ("worker range", result.worker_range.clone()),
        ("debug server", result.debug_url.clone()),
        ("ras pid", result.ras_pid.map(|pid| pid.to_string())),
        (
            "rac cluster list",
            matches!(result.state, ServiceState::StartedByThisCopy).then(|| {
                if result.ready {
                    "answers"
                } else {
                    "does not answer"
                }
                .to_owned()
            }),
        ),
        (
            "infobase",
            result.connection.as_ref().map(|_| {
                if result.registered {
                    "created".to_owned()
                } else {
                    "not created yet: run infobase create".to_owned()
                }
            }),
        ),
        (
            "previous regport",
            result.previous_regport.map(|port| port.to_string()),
        ),
        (
            "registry",
            result
                .registry_dir
                .as_ref()
                .map(|path| path.display().to_string()),
        ),
        (
            "log",
            result
                .log_path
                .as_ref()
                .map(|path| path.display().to_string()),
        ),
        (
            "remnants",
            (!result.remnant_pids.is_empty()).then(|| pids(&result.remnant_pids)),
        ),
        (
            "occupant",
            result.occupant_pid.map(|pid| format!("process {pid}")),
        ),
        (
            "PostgreSQL stopped",
            result.stopped_dbms_pid.map(|pid| format!("pid {pid}")),
        ),
    ];
    for (label, value) in details {
        if let Some(value) = value {
            presenter.print_bare(&format!("  {label}  {value}"));
        }
    }
    if result.stale_record {
        presenter.print_bare("  the recorded process is gone");
    }
    for warning in &result.warnings {
        presenter.print_bare(&format!("warning: {warning}"));
    }
}

fn render_dbms_text(
    name: CommandName,
    result: &crate::domain::dbms::DbmsResult,
    presenter: &Presenter,
) {
    use crate::domain::dbms::{ServiceAction, ServiceState};

    let pid = result
        .pid
        .map(|pid| format!(", pid {pid}"))
        .unwrap_or_default();
    let line = match result.action {
        ServiceAction::Started => format!("started PostgreSQL{pid}"),
        ServiceAction::AlreadyRunning => format!("already running for {}{pid}", result.infobase),
        ServiceAction::Stopped => format!(
            "PostgreSQL pid {} stopped",
            result
                .stopped_pid
                .map_or_else(|| "?".to_owned(), |pid| pid.to_string())
        ),
        ServiceAction::NothingToStop => "nothing to stop".to_owned(),
        ServiceAction::Planned => "plan: nothing was started or stopped".to_owned(),
        ServiceAction::Reported => match result.state {
            ServiceState::NotRunning => format!("{}: PostgreSQL is not running", result.infobase),
            ServiceState::Starting => format!("{}: PostgreSQL is starting", result.infobase),
            ServiceState::StartedByThisCopy => {
                format!(
                    "{}: PostgreSQL, started by this working copy{pid}",
                    result.infobase
                )
            }
            ServiceState::Foreign => {
                format!("{}: the port is taken by another process", result.infobase)
            }
        },
    };
    presenter.print_bare(&format!("{}: {line}", name.as_str()));
    let details = [
        ("address", result.address.clone()),
        ("user", result.user.clone()),
        (
            "password",
            result
                .password_file
                .as_ref()
                .map(|path| path.display().to_string()),
        ),
        (
            "data",
            result
                .data_dir
                .as_ref()
                .map(|path| path.display().to_string()),
        ),
        (
            "log",
            result
                .log_path
                .as_ref()
                .map(|path| path.display().to_string()),
        ),
        (
            "occupant",
            result.occupant_pid.map(|pid| format!("process {pid}")),
        ),
    ];
    for (label, value) in details {
        if let Some(value) = value {
            presenter.print_bare(&format!("  {label}  {value}"));
        }
    }
    if result.stale_record {
        presenter.print_bare("  the recorded process is gone");
    }
}

fn execute_diff(
    config: &AppConfig,
    args: &crate::cli::args::DiffArgs,
    presenter: &Presenter,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::domain::diff::DiffAgainst;

    let command = CommandName::Diff;
    let against = match args.against.as_deref() {
        None => None,
        Some("db") => Some(DiffAgainst::Database),
        Some(value) if value.starts_with("vendor:") => {
            let name = value.strip_prefix("vendor:").unwrap_or_default();
            if name.trim().is_empty() {
                let error =
                    AppError::Validation("--against vendor: requires a supplier name".to_owned());
                return Err(render_pre_dispatch_error(presenter, command, error));
            }
            Some(DiffAgainst::Vendor(name.to_owned()))
        }
        Some(value) => Some(DiffAgainst::File(crate::support::path::resolve_from(
            &config.base_path,
            Path::new(value),
        ))),
    };
    let access = if against.is_some() {
        BaseAccess::Reads
    } else {
        BaseAccess::Writes
    };
    let context = cli_context(config, command, cancellation);
    with_cli_workspace_lock(config, presenter, command, access, false, || {
        match crate::use_cases::diff::execute(&context, config, against.as_ref()) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        command.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    render_diff_text(&result, presenter);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    print_failure(
                        presenter,
                        command,
                        failure.payload,
                        |result| result.duration_ms,
                        &error,
                    );
                } else {
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        }
    })
}

fn render_diff_text(result: &crate::domain::diff::DiffResult, presenter: &Presenter) {
    let mut details = provider_receipt_details(Some(&result.provider));
    let summary = if let Some(report) = &result.report {
        details.push(format!("Report: {}", report.display()));
        "Configuration comparison completed"
    } else if result.full_dump {
        "The platform requires a full dump and returned no object list"
    } else if result.changes.is_empty() {
        "No metadata version changes"
    } else {
        details.extend(result.changes.iter().map(|change| {
            use crate::domain::diff::ChangeKind;
            let kind = match change.kind {
                ChangeKind::Added => "Added",
                ChangeKind::Modified => "Modified",
            };
            format!("{kind}: {}", change.object)
        }));
        "Metadata version changes"
    };
    single_timeline(presenter, TimelineStatus::Succeeded, summary, details);
}

fn dispatch_test(
    config: &AppConfig,
    args: &TestArgs,
    presenter: &Presenter,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    if let TestRunner::Va(va) = &args.runner {
        if let Some(crate::cli::args::VaCommand::Generate { profile, output }) = &va.command {
            let fail = |error: UseCaseError| {
                render_pre_dispatch_error(presenter, CommandName::Test, error)
            };
            if va.has_profile_overrides()
                || args.full
                || args.junit_dir.is_some()
                || args.allure_dir.is_some()
            {
                return Err(fail(UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    "test va generate does not run tests or accept execution filters and reports",
                )));
            }
            validate_test_launch_options(&args.launch).map_err(fail)?;
            let launch = map_test_launch_options(&args.launch).map_err(fail)?;
            let mode = map_test_client_mode(args.client_mode.as_deref())
                .map_err(fail)?
                .unwrap_or(LaunchClientModeRequest::Thin);
            if !matches!(
                mode,
                LaunchClientModeRequest::Thin | LaunchClientModeRequest::Thick
            ) {
                return Err(fail(UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    "generation requires a thin or thick client",
                )));
            }
            let context = cli_context(config, CommandName::Test, cancellation);
            return with_cli_workspace_lock(
                config,
                presenter,
                CommandName::Test,
                BaseAccess::FileLockOnly,
                false,
                || {
                    let started = Instant::now();
                    let report = run_tests::generate::execute(
                        &context, config, profile, output, mode, launch,
                    )
                    .map_err(|error| fail(error.into()))?;
                    if presenter.is_json() {
                        presenter.print_envelope(&Envelope::ok(
                            CommandName::Test.as_str(),
                            started.elapsed().as_millis() as u64,
                            report,
                        ));
                    } else {
                        let mut lines = vec![format!(
                            "{} files, {} scenarios, {} skipped, {} excluded",
                            report.files.len(),
                            report.scenarios,
                            report.skipped,
                            report.excluded
                        )];
                        for (id, names) in report.matches {
                            lines.push(format!("{id} — {}", names.join(", ")));
                        }
                        if !report.unmatched.is_empty() {
                            lines
                                .push(format!("Unmatched rules — {}", report.unmatched.join(", ")));
                        }
                        presenter.print_timeline(&[TimelineItem::new(
                            TimelineStatus::Succeeded,
                            "test va generate",
                        )
                        .with_detail(lines.join("\n"))]);
                    }
                    Ok(())
                },
            );
        }
    }
    execute_test(config, args, presenter, cancellation)
}

fn execute_test(
    config: &AppConfig,
    args: &TestArgs,
    presenter: &Presenter,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = map_test_request(config, args)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Test, error))?;
    if request.source_set.is_some()
        && !config
            .infobase_name
            .as_ref()
            .is_some_and(|name| config.infobases.contains_key(name))
    {
        let error = UseCaseError::new(
            UseCaseErrorKind::Validation,
            "a scoped YAxUnit run requires a declared named infobase",
        );
        return Err(render_pre_dispatch_error(
            presenter,
            CommandName::Test,
            error,
        ));
    }
    let effective_config = effective_test_config(config, args)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Test, error))?;
    let context = cli_context(&effective_config, CommandName::Test, cancellation);
    with_cli_workspace_lock(
        &effective_config,
        presenter,
        CommandName::Test,
        BaseAccess::FileLockOnly,
        // превью у прогона тестов нет.
        false,
        || match run_tests::execute(&context, &effective_config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    let envelope = test_envelope(&result);
                    presenter.print_envelope(&envelope);
                } else {
                    render_test_text(&result, presenter);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    if let Some(result) = failure.payload {
                        let envelope = with_cli_error(test_envelope(&result), &error);
                        presenter.print_envelope(&envelope);
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_test_text(result, presenter);
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

fn execute_dist(
    config: &AppConfig,
    args: &DistArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let command = CommandName::Dist;
    let context = cli_context(config, command, cancellation);
    let request = DistRequest {
        output: PathBuf::from(&args.output),
        from: args.from.iter().map(PathBuf::from).collect(),
        dry_run,
    };
    with_cli_workspace_lock(
        config,
        presenter,
        command,
        BaseAccess::Reads,
        dry_run,
        || {
            let outcome = infobase_export::dist::execute(&context, config, &request);
            if let Ok(result) = &outcome {
                presenter.note_leading_warnings(command.as_str(), &result.warnings);
            }
            present_outcome(
                presenter,
                command,
                outcome,
                |result, presenter, succeeded| {
                    if succeeded {
                        let action = if result.published {
                            "created"
                        } else {
                            "planned"
                        };
                        presenter.print_bare(&format!("{action}: {}", result.output.display()));
                    }
                },
            )
        },
    )
}

fn execute_load(
    config: &AppConfig,
    args: &LoadArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = map_load_request(args, dry_run)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Load, error))?;
    let context = cli_context(config, CommandName::Load, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Load,
        BaseAccess::Writes,
        dry_run,
        || match load_artifact::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    let envelope = build_load_envelope(&result, Requested::from_dry_run(dry_run));
                    presenter.print_envelope(&envelope);
                } else {
                    render_load_text(&result, presenter, true, Requested::from_dry_run(dry_run));
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    if let Some(result) = failure.payload {
                        let envelope = with_cli_error(
                            build_load_envelope(&result, Requested::from_dry_run(dry_run)),
                            &error,
                        );
                        presenter.print_envelope(&envelope);
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_load_text(
                            result,
                            presenter,
                            false,
                            Requested::from_dry_run(dry_run),
                        );
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

fn execute_dump(
    config: &AppConfig,
    args: &DumpArgs,
    command_line: &CommandLineTarget,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = map_dump_request(args, dry_run)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Dump, error))?;
    if args.snapshot_only {
        if !dry_run {
            let error = UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--snapshot-only execution requires the external publication protocol",
            );
            return Err(render_pre_dispatch_error(
                presenter,
                CommandName::Dump,
                error,
            ));
        }
        let plan = dump_config::preview_snapshot(config, &request).map_err(|error| {
            render_pre_dispatch_error(presenter, CommandName::Dump, UseCaseError::from(error))
        })?;
        return present_outcome(
            presenter,
            CommandName::Dump,
            Ok(plan),
            |plan, presenter, _| {
                if let Some(message) = &plan.message {
                    presenter.print_bare(message);
                }
            },
        );
    }
    // Совет о полной замене называет `pull <SET> --force` с глобальными ключами этого вызова.
    let context = super::source_history::attach(
        cli_context(config, CommandName::Dump, cancellation)
            .with_command_line(command_line.clone()),
        presenter,
    );
    if args.all {
        let request = PullAllRequest {
            project_file: required_primary_config_path(command_line.config.clone())
                .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Dump, error))?,
            dry_run,
            discard_uncommitted: request.discard_uncommitted,
        };
        return with_cli_workspace_lock(
            config,
            presenter,
            CommandName::Dump,
            BaseAccess::Writes,
            dry_run,
            || {
                present_outcome(
                    presenter,
                    CommandName::Dump,
                    dump_config::execute_all(&context, config, &request),
                    render_pull_all_text,
                )
            },
        );
    }
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Dump,
        BaseAccess::Writes,
        dry_run,
        || {
            present_outcome(
                presenter,
                CommandName::Dump,
                dump_config::execute(&context, config, &request),
                render_dump_text,
            )
        },
    )
}

/// Исход `dist`, `pull`, `pull --all` и `download` без набора: конверт с формой ответа в JSON,
/// лента `render` в тексте. Отказ несёт то, что сценарий успел, — в JSON конвертом отказа с
/// формой, в тексте лентой перед строкой ошибки.
fn present_outcome<T: WireForm>(
    presenter: &Presenter,
    command: CommandName,
    outcome: Result<T, crate::use_cases::result::UseCaseFailure<T>>,
    render: impl Fn(&T, &Presenter, bool),
) -> Result<(), UseCaseError> {
    match outcome {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope::ok(
                    command.as_str(),
                    result.duration_ms(),
                    result.wire(),
                ));
            } else {
                render(&result, presenter, true);
            }
            Ok(())
        }
        Err(failure) => {
            let error = failure.error;
            if presenter.is_json() {
                if let Some(result) = failure.payload {
                    presenter.print_envelope(&failure_envelope(
                        command.as_str(),
                        result.duration_ms(),
                        result.wire(),
                        &error,
                    ));
                }
            } else {
                if let Some(result) = failure.payload.as_ref() {
                    render(result, presenter, false);
                }
                presenter.print_error(&error.to_string());
            }
            Err(error)
        }
    }
}

/// Ответ сценария, который [`present_outcome`] печатает: `data` конверта — его форма на
/// проводе, у большинства — сам ответ.
trait WireForm {
    fn duration_ms(&self) -> u64;
    fn wire(&self) -> impl Serialize + '_;
}

macro_rules! wire_form_is_itself {
    ($($ty:ty),* $(,)?) => {
        $(impl WireForm for $ty {
            fn duration_ms(&self) -> u64 {
                self.duration_ms
            }

            fn wire(&self) -> impl Serialize + '_ {
                self
            }
        })*
    };
}

wire_form_is_itself!(
    DumpResult,
    PullAllResult,
    DownloadAllResult,
    DistResult,
    crate::use_cases::cache::Report,
    crate::use_cases::repo_operations::Receipt
);

impl WireForm for MakeAllResult {
    fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    fn wire(&self) -> impl Serialize + '_ {
        MakeAllJsonData::from_result(self)
    }
}

pub enum PreparedInfobaseCommand {
    Configuration {
        request: ExportConfigurationPackageRequest,
        provider: infobase_export::PreparedTransferProvider,
    },
    Snapshot {
        request: ExportInfobaseSnapshotRequest,
        provider: infobase_export::PreparedTransferProvider,
    },
    Restore {
        request: RestoreInfobaseSnapshotRequest,
        provider: infobase_export::PreparedTransferProvider,
    },
}

pub struct PreparedInfobaseCliCommand {
    command: PreparedInfobaseCommand,
    context: ExecutionContext,
    _signal_guard: CliSignalGuard,
}

pub fn validate_infobase_request(args: &InfobaseArgs) -> Result<(), AppError> {
    match &args.command {
        InfobaseCommand::Check => Ok(()),
        InfobaseCommand::Create(_) => {
            unreachable!("infobase create is normalised into its own command in app::run")
        }
        InfobaseCommand::Configuration(configuration) => match &configuration.command {
            // Предмет набора известен только по настройкам проекта: такой запрос проверяет
            // `prepare_infobase_command`, когда настройки загружены. Без набора и
            // `--extension` вид `--output` тоже решают настройки: у проекта с пакетами это
            // каталог (`execute_download_all`), у проекта только с базой — файл.
            InfobaseConfigurationCommand::Export(args)
                if args.set.is_some() || args.extension.is_none() =>
            {
                Ok(())
            }
            InfobaseConfigurationCommand::Export(args) => {
                let request = map_infobase_configuration_export_request(args);
                infobase_export::validate_configuration_request(&request)
            }
        },
        InfobaseCommand::Dump(args) => {
            infobase_export::validate_snapshot_output(Path::new(&args.output))
        }
        InfobaseCommand::Restore(args) => {
            infobase_export::validate_restore_request(&map_infobase_restore_request(args)?)
        }
    }
}

/// Maps restore CLI arguments into the transport-neutral request.
///
/// Exactly one target mode must be stated: neither provider asks before creating or
/// overwriting an infobase, so the runner refuses to guess which one was meant.
fn map_infobase_restore_request(
    args: &InfobaseRestoreArgs,
) -> Result<RestoreInfobaseSnapshotRequest, AppError> {
    let target_mode = match (args.create, args.replace) {
        (true, false) => RestoreTargetMode::Create,
        (false, true) => RestoreTargetMode::Replace,
        _ => {
            return Err(AppError::Validation(
                "infobase restore requires exactly one of --create or --replace".to_owned(),
            ))
        }
    };
    Ok(RestoreInfobaseSnapshotRequest {
        input: PathBuf::from(&args.input),
        target_mode,
    })
}

pub fn render_invalid_infobase_request(
    args: &InfobaseArgs,
    presenter: &Presenter,
    error: AppError,
    dry_run: bool,
) -> UseCaseError {
    let error = UseCaseError::from(error);
    render_infobase_pre_dispatch_failure(
        args,
        presenter,
        error,
        "provider selection was not attempted because the request is invalid",
        InfobaseTransferPhase::Validation,
        dry_run,
    )
}

pub fn render_infobase_pre_dispatch_failure(
    args: &InfobaseArgs,
    presenter: &Presenter,
    error: UseCaseError,
    _selection_reason: &str,
    phase: InfobaseTransferPhase,
    dry_run: bool,
) -> UseCaseError {
    // Выбор исполнителя не начинался: квитанции нет, причина — в ошибке конверта.
    let selection: Option<ProviderReceipt> = None;
    match &args.command {
        InfobaseCommand::Check => crate::cli::output::print_command_use_case_error(
            presenter,
            CommandName::InfobaseCheck,
            &error,
        ),
        InfobaseCommand::Create(_) => {
            unreachable!("infobase create has no export request to render")
        }
        InfobaseCommand::Configuration(configuration) => match &configuration.command {
            InfobaseConfigurationCommand::Export(args) => {
                let request = map_infobase_configuration_export_request(args);
                let mut result =
                    configuration_pre_dispatch_failure(&request, selection.clone(), &error, phase);
                if dry_run {
                    result.mark_preview_failure();
                }
                render_configuration_failure(
                    CommandName::InfobaseConfigurationExport,
                    result,
                    &error,
                    presenter,
                );
            }
        },
        InfobaseCommand::Dump(args) => {
            let request = ExportInfobaseSnapshotRequest {
                output: PathBuf::from(&args.output),
            };
            let mut result =
                snapshot_pre_dispatch_failure(&request, selection.clone(), &error, phase);
            if dry_run {
                result.mark_preview_failure();
            }
            render_snapshot_failure(CommandName::InfobaseDump, result, &error, presenter);
        }
        InfobaseCommand::Restore(args) => {
            let request = map_infobase_restore_request(args).unwrap_or_else(|_| {
                // The mode is unreadable, so the rendered subject states the requested
                // input and leaves the mode to the error text.
                RestoreInfobaseSnapshotRequest {
                    input: PathBuf::from(&args.input),
                    target_mode: RestoreTargetMode::Replace,
                }
            });
            let mut result = restore_pre_dispatch_failure(&request, selection, &error, phase);
            if dry_run {
                result.mark_preview_failure();
            }
            render_restore_failure(CommandName::InfobaseRestore, result, &error, presenter);
        }
    }
    error
}

pub fn prepare_infobase_command(
    config: &AppConfig,
    args: &InfobaseArgs,
    presenter: &Presenter,
    context: &ExecutionContext,
    dry_run: bool,
) -> Result<PreparedInfobaseCommand, UseCaseError> {
    match &args.command {
        InfobaseCommand::Check => unreachable!("infobase check is dispatched before exports"),
        InfobaseCommand::Create(_) => {
            unreachable!("infobase create is dispatched before the export machinery")
        }
        InfobaseCommand::Configuration(configuration) => match &configuration.command {
            InfobaseConfigurationCommand::Export(args) => {
                let mut request = map_infobase_configuration_export_request(args);
                let command = CommandName::InfobaseConfigurationExport;
                let resolved = match args.set.as_deref() {
                    Some(name) => SourceSetInventory::new(config)
                        .configuration_package(name, command)
                        .map(|(_, extension)| {
                            request.subject = ConfigurationSubject::of_extension(extension);
                        }),
                    None => Ok(()),
                };
                if let Err(error) = resolved
                    .and_then(|()| infobase_export::validate_configuration_request(&request))
                {
                    let error = UseCaseError::from(error);
                    let mut result = configuration_pre_dispatch_failure(
                        &request,
                        None,
                        &error,
                        InfobaseTransferPhase::Validation,
                    );
                    if dry_run {
                        result.mark_preview_failure();
                    }
                    render_configuration_failure(command, result, &error, presenter);
                    return Err(error);
                }
                match infobase_export::prepare_configuration_export(context, config, &request) {
                    Ok(provider) => {
                        Ok(PreparedInfobaseCommand::Configuration { request, provider })
                    }
                    Err(failure) => {
                        let error = failure.error;
                        if let Some(mut result) = failure.payload {
                            if dry_run {
                                result.mark_preview_failure();
                            }
                            render_configuration_failure(command, result, &error, presenter);
                        }
                        Err(error)
                    }
                }
            }
        },
        InfobaseCommand::Dump(args) => {
            let request = ExportInfobaseSnapshotRequest {
                output: PathBuf::from(&args.output),
            };
            let command = CommandName::InfobaseDump;
            infobase_export::validate_snapshot_output(&request.output)
                .map_err(|error| render_pre_dispatch_error(presenter, command, error))?;
            match infobase_export::prepare_infobase_snapshot(context, config, &request) {
                Ok(provider) => Ok(PreparedInfobaseCommand::Snapshot { request, provider }),
                Err(failure) => {
                    let error = failure.error;
                    if let Some(mut result) = failure.payload {
                        if dry_run {
                            result.mark_preview_failure();
                        }
                        render_snapshot_failure(command, result, &error, presenter);
                    }
                    Err(error)
                }
            }
        }
        InfobaseCommand::Restore(args) => {
            let command = CommandName::InfobaseRestore;
            let request = map_infobase_restore_request(args)
                .map_err(|error| render_pre_dispatch_error(presenter, command, error))?;
            infobase_export::validate_restore_request(&request)
                .map_err(|error| render_pre_dispatch_error(presenter, command, error))?;
            match infobase_export::prepare_infobase_restore(context, config, &request) {
                Ok(provider) => Ok(PreparedInfobaseCommand::Restore { request, provider }),
                Err(failure) => {
                    let error = failure.error;
                    if let Some(mut result) = failure.payload {
                        if dry_run {
                            result.mark_preview_failure();
                        }
                        render_restore_failure(command, result, &error, presenter);
                    }
                    Err(error)
                }
            }
        }
    }
}

pub fn prepare_infobase_cli_command(
    config: &AppConfig,
    args: &InfobaseArgs,
    presenter: &Presenter,
    dry_run: bool,
) -> Result<PreparedInfobaseCliCommand, UseCaseError> {
    let cancellation = CancellationToken::new();
    let signal_guard = CliSignalGuard::install(cancellation.clone());
    let context = cli_context(config, infobase_command_name(args), cancellation);
    let command = prepare_infobase_command(config, args, presenter, &context, dry_run)?;
    Ok(PreparedInfobaseCliCommand {
        command,
        context,
        _signal_guard: signal_guard,
    })
}

fn infobase_command_name(args: &InfobaseArgs) -> CommandName {
    match &args.command {
        InfobaseCommand::Check => CommandName::InfobaseCheck,
        InfobaseCommand::Create(_) => {
            unreachable!("infobase create is normalised into its own command in app::run")
        }
        InfobaseCommand::Configuration(_) => CommandName::InfobaseConfigurationExport,
        InfobaseCommand::Dump(_) => CommandName::InfobaseDump,
        InfobaseCommand::Restore(_) => CommandName::InfobaseRestore,
    }
}

/// Запрос выгрузки пакета по ключам команды. Предмет, названный позиционным набором,
/// здесь ещё не разрешён: его разрешает [`SourceSetInventory::configuration_package`],
/// когда настройки загружены. До того ответ не называет предметом то, чего запрос не
/// просил: форма требует предмет, и он следует суффиксу файла, который набор обязан
/// подтвердить, — `.cfe` даёт расширение с именем набора, иначе основная конфигурация.
fn map_infobase_configuration_export_request(
    args: &InfobaseConfigurationExportArgs,
) -> ExportConfigurationPackageRequest {
    // Без ключа берётся рабочее состояние; `working` и `database` — прежние значения.
    let state = match args.state.as_deref() {
        None | Some("working") => ConfigurationState::Working,
        Some("db" | "database") => ConfigurationState::Database,
        Some(other) => unreachable!("clap validates configuration state, got {other}"),
    };
    let output = Path::new(&args.output);
    let names_an_extension_package = output
        .extension()
        .and_then(|suffix| suffix.to_str())
        .is_some_and(|suffix| {
            suffix.eq_ignore_ascii_case(TransferArtifactKind::Cfe.file_extension())
        });
    let extension = match args.set.as_deref() {
        Some(set) if names_an_extension_package => Some(set),
        Some(_) => None,
        None => args.extension.as_deref(),
    };
    let subject = ConfigurationSubject::of_extension(extension);
    ExportConfigurationPackageRequest {
        state,
        subject,
        output: PathBuf::from(&args.output),
    }
}

pub(crate) fn execute_infobase_check(
    config: &AppConfig,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    let command = CommandName::InfobaseCheck;
    let cancellation = CancellationToken::new();
    let _signal_guard = CliSignalGuard::install(cancellation.clone());
    let context = cli_context(config, command, cancellation);
    let started = std::time::Instant::now();
    let result = crate::use_cases::infobase_check::check(&context, config);
    let elapsed = crate::support::time::elapsed_ms(started);
    match &result {
        Ok(data) if presenter.is_json() => {
            presenter.print_envelope(&Envelope::ok(command.as_str(), elapsed, data));
        }
        Ok(data) => {
            if let Some(version) = &data.platform_version {
                presenter.print_bare(&format!("Connected (1C {version})"));
            }
        }
        Err(error) if presenter.is_json() && context.work().given() => {
            let data = crate::use_cases::infobase_check::ConnectionChecked::default();
            presenter.print_envelope(&crate::cli::output::failure_envelope(
                command.as_str(),
                elapsed,
                data,
                error,
            ));
        }
        Err(error) => crate::cli::output::print_command_use_case_error(presenter, command, error),
    }
    result.map(|_| ())
}

fn execute_infobase(
    config: &AppConfig,
    args: &InfobaseArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let context = cli_context(config, infobase_command_name(args), cancellation);
    let prepared = prepare_infobase_command(config, args, presenter, &context, dry_run)?;
    execute_prepared_infobase(config, prepared, &context, presenter)
}

pub fn execute_prepared_infobase(
    config: &AppConfig,
    prepared: PreparedInfobaseCommand,
    context: &ExecutionContext,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    match prepared {
        PreparedInfobaseCommand::Configuration { request, provider } => {
            execute_infobase_configuration_export(config, request, provider, context, presenter)
        }
        PreparedInfobaseCommand::Snapshot { request, provider } => {
            execute_infobase_dump(config, request, provider, context, presenter)
        }
        PreparedInfobaseCommand::Restore { request, provider } => {
            execute_infobase_restore(config, request, provider, context, presenter)
        }
    }
}

pub fn execute_prepared_infobase_command(
    config: &AppConfig,
    prepared: PreparedInfobaseCliCommand,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    execute_prepared_infobase(config, prepared.command, &prepared.context, presenter)
}

pub fn preview_prepared_infobase_command(
    config: &AppConfig,
    prepared: PreparedInfobaseCliCommand,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    let context = prepared.context;
    match prepared.command {
        PreparedInfobaseCommand::Configuration { request, provider } => {
            match infobase_export::preview_configuration_export(
                &context, config, &request, &provider,
            ) {
                Ok(result) => {
                    if presenter.is_json() {
                        presenter.print_envelope(&Envelope::ok(
                            CommandName::InfobaseConfigurationExport.as_str(),
                            0,
                            result,
                        ));
                    } else {
                        render_configuration_export_text(
                            CommandName::InfobaseConfigurationExport,
                            &result,
                            presenter,
                        );
                    }
                }
                Err(failure) => {
                    let error = failure.error;
                    if let Some(result) = failure.payload {
                        render_configuration_failure(
                            CommandName::InfobaseConfigurationExport,
                            result,
                            &error,
                            presenter,
                        );
                    }
                    return Err(error);
                }
            }
        }
        PreparedInfobaseCommand::Snapshot { request, provider } => {
            match infobase_export::preview_infobase_snapshot(&context, config, &request, &provider)
            {
                Ok(result) => {
                    if presenter.is_json() {
                        presenter.print_envelope(&Envelope::ok(
                            CommandName::InfobaseDump.as_str(),
                            0,
                            result,
                        ));
                    } else {
                        render_snapshot_export_text(CommandName::InfobaseDump, &result, presenter);
                    }
                }
                Err(failure) => {
                    let error = failure.error;
                    if let Some(result) = failure.payload {
                        render_snapshot_failure(
                            CommandName::InfobaseDump,
                            result,
                            &error,
                            presenter,
                        );
                    }
                    return Err(error);
                }
            }
        }
        PreparedInfobaseCommand::Restore { request, provider } => {
            if let Err(refusal) = check_projection(config, BaseAccess::Writes) {
                print_workspace_refusal(presenter, CommandName::InfobaseRestore, &refusal);
                return Err(refusal.error);
            }
            match infobase_export::preview_infobase_restore(&context, config, &request, &provider) {
                Ok(result) => {
                    if presenter.is_json() {
                        presenter.print_envelope(&Envelope::ok(
                            CommandName::InfobaseRestore.as_str(),
                            0,
                            result,
                        ));
                    } else {
                        render_restore_text(CommandName::InfobaseRestore, &result, presenter);
                    }
                }
                Err(failure) => {
                    let error = failure.error;
                    if let Some(result) = failure.payload {
                        render_restore_failure(
                            CommandName::InfobaseRestore,
                            result,
                            &error,
                            presenter,
                        );
                    }
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}

fn execute_infobase_restore(
    config: &AppConfig,
    request: RestoreInfobaseSnapshotRequest,
    prepared: infobase_export::PreparedTransferProvider,
    context: &ExecutionContext,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    let command = CommandName::InfobaseRestore;
    let started = Instant::now();
    let outcome =
        dispatch_under_cli_workspace_lock(config, presenter, command, BaseAccess::Writes, || {
            info!(
                command = command.as_str(),
                "starting command under workspace lock"
            );
            match infobase_export::execute_infobase_restore(context, config, &request, &prepared) {
                Ok(result) => {
                    let duration_ms = started.elapsed().as_millis() as u64;
                    if presenter.is_json() {
                        let warnings = result.warnings.clone();
                        let steps = result.steps.clone();
                        let mut envelope = Envelope::ok(command.as_str(), duration_ms, result);
                        envelope.warnings = warnings;
                        envelope.steps = steps;
                        presenter.print_envelope(&envelope);
                    } else {
                        render_restore_text(command, &result, presenter);
                    }
                    Ok(())
                }
                Err(failure) => {
                    let duration_ms = started.elapsed().as_millis() as u64;
                    let error = failure.error;
                    if presenter.is_json() {
                        match failure.payload {
                            Some(result) => {
                                let warnings = result.warnings.clone();
                                let steps = result.steps.clone();
                                let mut envelope =
                                    failure_envelope(command.as_str(), duration_ms, result, &error);
                                envelope.warnings = warnings;
                                envelope.steps = steps;
                                presenter.print_envelope(&envelope);
                            }
                            None => presenter.print_envelope(&pre_dispatch_error_envelope(
                                command.as_str(),
                                &error,
                            )),
                        }
                    } else {
                        if let Some(result) = failure.payload.as_ref() {
                            render_restore_text(command, result, presenter);
                        }
                        presenter.print_error(&error.to_string());
                    }
                    Err(error)
                }
            }
        });
    outcome.unwrap_or_else(|refusal| {
        let result = restore_pre_dispatch_failure(
            &request,
            Some(prepared.receipt().clone()),
            &refusal.error,
            refusal.phase,
        );
        render_restore_failure(command, result, &refusal.error, presenter);
        Err(refusal.error)
    })
}

fn execute_infobase_configuration_export(
    config: &AppConfig,
    request: ExportConfigurationPackageRequest,
    prepared: infobase_export::PreparedTransferProvider,
    context: &ExecutionContext,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    let command = CommandName::InfobaseConfigurationExport;
    let started = Instant::now();
    let outcome =
        dispatch_under_cli_workspace_lock(config, presenter, command, BaseAccess::Reads, || {
            info!(
                command = command.as_str(),
                "starting command under workspace lock"
            );
            match infobase_export::execute_configuration_export(
                context, config, &request, &prepared,
            ) {
                Ok(result) => {
                    let duration_ms = started.elapsed().as_millis() as u64;
                    if presenter.is_json() {
                        let warnings = result.warnings.clone();
                        let steps = result.steps.clone();
                        let mut envelope = Envelope::ok(command.as_str(), duration_ms, result);
                        envelope.warnings = warnings;
                        envelope.steps = steps;
                        presenter.print_envelope(&envelope);
                    } else {
                        render_configuration_export_text(command, &result, presenter);
                    }
                    Ok(())
                }
                Err(failure) => {
                    let duration_ms = started.elapsed().as_millis() as u64;
                    let error = failure.error;
                    if presenter.is_json() {
                        match failure.payload {
                            Some(result) => {
                                let warnings = result.warnings.clone();
                                let steps = result.steps.clone();
                                let mut envelope =
                                    failure_envelope(command.as_str(), duration_ms, result, &error);
                                envelope.warnings = warnings;
                                envelope.steps = steps;
                                presenter.print_envelope(&envelope);
                            }
                            None => presenter.print_envelope(&pre_dispatch_error_envelope(
                                command.as_str(),
                                &error,
                            )),
                        }
                    } else {
                        if let Some(result) = failure.payload.as_ref() {
                            render_configuration_export_text(command, result, presenter);
                        }
                        presenter.print_error(&error.to_string());
                    }
                    Err(error)
                }
            }
        });
    outcome.unwrap_or_else(|refusal| {
        let result = configuration_pre_dispatch_failure(
            &request,
            Some(prepared.receipt().clone()),
            &refusal.error,
            refusal.phase,
        );
        render_configuration_failure(command, result, &refusal.error, presenter);
        Err(refusal.error)
    })
}

fn execute_infobase_dump(
    config: &AppConfig,
    request: ExportInfobaseSnapshotRequest,
    prepared: infobase_export::PreparedTransferProvider,
    context: &ExecutionContext,
    presenter: &Presenter,
) -> Result<(), UseCaseError> {
    let command = CommandName::InfobaseDump;
    let started = Instant::now();
    let outcome =
        dispatch_under_cli_workspace_lock(config, presenter, command, BaseAccess::Reads, || {
            info!(
                command = command.as_str(),
                "starting command under workspace lock"
            );
            match infobase_export::execute_infobase_snapshot(context, config, &request, &prepared) {
                Ok(result) => {
                    let duration_ms = started.elapsed().as_millis() as u64;
                    if presenter.is_json() {
                        let warnings = result.warnings.clone();
                        let steps = result.steps.clone();
                        let mut envelope = Envelope::ok(command.as_str(), duration_ms, result);
                        envelope.warnings = warnings;
                        envelope.steps = steps;
                        presenter.print_envelope(&envelope);
                    } else {
                        render_snapshot_export_text(command, &result, presenter);
                    }
                    Ok(())
                }
                Err(failure) => {
                    let duration_ms = started.elapsed().as_millis() as u64;
                    let error = failure.error;
                    if presenter.is_json() {
                        match failure.payload {
                            Some(result) => {
                                let warnings = result.warnings.clone();
                                let steps = result.steps.clone();
                                let mut envelope =
                                    failure_envelope(command.as_str(), duration_ms, result, &error);
                                envelope.warnings = warnings;
                                envelope.steps = steps;
                                presenter.print_envelope(&envelope);
                            }
                            None => presenter.print_envelope(&pre_dispatch_error_envelope(
                                command.as_str(),
                                &error,
                            )),
                        }
                    } else {
                        if let Some(result) = failure.payload.as_ref() {
                            render_snapshot_export_text(command, result, presenter);
                        }
                        presenter.print_error(&error.to_string());
                    }
                    Err(error)
                }
            }
        });
    outcome.unwrap_or_else(|refusal| {
        let result = snapshot_pre_dispatch_failure(
            &request,
            Some(prepared.receipt().clone()),
            &refusal.error,
            refusal.phase,
        );
        render_snapshot_failure(command, result, &refusal.error, presenter);
        Err(refusal.error)
    })
}

/// Шаг, на котором команда отказала до работы исполнителя.
fn failed_phase_step(phase: InfobaseTransferPhase, error: &UseCaseError) -> StepResult {
    StepResult::failed(phase.as_str(), phase.kind(), 0).with_message(error.message().to_owned())
}

/// Итог исполнения у отказа до работы исполнителя в фазе `phase`.
///
/// Отмены здесь сегодня не бывает: сюда приходят только отказы разбора запроса, загрузки
/// настроек, набора исходников и границы `workPath` (замок) — ни один
/// из этих шагов не смотрит на сигнал отмены и не зовёт платформу. Если отмена всё же
/// придёт, её статус, ошибку и запись ставит владелец, а не этот разбор.
fn annotate_pre_dispatch_failure(
    execution: &mut ExecutionOutcome<()>,
    error: &UseCaseError,
    phase: InfobaseTransferPhase,
) {
    if let Some(at) = error.cancellation() {
        record_cancellation(execution, at, phase.interruption_phase(), error.message());
        return;
    }
    execution.status = error.kind().execution_status();
    execution.errors.push(ExecutionError::new(
        error.kind().execution_step_code(),
        error.message(),
    ));
}

fn configuration_pre_dispatch_failure(
    request: &ExportConfigurationPackageRequest,
    selection: Option<ProviderReceipt>,
    error: &UseCaseError,
    phase: InfobaseTransferPhase,
) -> ExportConfigurationPackageResult {
    let mut result = ExportConfigurationPackageResult::new(request.clone(), selection);
    annotate_pre_dispatch_failure(&mut result.execution, error, phase);
    result.steps.push(failed_phase_step(phase, error));
    result
}

fn snapshot_pre_dispatch_failure(
    request: &ExportInfobaseSnapshotRequest,
    selection: Option<ProviderReceipt>,
    error: &UseCaseError,
    phase: InfobaseTransferPhase,
) -> ExportInfobaseSnapshotResult {
    let mut result = ExportInfobaseSnapshotResult::new(request.clone(), selection);
    annotate_pre_dispatch_failure(&mut result.execution, error, phase);
    result.steps.push(failed_phase_step(phase, error));
    result
}

fn restore_pre_dispatch_failure(
    request: &RestoreInfobaseSnapshotRequest,
    selection: Option<ProviderReceipt>,
    error: &UseCaseError,
    phase: InfobaseTransferPhase,
) -> RestoreInfobaseSnapshotResult {
    let mut result = RestoreInfobaseSnapshotResult::new(request.clone(), selection);
    annotate_pre_dispatch_failure(&mut result.execution, error, phase);
    result.steps.push(failed_phase_step(phase, error));
    result
}

fn render_restore_failure(
    command: CommandName,
    result: RestoreInfobaseSnapshotResult,
    error: &UseCaseError,
    presenter: &Presenter,
) {
    if presenter.is_json() {
        let warnings = result.warnings.clone();
        let steps = result.steps.clone();
        let mut envelope = failure_envelope(command.as_str(), 0, result, error);
        envelope.warnings = warnings;
        envelope.steps = steps;
        presenter.print_envelope(&envelope);
    } else {
        render_restore_text(command, &result, presenter);
        presenter.print_error(&error.to_string());
    }
}

fn render_configuration_failure(
    command: CommandName,
    result: ExportConfigurationPackageResult,
    error: &UseCaseError,
    presenter: &Presenter,
) {
    if presenter.is_json() {
        let warnings = result.warnings.clone();
        let steps = result.steps.clone();
        let mut envelope = failure_envelope(command.as_str(), 0, result, error);
        envelope.warnings = warnings;
        envelope.steps = steps;
        presenter.print_envelope(&envelope);
    } else {
        render_configuration_export_text(command, &result, presenter);
        presenter.print_error(&error.to_string());
    }
}

fn render_snapshot_failure(
    command: CommandName,
    result: ExportInfobaseSnapshotResult,
    error: &UseCaseError,
    presenter: &Presenter,
) {
    if presenter.is_json() {
        let warnings = result.warnings.clone();
        let steps = result.steps.clone();
        let mut envelope = failure_envelope(command.as_str(), 0, result, error);
        envelope.warnings = warnings;
        envelope.steps = steps;
        presenter.print_envelope(&envelope);
    } else {
        render_snapshot_export_text(command, &result, presenter);
        presenter.print_error(&error.to_string());
    }
}

struct InfobaseExportText<'a> {
    command: &'a str,
    label: &'a str,
    state: Option<&'a str>,
    subject: String,
    artifact_kind: &'a str,
    execution_status: &'a str,
    /// Field name for `path`: an export names its output, a restore names its input.
    path_label: &'a str,
    path: &'a Path,
    provider: Option<&'a ProviderReceipt>,
    /// Field name for `applied`: an export publishes, a restore loads.
    applied_label: &'a str,
    applied: bool,
    target_state: &'a str,
    warnings: &'a [String],
    mode: crate::domain::infobase_export::InfobaseTransferMode,
    provider_dispatched: Option<bool>,
}

fn render_configuration_export_text(
    command: CommandName,
    result: &ExportConfigurationPackageResult,
    presenter: &Presenter,
) {
    render_infobase_export_text(
        InfobaseExportText {
            command: command.as_str(),
            label: "Configuration package export",
            state: Some(result.state.as_str()),
            subject: render_configuration_subject(&result.subject),
            artifact_kind: result.artifact_kind.as_str(),
            execution_status: execution_status_label(result.execution.status),
            path_label: "output",
            path: &result.output,
            provider: result.provider.as_ref(),
            applied_label: "published",
            applied: result.published,
            target_state: target_state_label(result.target_state),
            warnings: &result.warnings,
            mode: result.mode,
            provider_dispatched: result.provider_dispatched,
        },
        presenter,
    );
}

fn render_snapshot_export_text(
    command: CommandName,
    result: &ExportInfobaseSnapshotResult,
    presenter: &Presenter,
) {
    render_infobase_export_text(
        InfobaseExportText {
            command: command.as_str(),
            label: "Infobase DT export",
            state: None,
            subject: "infobase".to_owned(),
            artifact_kind: result.artifact_kind.as_str(),
            execution_status: execution_status_label(result.execution.status),
            path_label: "output",
            path: &result.output,
            provider: result.provider.as_ref(),
            applied_label: "published",
            applied: result.published,
            target_state: target_state_label(result.target_state),
            warnings: &result.warnings,
            mode: result.mode,
            provider_dispatched: result.provider_dispatched,
        },
        presenter,
    );
}

fn render_restore_text(
    command: CommandName,
    result: &RestoreInfobaseSnapshotResult,
    presenter: &Presenter,
) {
    render_infobase_export_text(
        InfobaseExportText {
            command: command.as_str(),
            label: "Infobase DT restore",
            state: None,
            subject: format!("infobase:{}", result.target_mode.as_str()),
            artifact_kind: result.artifact_kind.as_str(),
            execution_status: execution_status_label(result.execution.status),
            path_label: "input",
            path: &result.input,
            provider: result.provider.as_ref(),
            applied_label: "restored",
            applied: result.restored,
            target_state: target_state_label(result.target_state),
            warnings: &result.warnings,
            mode: result.mode,
            provider_dispatched: result.provider_dispatched,
        },
        presenter,
    );
}

fn render_infobase_export_text(view: InfobaseExportText<'_>, presenter: &Presenter) {
    let InfobaseExportText {
        command,
        label,
        state,
        subject,
        artifact_kind,
        execution_status,
        path_label,
        path,
        provider,
        applied_label,
        applied,
        target_state,
        warnings,
        mode,
        provider_dispatched,
    } = view;
    let status = if applied
        || (mode == crate::domain::infobase_export::InfobaseTransferMode::Preview
            && execution_status == "succeeded")
    {
        TimelineStatus::Succeeded
    } else {
        TimelineStatus::Failed
    };
    let provider_line = match provider {
        Some(receipt) => match receipt.selected {
            Some(selected) => format!(
                "provider: {selected} ({})",
                provider_origin_label(&receipt.origin)
            ),
            None => "provider: none is ready".to_owned(),
        },
        None => "provider: not selected".to_owned(),
    };
    let mut details = vec![
        format!("command: {command}"),
        format!(
            "mode: {}",
            match mode {
                crate::domain::infobase_export::InfobaseTransferMode::Preview => "preview",
                crate::domain::infobase_export::InfobaseTransferMode::Apply => "apply",
            }
        ),
        format!("subject: {subject}"),
        format!("artifact kind: {artifact_kind}"),
        provider_line,
        format!("execution status: {execution_status}"),
        format!("{applied_label}: {applied}"),
        format!("target state: {target_state}"),
        format!("{path_label}: {}", path.display()),
    ];
    if let Some(provider_dispatched) = provider_dispatched {
        details.insert(2, format!("provider dispatched: {provider_dispatched}"));
    }
    for skipped in provider
        .map(|receipt| receipt.skipped.as_slice())
        .unwrap_or_default()
    {
        details.push(format!(
            "[skipped:{}] {}",
            skipped.provider.as_str(),
            skipped.reason
        ));
    }
    if let Some(state) = state {
        details.insert(0, format!("state: {state}"));
    }
    details.extend(warnings.iter().map(|warning| format!("warning: {warning}")));
    presenter.print_timeline(&[TimelineItem::new(status, label).with_detail(details.join("\n"))]);
}

/// Строки квитанции о выборе исполнителя — одни и те же у всех команд.
fn provider_receipt_details(receipt: Option<&ProviderReceipt>) -> Vec<String> {
    let Some(receipt) = receipt else {
        return Vec::new();
    };
    let mut details = vec![match receipt.selected {
        Some(selected) => format!(
            "provider: {selected} ({})",
            provider_origin_label(&receipt.origin)
        ),
        None => "provider: none is ready".to_owned(),
    }];
    for skipped in &receipt.skipped {
        details.push(format!(
            "[skipped:{}] {}",
            skipped.provider.as_str(),
            skipped.reason
        ));
    }
    details
}

fn provider_origin_label(origin: &crate::domain::capability::ProviderOrigin) -> String {
    match origin {
        crate::domain::capability::ProviderOrigin::Default => "default".to_owned(),
        crate::domain::capability::ProviderOrigin::Override { file } => {
            format!("providers.* in {file}")
        }
    }
}

fn target_state_label(state: crate::domain::infobase_export::InfobaseTargetState) -> &'static str {
    use crate::domain::infobase_export::InfobaseTargetState;
    match state {
        InfobaseTargetState::Unchanged => "unchanged",
        InfobaseTargetState::Created => "created",
        InfobaseTargetState::Replaced => "replaced",
        InfobaseTargetState::Restored => "restored",
        InfobaseTargetState::Uncertain => "uncertain",
    }
}

fn render_configuration_subject(
    subject: &crate::domain::infobase_export::ConfigurationSubject,
) -> String {
    match subject {
        crate::domain::infobase_export::ConfigurationSubject::Main => "main".to_owned(),
        crate::domain::infobase_export::ConfigurationSubject::Extension { name } => {
            format!("extension:{name}")
        }
    }
}

fn execution_status_label(status: crate::domain::execution::ExecutionStatus) -> &'static str {
    match status {
        crate::domain::execution::ExecutionStatus::Succeeded => "succeeded",
        crate::domain::execution::ExecutionStatus::Failed => "failed",
        crate::domain::execution::ExecutionStatus::Cancelled => "cancelled",
        crate::domain::execution::ExecutionStatus::TimedOut => "timed_out",
        crate::domain::execution::ExecutionStatus::InvalidOutput => "invalid_output",
    }
}

fn execute_convert(
    config: &AppConfig,
    args: &ConvertArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = map_convert_request(config, args, dry_run);
    if matches!(request.scope, ConvertScopeRequest::External { .. }) {
        use crate::domain::warning::{CodedWarning, Warning};
        presenter.note_leading_warning(
            "convert",
            &Warning::Coded(CodedWarning::external_reference_types_may_change()),
        );
    }
    if let Err(error) = convert_sources::preflight_validate(config, &request) {
        return Err(render_pre_dispatch_error(
            presenter,
            CommandName::Convert,
            error,
        ));
    }
    let context = cli_context(config, CommandName::Convert, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Convert,
        BaseAccess::Untouched,
        dry_run,
        || match convert_sources::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Convert.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    render_convert_text(&result, presenter, true);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    if let Some(result) = failure.payload {
                        presenter.print_envelope(&failure_envelope(
                            CommandName::Convert.as_str(),
                            result.duration_ms,
                            result,
                            &error,
                        ));
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_convert_text(result, presenter, false);
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

fn execute_artifacts(
    config: &AppConfig,
    args: &ArtifactsArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    if args.source_set.name().is_none() && args.extension.is_none() {
        return execute_make_all(config, args, presenter, dry_run, cancellation);
    }
    let request = map_artifacts_request_with_config(config, args, dry_run)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Artifacts, error))?;
    let context = cli_context(config, CommandName::Artifacts, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Artifacts,
        // `make` собирает во временной базе раннера: базу проекта он не открывает (#364).
        BaseAccess::Untouched,
        dry_run,
        || match artifacts::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    let envelope = build_artifacts_envelope(&result);
                    presenter.print_envelope(&envelope);
                } else {
                    render_artifacts_text(&result, presenter, true);
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    if let Some(result) = failure.payload {
                        let envelope = with_cli_error(build_artifacts_envelope(&result), &error);
                        presenter.print_envelope(&envelope);
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_artifacts_text(result, presenter, false);
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

/// `make` без набора: пакет каждого набора в каталог `--output`. Путь к файлу без набора —
/// отказ до сборки с шагом `make <основной набор> --output <файл>.cf`.
fn execute_make_all(
    config: &AppConfig,
    args: &ArtifactsArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let command = CommandName::Artifacts;
    let output_directory = SourceSetInventory::new(config)
        .packages_directory(command, &args.output, None)
        .map_err(|error| render_pre_dispatch_error(presenter, command, error))?;
    let request = MakeAllRequest {
        full: args.full,
        output_directory,
        dry_run,
    };
    let context = cli_context(config, command, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        command,
        // `make` собирает во временной базе раннера: базу проекта он не открывает (#364).
        BaseAccess::Untouched,
        dry_run,
        || {
            present_outcome(
                presenter,
                command,
                artifacts::execute_all(&context, config, &request),
                render_make_all_text,
            )
        },
    )
}

/// `download` без набора: пакет каждого набора конфигурации по составу базы в каталог
/// `--output` (от `basePath`). Путь к файлу без набора — отказ до выбора исполнителя с шагом
/// `download <основной набор> --output <файл>.cf`.
fn execute_download_all(
    config: &AppConfig,
    args: &InfobaseConfigurationExportArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let command = CommandName::InfobaseConfigurationExport;
    let output_directory = SourceSetInventory::new(config)
        .packages_directory(command, &args.output, Some(&config.base_path))
        .map_err(|error| render_pre_dispatch_error(presenter, command, error))?;
    let request = DownloadAllRequest {
        state: map_infobase_configuration_export_request(args).state,
        output_directory,
        dry_run,
    };
    let context = cli_context(config, command, cancellation);
    with_cli_workspace_lock(
        config,
        presenter,
        command,
        BaseAccess::Reads,
        dry_run,
        || {
            present_outcome(
                presenter,
                command,
                infobase_export::execute_configuration_export_all(&context, config, &request),
                render_download_all_text,
            )
        },
    )
}

/// Вход `download` без набора из `app::run`, которое уже решило
/// [`downloads_every_package`]: обработчик прерывания и обход.
pub fn execute_download_all_command(
    config: &AppConfig,
    export: &InfobaseConfigurationExportArgs,
    presenter: &Presenter,
    dry_run: bool,
) -> Result<(), UseCaseError> {
    let cancellation = CancellationToken::new();
    let _signal_guard = CliSignalGuard::install(cancellation.clone());
    execute_download_all(config, export, presenter, dry_run, cancellation)
}

/// `download` без набора и без `--extension` выгружает каждый пакет конфигурации проекта:
/// доводы такой выгрузки или `None`. У проекта без набора конфигурации и расширения (только
/// база, `source-set: []`) обходить нечего: такой вызов, как прежде, выгружает основную
/// конфигурацию в файл `--output`.
pub fn downloads_every_package<'a>(
    args: &'a InfobaseArgs,
    config: &AppConfig,
) -> Option<&'a InfobaseConfigurationExportArgs> {
    let InfobaseCommand::Configuration(crate::cli::args::InfobaseConfigurationArgs {
        command: InfobaseConfigurationCommand::Export(export),
    }) = &args.command
    else {
        return None;
    };
    (export.set.is_none()
        && export.extension.is_none()
        && !SourceSetInventory::new(config)
            .configuration_packages()
            .is_empty())
    .then_some(export)
}

fn execute_syntax(
    config: &AppConfig,
    args: &SyntaxArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let context = cli_context(config, CommandName::Syntax, cancellation);
    let request = map_syntax_request(config, args, dry_run)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Syntax, error))?;
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Syntax,
        request.base_access(),
        dry_run,
        || match check_syntax::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Syntax.as_str(),
                        result.duration_ms,
                        result,
                    ));
                } else {
                    render_syntax_text(&result, presenter, Requested::from_dry_run(dry_run));
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    if let Some(result) = failure.payload {
                        presenter.print_envelope(&failure_envelope(
                            CommandName::Syntax.as_str(),
                            result.duration_ms,
                            result,
                            &error,
                        ));
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_syntax_text(result, presenter, Requested::from_dry_run(dry_run));
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

fn execute_launch(
    config: &AppConfig,
    args: &LaunchArgs,
    presenter: &Presenter,
    dry_run: bool,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    let request = map_launch_request(args, dry_run)
        .map_err(|error| render_pre_dispatch_error(presenter, CommandName::Launch, error))?;
    let context = cli_context(config, CommandName::Launch, cancellation);
    let started = Instant::now();
    with_cli_workspace_lock(
        config,
        presenter,
        CommandName::Launch,
        BaseAccess::FileLockOnly,
        dry_run,
        || match launch_app::execute(&context, config, &request) {
            Ok(result) => {
                if presenter.is_json() {
                    presenter.print_envelope(&Envelope::ok(
                        CommandName::Launch.as_str(),
                        started.elapsed().as_millis() as u64,
                        result,
                    ));
                } else {
                    render_launch_text(&result, presenter, Requested::from_dry_run(dry_run));
                }
                Ok(())
            }
            Err(failure) => {
                let error = failure.error;
                if presenter.is_json() {
                    match failure.payload {
                        Some(result) => presenter.print_envelope(&failure_envelope(
                            CommandName::Launch.as_str(),
                            started.elapsed().as_millis() as u64,
                            result,
                            &error,
                        )),
                        None => presenter.print_envelope(&failure_envelope(
                            CommandName::Launch.as_str(),
                            started.elapsed().as_millis() as u64,
                            crate::cli::output::RefusalData {
                                message: error.message().to_owned(),
                            },
                            &error,
                        )),
                    }
                } else {
                    if let Some(result) = failure.payload.as_ref() {
                        render_launch_text_with_status(
                            result,
                            presenter,
                            TimelineStatus::Failed,
                            "Launch",
                        );
                    }
                    presenter.print_error(&error.to_string());
                }
                Err(error)
            }
        },
    )
}

/// Превью и локальный `status` без канала истории выполняются без замков.
/// Адаптер передаёт выбор общей границе и печатает её сообщения.
pub(crate) fn with_cli_workspace_lock<T>(
    config: &AppConfig,
    presenter: &Presenter,
    command: CommandName,
    base: BaseAccess,
    without_locks: bool,
    run: impl FnOnce() -> Result<T, UseCaseError>,
) -> Result<T, UseCaseError> {
    match dispatch_with_workspace_boundary(config, command, base, without_locks, |notes| {
        for note in notes {
            presenter.note_leading_warning(note.phase.as_str(), &note.warning);
        }
        run()
    }) {
        Ok(outcome) => outcome,
        Err(refusal) => {
            print_workspace_refusal(presenter, command, &refusal);
            Err(refusal.error)
        }
    }
}

/// Граница команды без печати: внешняя ошибка — отказ границы, внутренний итог —
/// сценария. Занятый каталог у всякой команды — `WorkspaceBusy` на шаге `workspace lock`,
/// занятая база — `InfobaseBusy` на шаге `infobase lock`. Команда чтения, которой замок
/// базы не достался, идёт дальше, и ответ несёт её предупреждение.
fn dispatch_under_cli_workspace_lock<T>(
    config: &AppConfig,
    presenter: &Presenter,
    command: CommandName,
    base: BaseAccess,
    run: impl FnOnce() -> T,
) -> Result<T, BoundaryRefusal> {
    dispatch_with_workspace_lock(config, command, base, |notes| {
        for note in notes {
            presenter.note_leading_warning(note.phase.as_str(), &note.warning);
        }
        run()
    })
}

/// Подкоманды `extensions`, которые только читают состав базы, — команды чтения.
fn extension_base_access(command: &ExtensionsCommand) -> BaseAccess {
    match command {
        ExtensionsCommand::List | ExtensionsCommand::Info(_) => BaseAccess::Reads,
        ExtensionsCommand::Create(_)
        | ExtensionsCommand::Delete(_)
        | ExtensionsCommand::Set(_)
        | ExtensionsCommand::Activate(_) => BaseAccess::Writes,
    }
}

/// Отказ границы у команды без своей формы отказа: `data` — текст отказа, шаг — фаза.
fn print_workspace_refusal(presenter: &Presenter, command: CommandName, refusal: &BoundaryRefusal) {
    if presenter.is_json() {
        let mut envelope = pre_dispatch_error_envelope(command.as_str(), &refusal.error);
        envelope.steps = vec![failed_phase_step(refusal.phase, &refusal.error)];
        presenter.print_envelope(&envelope);
    } else {
        presenter.print_error(&refusal.error.to_string());
    }
}

fn render_pre_dispatch_error(
    presenter: &Presenter,
    command: CommandName,
    error: impl Into<UseCaseError>,
) -> UseCaseError {
    let error = error.into();
    print_command_use_case_error(presenter, command, &error);
    error
}

/// Политика чужих сеансов вызова: `--sessions` и сообщение, а `next` отказа — этот же вызов.
/// Сообщение без `force` некому отдать — это ошибка вызова, а не молча забытый ключ.
fn sessions_gate(
    args: &crate::cli::args::SessionsArgs,
    command: &str,
    source_set: Option<&str>,
) -> Result<SessionsGate, UseCaseError> {
    let policy = match (args.sessions, &args.sessions_message) {
        (Some(SessionsMode::Force), message) => SessionsPolicy::Force {
            message: message
                .clone()
                .unwrap_or_else(|| sessions::DEFAULT_MESSAGE.to_owned()),
        },
        (_, Some(_)) => {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--sessions-message is the message to the sessions --sessions force ends; it needs --sessions force",
            ))
        }
        (Some(SessionsMode::Disable) | None, None) => SessionsPolicy::Disable,
    };
    let call = match source_set {
        Some(set) => NextStep::command(command).for_source_set(set),
        None => NextStep::command(command),
    };
    Ok(SessionsGate::new(policy, call))
}

fn map_build_request(args: &BuildArgs, dry_run: bool) -> BuildRequest {
    BuildRequest {
        dry_run,
        // `--force` включает и полную загрузку: он сильнее `--full`.
        load: if args.force {
            PushMode::Force
        } else if args.full_rebuild {
            PushMode::Full
        } else {
            PushMode::Changes
        },
        source_set: args.source_set.name().map(str::to_owned),
        apply: apply_policy(args.no_apply),
    }
}

fn apply_policy(no_apply: bool) -> ApplyPolicy {
    if no_apply {
        ApplyPolicy::Defer
    } else {
        ApplyPolicy::Apply
    }
}

fn map_extensions_request(args: &ExtensionsArgs, dry_run: bool) -> ConfigureExtensionsRequest {
    ConfigureExtensionsRequest {
        names: args.names.clone(),
        installed_names: args.installed_names.clone(),
        dry_run,
    }
}

fn map_tools_download_target(args: &ToolsDownloadArgs) -> ToolDownloadTarget {
    match &args.command {
        ToolsDownloadCommand::Yaxunit(_) => ToolDownloadTarget::Yaxunit,
        ToolsDownloadCommand::Vanessa(_) => ToolDownloadTarget::VanessaAutomationSingle,
        ToolsDownloadCommand::ClientMcp(_) => ToolDownloadTarget::ClientMcp,
    }
}

fn map_tool_extension_mode(args: &ToolsDownloadArgs) -> ToolExtensionInstallMode {
    let sources = match &args.command {
        ToolsDownloadCommand::Yaxunit(args) | ToolsDownloadCommand::ClientMcp(args) => args.sources,
        ToolsDownloadCommand::Vanessa(_) => false,
    };
    if sources {
        ToolExtensionInstallMode::Sources
    } else {
        ToolExtensionInstallMode::Artifacts
    }
}

fn map_tools_download_force(args: &ToolsDownloadArgs) -> bool {
    match &args.command {
        ToolsDownloadCommand::Yaxunit(args) | ToolsDownloadCommand::ClientMcp(args) => args.force,
        ToolsDownloadCommand::Vanessa(args) => args.force,
    }
}

fn map_tools_download_release(args: &ToolsDownloadArgs) -> ToolReleaseChannel {
    match &args.command {
        ToolsDownloadCommand::Vanessa(args) if args.prerelease => {
            ToolReleaseChannel::NewestIncludingPrerelease
        }
        ToolsDownloadCommand::Yaxunit(_)
        | ToolsDownloadCommand::ClientMcp(_)
        | ToolsDownloadCommand::Vanessa(_) => ToolReleaseChannel::Latest,
    }
}

fn map_test_request(config: &AppConfig, args: &TestArgs) -> Result<TestRequest, UseCaseError> {
    let client_mode = map_test_client_mode(args.client_mode.as_deref())?;
    match &args.runner {
        TestRunner::Yaxunit(yaxunit) => {
            validate_yaxunit_options(yaxunit)?;
            let scope = match &yaxunit.scope {
                Some(scope) => map_yaxunit_scope(scope)?,
                None if args.junit_dir.is_some() || args.allure_dir.is_some() => {
                    TestScopeRequest::All
                }
                None => {
                    return Err(UseCaseError::new(
                        UseCaseErrorKind::Validation,
                        "test yaxunit requires a scope (all, module, procedure or rerun)",
                    ))
                }
            };
            let mut execution = build_yaxunit_execution(config, &args.launch, client_mode)?;
            execution.policy.retain_artifacts_on_success = yaxunit.retain_junit;
            execution.launch.debugger_url = yaxunit
                .debug
                .as_deref()
                .map(|url| parse_debugger_url(url, "--debug"))
                .transpose()?;
            Ok(TestRequest {
                junit_dir: args.junit_dir.clone(),
                allure_dir: args.allure_dir.clone(),
                execution,
                full: args.full,
                source_set: yaxunit.source_set.clone(),
                scope,
            })
        }
        TestRunner::Va(va) => {
            let mut execution = build_vanessa_execution(config, &args.launch, client_mode)?;
            if let Some(crate::cli::args::VaCommand::FirstRun { timeout }) = va.command {
                execution.timeouts.total_ms = Some(timeout * 1000);
            }
            Ok(TestRequest {
                junit_dir: args.junit_dir.clone(),
                allure_dir: args.allure_dir.clone(),
                execution,
                full: args.full,
                source_set: None,
                scope: TestScopeRequest::All,
            })
        }
    }
}

pub(crate) fn validate_test_infobase_selection(
    args: &TestArgs,
    selector: &crate::config::model::InfobaseSelector,
) -> Result<(), UseCaseError> {
    let TestRunner::Yaxunit(yaxunit) = &args.runner else {
        return Ok(());
    };
    validate_yaxunit_options(yaxunit)?;
    if yaxunit.source_set.is_some()
        && !matches!(selector, crate::config::model::InfobaseSelector::Name(_))
    {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "test yaxunit --source-set requires explicit --infobase <declared-name>",
        ));
    }
    Ok(())
}

fn validate_yaxunit_options(args: &TestYaxunitArgs) -> Result<(), UseCaseError> {
    let validate = |message| Err(UseCaseError::new(UseCaseErrorKind::Validation, message));
    if args
        .source_set
        .as_deref()
        .is_some_and(|name| name.trim().is_empty())
    {
        return validate("--source-set requires a non-empty test extension name");
    }
    if args.source_set.is_none()
        && (args.debug.is_some()
            || matches!(
                args.scope,
                Some(TestScope::Procedure { .. } | TestScope::Rerun { .. })
            ))
    {
        return validate("test yaxunit --debug, procedure and rerun require --source-set");
    }
    Ok(())
}

fn effective_test_config(config: &AppConfig, args: &TestArgs) -> Result<AppConfig, UseCaseError> {
    let mut config = config.clone();
    if let TestRunner::Va(va_args) = &args.runner {
        apply_vanessa_cli_profile_overrides(&mut config, va_args)?;
    }
    Ok(config)
}

fn apply_vanessa_cli_profile_overrides(
    config: &mut AppConfig,
    args: &TestVaArgs,
) -> Result<(), UseCaseError> {
    if args.command.is_none() && !args.has_profile_overrides() {
        return Ok(());
    }
    let profile_id = config.tests.va.profile.clone().ok_or_else(|| {
        UseCaseError::new(
            UseCaseErrorKind::Validation,
            "tests.va.profile is not configured",
        )
    })?;
    let profile = config
        .tests
        .va
        .profiles
        .get_mut(&profile_id)
        .ok_or_else(|| {
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                format!("unknown Vanessa Automation profile '{profile_id}'"),
            )
        })?;
    if profile.session.is_some() && args.has_profile_overrides() {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "ordered VA sessions cannot use scenario filters or --feature",
        ));
    }
    if args.command.is_some() {
        if profile
            .session
            .as_ref()
            .and_then(|s| s.first_run.as_ref())
            .is_none()
        {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "test va first-run requires session.first_run",
            ));
        }
        profile.first_run_only = true;
    }
    if !args.features_to_run.is_empty() {
        profile.features_to_run.clone_from(&args.features_to_run);
    }
    if !args.filter_tags.is_empty() {
        profile.filter_tags.clone_from(&args.filter_tags);
    }
    if !args.ignore_tags.is_empty() {
        profile.ignore_tags.clone_from(&args.ignore_tags);
    }
    if !args.scenario_filter.is_empty() {
        profile.scenario_filter.clone_from(&args.scenario_filter);
    }
    Ok(())
}

fn map_test_client_mode(
    client_mode: Option<&str>,
) -> Result<Option<LaunchClientModeRequest>, UseCaseError> {
    Ok(match client_mode {
        Some("designer") => Some(LaunchClientModeRequest::Designer),
        Some("thin") => Some(LaunchClientModeRequest::Thin),
        Some("thick") => Some(LaunchClientModeRequest::Thick),
        Some("ordinary") => Some(LaunchClientModeRequest::Ordinary),
        Some(other) => {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                format!("unsupported test client mode: {other}"),
            ));
        }
        None => None,
    })
}

fn map_yaxunit_scope(scope: &TestScope) -> Result<TestScopeRequest, UseCaseError> {
    Ok(match scope {
        TestScope::All => TestScopeRequest::All,
        TestScope::Module { name } => {
            let trimmed = name.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                return Err(UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    "test module requires a non-empty module name",
                ));
            }
            TestScopeRequest::Module {
                name: trimmed.to_owned(),
            }
        }
        TestScope::Procedure { module, name } => TestScopeRequest::Procedure {
            module: module.clone(),
            name: name.clone(),
        },
        TestScope::Rerun { tests } => TestScopeRequest::Rerun {
            tests: tests.clone(),
        },
    })
}

fn build_yaxunit_execution(
    config: &AppConfig,
    launch_args: &TestLaunchOptionsArgs,
    client_mode: Option<LaunchClientModeRequest>,
) -> Result<crate::domain::runner::ScenarioExecutionRequest, UseCaseError> {
    validate_test_launch_options(launch_args)?;
    let mut execution = TestRequest::default_execution();
    execution.timeouts = effective_test_timeouts(
        config.tests.execution_timeout_seconds,
        &config.tests.yaxunit.timeouts,
    );
    execution.launch = map_test_launch_options(launch_args)?;
    execution.client_mode = client_mode.or(Some(LaunchClientModeRequest::Thin));
    execution.launch.c = Some("RunUnitTests={config_path}".to_owned());
    Ok(execution)
}

fn build_vanessa_execution(
    config: &AppConfig,
    launch_args: &TestLaunchOptionsArgs,
    client_mode: Option<LaunchClientModeRequest>,
) -> Result<crate::domain::runner::ScenarioExecutionRequest, UseCaseError> {
    validate_test_launch_options(launch_args)?;
    let profile_id = config.tests.va.profile.as_deref().ok_or_else(|| {
        UseCaseError::new(
            UseCaseErrorKind::Validation,
            "tests.va.profile is not configured",
        )
    })?;
    if !config.tests.va.profiles.contains_key(profile_id) {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            format!("unknown Vanessa Automation profile '{profile_id}'"),
        ));
    }
    if !is_safe_path_segment(profile_id) {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            format!("tests.va.profile contains unsafe path characters: {profile_id}"),
        ));
    }
    if config.tools.va.epf_path.is_none() {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "tools.va.epf_path is not configured",
        ));
    }
    if config.tests.va.params_path.is_none() {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "tests.va.params_path is not configured",
        ));
    }

    let mut execution = crate::domain::runner::ScenarioExecutionRequest {
        profile: RunnerProfile {
            id: profile_id.to_owned(),
            kind: RunnerKind::Vanessa,
            output_formats: vec![
                RunnerOutputFormat::JunitXml,
                RunnerOutputFormat::PlainTextLog,
            ],
            backend_hint: Some("enterprise".to_owned()),
        },
        client_mode: Some(LaunchClientModeRequest::Thin),
        timeouts: effective_test_timeouts(
            config.tests.execution_timeout_seconds,
            &config.tests.va.timeouts,
        ),
        policy: ExecutionPolicy {
            retain_artifacts_on_failure: true,
            retain_artifacts_on_success: false,
        },
        launch: LaunchOptions::default(),
    };
    execution.launch = map_test_launch_options(launch_args)?;
    execution.client_mode = client_mode.or(Some(LaunchClientModeRequest::Thin));
    execution.launch.c = Some("StartFeaturePlayer;VAParams={params_path}".to_owned());
    execution.launch.execute = Some("{epf_path}".to_owned());
    Ok(execution)
}

fn map_test_launch_options(args: &TestLaunchOptionsArgs) -> Result<LaunchOptions, UseCaseError> {
    Ok(LaunchOptions {
        c: None,
        execute: None,
        use_privileged_mode: args.use_privileged_mode,
        out: None,
        internal_out: None,
        raw_args: args.raw_keys.clone(),
        external_epf_wait: None,
        debugger_url: None,
    })
}

fn validate_test_launch_options(args: &TestLaunchOptionsArgs) -> Result<(), UseCaseError> {
    if args
        .raw_keys
        .iter()
        .any(|raw| is_reserved_raw_launch_key(raw))
    {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "test manages /C, /Execute, and /Out internally and does not support raw /C, /Execute, or /Out keys",
        ));
    }
    Ok(())
}

/// Builds the execution context for a CLI command.
///
/// A public command carries no deadline: see DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE.
/// What bounds a step is the step's own cap, and what ends a run early is the operator's
/// interrupt, which reaches the context as cancellation.
fn cli_context(
    config: &AppConfig,
    command: CommandName,
    cancellation: CancellationToken,
) -> ExecutionContext {
    ExecutionContext::cli(command)
        .with_edt_timeout(Some(Duration::from_millis(
            config.tools.edt_cli.command_timeout_ms,
        )))
        .with_cancellation(cancellation)
}

fn map_load_request(args: &LoadArgs, dry_run: bool) -> Result<LoadRequest, UseCaseError> {
    Ok(LoadRequest {
        dry_run,
        apply: apply_policy(args.no_apply),
        mode: match args.mode.as_str() {
            "load" => LoadMode::Load,
            "combine" | "merge" => LoadMode::Merge,
            "update" => LoadMode::Update,
            other => {
                return Err(UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    format!("unsupported load mode: {other}"),
                ));
            }
        },
        artifact_path: args
            .artifact_path()
            .ok_or_else(|| {
                UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    "upload requires the package file",
                )
            })?
            .to_owned(),
        settings_path: args.settings.clone(),
        vendor_name: args.vendor_name.clone(),
        extension: args.extension.clone(),
    })
}

/// Что делает `pull --force`: фраза одна для справки отказов, чтобы последствие было видно
/// без документации.
const PULL_FORCE_MEANS: &str =
    "`pull [SET] --force` is a full dump that replaces the source tree of that set and discards uncommitted changes there";

/// Режим выгрузки по ключам словаря: без ключей — инкрементальная поверх каталога,
/// `--object` — названные объекты, `--force` — полная с заменой каталога.
///
/// Прежний `--mode incremental|partial` значит то же, что без ключа. `--mode full` не
/// отображается в `--force`, а отказывает и называет его: молчаливое отображение дало бы
/// согласие на уничтожение, о котором не просили. Сочетание, где режим спорит с `--force`,
/// тоже отказывает и называет выбор: эскалации до замены каталога молча не бывает
/// (решение владельца 05.10.2026, #191).
fn dump_mode(args: &DumpArgs) -> Result<DumpModeRequest, UseCaseError> {
    let refuse = |message: String| Err(UseCaseError::new(UseCaseErrorKind::Validation, message));
    // Совет, выполненный буквально, не должен упереться во второй отказ: `--object` рядом с
    // `--force` отказывает, а второй `--force` не примет разбор ключей.
    let drop_objects = if args.objects.is_empty() {
        ""
    } else {
        " and every `--object`"
    };
    // Готовая форма для того же набора; без набора — заполнитель, а не голый `pull --force`,
    // который выгрузил бы набор по умолчанию.
    let replacing_form = format!(
        "`pull {} --force`",
        args.source_set
            .name()
            .map_or_else(|| "[SET]".to_owned(), shell_word)
    );
    match (args.mode, args.discard_uncommitted) {
        (Some(PreviousDumpMode::Full), discard) => {
            let force = if discard {
                "keep `--force`"
            } else {
                "add `--force`"
            };
            return refuse(format!(
                "`--mode full` is gone: drop `--mode full`{drop_objects} and {force} in the same command, which then reads {replacing_form} with the same global keys; {PULL_FORCE_MEANS}"
            ));
        }
        (Some(previous @ (PreviousDumpMode::Incremental | PreviousDumpMode::Partial)), true) => {
            return refuse(format!(
                "`--mode {}` contradicts `--force`: drop `--mode`{drop_objects} for a full replacement, {replacing_form} with the same global keys ({PULL_FORCE_MEANS}), or drop `--force` for a dump over the source tree",
                previous.as_str()
            ));
        }
        (None | Some(PreviousDumpMode::Incremental | PreviousDumpMode::Partial), _) => {}
    }
    if !args.objects.is_empty() && args.discard_uncommitted {
        return refuse(format!(
            "`--object` contradicts `--force`: keep `--object` for a partial dump of the named objects, or keep `--force` alone ({PULL_FORCE_MEANS})"
        ));
    }
    Ok(if !args.objects.is_empty() {
        DumpModeRequest::Partial
    } else if args.discard_uncommitted {
        DumpModeRequest::Full
    } else {
        DumpModeRequest::Incremental
    })
}

pub(super) fn map_dump_request(
    args: &DumpArgs,
    dry_run: bool,
) -> Result<DumpRequest, UseCaseError> {
    Ok(DumpRequest {
        dry_run,
        mode: dump_mode(args)?,
        source_set: args.source_set.name().map(str::to_owned),
        extension: args.extension.clone(),
        objects: args.objects.clone(),
        discard_uncommitted: args.discard_uncommitted,
        force_way_out: ForceWayOut::PullForce,
    })
}

fn map_convert_request(config: &AppConfig, args: &ConvertArgs, dry_run: bool) -> ConvertRequest {
    ConvertRequest {
        scope: ConvertScopeRequest::from_arguments(
            args.input.as_deref(),
            args.previous_source_set.as_deref(),
            &config.source_sets,
        ),
        to: args.to,
        output_root: args.output.clone(),
        dry_run,
        discard_uncommitted: args.discard_uncommitted,
    }
}

fn map_artifacts_request_with_config(
    config: &AppConfig,
    args: &ArtifactsArgs,
    dry_run: bool,
) -> Result<ArtifactsRequest, UseCaseError> {
    let mode = match (args.source_set.name(), args.extension.is_some()) {
        (_, true) => ArtifactsModeRequest::ExtensionCfe,
        (Some(source_set_name), false) => {
            let source_set = SourceSetInventory::new(config)
                .named(source_set_name)
                .map_err(UseCaseError::from)?;
            ArtifactsModeRequest::for_purpose(source_set.purpose)
        }
        (None, false) => ArtifactsModeRequest::ConfigurationCf,
    };

    Ok(ArtifactsRequest {
        full: args.full,
        dry_run,
        execution: ArtifactsRequest::default_execution(mode),
        mode,
        output_path: args.output.clone(),
        source_set: args.source_set.name().map(str::to_owned),
        extension: args.extension.clone(),
        output_is_directory: false,
    })
}

/// Ветку выбирает формат проекта, а не подкоманда: проверка одна, а чем её выполнить —
/// свойство проекта. Прежние имена приняты один цикл и держат своё утверждение о ветке:
/// `check edt` в проекте формата платформы отказывает, как отказывал, — синоним не меняет
/// инструмент молча.
fn map_syntax_request(
    config: &AppConfig,
    args: &SyntaxArgs,
    dry_run: bool,
) -> Result<SyntaxRequest, UseCaseError> {
    if let Some(message) = args.keys_next_to_a_previous_name() {
        return Err(UseCaseError::new(UseCaseErrorKind::Validation, message));
    }
    let target = match &args.target {
        Some(SyntaxTarget::DesignerConfig(modes)) => {
            SyntaxTargetRequest::DesignerConfig(map_designer_config_request(modes)?)
        }
        Some(SyntaxTarget::DesignerModules(modules)) => {
            SyntaxTargetRequest::DesignerConfig(map_designer_modules_request(modules)?)
        }
        Some(SyntaxTarget::Edt { projects }) => SyntaxTargetRequest::Edt {
            projects: projects.clone(),
        },
        None if config.format == SourceFormat::Edt => {
            // Ключ, которого ветка не исполняет, отвергается, а не игнорируется.
            if args.modes != DesignerConfigSyntaxArgs::default() {
                return Err(UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    "the project format is EDT, and the check runs EDT validation: modes of /CheckConfig are not executed there. Name the project with --project or drop the keys",
                ));
            }
            SyntaxTargetRequest::Edt {
                projects: args.projects.clone(),
            }
        }
        None => {
            if !args.projects.is_empty() {
                return Err(UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    "--project names an EDT project, and the project format is DESIGNER: the check runs /CheckConfig there. Drop the key",
                ));
            }
            let named = map_designer_config_request(&args.modes)?;
            // Ключей не назвали — выполняется профиль по умолчанию: пустая `/CheckConfig`
            // не проверяет ничего и отвечает «чисто», а команда обещает проверку. Прежние
            // имена сюда не попадают: у них свой состав и своя проверка режимов.
            let request = if named.names_no_mode() {
                DesignerConfigSyntaxRequest::default_profile(named.extension_scope().clone())
            } else {
                named
            };
            SyntaxTargetRequest::DesignerConfig(request)
        }
    };
    Ok(SyntaxRequest { target, dry_run })
}

fn map_designer_config_request(
    args: &DesignerConfigSyntaxArgs,
) -> Result<DesignerConfigSyntaxRequest, UseCaseError> {
    Ok(DesignerConfigSyntaxRequest::new(
        DesignerConfigChecks::new(
            [
                args.config_log_integrity
                    .then_some(DesignerConfigCheck::ConfigLogIntegrity),
                args.incorrect_references
                    .then_some(DesignerConfigCheck::IncorrectReferences),
                args.mobile_client_digi_sign
                    .then_some(DesignerConfigCheck::MobileClientDigiSign),
                args.distributive_modules
                    .then_some(DesignerConfigCheck::DistributiveModules),
                args.unreference_procedures
                    .then_some(DesignerConfigCheck::UnreferenceProcedures),
                args.handlers_existence
                    .then_some(DesignerConfigCheck::HandlersExistence),
                args.empty_handlers
                    .then_some(DesignerConfigCheck::EmptyHandlers),
                args.unsupported_functional
                    .then_some(DesignerConfigCheck::UnsupportedFunctional),
            ]
            .into_iter()
            .flatten(),
        ),
        DesignerClientScopes::new(
            [
                args.thin_client.then_some(DesignerClientScope::ThinClient),
                args.web_client.then_some(DesignerClientScope::WebClient),
                args.mobile_client
                    .then_some(DesignerClientScope::MobileClient),
                args.server.then_some(DesignerClientScope::Server),
                args.external_connection
                    .then_some(DesignerClientScope::ExternalConnection),
                args.external_connection_server
                    .then_some(DesignerClientScope::ExternalConnectionServer),
                args.mobile_app_client
                    .then_some(DesignerClientScope::MobileAppClient),
                args.mobile_app_server
                    .then_some(DesignerClientScope::MobileAppServer),
                args.thick_client_managed_application
                    .then_some(DesignerClientScope::ThickClientManagedApplication),
                args.thick_client_server_managed_application
                    .then_some(DesignerClientScope::ThickClientServerManagedApplication),
                args.thick_client_ordinary_application
                    .then_some(DesignerClientScope::ThickClientOrdinaryApplication),
                args.thick_client_server_ordinary_application
                    .then_some(DesignerClientScope::ThickClientServerOrdinaryApplication),
            ]
            .into_iter()
            .flatten(),
        ),
        crate::use_cases::request::ExtendedModulesPolicy::from_cli_flags(
            args.extended_modules_check,
            args.check_use_synchronous_calls,
            args.check_use_modality,
        )?,
        SyntaxExtensionScope::new(args.extension.clone(), args.all_extensions),
    ))
}

/// Прежнее имя `designer-modules` исполняется той же `/CheckConfig`: её режимы покрывают
/// режимы проверки модулей целиком. Проверки конфигурации остаются пустыми, а требование
/// «хотя бы один режим» сохраняется: синоним держится один цикл ровно тем, чем был, и
/// профиль по умолчанию сюда не подмешивается.
fn map_designer_modules_request(
    args: &DesignerModulesSyntaxArgs,
) -> Result<DesignerConfigSyntaxRequest, UseCaseError> {
    let request = DesignerConfigSyntaxRequest::new(
        DesignerConfigChecks::new([]),
        DesignerClientScopes::new(
            [
                args.thin_client.then_some(DesignerClientScope::ThinClient),
                args.web_client.then_some(DesignerClientScope::WebClient),
                args.server.then_some(DesignerClientScope::Server),
                args.external_connection
                    .then_some(DesignerClientScope::ExternalConnection),
                args.thick_client_ordinary_application
                    .then_some(DesignerClientScope::ThickClientOrdinaryApplication),
                args.mobile_app_client
                    .then_some(DesignerClientScope::MobileAppClient),
                args.mobile_app_server
                    .then_some(DesignerClientScope::MobileAppServer),
                args.mobile_client
                    .then_some(DesignerClientScope::MobileClient),
            ]
            .into_iter()
            .flatten(),
        ),
        crate::use_cases::request::ExtendedModulesPolicy::basic(args.extended_modules_check),
        SyntaxExtensionScope::new(args.extension.clone(), args.all_extensions),
    );
    if request.names_no_mode() {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            crate::use_cases::request::MODULES_WITHOUT_MODES_ERROR,
        ));
    }
    Ok(request)
}

fn parse_launch_target(raw: &str) -> Result<LaunchTargetRequest, UseCaseError> {
    match raw.trim().to_lowercase().as_str() {
        "designer" => Ok(LaunchTargetRequest::designer()),
        "thin" => Ok(LaunchTargetRequest::thin_client()),
        "thick" => Ok(LaunchTargetRequest::thick_client()),
        "ordinary" => Ok(LaunchTargetRequest::ordinary_application()),
        "mcp" => Ok(LaunchTargetRequest::client_mcp()),
        "web" => Ok(LaunchTargetRequest::web()),
        "" => Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "mode must not be blank",
        )),
        _ => Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            format!("unsupported launch mode: {raw}"),
        )),
    }
}

fn map_launch_request(args: &LaunchArgs, dry_run: bool) -> Result<LaunchRequest, UseCaseError> {
    use crate::use_cases::request::EnterpriseLaunchTarget;

    let mut target = parse_launch_target(&args.target)?;
    if args.launch.interactive_login
        && (!matches!(
            target,
            LaunchTargetRequest::Enterprise(
                EnterpriseLaunchTarget::ThinClient
                    | EnterpriseLaunchTarget::ThickClient
                    | EnterpriseLaunchTarget::OrdinaryApplication
            )
        ) || args.launch.wait_for_exit)
    {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "--interactive-login requires `launch thin`, `launch thick`, or `launch ordinary` without --wait-for-exit",
        ));
    }
    let client_mcp = if matches!(
        target,
        LaunchTargetRequest::Enterprise(
            crate::use_cases::request::EnterpriseLaunchTarget::ClientMcp { .. }
        )
    ) {
        let mode = map_mcp_client_mode(args.mcp_mode.as_deref())?;
        target = LaunchTargetRequest::client_mcp_with_mode(mode);
        Some(map_mcp_options(args)?)
    } else {
        if args.mcp_config.is_some()
            || args.mcp_port.is_some()
            || args.mcp_mode.is_some()
            || args.mcp_scenario.is_some()
            || args.wait_ready
        {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--mcp-config, --mcp-port, --mode, --wait-ready, and MCP_SCENARIO are supported only for `launch mcp`",
            ));
        }
        None
    };
    let mut launch = map_direct_launch_options(target, &args.launch, client_mcp.is_some())?;
    launch.debugger_url = if let Some(url) = args.web_debug.as_deref() {
        if target != LaunchTargetRequest::Web {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--web-debug is supported only for `launch web`",
            ));
        }
        Some(parse_debugger_url(url, "--web-debug")?)
    } else {
        map_launch_debug(target, args.debug.as_deref())?
    };
    Ok(LaunchRequest {
        interactive_login: args.launch.interactive_login,
        target,
        launch,
        client_mcp,
        via: map_launch_via(args.via.as_deref())?,
        dry_run,
    })
}

/// `launch --debug <url>`: только клиент предприятия — у Конфигуратора свой отладчик, а
/// веб-клиент ключей командной строки не получает. Адрес — `http://<хост>:<порт>`, как его
/// отвечает `debug-server start`. Ключи отладки рядом с ним (в `--raw-key` и в настройках)
/// проверяет сценарий запуска: только он видит настройки.
fn map_launch_debug(
    target: LaunchTargetRequest,
    url: Option<&str>,
) -> Result<Option<crate::domain::launch::DebuggerUrl>, UseCaseError> {
    let Some(url) = url else {
        return Ok(None);
    };
    let refuse = |message: String| Err(UseCaseError::new(UseCaseErrorKind::Validation, message));
    match target {
        LaunchTargetRequest::Designer => {
            return refuse(
                "--debug is for the 1C:Enterprise client: Designer debugs with its own debugger"
                    .to_owned(),
            )
        }
        LaunchTargetRequest::Web => {
            return refuse(
                "--debug is for the 1C:Enterprise client: the web client takes no launch keys"
                    .to_owned(),
            )
        }
        LaunchTargetRequest::Enterprise(_) => {}
    }
    parse_debugger_url(url, "--debug").map(Some)
}

fn parse_debugger_url(
    url: &str,
    option: &str,
) -> Result<crate::domain::launch::DebuggerUrl, UseCaseError> {
    crate::domain::launch::DebuggerUrl::parse(url).ok_or_else(|| {
        // Введённое не повторяется: в нём могут быть учётные данные.
        UseCaseError::new(
            UseCaseErrorKind::Validation,
            format!("{option}: the address of a debug server is http://<host>:<port> without a path or credentials, as `debug-server start` answers it"),
        )
    })
}

fn map_direct_launch_options(
    target: LaunchTargetRequest,
    args: &DirectLaunchOptionsArgs,
    is_client_mcp: bool,
) -> Result<LaunchOptions, UseCaseError> {
    if is_client_mcp {
        if args.wait_for_exit || args.wait_timeout_ms.is_some() || args.stderr_output.is_some() {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--wait-for-exit, --wait-timeout-ms, and --stderr-output are supported only for direct `launch thin`",
            ));
        }
        return map_mcp_launch_options(&args.common);
    }
    let _ = target;
    let common = &args.common;
    let external_epf_wait = match (
        args.wait_for_exit,
        args.wait_timeout_ms,
        &args.stderr_output,
    ) {
        (false, None, None) => None,
        (false, _, _) => {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--wait-timeout-ms and --stderr-output require --wait-for-exit",
            ));
        }
        (true, Some(timeout_ms), Some(stderr_output)) => {
            if timeout_ms == 0 {
                return Err(UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    "--wait-timeout-ms must be greater than or equal to 1",
                ));
            }
            Some(ExternalEpfWaitOptions {
                timeout_ms,
                stderr_output: stderr_output.clone(),
            })
        }
        (true, None, _) => {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--wait-for-exit requires --wait-timeout-ms",
            ));
        }
        (true, _, None) => {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--wait-for-exit requires --stderr-output",
            ));
        }
    };
    Ok(LaunchOptions {
        c: common.c.clone(),
        execute: common.execute.clone(),
        use_privileged_mode: common.use_privileged_mode,
        out: common.output.clone(),
        internal_out: None,
        raw_args: common.raw_keys.clone(),
        external_epf_wait,
        debugger_url: None,
    })
}

fn map_mcp_launch_options(args: &LaunchOptionsArgs) -> Result<LaunchOptions, UseCaseError> {
    if args.c.is_some() || args.execute.is_some() {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "launch mcp manages /C internally and does not support --c or --execute",
        ));
    }
    if args
        .raw_keys
        .iter()
        .any(|raw| is_reserved_raw_launch_key(raw))
    {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "launch mcp manages /C and /Execute internally and does not support raw /C or /Execute keys",
        ));
    }

    Ok(LaunchOptions {
        c: None,
        execute: None,
        use_privileged_mode: args.use_privileged_mode,
        out: args.output.clone(),
        internal_out: None,
        raw_args: args.raw_keys.clone(),
        external_epf_wait: None,
        debugger_url: None,
    })
}

fn map_mcp_options(args: &LaunchArgs) -> Result<ClientMcpOptionsRequest, UseCaseError> {
    if args
        .mcp_config
        .as_deref()
        .is_some_and(|path| path.contains(';'))
    {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "--mcp-config must not contain ';' because the /C runMcp payload is semicolon-delimited",
        ));
    }
    if args.mcp_port == Some(0) {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            "--mcp-port must be greater than or equal to 1",
        ));
    }
    let addon = match args.mcp_scenario.as_deref() {
        Some("va") => Some(ClientMcpAddonRequest::VanessaAutomation),
        Some(other) => {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                format!("unsupported launch mcp scenario: {other}"),
            ));
        }
        None => None,
    };
    Ok(ClientMcpOptionsRequest {
        config_path: args.mcp_config.clone(),
        port: args.mcp_port,
        addon,
        wait_ready: args.wait_ready,
    })
}

/// `--via` уже ограничен clap до двух значений; отказ остаётся на случай,
/// когда адаптер вызывают не из clap.
fn map_launch_via(value: Option<&str>) -> Result<Option<LaunchVia>, UseCaseError> {
    let Some(value) = value else {
        return Ok(None);
    };
    LaunchVia::parse(value).map(Some).ok_or_else(|| {
        UseCaseError::new(
            UseCaseErrorKind::Validation,
            "--via accepts only `web` or `connection`",
        )
    })
}

fn map_mcp_client_mode(mode: Option<&str>) -> Result<ClientMcpMode, UseCaseError> {
    Ok(match mode.unwrap_or("thin") {
        "thin" => ClientMcpMode::Thin,
        "thick" => ClientMcpMode::Thick,
        "ordinary" => ClientMcpMode::Ordinary,
        other => {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Validation,
                format!("unsupported launch mcp mode: {other}"),
            ));
        }
    })
}

fn is_reserved_raw_launch_key(raw: &str) -> bool {
    ["c", "execute", "out"]
        .iter()
        .any(|key| launch_key_alias_matches(raw, key))
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct LoadJsonData<'a> {
    /// Квитанция о выборе исполнителя; `None`, пока выбор не начинался.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderReceipt>,

    pub ok: bool,
    /// Whether an executor got this command's work: a process was started to do it, or the
    /// request's command was handed to a running session. Starting or opening a session and
    /// its own service commands are not work. `false` whenever the executor got none — a
    /// preview, a refusal or interruption before any work, a run with nothing to do, or a
    /// process that could not be started.
    pub provider_dispatched: bool,
    pub mode: LoadMode,
    pub artifact_path: &'a Path,
    pub artifact_type: UploadArtifactType,
    pub target_kind: LoadTargetKind,
    pub compatibility_state: CompatibilityState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform_log_path: Option<PathBuf>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub execution: &'a ExecutionOutcome<LoadExecutionMetadata>,
}

impl<'a> LoadJsonData<'a> {
    fn from_result(result: &'a LoadResult, requested: Requested) -> Self {
        let metadata = load_metadata(result);
        Self {
            provider: result.provider.clone(),
            ok: result.execution.is_ok(),
            provider_dispatched: result.provider_dispatched,
            mode: result.mode,
            artifact_path: result.artifact_path.as_path(),
            artifact_type: result.artifact_type,
            target_kind: metadata
                .map(|metadata| metadata.target_kind)
                .unwrap_or(LoadTargetKind::Unknown),
            compatibility_state: metadata
                .map(|metadata| metadata.compatibility_state)
                .unwrap_or(CompatibilityState::NotProbed),
            extension: result.extension.as_deref(),
            platform_log_path: platform_log_path_from_artifacts(&result.execution.artifacts),
            duration_ms: result.duration_ms,
            message: load_message(result, requested),
            execution: &result.execution,
        }
    }
}

fn load_metadata(result: &LoadResult) -> Option<&LoadExecutionMetadata> {
    result.execution.payload.as_ref()
}

fn load_message(result: &LoadResult, requested: Requested) -> Option<String> {
    if !result.execution.is_ok() {
        return execution_message(&result.execution);
    }

    let metadata = load_metadata(result)?;
    let mode = match result.mode {
        LoadMode::Load => "load",
        LoadMode::Merge => "combine",
        LoadMode::Update => "update",
    };
    // A preview applied nothing, so it must not claim a successful apply; its own
    // diagnostics below say what it would have done. The request says it was a preview:
    // `provider_dispatched` tells whether an executor got work, not whether it previewed.
    let mut message = if requested == Requested::Preview {
        format!(
            "{mode} {} previewed; nothing applied",
            result.artifact_path.display()
        )
    } else if metadata.applied && !metadata.update_db_cfg_ran {
        format!(
            "loaded {} without updating the database configuration",
            result.artifact_path.display()
        )
    } else if result.mode == LoadMode::Update {
        format!(
            "{mode} {} applied successfully",
            result.artifact_path.display()
        )
    } else {
        format!(
            "{mode} {} applied successfully after {:?} compatibility probe",
            result.artifact_path.display(),
            metadata.compatibility_state
        )
    };
    if !result.execution.diagnostics.is_empty() {
        message.push_str("; ");
        message.push_str(&result.execution.diagnostics.join("; "));
    }
    Some(message)
}

fn build_load_envelope(result: &LoadResult, requested: Requested) -> Envelope<LoadJsonData<'_>> {
    Envelope {
        ok: result.execution.is_ok(),
        command: CommandName::Load.as_str().to_owned(),
        duration_ms: result.duration_ms,
        warnings: Vec::new(),
        warning_details: Vec::new(),
        steps: Vec::new(),
        error: None,
        data: LoadJsonData::from_result(result, requested),
    }
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct ArtifactsJsonData<'a> {
    /// Квитанция о выборе исполнителя; `None`, пока выбор не начинался.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderReceipt>,

    pub ok: bool,
    /// Whether an executor got this command's work: a process was started to do it, or the
    /// request's command was handed to a running session. Starting or opening a session and
    /// its own service commands are not work. `false` whenever the executor got none — a
    /// preview, a refusal or interruption before any work, a run with nothing to do, or a
    /// process that could not be started.
    pub provider_dispatched: bool,
    pub mode: ArtifactBuildMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_set: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension: Option<&'a str>,
    pub output_path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform_log_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "ArtifactSet::is_empty")]
    pub artifacts: ArtifactSet,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub execution: &'a ExecutionOutcome<ArtifactBuildMetadata>,
}

impl<'a> ArtifactsJsonData<'a> {
    fn from_result(result: &'a ArtifactsResult) -> Self {
        Self {
            provider: result.provider.clone(),
            ok: result.execution.is_ok(),
            provider_dispatched: result.provider_dispatched,
            mode: result.mode,
            source_set: result.source_set.as_deref(),
            extension: result.extension.as_deref(),
            output_path: result
                .execution
                .payload
                .as_ref()
                .map(|metadata| metadata.output_path.clone())
                .unwrap_or_default(),
            platform_log_path: platform_log_path_from_artifacts(&result.execution.artifacts),
            artifacts: artifact_set_from_execution(&result.execution),
            duration_ms: result.duration_ms,
            message: execution_message(&result.execution),
            execution: &result.execution,
        }
    }
}

/// `data` команды `make` без набора: сборка каждого набора формой `make <SET>`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct MakeAllJsonData<'a> {
    pub ok: bool,
    /// Получил ли исполнитель работу этой команды хотя бы у одного набора.
    pub provider_dispatched: bool,
    /// Каталог, в который легли пакеты: `<SET>.cf`, `<SET>.cfe` и каталоги `<SET>` внешних
    /// наборов.
    pub output_path: PathBuf,
    /// Сборка каждого набора формой `make <SET>` в порядке обхода: основная конфигурация,
    /// расширения, внешние обработки, внешние отчёты. После первого отказа обход
    /// останавливается, и последняя запись — отказавший набор.
    pub sets: Vec<ArtifactsJsonData<'a>>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl<'a> MakeAllJsonData<'a> {
    fn from_result(result: &'a MakeAllResult) -> Self {
        Self {
            ok: result.ok,
            provider_dispatched: result.provider_dispatched,
            output_path: result.output_path.clone(),
            sets: result
                .sets
                .iter()
                .map(ArtifactsJsonData::from_result)
                .collect(),
            duration_ms: result.duration_ms,
            message: result.message.clone(),
        }
    }
}

fn build_artifacts_envelope(result: &ArtifactsResult) -> Envelope<ArtifactsJsonData<'_>> {
    Envelope {
        ok: result.execution.is_ok(),
        command: CommandName::Artifacts.as_str().to_owned(),
        duration_ms: result.duration_ms,
        warnings: Vec::new(),
        warning_details: Vec::new(),
        steps: Vec::new(),
        error: None,
        data: ArtifactsJsonData::from_result(result),
    }
}

fn execution_message<T>(execution: &ExecutionOutcome<T>) -> Option<String> {
    execution
        .errors
        .first()
        .map(|error| error.message.clone())
        .or_else(|| execution.diagnostics.first().cloned())
}

fn artifact_set_from_execution<T>(execution: &ExecutionOutcome<T>) -> ArtifactSet {
    execution.artifacts.clone().unwrap_or_default()
}

fn platform_log_path_from_artifacts(artifacts: &Option<ArtifactSet>) -> Option<PathBuf> {
    artifacts
        .as_ref()
        .and_then(|artifacts| artifacts.get_by_role(ARTIFACT_ROLE_PLATFORM_LOG))
        .map(Path::to_path_buf)
}

fn test_retained_paths_from_execution(
    execution: &ExecutionOutcome<TestReport>,
) -> Option<RetainedPaths> {
    execution
        .artifacts
        .as_ref()
        .and_then(RetainedPaths::from_artifact_set)
}

fn test_report(result: &TestRunResult) -> Option<&TestReport> {
    result.execution.payload.as_ref()
}

fn render_build_text(result: &BuildResult, presenter: &Presenter, succeeded: bool) {
    // «Без изменений» — не стандартный исход, у него своя подпись.
    let summary = if succeeded
        && result
            .steps
            .iter()
            .all(|step| matches!(step.mode, BuildMode::Skipped) && step.ok && !step.applied)
    {
        TimelineItem::new(TimelineStatus::Succeeded, "Build completed: no changes")
    } else {
        TimelineItem::outcome(timeline_status(succeeded), "Build")
    };
    let receipt = provider_receipt_details(result.provider.as_ref());
    let summary = if receipt.is_empty() {
        summary
    } else {
        summary.with_detail(receipt.join("\n"))
    };
    presenter.print_timeline(&[summary]);
}

fn render_apply_text(
    result: &crate::domain::apply::ApplyResult,
    presenter: &Presenter,
    succeeded: bool,
) {
    let summary = TimelineItem::outcome(timeline_status(succeeded), "Apply");
    let receipt = provider_receipt_details(result.provider.as_ref());
    let summary = if receipt.is_empty() {
        summary
    } else {
        summary.with_detail(receipt.join("\n"))
    };
    presenter.print_timeline(&[summary]);
}

fn render_reset_text(
    result: &crate::domain::reset::ResetResult,
    presenter: &Presenter,
    succeeded: bool,
) {
    let mut details: Vec<String> = result.message.iter().cloned().collect();
    details.extend(provider_receipt_details(result.provider.as_ref()));
    let summary = TimelineItem::outcome(timeline_status(succeeded), "Reset");
    let summary = if details.is_empty() {
        summary
    } else {
        summary.with_detail(details.join("\n"))
    };
    presenter.print_timeline(&[summary]);
}

fn render_tools_download_text(result: &ToolsDownloadResult, presenter: &Presenter) {
    let mut details = vec![
        format!("tool: {}", result.tool),
        format!("mode: {}", result.mode),
        format!("config: {}", result.config_path.display()),
        format!("local config: {}", result.local_config_path.display()),
    ];
    for destination in &result.destinations {
        details.push(format!(
            "{} {} -> {} ({})",
            destination.tool,
            destination.tag,
            destination.path.display(),
            destination.config
        ));
    }

    single_timeline(
        presenter,
        TimelineStatus::Succeeded,
        "Tools downloaded successfully",
        details,
    );
}

fn timeline_status(ok: bool) -> TimelineStatus {
    if ok {
        TimelineStatus::Succeeded
    } else {
        TimelineStatus::Failed
    }
}

fn timeline_item_with_details(
    status: TimelineStatus,
    label: impl Into<String>,
    details: Vec<String>,
) -> TimelineItem {
    let item = TimelineItem::new(status, label);
    if details.is_empty() {
        item
    } else {
        item.with_detail(details.join("\n"))
    }
}

fn step_status_detail(status: &InitStepStatus, message: impl AsRef<str>) -> String {
    match status {
        InitStepStatus::Ok => format!("✓ {}", message.as_ref()),
        InitStepStatus::Skipped => format!("○ {}", message.as_ref()),
        InitStepStatus::Failed => format!("✗ {}", message.as_ref()),
        InitStepStatus::Planned => format!("→ {}", message.as_ref()),
    }
}

fn bracketed_detail(kind: &str, message: impl AsRef<str>) -> String {
    format!("[{kind}] {}", message.as_ref())
}

fn timeline_outcome_with_details(
    status: TimelineStatus,
    subject: impl Into<String>,
    details: Vec<String>,
) -> TimelineItem {
    let item = TimelineItem::outcome(status, subject);
    if details.is_empty() {
        item
    } else {
        item.with_detail(details.join("\n"))
    }
}

fn single_timeline(
    presenter: &Presenter,
    status: TimelineStatus,
    label: impl Into<String>,
    details: Vec<String>,
) {
    presenter.print_timeline(&[timeline_item_with_details(status, label, details)]);
}

/// Узел со стандартным исходом: рендерер называет предмет, слово выбирает presenter
/// тем же правилом, что и знак.
fn single_timeline_outcome(
    presenter: &Presenter,
    status: TimelineStatus,
    subject: impl Into<String>,
    details: Vec<String>,
) {
    let item = TimelineItem::outcome(status, subject);
    let item = if details.is_empty() {
        item
    } else {
        item.with_detail(details.join("\n"))
    };
    presenter.print_timeline(&[item]);
}

fn append_if_present(details: &mut Vec<String>, line: Option<String>) {
    if let Some(line) = line.filter(|value| !value.is_empty()) {
        push_unique_detail(details, line);
    }
}

fn push_unique_detail(details: &mut Vec<String>, line: impl Into<String>) {
    let line = line.into();
    if !details.contains(&line) {
        details.push(line);
    }
}

fn append_error_details(details: &mut Vec<String>, errors: &[ExecutionError]) {
    for error in errors {
        push_unique_detail(
            details,
            bracketed_detail(&format!("error:{}", error.code), &error.message),
        );
        for detail in &error.details {
            push_unique_detail(details, bracketed_detail("detail", detail));
        }
        if let Some(artifact) = error.artifact.as_ref() {
            push_unique_detail(details, render_artifact_ref("diagnostic", artifact));
        }
    }
}

fn append_diagnostics(details: &mut Vec<String>, diagnostics: &[String]) {
    for diagnostic in diagnostics {
        push_unique_detail(details, bracketed_detail("diagnostic", diagnostic));
    }
}

fn append_interruptions(details: &mut Vec<String>, interruptions: &[ExecutionInterruptionDetails]) {
    for interruption in interruptions {
        if let Some(message) = interruption.message.as_deref() {
            push_unique_detail(details, bracketed_detail("warning", message));
            continue;
        }

        let kind = match interruption.kind {
            ExecutionInterruptionKind::Cancelled => "cancelled",
            ExecutionInterruptionKind::TimedOut => "timed_out",
        };
        let phase = interruption
            .phase
            .map_or("unknown_phase", ExecutionInterruptionPhase::as_str);
        let detail = if interruption.deferred {
            format!("deferred {kind} interruption during {phase}")
        } else {
            format!("{kind} interruption during {phase}")
        };
        push_unique_detail(details, bracketed_detail("warning", detail));
    }
}

fn render_artifact_ref(kind: &str, artifact: &ArtifactRef) -> String {
    let role = artifact.role.as_deref().unwrap_or(kind);
    format!("[{kind}] {role} -> {}", artifact.path.display())
}

fn render_output_artifact(path: &Path) -> String {
    format!("[artifact] {}", path.display())
}

fn render_step_signal(step: &StepResult) -> String {
    let label = render_test_step_label(&step.name);
    let message = step
        .message
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("completed");
    match step.status {
        ExecutionStepStatus::Failed => format!("✗ {label}: {message}"),
        ExecutionStepStatus::Skipped => format!("○ {label}: {message}"),
        ExecutionStepStatus::Degraded => {
            bracketed_detail("step:degraded", format!("{label}: {message}"))
        }
        ExecutionStepStatus::Succeeded => format!("✓ {label}: {message}"),
    }
}

fn append_step_signals(details: &mut Vec<String>, steps: &[StepResult]) {
    for step in steps {
        let is_interesting = !matches!(step.status, ExecutionStepStatus::Succeeded)
            || !step.diagnostics.is_empty()
            || !step.errors.is_empty()
            || step.artifacts.is_some();
        if !is_interesting {
            continue;
        }

        push_unique_detail(details, render_step_signal(step));
        if let Some(target) = step.target.as_deref() {
            push_unique_detail(details, bracketed_detail("target", target));
        }
        append_diagnostics(details, &step.diagnostics);
        append_error_details(details, &step.errors);
        if let Some(artifacts) = step.artifacts.as_ref() {
            for artifact in &artifacts.items {
                push_unique_detail(details, render_artifact_ref("artifact", artifact));
            }
        }
    }
}

fn append_report_failures(details: &mut Vec<String>, result: &TestRunResult) {
    let Some(report) = test_report(result) else {
        return;
    };

    for extracted in &report.extracted_errors {
        push_unique_detail(details, bracketed_detail("error:test_report", extracted));
    }

    for suite in &report.suites {
        for case in &suite.cases {
            if matches!(case.status, TestStatus::Passed) {
                continue;
            }

            push_unique_detail(
                details,
                bracketed_detail(
                    "case",
                    format!(
                        "{} :: {} {}",
                        suite.name,
                        status_label(&case.status),
                        case.name
                    ),
                ),
            );
            if let Some(message) = case.failure_message.as_deref() {
                push_unique_detail(details, bracketed_detail("detail", message));
            }
            if let Some(trace) = case.stack_trace.as_deref() {
                push_unique_detail(details, bracketed_detail("detail", trace));
            }
        }
    }
}

fn append_retained_test_artifacts(details: &mut Vec<String>, result: &TestRunResult) {
    let Some(paths) = test_retained_paths_from_execution(&result.execution) else {
        return;
    };

    for (role, path) in [
        ("run_dir", paths.run_dir),
        ("report", paths.junit_xml),
        ("allure_results", paths.allure_results),
    ] {
        if let Some(path) = path {
            push_unique_detail(details, format!("[artifact] {role} -> {}", path.display()));
        }
    }
    if !result.execution.is_ok() {
        if let Some(path) = paths.yaxunit_log {
            push_unique_detail(
                details,
                format!("[artifact] runner_log -> {}", path.display()),
            );
        }
        if let Some(path) = paths.platform_log {
            push_unique_detail(
                details,
                format!("[diagnostic] platform_log -> {}", path.display()),
            );
        }
    }
}

fn should_hide_success_test_diagnostic(diagnostic: &str) -> bool {
    diagnostic.trim_start().starts_with("platform ")
}

fn visible_test_diagnostics(result: &TestRunResult) -> Vec<String> {
    if !result.execution.is_ok() {
        return result.execution.diagnostics.clone();
    }

    result
        .execution
        .diagnostics
        .iter()
        .filter(|diagnostic| !should_hide_success_test_diagnostic(diagnostic))
        .cloned()
        .collect()
}

fn test_has_actionable_success_signal(result: &TestRunResult) -> bool {
    test_report(result).is_some_and(|report| !report.extracted_errors.is_empty())
        || !visible_test_diagnostics(result).is_empty()
}

fn dump_has_warning(result: &DumpResult) -> bool {
    !result.up_to_date
        && result
            .message
            .as_deref()
            .is_some_and(|message| message != crate::domain::dump::DUMP_SUCCESS_MESSAGE)
}

fn execution_has_warning(
    diagnostics: &[String],
    interruptions: &[ExecutionInterruptionDetails],
) -> bool {
    !diagnostics.is_empty() || !interruptions.is_empty()
}

fn render_artifact_mode(mode: ArtifactBuildMode) -> &'static str {
    match mode {
        ArtifactBuildMode::Unknown => "unknown",
        ArtifactBuildMode::ConfigurationCf => "cf",
        ArtifactBuildMode::ExtensionCfe => "cfe",
        ArtifactBuildMode::ExternalDataProcessorEpf => "epf",
        ArtifactBuildMode::ExternalReportErf => "erf",
    }
}

fn render_load_text(
    result: &LoadResult,
    presenter: &Presenter,
    succeeded: bool,
    requested: Requested,
) {
    let mode = match result.mode {
        LoadMode::Load => "load",
        LoadMode::Merge => "combine",
        LoadMode::Update => "update",
    };
    let metadata = load_metadata(result);
    let target = match metadata
        .map(|metadata| metadata.target_kind)
        .unwrap_or(LoadTargetKind::Unknown)
    {
        crate::domain::load::LoadTargetKind::Configuration => "configuration".to_owned(),
        crate::domain::load::LoadTargetKind::Extension => format!(
            "extension {}",
            result.extension.as_deref().unwrap_or("<unknown>")
        ),
        crate::domain::load::LoadTargetKind::Unknown => "unknown".to_owned(),
    };
    // Рендерер решает, какие подробности показать; слово исхода выбирает presenter.
    let show_signals = !succeeded
        || execution_has_warning(
            &result.execution.diagnostics,
            &result.execution.interruptions,
        );
    let mut details = vec![
        format!("target: {target}"),
        format!("action: {mode} {}", result.artifact_type.file_extension()),
        format!("artifact: {}", result.artifact_path.display()),
    ];
    if show_signals {
        let prefix = if succeeded { "warning" } else { "error" };
        append_if_present(
            &mut details,
            load_message(result, requested).map(|message| bracketed_detail(prefix, message)),
        );
        append_error_details(&mut details, &result.execution.errors);
        append_diagnostics(&mut details, &result.execution.diagnostics);
        append_interruptions(&mut details, &result.execution.interruptions);
        append_if_present(
            &mut details,
            platform_log_path_from_artifacts(&result.execution.artifacts)
                .as_deref()
                .map(|path| format!("[diagnostic] platform log -> {}", path.display())),
        );
    }
    if succeeded && metadata.is_some_and(|data| data.applied && !data.update_db_cfg_ran) {
        details.push("database configuration unchanged (--no-apply)".to_owned());
    }
    if result.mode == LoadMode::Update && succeeded && !show_signals {
        append_diagnostics(&mut details, &result.execution.diagnostics);
    }
    details.extend(provider_receipt_details(result.provider.as_ref()));
    single_timeline_outcome(
        presenter,
        timeline_status(succeeded),
        "Artifact load",
        details,
    );
}

fn render_init_text(result: &InitResult, presenter: &Presenter) {
    let mut details = Vec::new();
    if let Some(source) = &result.source {
        details.push(format!(
            "source: infobase '{}', snapshot {}",
            source.infobase,
            source.snapshot.display()
        ));
    }
    for step in &result.steps {
        if is_designer_edt_workspace_noop(step) {
            continue;
        }

        let line = format!(
            "{}: {} - {}",
            step.target,
            step.action,
            step.message.as_deref().unwrap_or("ok")
        );
        details.push(step_status_detail(&step.status, line));
    }

    let succeeded = result
        .steps
        .iter()
        // Превью ничего не делает и потому ничего не проваливает: шаг со статусом
        // `Planned` — это план, а не отказ. Раньше он приводил к подписи «Init failed»
        // при `ok: true` и коде выхода 0, то есть текст говорил обратное всему остальному.
        .all(|step| {
            matches!(
                step.status,
                InitStepStatus::Ok | InitStepStatus::Skipped | InitStepStatus::Planned
            )
        });
    let mut timeline = vec![timeline_item_with_details(
        timeline_status(succeeded),
        "init:",
        details,
    )];
    timeline.push(timeline_outcome_with_details(
        timeline_status(succeeded),
        "Init",
        provider_receipt_details(result.provider.as_ref()),
    ));
    presenter.print_timeline(&timeline);
}

fn is_designer_edt_workspace_noop(step: &InitStep) -> bool {
    matches!(step.status, InitStepStatus::Skipped)
        && step.target == "edt_workspace"
        && step.action == "import"
        && step
            .message
            .as_deref()
            .is_some_and(|message| message.contains("format=DESIGNER"))
}

fn render_dump_text(result: &DumpResult, presenter: &Presenter, succeeded: bool) {
    let mode = match result.mode {
        ReportedDumpMode::Full => "full",
        ReportedDumpMode::Incremental => "incremental",
        ReportedDumpMode::Partial => "partial",
        ReportedDumpMode::Unknown => "unknown",
    };
    let source_set = result.source_set.as_deref().unwrap_or("<unresolved>");
    let show_signals = !succeeded || dump_has_warning(result);
    let skipped_label =
        (succeeded && result.up_to_date).then_some("Dump skipped: configuration unchanged");
    let mut details = vec![
        format!("source-set: {source_set}"),
        format!("mode: {mode}"),
        format!("output: {}", result.target_path.display()),
    ];
    if let Some(extension) = result.extension.as_deref() {
        details.push(format!("extension: {extension}"));
    }
    if succeeded && result.up_to_date {
        append_if_present(
            &mut details,
            result
                .message
                .as_deref()
                .map(|message| bracketed_detail("note", message)),
        );
    }
    if show_signals {
        let prefix = if succeeded { "warning" } else { "error" };
        append_if_present(
            &mut details,
            result
                .message
                .as_deref()
                .map(|message| bracketed_detail(prefix, message)),
        );
        append_if_present(
            &mut details,
            result
                .platform_log_path
                .as_deref()
                .map(|path| format!("[diagnostic] platform log -> {}", path.display())),
        );
    }
    details.extend(provider_receipt_details(result.provider.as_ref()));
    // «Пропущено» — не стандартный исход, у него своя подпись; в остальных случаях
    // слово выбирает presenter.
    match skipped_label {
        Some(label) => single_timeline(presenter, timeline_status(succeeded), label, details),
        None => single_timeline_outcome(presenter, timeline_status(succeeded), "Dump", details),
    }
}

/// `pull --all`: лента каждого набора, как у `pull <SET>`, и объявленные наборы.
fn render_pull_all_text(result: &PullAllResult, presenter: &Presenter, succeeded: bool) {
    let last = result.sets.len().saturating_sub(1);
    for (index, set) in result.sets.iter().enumerate() {
        // Отказ обхода — последний набор неудачной команды; остальные выгрузились.
        render_dump_text(set, presenter, succeeded || index != last || set.ok);
    }
    let mut details = Vec::new();
    match result.declared.as_deref() {
        Some(declared) => {
            details.extend(declared.iter().map(|declared| {
                format!("declared source-set {}: {}", declared.name, declared.path)
            }))
        }
        None => append_if_present(&mut details, result.message.clone()),
    }
    if !result.not_installed.is_empty() {
        details.push(format!(
            "not in the infobase, not pulled: {}",
            result.not_installed.join(", ")
        ));
    }
    details.extend(
        result
            .not_declared
            .iter()
            .map(|skipped| format!("not declared {}: {}", skipped.name, skipped.reason)),
    );
    if !result.if_installed.is_empty() {
        details.push(format!(
            "pulled only if the infobase has them: {}",
            result.if_installed.join(", ")
        ));
    }
    if !details.is_empty() || result.sets.is_empty() {
        details.extend(provider_receipt_details(result.provider.as_ref()));
        single_timeline_outcome(presenter, timeline_status(succeeded), "Pull all", details);
    }
}

fn render_convert_text(result: &ConvertResult, presenter: &Presenter, succeeded: bool) {
    let mut details = vec![
        format!("direction: {}", render_convert_direction(result.direction)),
        format!(
            "scope: {}",
            render_convert_scope(result.scope, result.source_set.as_deref())
        ),
    ];
    if let Some(workspace) = result.workspace_path.as_ref() {
        details.push(format!("workspace: {}", workspace.display()));
    }
    details.extend(provider_receipt_details(result.provider.as_ref()));
    for output in &result.outputs {
        let subject = match output.source_set.as_deref() {
            Some(source_set) => format!("source-set {source_set}"),
            None => "package".to_owned(),
        };
        details.push(format!(
            "{subject}: {} -> {}",
            output.source_path.display(),
            output.target_path.display()
        ));
    }
    if !succeeded || result.message.is_some() {
        let prefix = if succeeded { "warning" } else { "error" };
        append_if_present(
            &mut details,
            result
                .message
                .as_deref()
                .map(|message| bracketed_detail(prefix, message)),
        );
    }
    single_timeline_outcome(presenter, timeline_status(succeeded), "Convert", details);
}

/// `make` без набора: лента каждого набора, как у `make <SET>`.
fn render_make_all_text(result: &MakeAllResult, presenter: &Presenter, succeeded: bool) {
    let last = result.sets.len().saturating_sub(1);
    for (index, set) in result.sets.iter().enumerate() {
        // Отказ обхода — последний набор неудачной команды; остальные собраны.
        render_artifacts_text(
            set,
            presenter,
            succeeded || index != last || set.execution.is_ok(),
        );
    }
    if result.sets.is_empty() {
        let mut details = vec![format!("output: {}", result.output_path.display())];
        append_if_present(&mut details, result.message.clone());
        single_timeline_outcome(presenter, timeline_status(succeeded), "Make all", details);
    }
}

/// `download` без набора: лента каждого набора, как у `download <SET>`, и наборы, которых в
/// базе нет.
fn render_download_all_text(result: &DownloadAllResult, presenter: &Presenter, succeeded: bool) {
    for set in &result.sets {
        render_configuration_export_text(CommandName::InfobaseConfigurationExport, set, presenter);
    }
    let mut details = Vec::new();
    if !result.not_installed.is_empty() {
        details.push(format!(
            "not in the infobase, not downloaded: {}",
            result.not_installed.join(", ")
        ));
    }
    if !result.if_installed.is_empty() {
        details.push(format!(
            "downloaded only if the infobase has them: {}",
            result.if_installed.join(", ")
        ));
    }
    if result.sets.is_empty() || !result.if_installed.is_empty() {
        append_if_present(&mut details, result.message.clone());
    }
    if !details.is_empty() || result.sets.is_empty() {
        details.push(format!("output: {}", result.output.display()));
        details.extend(provider_receipt_details(result.provider.as_ref()));
        single_timeline_outcome(
            presenter,
            timeline_status(succeeded),
            "Download all",
            details,
        );
    }
}

fn render_artifacts_text(result: &ArtifactsResult, presenter: &Presenter, succeeded: bool) {
    let source_set = result.source_set.as_deref().unwrap_or("<unresolved>");
    let message = execution_message(&result.execution);
    // Рендерер решает, какие подробности показать; слово исхода выбирает presenter.
    let show_signals = !succeeded
        || message.is_some()
        || execution_has_warning(
            &result.execution.diagnostics,
            &result.execution.interruptions,
        );
    let mut details = vec![
        format!("source-set: {source_set}"),
        format!("mode: {}", render_artifact_mode(result.mode)),
        format!(
            "output: {}",
            result
                .execution
                .payload
                .as_ref()
                .map(|metadata| metadata.output_path.display().to_string())
                .unwrap_or_else(|| "<unresolved>".to_owned())
        ),
    ];
    if let Some(extension) = result.extension.as_deref() {
        details.push(format!("extension: {extension}"));
    }
    if let Some(build) = result
        .execution
        .payload
        .as_ref()
        .and_then(|metadata| metadata.build.as_ref())
    {
        details.push(format!("build: {} ({})", build.mode.as_str(), build.reason));
    }
    let package_artifacts = result
        .execution
        .artifacts
        .as_ref()
        .into_iter()
        .flat_map(|artifacts| artifacts.items.iter())
        .filter(|artifact| artifact.role.as_deref() == Some(ARTIFACT_ROLE_PACKAGE_FILE))
        .collect::<Vec<_>>();
    if package_artifacts.is_empty() {
        if let Some(metadata) = result.execution.payload.as_ref() {
            details.push(render_output_artifact(&metadata.output_path));
        }
    } else {
        for artifact in package_artifacts {
            details.push(render_artifact_ref("artifact", artifact));
        }
    }
    if show_signals {
        let prefix = if succeeded { "warning" } else { "error" };
        append_if_present(
            &mut details,
            message.map(|message| bracketed_detail(prefix, message)),
        );
        append_error_details(&mut details, &result.execution.errors);
        append_diagnostics(&mut details, &result.execution.diagnostics);
        append_interruptions(&mut details, &result.execution.interruptions);
        append_if_present(
            &mut details,
            platform_log_path_from_artifacts(&result.execution.artifacts)
                .as_deref()
                .map(|path| format!("[diagnostic] platform log -> {}", path.display())),
        );
        for artifact in result
            .execution
            .artifacts
            .as_ref()
            .into_iter()
            .flat_map(|artifacts| artifacts.items.iter())
            .filter(|artifact| artifact.role.as_deref() == Some(ARTIFACT_ROLE_PLATFORM_LOG))
        {
            details.push(render_artifact_ref("diagnostic", artifact));
        }
    }
    details.extend(provider_receipt_details(result.provider.as_ref()));
    single_timeline_outcome(
        presenter,
        timeline_status(succeeded),
        "Artifacts export",
        details,
    );
}

fn render_convert_direction(direction: ConvertDirection) -> &'static str {
    match direction {
        ConvertDirection::EdtToDesigner => "edt-to-designer",
        ConvertDirection::DesignerToEdt => "designer-to-edt",
        ConvertDirection::DesignerToPackage => "designer-to-package",
        ConvertDirection::EdtToPackage => "edt-to-package",
        ConvertDirection::PackageToDesigner => "package-to-designer",
        ConvertDirection::ExternalToDesigner => "external-to-designer",
    }
}

fn render_convert_scope(scope: ConvertScope, source_set: Option<&str>) -> String {
    match (scope, source_set) {
        (ConvertScope::All, _) => "all source-sets".to_owned(),
        (ConvertScope::Single, Some(source_set)) => format!("source-set {source_set}"),
        (ConvertScope::Single, None) => "single source-set".to_owned(),
        (ConvertScope::External, _) => "external file".to_owned(),
        (ConvertScope::Package, _) => "package file".to_owned(),
    }
}

fn render_syntax_text(result: &SyntaxCheckResult, presenter: &Presenter, requested: Requested) {
    // Превью — исход успешный: проверка не выполнялась, значит и приговора нет.
    let succeeded = matches!(
        result.status,
        SyntaxCheckStatus::Clean | SyntaxCheckStatus::Planned
    );
    // «Найдены замечания» — не стандартный исход, у него своя подпись. У остальных
    // слово выбирает presenter. Непрочитанный журнал больше не остаётся одним
    // предупреждением среди подробностей: он делает вердикт неизвестным, то есть
    // `tool_failed`, и подпись следует за знаком сама.
    let subject = if requested == Requested::Preview {
        format!("Syntax check {} preview", result.check_name)
    } else {
        format!("Syntax check {}", result.check_name)
    };
    let issues_label = matches!(result.status, SyntaxCheckStatus::IssuesFound)
        .then(|| format!("{subject} found issues"));
    let mut details = vec![format!(
        "status: {} (exit {}, errors {}, warnings {}, info {}, messages {}, unique {}, duration {} ms)",
        render_syntax_status(result.status),
        result.exit_code,
        result.summary.errors,
        result.summary.warnings,
        result.summary.info,
        result.summary.raw_messages,
        result.summary.unique_issues,
        result.duration_ms
    )];

    append_if_present(
        &mut details,
        result
            .message
            .as_deref()
            .map(|message| bracketed_detail("status", message)),
    );
    if !result.provider_dispatched {
        details.push("provider dispatched: false".to_owned());
    }

    if !succeeded {
        for issue in &result.issues {
            details.push(bracketed_detail("issue", render_issue(issue)));
        }
    }

    append_if_present(
        &mut details,
        result
            .log_read_warning
            .as_deref()
            .map(|warning| bracketed_detail("warning", format!("log {warning}"))),
    );

    if !succeeded || result.log_read_warning.is_some() {
        append_if_present(
            &mut details,
            result
                .platform_log_path
                .as_deref()
                .map(|path| format!("[diagnostic] platform log -> {}", path.display())),
        );
    }

    if matches!(result.status, SyntaxCheckStatus::ToolFailed) {
        append_if_present(
            &mut details,
            result
                .stderr
                .as_deref()
                .map(|stderr| bracketed_detail("diagnostic", format!("stderr: {}", stderr.trim()))),
        );
    }

    details.extend(provider_receipt_details(result.provider.as_ref()));
    match issues_label {
        Some(label) => single_timeline(presenter, timeline_status(succeeded), label, details),
        None => single_timeline_outcome(presenter, timeline_status(succeeded), subject, details),
    }
}

fn render_syntax_status(status: SyntaxCheckStatus) -> &'static str {
    match status {
        SyntaxCheckStatus::Clean => "clean",
        SyntaxCheckStatus::IssuesFound => "issues_found",
        SyntaxCheckStatus::ToolFailed => "tool_failed",
        SyntaxCheckStatus::Planned => "planned",
    }
}

fn render_launch_text(result: &LaunchResult, presenter: &Presenter, requested: Requested) {
    let subject = if requested == Requested::Preview {
        "Launch preview"
    } else {
        "Launch"
    };
    render_launch_text_with_status(result, presenter, TimelineStatus::Succeeded, subject);
}

fn render_launch_text_with_status(
    result: &LaunchResult,
    presenter: &Presenter,
    status: TimelineStatus,
    subject: &'static str,
) {
    let mut details = vec![
        format!("mode: {}", render_launch_mode(&result.mode)),
        format!("binary: {}", result.binary.display()),
    ];
    if let Some(url) = result.url.as_deref() {
        details.push(format!("url: {url}"));
    }
    append_if_present(
        &mut details,
        result
            .message
            .as_deref()
            .map(|message| bracketed_detail("status", message)),
    );
    if let Some(pid) = result.pid {
        details.push(format!("pid: {pid}"));
    }
    if let Some(debug) = &result.debug {
        details.push(format!("debug: {}", debug.url));
    }
    if !result.provider_dispatched {
        details.push("provider dispatched: false".to_owned());
    }
    if let Some(plan) = &result.plan {
        details.push(format!("planned program: {}", plan.program.display()));
        details.push(format!("planned args: {}", plan.args.join(" ")));
    }
    if let Some(readiness) = &result.mcp_readiness {
        details.push(format!("mcp endpoint: {}", readiness.url));
        details.push(format!(
            "mcp ready: {}",
            if readiness.ok { "yes" } else { "no" }
        ));
        if !readiness.tools.is_empty() {
            details.push(format!("mcp tools: {}", readiness.tools.join(", ")));
        }
        if !readiness.missing_tools.is_empty() {
            details.push(format!(
                "missing mcp tools: {}",
                readiness.missing_tools.join(", ")
            ));
        }
    }
    single_timeline_outcome(presenter, status, subject, details);
}

fn render_launch_mode(mode: &LaunchMode) -> &'static str {
    match mode {
        LaunchMode::Designer => "конфигуратор",
        LaunchMode::Thin => "тонкий клиент",
        LaunchMode::Thick => "толстый клиент",
        LaunchMode::Ordinary => "обычное приложение",
        LaunchMode::Mcp => "клиентский MCP-сервер",
        LaunchMode::Web => "веб-клиент",
    }
}

fn render_test_text(result: &TestRunResult, presenter: &Presenter) {
    let diagnostics = visible_test_diagnostics(result);
    let succeeded = result.execution.is_ok();
    // Рендерер решает, показывать ли сигналы шагов; слово исхода выбирает presenter.
    let show_signals = !succeeded
        || !result.warnings.is_empty()
        || test_has_actionable_success_signal(result)
        || !result.execution.interruptions.is_empty()
        || result
            .steps
            .iter()
            .any(|step| !matches!(step.status, ExecutionStepStatus::Succeeded));
    let mut details = vec![format!("target: {}", render_test_target(&result.target))];
    if let Some(first) = &result.first_run {
        details.push(format!(
            "First run: {:?}, UI ready: {}",
            first.status, first.ui_ready
        ));
    }
    if let Some(report) = test_report(result) {
        details.push(format!(
            "summary: total={}, passed={}, failed={}, skipped={}, errors={}",
            report.summary.total,
            report.summary.passed,
            report.summary.failed,
            report.summary.skipped,
            report.summary.errors
        ));
    }

    if show_signals {
        append_step_signals(&mut details, &result.steps);
        append_report_failures(&mut details, result);
        append_error_details(&mut details, &result.execution.errors);
        append_diagnostics(&mut details, &diagnostics);
        append_interruptions(&mut details, &result.execution.interruptions);
        for warning in &result.warnings {
            push_unique_detail(&mut details, bracketed_detail("warning", warning));
        }
    }
    append_retained_test_artifacts(&mut details, result);

    single_timeline_outcome(presenter, timeline_status(succeeded), "Tests", details);
}

fn render_test_target(target: &TestTarget) -> String {
    match target {
        TestTarget::All => "all".to_owned(),
        TestTarget::Module { name } => format!("module {name}"),
        TestTarget::Procedure { module, name } => format!("procedure {module}.{name}"),
        TestTarget::Rerun { tests } => format!("rerun {} tests", tests.len()),
    }
}

fn render_test_step_label(name: &str) -> String {
    match name {
        "prepare_artifacts" => "prepare artifacts".to_owned(),
        "prepare_runner" => "prepare runner".to_owned(),
        "run" => "enterprise run".to_owned(),
        "parse_junit" => "parse JUnit report".to_owned(),
        "parse_log" => "parse runner log".to_owned(),
        other => other.to_owned(),
    }
}

fn render_issue(issue: &Issue) -> String {
    let mut text = match issue {
        Issue::Module(issue) => {
            let location = match (issue.line, issue.column) {
                (Some(line), Some(column)) => format!("{}:{}:{}", issue.path, line, column),
                (Some(line), None) => format!("{}:{}", issue.path, line),
                _ => issue.path.clone(),
            };
            format!(
                "{} {} {}",
                render_severity(&issue.severity),
                location,
                issue.message
            )
        }
        Issue::Object(issue) => format!(
            "{} {} {}",
            render_severity(&issue.severity),
            issue.object,
            issue.message
        ),
        Issue::Edt(issue) => {
            let location = match (issue.line, issue.column) {
                (Some(line), Some(column)) => format!("{}:{}:{}", issue.path, line, column),
                (Some(line), None) => format!("{}:{}", issue.path, line),
                _ => issue.path.clone(),
            };
            format!(
                "{} [{}] {} {}",
                render_severity(&issue.severity),
                issue.source_set.as_deref().unwrap_or("unknown"),
                location,
                issue.message
            )
        }
    };
    for occurrence in issue.occurrences() {
        let context = occurrence.context.as_deref().unwrap_or("unknown");
        text.push_str(&format!(" [{context} ×{}]", occurrence.count));
    }
    text
}

fn render_severity(severity: &IssueSeverity) -> &'static str {
    match severity {
        IssueSeverity::Error => "ERROR",
        IssueSeverity::Warning => "WARNING",
        IssueSeverity::Info => "INFO",
    }
}

fn status_label(status: &TestStatus) -> &'static str {
    match status {
        TestStatus::Passed => "PASSED",
        TestStatus::Failed => "FAILED",
        TestStatus::Skipped => "SKIPPED",
        TestStatus::Error => "ERROR",
    }
}

#[cfg(test)]
mod tests {
    use super::{
        append_interruptions, build_load_envelope, command_name, execute_command,
        map_artifacts_request_with_config, map_build_request, map_designer_config_request,
        map_dump_request, map_extensions_request, map_launch_request, map_load_request,
        map_syntax_request, map_test_request, parse_launch_target, CommandLineTarget,
    };
    use crate::cli::args::{
        ArtifactsArgs, BuildArgs, Command, DesignerConfigSyntaxArgs, DesignerModulesSyntaxArgs,
        DirectLaunchOptionsArgs, DumpArgs, ExtensionsArgs, InfobaseArgs, InfobaseCommand,
        InfobaseConfigurationArgs, InfobaseConfigurationCommand, InfobaseConfigurationExportArgs,
        InfobaseDumpArgs, LaunchArgs, LaunchOptionsArgs, LoadArgs, PreviousDumpMode, SourceSetArg,
        SyntaxArgs, SyntaxTarget, TestArgs, TestLaunchOptionsArgs, TestRunner, TestScope,
        TestVaArgs, TestYaxunitArgs,
    };
    use crate::cli::output::pre_dispatch_error_envelope;
    use crate::config::model::{
        AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose, TestsConfig, ToolsConfig,
    };
    use crate::domain::artifacts::ArtifactBuildMode;
    use crate::domain::execution::{
        ExecutionInterruptionDetails, ExecutionInterruptionKind, ExecutionInterruptionPhase,
        ExecutionOutcome, ExecutionStatus,
    };
    use crate::domain::load::{
        CompatibilityState, LoadExecutionMetadata, LoadMode, LoadResult, LoadTargetKind,
        UploadArtifactType,
    };
    use crate::domain::runner::{LaunchOptions, RunnerKind};
    use crate::output::presenter::{ColorMode, Presenter};
    use crate::support::fs::acquire_advisory_lock;
    use crate::support::temp::platform_logs_dir;
    use crate::use_cases::context::CommandName;
    use crate::use_cases::request::{
        ArtifactsModeRequest, ClientMcpAddonRequest, ClientMcpMode, ClientMcpOptionsRequest,
        DesignerClientScope, DesignerConfigCheck, DumpModeRequest, LaunchRequest,
        LaunchTargetRequest, SyntaxTargetRequest, TestScopeRequest,
    };
    use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};
    use crate::use_cases::workspace_lock::workspace_lock_path;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    #[test]
    fn parses_cli_launch_modes() {
        assert_eq!(
            parse_launch_target("ordinary").expect("cli ordinary"),
            LaunchTargetRequest::ordinary_application()
        );
        assert_eq!(
            parse_launch_target("mcp").expect("cli mcp"),
            LaunchTargetRequest::client_mcp()
        );
        let error = parse_launch_target("tc").expect_err("unknown CLI mode");
        assert_eq!(error.kind(), UseCaseErrorKind::Validation);
        assert_eq!(error.message(), "unsupported launch mode: tc");
        let blank = parse_launch_target("  ").expect_err("blank CLI mode");
        assert_eq!(blank.message(), "mode must not be blank");
    }

    #[test]
    fn interruption_without_message_is_rendered_from_its_phase() {
        let mut details = Vec::new();
        append_interruptions(
            &mut details,
            &[
                ExecutionInterruptionDetails::new(ExecutionInterruptionKind::Cancelled, true)
                    .with_phase(ExecutionInterruptionPhase::ProviderCommand),
                ExecutionInterruptionDetails::new(ExecutionInterruptionKind::TimedOut, false),
            ],
        );

        assert_eq!(
            details,
            vec![
                "[warning] deferred cancelled interruption during provider_command".to_owned(),
                "[warning] timed_out interruption during unknown_phase".to_owned(),
            ]
        );
    }

    #[test]
    fn maps_test_module_request() {
        let work = tempdir().expect("tempdir");
        let config = sample_config(work.path());
        let request = map_test_request(
            &config,
            &TestArgs {
                junit_dir: None,
                allure_dir: None,
                full: true,
                client_mode: None,
                launch: TestLaunchOptionsArgs::default(),
                runner: TestRunner::Yaxunit(TestYaxunitArgs {
                    source_set: None,
                    debug: None,
                    retain_junit: false,
                    scope: Some(TestScope::Module {
                        name: "ModuleA".to_owned(),
                    }),
                }),
            },
        )
        .expect("request");

        assert!(request.full);
        assert_eq!(
            request.scope,
            TestScopeRequest::Module {
                name: "ModuleA".to_owned()
            }
        );
    }

    #[test]
    fn scoped_yaxunit_requires_a_named_infobase() {
        use crate::config::model::InfobaseSelector;

        let work = tempdir().expect("tempdir");
        let config = sample_config(work.path());
        let args = TestArgs {
            junit_dir: None,
            allure_dir: None,
            full: false,
            client_mode: Some("thin".into()),
            launch: TestLaunchOptionsArgs::default(),
            runner: TestRunner::Yaxunit(TestYaxunitArgs {
                source_set: Some("NamedTests".into()),
                debug: Some("http://127.0.0.1:12961".into()),
                retain_junit: false,
                scope: Some(TestScope::Procedure {
                    module: "Проверка".into(),
                    name: "Успех".into(),
                }),
            }),
        };

        for selector in [
            InfobaseSelector::Default,
            InfobaseSelector::Connection("File=/tmp/db".into()),
        ] {
            let denied = super::validate_test_infobase_selection(&args, &selector)
                .expect_err("only a named base is allowed");
            assert_eq!(denied.kind(), UseCaseErrorKind::Validation);
        }
        super::validate_test_infobase_selection(&args, &InfobaseSelector::Name("origin".into()))
            .expect("explicit origin");
        let request = map_test_request(&config, &args).expect("scoped request");
        assert_eq!(request.source_set.as_deref(), Some("NamedTests"));
        assert_eq!(
            request
                .execution
                .launch
                .debugger_url
                .map(|url| url.to_string())
                .as_deref(),
            Some("http://127.0.0.1:12961")
        );
        assert_eq!(
            request.scope,
            TestScopeRequest::Procedure {
                module: "Проверка".into(),
                name: "Успех".into()
            }
        );
    }

    #[test]
    fn rejects_blank_test_module_request() {
        let work = tempdir().expect("tempdir");
        let config = sample_config(work.path());
        let error = map_test_request(
            &config,
            &TestArgs {
                junit_dir: None,
                allure_dir: None,
                full: false,
                client_mode: None,
                launch: TestLaunchOptionsArgs::default(),
                runner: TestRunner::Yaxunit(TestYaxunitArgs {
                    source_set: None,
                    debug: None,
                    retain_junit: false,
                    scope: Some(TestScope::Module {
                        name: "   ".to_owned(),
                    }),
                }),
            },
        )
        .expect_err("blank module should be rejected");

        assert_eq!(error.kind(), UseCaseErrorKind::Validation);
        assert_eq!(
            error.message(),
            "test module requires a non-empty module name"
        );
    }

    #[test]
    fn maps_vanessa_request_from_configured_profile() {
        let work = tempdir().expect("tempdir");
        let base = work.path().join("base");
        let features = work.path().join("features");
        let epf = work.path().join("va.epf");
        let params = work.path().join("va.json");
        std::fs::create_dir_all(base.join("src")).expect("src");
        std::fs::create_dir_all(&features).expect("features");
        std::fs::write(&epf, "epf").expect("epf");
        std::fs::write(&params, "{}").expect("params");

        let mut config = sample_config(work.path());
        config.base_path = base;
        config.tools.va.epf_path = Some(epf);
        config.tests.va.params_path = Some(params);
        config.tests.va.profile = Some("smoke".to_owned());
        config.tests.va.profiles.insert(
            "smoke".to_owned(),
            crate::config::model::VanessaProfileConfig {
                feature_path: Some(features),
                ..Default::default()
            },
        );

        let request = map_test_request(
            &config,
            &TestArgs {
                junit_dir: None,
                allure_dir: None,
                full: false,
                client_mode: None,
                launch: TestLaunchOptionsArgs::default(),
                runner: TestRunner::Va(TestVaArgs::default()),
            },
        )
        .expect("request");

        assert_eq!(request.execution.profile.kind, RunnerKind::Vanessa);
        assert_eq!(request.execution.profile.id, "smoke");
        assert_eq!(request.scope, TestScopeRequest::All);
        assert_eq!(request.execution.timeouts.total_ms, Some(300_000));
    }

    /// Формат проекта выбирает ветку и без подкоманды: у EDT это проверка проекта, и
    /// `--project` доезжает до неё.
    #[test]
    fn maps_a_bare_check_to_the_edt_branch_by_format() {
        let work = tempfile::tempdir().expect("tempdir");
        let mut config = sample_config(work.path());
        config.format = SourceFormat::Edt;

        let request = map_syntax_request(
            &config,
            &SyntaxArgs {
                modes: DesignerConfigSyntaxArgs::default(),
                projects: vec!["main".to_owned()],
                target: None,
            },
            false,
        )
        .expect("request");

        assert!(matches!(
            request.target,
            SyntaxTargetRequest::Edt { ref projects } if projects == &["main".to_owned()]
        ));
    }

    /// Прежнее имя `designer-modules` исполняется `/CheckConfig`: режимы доезжают, а
    /// проверок конфигурации в запросе нет.
    #[test]
    fn maps_syntax_request() {
        let work = tempfile::tempdir().expect("tempdir");
        let config = sample_config(work.path());
        let request = map_syntax_request(
            &config,
            &SyntaxArgs {
                modes: DesignerConfigSyntaxArgs::default(),
                projects: Vec::new(),
                target: Some(SyntaxTarget::DesignerModules(DesignerModulesSyntaxArgs {
                    thin_client: true,
                    web_client: false,
                    server: true,
                    external_connection: false,
                    thick_client_ordinary_application: false,
                    mobile_app_client: false,
                    mobile_app_server: false,
                    mobile_client: false,
                    extended_modules_check: true,
                    extension: Some("Ext".to_owned()),
                    all_extensions: false,
                })),
            },
            false,
        )
        .expect("request");

        assert!(matches!(
            request.target,
            SyntaxTargetRequest::DesignerConfig(ref modes)
                if modes.has_client_scope(DesignerClientScope::ThinClient)
                    && modes.has_client_scope(DesignerClientScope::Server)
                    && modes.extension_scope().extension() == Some("Ext")
                    && !modes.has_check(crate::use_cases::request::DesignerConfigCheck::UnreferenceProcedures)
        ));
    }

    #[test]
    fn maps_build_dump_launch_and_load_requests() {
        assert!(
            map_build_request(
                &BuildArgs {
                    source_history_stdio: Default::default(),
                    full_rebuild: true,
                    source_set: SourceSetArg::default(),
                    force: false,
                    no_apply: false,
                    sessions: Default::default(),
                },
                false,
            )
            .load
                == crate::use_cases::request::PushMode::Full
        );
        assert_eq!(
            map_extensions_request(
                &ExtensionsArgs {
                    command: None,
                    names: vec!["client_mcp".to_owned()],
                    installed_names: vec![],
                },
                false,
            )
            .names,
            vec!["client_mcp"]
        );
        assert_eq!(
            map_dump_request(
                &DumpArgs {
                    source_history_stdio: false,
                    publication_stdio: None,
                    snapshot_only: false,
                    prepare_merge_baseline: false,
                    snapshot_platform_from_sources: false,
                    check_merge_baseline: None,
                    accept_merge_baseline: None,
                    discard_uncommitted: false,
                    mode: Some(PreviousDumpMode::Incremental),
                    source_set: SourceSetArg::named("main"),
                    extension: Some("Ext".to_owned()),
                    all: false,
                    objects: vec!["Catalog.Item".to_owned()],
                },
                false,
            )
            .expect("request")
            .mode,
            DumpModeRequest::Partial
        );
        assert_eq!(
            map_dump_request(
                &DumpArgs {
                    source_history_stdio: false,
                    publication_stdio: None,
                    snapshot_only: false,
                    prepare_merge_baseline: false,
                    snapshot_platform_from_sources: false,
                    check_merge_baseline: None,
                    accept_merge_baseline: None,
                    discard_uncommitted: false,
                    mode: None,
                    source_set: SourceSetArg::named("main"),
                    extension: Some("Ext".to_owned()),
                    all: false,
                    objects: vec!["Catalog.Item".to_owned()],
                },
                false,
            )
            .expect("request")
            .source_set
            .as_deref(),
            Some("main")
        );
        assert_eq!(
            map_launch_request(
                &LaunchArgs {
                    debug: None,
                    web_debug: None,
                    via: None,
                    target: "thin".to_owned(),
                    mcp_scenario: None,
                    mcp_mode: None,
                    launch: DirectLaunchOptionsArgs {
                        common: LaunchOptionsArgs {
                            c: Some("Command".to_owned()),
                            execute: Some("tool.epf".to_owned()),
                            use_privileged_mode: true,
                            output: Some("launch.log".to_owned()),
                            raw_keys: vec!["/WA-".to_owned(), "/DisplayAllFunctions".to_owned()],
                        },
                        ..DirectLaunchOptionsArgs::default()
                    },
                    mcp_config: None,
                    mcp_port: None,
                    wait_ready: false,
                },
                false,
            )
            .expect("request"),
            LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::thin_client(),
                launch: LaunchOptions {
                    c: Some("Command".to_owned()),
                    execute: Some("tool.epf".to_owned()),
                    use_privileged_mode: true,
                    out: Some("launch.log".to_owned()),
                    internal_out: None,
                    raw_args: vec!["/WA-".to_owned(), "/DisplayAllFunctions".to_owned()],
                    external_epf_wait: None,
                    debugger_url: None,
                },
                client_mcp: None,
                dry_run: false,
            }
        );
        assert_eq!(
            map_launch_request(
                &LaunchArgs {
                    debug: None,
                    web_debug: None,
                    via: None,
                    target: "ordinary".to_owned(),
                    mcp_scenario: None,
                    mcp_mode: None,
                    launch: DirectLaunchOptionsArgs::default(),
                    mcp_config: None,
                    mcp_port: None,
                    wait_ready: false,
                },
                false,
            )
            .expect("request")
            .target,
            LaunchTargetRequest::ordinary_application()
        );
        assert_eq!(
            map_launch_request(
                &LaunchArgs {
                    debug: None,
                    web_debug: None,
                    via: None,
                    target: "thin".to_owned(),
                    mcp_scenario: None,
                    mcp_mode: None,
                    launch: DirectLaunchOptionsArgs::default(),
                    mcp_config: None,
                    mcp_port: None,
                    wait_ready: false,
                },
                false,
            )
            .expect("request")
            .target,
            LaunchTargetRequest::thin_client()
        );
        assert_eq!(
            map_launch_request(
                &LaunchArgs {
                    debug: None,
                    web_debug: None,
                    via: None,
                    target: "mcp".to_owned(),
                    mcp_scenario: Some("va".to_owned()),
                    mcp_mode: Some("ordinary".to_owned()),
                    launch: DirectLaunchOptionsArgs::default(),
                    mcp_config: Some("C:\\tmp\\mcp-conf.json".to_owned()),
                    mcp_port: Some(123),
                    wait_ready: true,
                },
                false,
            )
            .expect("request"),
            LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::client_mcp_with_mode(ClientMcpMode::Ordinary),
                launch: LaunchOptions {
                    c: None,
                    execute: None,
                    use_privileged_mode: false,
                    out: None,
                    internal_out: None,
                    raw_args: Vec::new(),
                    external_epf_wait: None,
                    debugger_url: None,
                },
                client_mcp: Some(ClientMcpOptionsRequest {
                    config_path: Some("C:\\tmp\\mcp-conf.json".to_owned()),
                    port: Some(123),
                    addon: Some(ClientMcpAddonRequest::VanessaAutomation),
                    wait_ready: true,
                }),
                dry_run: false,
            }
        );
        let load = map_load_request(
            &LoadArgs {
                no_apply: false,
                file: Some("dist/main.cf".to_owned()),
                path: None,
                mode: "merge".to_owned(),
                settings: Some("merge.xml".to_owned()),
                vendor_name: None,
                extension: Some("Ext".to_owned()),
            },
            false,
        )
        .expect("load request");
        assert_eq!(load.mode, LoadMode::Merge);
        assert_eq!(load.artifact_path, "dist/main.cf");
        assert_eq!(load.settings_path.as_deref(), Some("merge.xml"));
        assert_eq!(load.extension.as_deref(), Some("Ext"));
        let artifacts = map_artifacts_request_with_config(
            &sample_config(Path::new("/tmp/work")),
            &ArtifactsArgs {
                full: false,
                output: "dist/ext.cfe".to_owned(),
                source_set: SourceSetArg::named("ext-sales"),
                extension: Some("SalesAddon".to_owned()),
            },
            false,
        )
        .expect("request");
        assert_eq!(artifacts.mode, ArtifactsModeRequest::ExtensionCfe);
        assert_eq!(artifacts.source_set.as_deref(), Some("ext-sales"));
        assert_eq!(artifacts.extension.as_deref(), Some("SalesAddon"));
    }

    #[test]
    fn maps_artifacts_request_keeps_blank_extension_in_cfe_mode() {
        let artifacts = map_artifacts_request_with_config(
            &sample_config(Path::new("/tmp/work")),
            &ArtifactsArgs {
                full: false,
                output: "dist/main.cf".to_owned(),
                source_set: SourceSetArg::named("main"),
                extension: Some("   ".to_owned()),
            },
            false,
        )
        .expect("request");

        assert_eq!(artifacts.mode, ArtifactsModeRequest::ExtensionCfe);
        assert_eq!(artifacts.extension.as_deref(), Some("   "));
        assert_eq!(artifacts.source_set.as_deref(), Some("main"));
    }

    #[test]
    fn rejects_invalid_mode_mapping() {
        // Значения прежнего `pull --mode` типизированы: чужое отвергает разбор.
        let dump_error = <crate::cli::args::Cli as clap::Parser>::try_parse_from([
            "v8-runner",
            "pull",
            "--mode",
            "garbage",
        ])
        .expect_err("dump mode should be rejected");
        let launch_error = map_launch_request(
            &LaunchArgs {
                debug: None,
                web_debug: None,
                via: None,
                target: "garbage".to_owned(),
                mcp_scenario: None,
                mcp_mode: None,
                launch: DirectLaunchOptionsArgs::default(),
                mcp_config: None,
                mcp_port: None,
                wait_ready: false,
            },
            false,
        )
        .expect_err("launch mode should be rejected");

        assert_eq!(dump_error.kind(), clap::error::ErrorKind::InvalidValue);
        assert_eq!(launch_error.kind(), UseCaseErrorKind::Validation);
    }

    /// Прежний `--mode incremental|partial` без `--force` значит то же, что без ключа;
    /// `--mode full` отказывает и говорит, что делает `pull --force`; режим, который спорит
    /// с `--force`, отказывает и называет выбор — молчаливой эскалации до замены нет.
    #[test]
    fn a_previous_pull_mode_means_no_key_and_full_names_force() {
        let args = |mode: Option<PreviousDumpMode>, objects: &[&str], force: bool| DumpArgs {
            source_history_stdio: false,
            publication_stdio: None,
            snapshot_only: false,
            prepare_merge_baseline: false,
            snapshot_platform_from_sources: false,
            check_merge_baseline: None,
            accept_merge_baseline: None,
            mode,
            source_set: SourceSetArg::named("main"),
            extension: None,
            all: false,
            objects: objects.iter().map(|object| (*object).to_owned()).collect(),
            discard_uncommitted: force,
        };
        let request = |args: &DumpArgs| map_dump_request(args, false).expect("request");
        let refusal = |args: &DumpArgs| {
            let error = map_dump_request(args, false).expect_err("refused");
            assert_eq!(error.kind(), UseCaseErrorKind::Validation, "{error}");
            error.message().to_owned()
        };

        for objects in [&[][..], &["Catalog:Items"][..]] {
            let without = request(&args(None, objects, false));
            for previous in [PreviousDumpMode::Incremental, PreviousDumpMode::Partial] {
                assert_eq!(
                    request(&args(Some(previous), objects, false)),
                    without,
                    "--mode {previous:?}, objects {objects:?}"
                );
                let message = refusal(&args(Some(previous), objects, true));
                assert!(
                    message.contains(&format!(
                        "`--mode {}` contradicts `--force`",
                        previous.as_str()
                    )),
                    "{message}"
                );
                assert!(
                    message.contains("discards uncommitted changes"),
                    "{message}"
                );
                // Рядом с `--object` совет снимает и его: иначе `--force` упёрся бы в отказ.
                let drop = if objects.is_empty() {
                    "drop `--mode` for a full replacement, `pull main --force`"
                } else {
                    "drop `--mode` and every `--object` for a full replacement, `pull main --force`"
                };
                assert!(message.contains(drop), "{message}");
            }
            // Рядом с `--object` совет снимает и его: иначе `--force` упёрся бы в отказ.
            let drop = if objects.is_empty() {
                "drop `--mode full`"
            } else {
                "drop `--mode full` and every `--object`"
            };
            for force in [false, true] {
                let message = refusal(&args(Some(PreviousDumpMode::Full), objects, force));
                // Второй `--force` разбор ключей не примет: стоящий ключ остаётся.
                let force_key = if force { "keep" } else { "add" };
                assert!(
                    message.contains(&format!(
                        "`--mode full` is gone: {drop} and {force_key} `--force` in the same command, which then reads `pull main --force`"
                    )),
                    "{message}"
                );
                assert!(
                    message.contains(
                        "full dump that replaces the source tree of that set and discards uncommitted changes"
                    ),
                    "{message}"
                );
            }
        }
        let message = refusal(&args(None, &["Catalog:Items"], true));
        assert!(
            message.contains("`--object` contradicts `--force`"),
            "{message}"
        );

        assert_eq!(
            request(&args(None, &[], false)).mode,
            DumpModeRequest::Incremental
        );
        assert_eq!(
            request(&args(None, &["Catalog:Items"], false)).mode,
            DumpModeRequest::Partial
        );
        let replace = request(&args(None, &[], true));
        assert_eq!(replace.mode, DumpModeRequest::Full);
        assert!(replace.discard_uncommitted);
    }

    #[test]
    fn rejects_invalid_load_mode_mapping() {
        let error = map_load_request(
            &LoadArgs {
                no_apply: false,
                file: Some("dist/main.cf".to_owned()),
                path: None,
                mode: "garbage".to_owned(),
                settings: None,
                vendor_name: None,
                extension: None,
            },
            false,
        )
        .expect_err("load mode should be rejected");

        assert_eq!(error.kind(), UseCaseErrorKind::Validation);
        assert_eq!(error.message(), "unsupported load mode: garbage");
    }

    #[test]
    fn maps_designer_config_request() {
        let request = map_designer_config_request(&DesignerConfigSyntaxArgs {
            config_log_integrity: true,
            incorrect_references: false,
            thin_client: true,
            web_client: false,
            mobile_client: false,
            server: true,
            external_connection: false,
            external_connection_server: false,
            mobile_app_client: false,
            mobile_app_server: false,
            thick_client_managed_application: false,
            thick_client_server_managed_application: false,
            thick_client_ordinary_application: false,
            thick_client_server_ordinary_application: false,
            mobile_client_digi_sign: false,
            distributive_modules: false,
            unreference_procedures: false,
            handlers_existence: false,
            empty_handlers: false,
            extended_modules_check: true,
            check_use_synchronous_calls: true,
            check_use_modality: false,
            unsupported_functional: false,
            extension: Some("Ext".to_owned()),
            all_extensions: false,
        })
        .expect("request");

        assert!(request.has_check(DesignerConfigCheck::ConfigLogIntegrity));
        assert!(request.has_client_scope(DesignerClientScope::ThinClient));
        assert!(request.has_client_scope(DesignerClientScope::Server));
        assert!(request.extended_modules().is_enabled());
        assert!(request.extended_modules().checks_synchronous_calls());
    }

    #[test]
    fn rejects_invalid_config_extended_modules_mapping() {
        let error = map_designer_config_request(&DesignerConfigSyntaxArgs {
            config_log_integrity: false,
            incorrect_references: false,
            thin_client: false,
            web_client: false,
            mobile_client: false,
            server: false,
            external_connection: false,
            external_connection_server: false,
            mobile_app_client: false,
            mobile_app_server: false,
            thick_client_managed_application: false,
            thick_client_server_managed_application: false,
            thick_client_ordinary_application: false,
            thick_client_server_ordinary_application: false,
            mobile_client_digi_sign: false,
            distributive_modules: false,
            unreference_procedures: false,
            handlers_existence: false,
            empty_handlers: false,
            extended_modules_check: false,
            check_use_synchronous_calls: true,
            check_use_modality: false,
            unsupported_functional: false,
            extension: None,
            all_extensions: false,
        })
        .expect_err("invalid dependency");

        assert_eq!(error.kind(), UseCaseErrorKind::Validation);
        assert_eq!(
            error.message(),
            "check-use-synchronous-calls requires extended-modules-check=true"
        );
    }

    #[test]
    fn resolves_command_name() {
        assert_eq!(
            command_name(&Command::Init(Default::default())),
            CommandName::Init
        );
        assert_eq!(
            command_name(&Command::Extensions(ExtensionsArgs {
                command: None,
                names: vec![],
                installed_names: vec![],
            })),
            CommandName::Extensions
        );
        assert_eq!(
            command_name(&Command::Build(BuildArgs {
                source_history_stdio: Default::default(),
                full_rebuild: false,
                source_set: SourceSetArg::default(),
                force: false,
                no_apply: false,
                sessions: Default::default(),
            })),
            CommandName::Build
        );
        assert_eq!(
            command_name(&Command::Load(LoadArgs {
                no_apply: false,
                file: Some("dist/main.cf".to_owned()),
                path: None,
                mode: "load".to_owned(),
                settings: None,
                vendor_name: None,
                extension: None,
            })),
            CommandName::Load
        );
        assert_eq!(
            command_name(&Command::Artifacts(ArtifactsArgs {
                full: false,
                output: "dist/main.cf".to_owned(),
                source_set: SourceSetArg::default(),
                extension: None,
            })),
            CommandName::Artifacts
        );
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
            source_sets: vec![
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "main".to_owned(),
                    purpose: SourceSetPurpose::Configuration,
                    path: PathBuf::from("main"),
                },
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "ext-sales".to_owned(),
                    purpose: SourceSetPurpose::Extension,
                    path: PathBuf::from("ext-sales"),
                },
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "external-processors".to_owned(),
                    purpose: SourceSetPurpose::ExternalDataProcessors,
                    path: PathBuf::from("external-processors"),
                },
            ],
            tools: ToolsConfig::default(),
            tests: TestsConfig::default(),
        }
    }

    #[test]
    fn execute_command_reports_workspace_lock_conflict_before_dispatch() {
        let dir = tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work dir");
        let config = sample_config(&work);
        let canonical_work = fs::canonicalize(&config.work_path).expect("canonical work");
        let lock_path = workspace_lock_path(&canonical_work);
        let _guard = acquire_advisory_lock(&lock_path).expect("workspace lock");
        let presenter = Presenter::new("text".to_owned(), ColorMode::Disabled);

        let error = execute_command(
            &config,
            &Command::Build(BuildArgs {
                source_history_stdio: Default::default(),
                full_rebuild: true,
                source_set: SourceSetArg::default(),
                force: false,
                no_apply: false,
                sessions: Default::default(),
            }),
            &CommandLineTarget::default(),
            &presenter,
            false,
        )
        .expect_err("busy workspace");

        assert_eq!(error.kind(), UseCaseErrorKind::WorkspaceBusy);
        assert!(error.to_string().contains("workspace"));
        assert!(error.to_string().contains("already"));
    }

    #[test]
    fn test_checks_file_base_even_when_workspace_is_busy() {
        let dir = tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work dir");
        let mut config = sample_config(&work);
        let ib = dir.path().join("ib");
        fs::create_dir(&ib).unwrap();
        config.infobase =
            crate::config::model::InfobaseConfig::file(format!("File={}", ib.display()));
        let canonical_work = fs::canonicalize(&config.work_path).expect("canonical work");
        let lock_path = workspace_lock_path(&canonical_work);
        let _guard = acquire_advisory_lock(&lock_path).expect("workspace lock");
        let presenter = Presenter::new("text".to_owned(), ColorMode::Disabled);

        let error = execute_command(
            &config,
            &Command::Test(TestArgs {
                junit_dir: None,
                allure_dir: None,
                full: false,
                client_mode: None,
                launch: TestLaunchOptionsArgs::default(),
                runner: TestRunner::Yaxunit(TestYaxunitArgs {
                    source_set: None,
                    debug: None,
                    retain_junit: false,
                    scope: Some(TestScope::All),
                }),
            }),
            &CommandLineTarget::default(),
            &presenter,
            false,
        )
        .expect_err("missing file infobase");

        assert_eq!(error.kind(), UseCaseErrorKind::Runtime);
        assert!(error.to_string().contains("1Cv8.1CD"));
    }

    #[test]
    fn infobase_commands_report_workspace_lock_conflict_before_provider_dispatch() {
        let dir = tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work dir");
        let infobase = dir.path().join("ib");
        fs::create_dir_all(&infobase).expect("infobase dir");
        fs::write(infobase.join("1Cv8.1CD"), b"fixture").expect("infobase file");
        let platform = dir
            .path()
            .join(format!("1cv8{}", std::env::consts::EXE_SUFFIX));
        fs::write(&platform, b"fixture").expect("platform executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&platform)
                .expect("platform metadata")
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&platform, permissions).expect("platform permissions");
        }
        let mut config = sample_config(&work);
        config.infobase =
            crate::config::model::InfobaseConfig::file(format!("File={}", infobase.display()));
        config.tools.platform.path = Some(platform);
        let canonical_work = fs::canonicalize(&config.work_path).expect("canonical work");
        let lock_path = workspace_lock_path(&canonical_work);
        let _guard = acquire_advisory_lock(&lock_path).expect("workspace lock");
        let presenter = Presenter::new("text".to_owned(), ColorMode::Disabled);
        let commands = [
            Command::Infobase(InfobaseArgs {
                command: InfobaseCommand::Configuration(InfobaseConfigurationArgs {
                    command: InfobaseConfigurationCommand::Export(
                        InfobaseConfigurationExportArgs {
                            set: Some("main".to_owned()),
                            state: None,
                            extension: None,
                            output: dir.path().join("main.cf").display().to_string(),
                        },
                    ),
                }),
            }),
            Command::Infobase(InfobaseArgs {
                command: InfobaseCommand::Dump(InfobaseDumpArgs {
                    output: dir.path().join("base.dt").display().to_string(),
                }),
            }),
        ];

        for command in commands {
            let error = execute_command(
                &config,
                &command,
                &CommandLineTarget::default(),
                &presenter,
                false,
            )
            .expect_err("busy workspace");
            assert_eq!(error.kind(), UseCaseErrorKind::WorkspaceBusy);
            assert!(error.to_string().contains("workspace"));
            assert!(error.to_string().contains("already"));
        }
    }

    #[test]
    fn execute_command_validates_before_trying_workspace_lock() {
        let dir = tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work dir");
        let config = sample_config(&work);
        let canonical_work = fs::canonicalize(&config.work_path).expect("canonical work");
        let lock_path = workspace_lock_path(&canonical_work);
        let _guard = acquire_advisory_lock(&lock_path).expect("workspace lock");
        let presenter = Presenter::new("text".to_owned(), ColorMode::Disabled);

        let error = execute_command(
            &config,
            &Command::Launch(LaunchArgs {
                debug: None,
                web_debug: None,
                via: None,
                target: "garbage".to_owned(),
                mcp_scenario: None,
                mcp_mode: None,
                launch: DirectLaunchOptionsArgs::default(),
                mcp_config: None,
                mcp_port: None,
                wait_ready: false,
            }),
            &CommandLineTarget::default(),
            &presenter,
            false,
        )
        .expect_err("invalid mode");

        assert_eq!(error.kind(), UseCaseErrorKind::Validation);
        assert!(!error.to_string().contains("workspace"));
    }

    #[test]
    fn execute_command_validates_test_module_before_trying_workspace_lock() {
        let dir = tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work dir");
        let config = sample_config(&work);
        let canonical_work = fs::canonicalize(&config.work_path).expect("canonical work");
        let lock_path = workspace_lock_path(&canonical_work);
        let _guard = acquire_advisory_lock(&lock_path).expect("workspace lock");
        let presenter = Presenter::new("text".to_owned(), ColorMode::Disabled);

        let error = execute_command(
            &config,
            &Command::Test(TestArgs {
                junit_dir: None,
                allure_dir: None,
                full: false,
                client_mode: None,
                launch: TestLaunchOptionsArgs::default(),
                runner: TestRunner::Yaxunit(TestYaxunitArgs {
                    source_set: None,
                    debug: None,
                    retain_junit: false,
                    scope: Some(TestScope::Module {
                        name: "   ".to_owned(),
                    }),
                }),
            }),
            &CommandLineTarget::default(),
            &presenter,
            false,
        )
        .expect_err("invalid module");

        assert_eq!(error.kind(), UseCaseErrorKind::Validation);
        assert!(!error.to_string().contains("workspace"));
    }

    #[test]
    fn execute_command_preserves_logs_when_workspace_is_busy() {
        let dir = tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work dir");
        let config = sample_config(&work);
        let logs_dir = platform_logs_dir(&config.work_path).expect("logs dir");
        fs::create_dir_all(&logs_dir).expect("create logs dir");
        let stale_log = logs_dir.join("stale.log");
        fs::write(&stale_log, "old").expect("stale log");
        let canonical_work = fs::canonicalize(&config.work_path).expect("canonical work");
        let lock_path = workspace_lock_path(&canonical_work);
        let _guard = acquire_advisory_lock(&lock_path).expect("workspace lock");
        let presenter = Presenter::new("text".to_owned(), ColorMode::Disabled);

        let _ = execute_command(
            &config,
            &Command::Build(BuildArgs {
                source_history_stdio: Default::default(),
                full_rebuild: true,
                source_set: SourceSetArg::default(),
                force: false,
                no_apply: false,
                sessions: Default::default(),
            }),
            &CommandLineTarget::default(),
            &presenter,
            false,
        )
        .expect_err("busy workspace");

        assert!(stale_log.exists());
    }

    #[test]
    fn pre_dispatch_json_error_keeps_command_identity() {
        let error = UseCaseError::new(UseCaseErrorKind::Runtime, "workspace is busy");
        for (command, expected) in [
            (CommandName::Build, "push"),
            (CommandName::Load, "upload"),
            (CommandName::Dist, "dist"),
            (CommandName::Dump, "pull"),
            (CommandName::Test, "test"),
            (CommandName::Artifacts, "make"),
            (CommandName::Launch, "launch"),
        ] {
            let envelope = pre_dispatch_error_envelope(command.as_str(), &error);
            let json = serde_json::to_value(envelope).expect("json");

            assert_eq!(json["command"], expected);
            assert_eq!(json["data"]["message"], "workspace is busy");
            assert_eq!(json["error"]["code"], "runtime_failure");
        }
    }

    #[test]
    fn pre_dispatch_json_error_supports_config_init_identity() {
        let error = UseCaseError::new(UseCaseErrorKind::Validation, "bad config init request");
        let envelope = pre_dispatch_error_envelope("init", &error);
        let json = serde_json::to_value(envelope).expect("json");

        assert_eq!(json["command"], "init");
        assert_eq!(json["data"]["message"], "bad config init request");
        assert_eq!(json["error"]["code"], "invalid_argument");
    }

    fn loaded_cf(execution: ExecutionOutcome<LoadExecutionMetadata>, updated: bool) -> LoadResult {
        LoadResult {
            provider: None,
            provider_dispatched: true,
            mode: LoadMode::Load,
            artifact_path: PathBuf::from("main.cf"),
            artifact_type: UploadArtifactType::Package(ArtifactBuildMode::ConfigurationCf),
            extension: None,
            duration_ms: 17,
            execution: execution.with_payload(LoadExecutionMetadata {
                applied: true,
                target_kind: LoadTargetKind::Configuration,
                compatibility_state: CompatibilityState::NotEstablished,
                update_db_cfg_ran: updated,
            }),
        }
    }

    #[test]
    fn upload_json_distinguishes_deferred_success_from_cancellation_after_load() {
        use crate::domain::execution::ExecutionInterruptionPhase;
        use crate::support::error::CancelledAt;
        use crate::use_cases::interruption::cancelled_outcome;

        let success = loaded_cf(ExecutionOutcome::new(ExecutionStatus::Succeeded), false);
        let cancelled = loaded_cf(
            cancelled_outcome(
                CancelledAt::Boundary,
                ExecutionInterruptionPhase::Apply,
                "cancelled after loading the package",
            ),
            false,
        );
        for (result, ok, status, message) in [
            (
                success,
                true,
                "succeeded",
                "loaded main.cf without updating the database configuration",
            ),
            (
                cancelled,
                false,
                "cancelled",
                "cancelled after loading the package",
            ),
        ] {
            let json = serde_json::to_value(build_load_envelope(&result, super::Requested::Apply))
                .expect("json");
            assert_eq!(json["ok"], ok);
            let data = &json["data"];
            assert_eq!(data["ok"], ok);
            assert_eq!(data["message"], message);
            assert_eq!(data["execution"]["status"], status);
            assert_eq!(data["execution"]["payload"]["applied"], true);
            assert_eq!(data["execution"]["payload"]["update_db_cfg_ran"], false);
        }
    }

    #[test]
    fn load_json_message_preserves_success_text_and_all_diagnostics() {
        let result = loaded_cf(
            ExecutionOutcome::new(ExecutionStatus::Succeeded).with_diagnostics(vec![
                "deferred cancellation during apply".to_owned(),
                "deferred timeout during update_db_cfg".to_owned(),
            ]),
            true,
        );

        let json = serde_json::to_value(build_load_envelope(&result, super::Requested::Apply))
            .expect("json");
        let message = json["data"]["message"].as_str().expect("message");

        assert_eq!(json["ok"], true);
        assert_eq!(json["data"]["ok"], true);
        assert!(message.contains("load main.cf applied successfully after NotEstablished"));
        assert!(message.contains("deferred cancellation during apply"));
        assert!(message.contains("deferred timeout during update_db_cfg"));
    }

    /// Отказ до исполнителя, если в нём всё же окажется отмена, итог исполнения получает
    /// через владельца: статус, ошибку `cancelled` и запись с тем же текстом.
    #[test]
    fn a_pre_dispatch_cancellation_is_recorded_by_the_owner() {
        use crate::domain::execution::{
            ExecutionInterruptionKind, ExecutionInterruptionPhase, ExecutionOutcome,
            ExecutionStatus,
        };
        use crate::domain::infobase_export::InfobaseTransferPhase;
        use crate::support::error::{AppError, CancelledAt};
        use crate::use_cases::result::UseCaseError;

        let error = UseCaseError::from(AppError::Cancelled {
            message: "cancelled before the provider".to_owned(),
            at: CancelledAt::Boundary,
        });
        let mut execution = ExecutionOutcome::<()>::new(ExecutionStatus::Failed);
        super::annotate_pre_dispatch_failure(
            &mut execution,
            &error,
            InfobaseTransferPhase::WorkspaceLock,
        );

        assert_eq!(execution.status, ExecutionStatus::Cancelled);
        let [recorded] = execution.errors.as_slice() else {
            panic!("one error expected: {:?}", execution.errors);
        };
        assert_eq!(recorded.code, "cancelled");
        let [interruption] = execution.interruptions.as_slice() else {
            panic!("one interruption expected: {:?}", execution.interruptions);
        };
        assert_eq!(interruption.kind, ExecutionInterruptionKind::Cancelled);
        assert!(!interruption.deferred);
        assert_eq!(
            interruption.phase,
            Some(ExecutionInterruptionPhase::CommandBoundary)
        );
        assert_eq!(
            interruption.message.as_deref(),
            Some(recorded.message.as_str())
        );
    }

    #[test]
    fn standalone_stop_names_the_postgres_it_stopped_with_the_server() {
        use crate::domain::dbms::{ServiceAction, ServiceState};
        use crate::domain::standalone::StandaloneResult;
        use crate::use_cases::context::CommandName;

        let result = StandaloneResult {
            ok: true,
            infobase: "origin".to_owned(),
            state: ServiceState::NotRunning,
            action: ServiceAction::Stopped,
            pid: None,
            connection: None,
            gate: None,
            http: None,
            data_dir: None,
            log_path: None,
            ready: false,
            http_ready: false,
            stale_record: false,
            occupant_pid: None,
            stopped_pid: Some(8576),
            stopped_dbms_pid: Some(6320),
            previous_port: None,
            debug_url: None,
            stopped_debug_pid: None,
            duration_ms: 0,
            warnings: Vec::new(),
        };
        let lines = super::standalone_text(CommandName::StandaloneStop, &result);
        assert_eq!(
            lines,
            [
                "standalone stop: ibsrv pid 8576 stopped",
                "  PostgreSQL stopped  pid 6320"
            ]
        );
        let explicit = StandaloneResult {
            stopped_dbms_pid: None,
            ..result
        };
        let lines = super::standalone_text(CommandName::StandaloneStop, &explicit);
        assert_eq!(lines, ["standalone stop: ibsrv pid 8576 stopped"]);
    }
}
