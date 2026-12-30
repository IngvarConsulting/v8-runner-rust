use std::io::IsTerminal;

use clap::{CommandFactory, FromArgMatches};
use serde::Serialize;
use tracing::{debug, error};

use crate::cli::args::{
    BootstrapArgs, Cli, Command, ConfigCommand, ConfigInitArgs, InfobaseArgs, InfobaseCommand,
    ToolsCommand, ToolsDownloadCommand,
};
use crate::cli::execute;
use crate::cli::global_flags;
use crate::cli::output::{failure_envelope, print_command_error};
use crate::command_envelope::Envelope;
use crate::config::loader::{
    load_config, load_config_for_infobase_export, load_config_for_launch,
    load_config_for_prepared_test, load_config_for_preview, load_config_for_tools_download,
    load_config_for_vanessa_download, resolve_primary_config_path, ConfigLoadError,
};
use crate::output::presenter::Presenter;
use crate::output::text::{TimelineItem, TimelineStatus};
use crate::support::error::AppError;
use crate::use_cases::config_init::{
    ConfigFormatRequest, ConfigInitRequest, DeclaredOrigin, OriginKey,
};
use crate::use_cases::context::{AdvisedInfobase, CommandLineTarget, CommandName};
use crate::use_cases::platforms::PlatformsScope;
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};

/// Новые имена команд словаря, у которых внутри остался прежний путь разбора: `init` —
/// это `config init`, `download` — `infobase configuration export`. Обе формы разбираются
/// `clap` и здесь сводятся к одной, чтобы ниже по течению имя было одно.
fn canonical_command(command: Command) -> Command {
    use crate::cli::args::{
        ConfigArgs, ConfigCommand, InfobaseArgs, InfobaseCommand, InfobaseConfigurationArgs,
        InfobaseConfigurationCommand, WebArgs, WebCommandArgs,
    };
    match command {
        Command::ConfigInit(args) => Command::Config(ConfigArgs {
            command: ConfigCommand::Init(args),
        }),
        Command::Download(args) => Command::Infobase(InfobaseArgs {
            command: InfobaseCommand::Configuration(InfobaseConfigurationArgs {
                command: InfobaseConfigurationCommand::Export(args),
            }),
        }),
        // Создание базы — свой сценарий, а не выгрузка: путь `infobase create` сводится
        // к внутреннему варианту, и ниже по течению команда остаётся прежней.
        Command::Infobase(InfobaseArgs {
            command: InfobaseCommand::Create(args),
        }) => Command::Init(args),
        Command::Web(WebArgs {
            command:
                WebCommandArgs::Publish {
                    mut publish,
                    prepare_debug,
                },
        }) => {
            publish.prepare_debug = prepare_debug;
            Command::Publish(publish)
        }
        command => command,
    }
}

fn render_startup_refusal(
    command: &Command,
    no_color: bool,
    output_format: &str,
    error: UseCaseError,
) -> i32 {
    let presenter = Presenter::new(output_format.to_owned(), color_mode(no_color))
        .with_source_history(output_format == "json" && source_history_requested(command));
    let message = error.to_string();
    // Конверт называет команду тем же именем, что и остальные её ответы; лист назван внутри
    // сообщения, где он и нужен читателю.
    print_command_error(&presenter, command_name(command), &error, &message);
    error.exit_code()
}

fn source_history_requested(command: &Command) -> bool {
    match command {
        Command::Build(args) => args.source_history_stdio,
        Command::Dump(args) => args.source_history_stdio,
        Command::Status(args) => args.source_history_stdio,
        _ => false,
    }
}

fn platform_inventory_refusal(presenter: &Presenter, message: &str) -> i32 {
    let error = UseCaseError::new(UseCaseErrorKind::Validation, message);
    print_command_error(presenter, CommandName::Platforms.as_str(), &error, message);
    error.exit_code()
}

fn run_platform_inventory(cli: &Cli, path: Option<&std::path::Path>, presenter: &Presenter) -> i32 {
    if cli.infobase.is_some() || cli.workdir.is_some() {
        return platform_inventory_refusal(
            presenter,
            "platforms without a project cannot use --infobase or --workdir",
        );
    }
    let path = match path
        .map(crate::support::path::absolute_from_current_dir)
        .transpose()
    {
        Ok(path) => path,
        Err(error) => {
            let message = format!("cannot resolve the platform path: {error}");
            return platform_inventory_refusal(presenter, &message);
        }
    };
    execute::execute_platforms(PlatformsScope::Inventory(path), presenter);
    0
}

const BOOTSTRAP_COMMAND: &str = "clone";
const CONFIG_INIT_COMMAND: &str = "init";
const VERSION_COMMAND: &str = "version";

pub fn run() -> i32 {
    let mut matches = Cli::command().get_matches();
    // Путь листа читается до нормализации имён: `clap` уже свёл синонимы к каноническому
    // имени, а `canonical_command` ниже схлопывает разные листья в один вариант.
    let leaf = global_flags::leaf_command_path(&matches);
    let cli = match Cli::from_arg_matches_mut(&mut matches) {
        Ok(cli) => cli,
        Err(error) => error.exit(),
    };
    dispatch(cli, leaf, None)
}

pub(crate) fn validate_step(child: &Cli) -> Result<(), &'static str> {
    use crate::cli::args::{AgentArgs, AgentCommand, ExtensionsCommand, QualityCommand};
    if child.json_message
        || child.dry_run
        || child.events.is_some()
        || source_history_requested(&child.command)
        || matches!(
            child.command,
            Command::Quality(QualityCommand::Run { .. })
                | Command::RemoveBackup(_)
                | Command::Agent(AgentArgs {
                    command: AgentCommand::Keeper(_)
                })
        )
        || matches!(&child.command,Command::Dump(d) if d.publication_stdio.is_some())
        || matches!(&child.command,Command::Extensions(e) if matches!(e.command,Some(ExtensionsCommand::Delete(_))))
    {
        return Err("expected a non-interactive runner command without output flags or preview");
    }
    Ok(())
}

pub(crate) fn run_step(
    args: Vec<String>,
    root: &std::path::Path,
    token: tokio_util::sync::CancellationToken,
) -> Result<serde_json::Value, String> {
    let mut matches = Cli::command()
        .try_get_matches_from(std::iter::once("v8-runner".to_owned()).chain(args))
        .map_err(|_| "invalid step arguments")?;
    let leaf = global_flags::leaf_command_path(&matches);
    let explicit_config =
        matches.value_source("config") == Some(clap::parser::ValueSource::CommandLine);
    let mut cli = Cli::from_arg_matches_mut(&mut matches).map_err(|_| "invalid runner step")?;
    if !explicit_config
        && matches!(
            cli.command,
            Command::Config(_) | Command::ConfigInit(_) | Command::Bootstrap(_)
        )
    {
        cli.config = None;
    }
    validate_step(&cli)?;
    cli.json_message = true;
    // Native commands resolve relative paths as if invoked from the plan root.
    // The plan is sequential. All snapshot workers have joined before dispatch.
    let previous = std::env::current_dir().map_err(|_| "no working directory")?;
    if root != previous {
        std::env::set_current_dir(root).map_err(|_| "invalid plan root")?;
    }
    let mut presenter =
        Presenter::new("json".into(), crate::output::presenter::ColorMode::Disabled);
    presenter.step = Some(token);
    let code = dispatch(cli, leaf, Some(&presenter));
    if root != previous {
        std::env::set_current_dir(previous).map_err(|_| "cannot restore working directory")?;
    }
    let value = presenter
        .result
        .into_inner()
        .ok_or("missing runner response")?;
    if code != 0 && value["ok"] == true {
        return Err("runner exit status mismatch".into());
    }
    Ok(value)
}

fn dispatch(mut cli: Cli, leaf: String, step: Option<&Presenter>) -> i32 {
    cli.command = canonical_command(cli.command);
    let _timer = (cli.verbose && command_name(&cli.command) != "agent keeper")
        .then(|| crate::support::timing::start(command_name(&cli.command)));
    let source_history = source_history_requested(&cli.command);
    let output_format = cli_output_format(cli.json_message || source_history);
    let startup_refusal = global_flags::refusal(&leaf, cli.dry_run, cli.infobase.as_deref());
    if cli.events.is_some() {
        let publication_stdio =
            matches!(&cli.command, Command::Dump(args) if args.publication_stdio.is_some());
        if let Some(error) = global_flags::events_refusal(cli.json_message, publication_stdio) {
            // Поток событий занял бы stdout, где уже говорит другой протокол или текст: отказ
            // уходит в stderr, а stdout остаётся пустым.
            return render_startup_refusal(&cli.command, cli.no_color, "text", error);
        }
        crate::output::events::open(command_name(&cli.command));
    }
    let startup_refusal = startup_refusal.or_else(|| match &cli.command {
        // Global flags can precede either subcommand. Check after clap propagated them.
        Command::Cache(crate::cli::args::CacheCommand::Clean { apply: true })
            if cli.dry_run =>
        {
            Some(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "cache clean: --dry-run and --apply cannot be combined",
            ))
        }
        Command::Test(args) => execute::validate_test_infobase_selection(
            args,
            &crate::config::model::InfobaseSelector::from_flag(cli.infobase.as_deref()),
        )
        .err(),
        Command::Dump(args)
            if args.snapshot_platform_from_sources
                && !(args.snapshot_only
                    || args.check_merge_baseline.is_some()
                    || args.accept_merge_baseline.is_some()) =>
        {
            Some(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "--snapshot-platform-from-sources requires --snapshot-only or a merge baseline action",
            ))
        }
        Command::Dump(args) if args.snapshot_only => {
            let message = match (cli.dry_run, args.publication_stdio.is_some()) {
                (true, true) => "--snapshot-only preview does not accept --publication-stdio",
                (false, false) => "--snapshot-only execution requires --publication-stdio",
                _ => return None,
            };
            Some(UseCaseError::new(UseCaseErrorKind::Validation, message))
        }
        _ => None,
    });
    if let Command::Dump(args) = &cli.command {
        if args.publication_stdio.is_some() && !(args.snapshot_only && cli.dry_run) {
            return crate::cli::external_pull::run(&cli, args, startup_refusal);
        }
    }
    if let Some(error) = startup_refusal {
        if let Some(presenter) = step {
            print_command_error(
                presenter,
                command_name(&cli.command),
                &error,
                &error.to_string(),
            );
            return error.exit_code();
        }
        return render_startup_refusal(&cli.command, cli.no_color, output_format, error);
    }

    let default_presenter;
    let presenter = if let Some(p) = step {
        p
    } else {
        default_presenter = Presenter::new(output_format.to_owned(), color_mode(cli.no_color))
            .with_source_history(source_history);
        &default_presenter
    };
    if let Command::Version = &cli.command {
        return run_version_command(presenter);
    }

    if let Command::Agent(crate::cli::args::AgentArgs {
        command: crate::cli::args::AgentCommand::Keeper(keeper),
    }) = &cli.command
    {
        return run_agent_keeper(&cli, keeper);
    }

    if let Command::RemoveBackup(args) = &cli.command {
        return crate::platform::backup_removal::run(&args.path);
    }

    if let Command::Tools(crate::cli::args::ToolsArgs {
        command: ToolsCommand::Download(args),
    }) = &cli.command
    {
        if let Some(result) = execute::execute_pinned_tools_download(&cli, args, presenter) {
            return result.map_or_else(|error| error.exit_code(), |()| 0);
        }
    }

    if let Command::Dump(args) = &cli.command {
        if let Some(id) = args.check_merge_baseline.or(args.accept_merge_baseline) {
            return crate::cli::external_pull::run_merge_baseline(&cli, args, id, presenter);
        }
    }

    if let Command::Quality(args) = &cli.command {
        return crate::cli::quality::run(
            args,
            presenter,
            cli.workdir.as_deref(),
            cli.config.as_deref(),
            cli.dry_run,
        )
        .unwrap_or_else(|error| {
            print_command_error(
                presenter,
                command_name(&cli.command),
                &error,
                &error.to_string(),
            );
            error.exit_code()
        });
    }

    if let Command::Config(args) = &cli.command {
        return run_config_command(args, &cli, presenter);
    }

    // `agent stop --all` и `agent status --all` — область учётной записи ОС: проект им не
    // нужен, и его отсутствие не отказ.
    if let Command::Agent(crate::cli::args::AgentArgs { command }) = &cli.command {
        if execute::agent_needs_no_project(command) {
            return match execute::execute_agent_account(command, presenter) {
                Ok(()) => 0,
                Err(error) => error.exit_code(),
            };
        }
    }

    if let Command::Cache(command) = &cli.command {
        return match execute::execute_cache(command, presenter) {
            Ok(()) => 0,
            Err(error) => error.exit_code(),
        };
    }

    if let Command::Repo(command @ crate::cli::args::RepoCommand::Locks { .. }) = &cli.command {
        return match execute::execute_repo(command, cli.dry_run, presenter) {
            Ok(()) => 0,
            Err(error) => error.exit_code(),
        };
    }

    if let Command::Bootstrap(args) = &cli.command {
        return run_bootstrap(args, &cli, presenter);
    }

    if let Command::Platforms {
        platform_path: Some(path),
    } = &cli.command
    {
        if cli.config.is_some() {
            return platform_inventory_refusal(
                presenter,
                "--platform-path cannot be combined with --config or V8TR_CONFIG",
            );
        }
        return run_platform_inventory(&cli, Some(path), presenter);
    }

    if let Command::Infobase(args) = &cli.command {
        if let Err(error) = execute::validate_infobase_request(args) {
            let error =
                execute::render_invalid_infobase_request(args, presenter, error, cli.dry_run);
            return error.exit_code();
        }
    }

    if let Command::Extensions(args) = &cli.command {
        if let Err(message) = args.validate_property_options() {
            let error = UseCaseError::new(UseCaseErrorKind::Validation, message);
            print_command_error(presenter, command_name(&cli.command), &error, message);
            return error.exit_code();
        }
    }

    let checking_infobase = matches!(
        &cli.command,
        Command::Infobase(InfobaseArgs {
            command: InfobaseCommand::Check
        })
    );
    let config = match load_cli_config(&cli) {
        Ok(loaded) => {
            presenter.note_leading_warnings(
                &format!(
                    "config: {}",
                    cli.config
                        .as_deref()
                        .unwrap_or(crate::config::loader::DEFAULT_CONFIG_FILE_NAME)
                ),
                &loaded.warnings,
            );
            loaded.config
        }
        Err(ConfigLoadError::NotFound(_))
            if matches!(&cli.command, Command::Platforms { .. }) && cli.config.is_none() =>
        {
            return run_platform_inventory(&cli, None, presenter);
        }
        Err(e) => {
            let message = e.to_string();
            let next = e.next();
            let mut error = UseCaseError::from(AppError::from(e));
            if let Some(next) = next {
                error = error.with_next(next);
            }
            if let Command::Infobase(args) = &cli.command {
                let error = execute::render_infobase_pre_dispatch_failure(
                    args,
                    presenter,
                    error,
                    "provider selection was not attempted because configuration loading failed",
                    crate::domain::infobase_export::InfobaseTransferPhase::ConfigurationLoad,
                    cli.dry_run,
                );
                return error.exit_code();
            }
            print_command_error(presenter, command_name(&cli.command), &error, &message);
            return error.exit_code();
        }
    };
    if checking_infobase {
        return execute::execute_infobase_check(&config, presenter)
            .map_or_else(|error| error.exit_code(), |()| 0);
    }
    // `download` без набора обходит пакеты проекта и отвечает своей формой: его ведёт общий
    // путь команд, а не подготовка одной выгрузки.
    let download_all = match &cli.command {
        Command::Infobase(args) => execute::downloads_every_package(args, &config),
        _ => None,
    };
    let downloads_all = download_all.is_some();
    let mut prepared_infobase = match &cli.command {
        Command::Infobase(args) if !downloads_all => {
            match execute::prepare_infobase_cli_command(&config, args, presenter, cli.dry_run) {
                Ok(prepared) => Some(prepared),
                Err(error) => return error.exit_code(),
            }
        }
        _ => None,
    };
    if let (Command::Infobase(_), false) = (&cli.command, downloads_all) {
        if cli.dry_run {
            return match execute::preview_prepared_infobase_command(
                &config,
                prepared_infobase
                    .take()
                    .expect("infobase command was prepared before preview"),
                presenter,
            ) {
                Ok(()) => 0,
                Err(error) => error.exit_code(),
            };
        }
    }
    let primary_config_path = match resolve_primary_config_path(cli.config.as_deref()) {
        Ok(path) => path,
        Err(e) => {
            let message = e.to_string();
            let error = UseCaseError::from(AppError::from(e));
            print_command_error(presenter, command_name(&cli.command), &error, &message);
            return error.exit_code();
        }
    };

    let level = cli.log_level.as_deref().unwrap_or("info");
    let is_infobase_command = matches!(&cli.command, Command::Infobase(_)) && !downloads_all;
    let mut _step_log = None;
    let logging_result = if step.is_some() {
        crate::support::logging::step_logging(level, &config.work_path, is_infobase_command).map(
            |(path, guard)| {
                _step_log = guard;
                path
            },
        )
    } else if is_infobase_command {
        crate::support::logging::init_action_logging_deferred(
            level,
            output_format,
            color_enabled(cli.no_color),
            &config.work_path,
            cli.dry_run,
        )
    } else {
        crate::support::logging::init_action_logging(
            level,
            output_format,
            color_enabled(cli.no_color),
            &config.work_path,
            cli.dry_run,
        )
    };
    let action_log_path = match logging_result {
        Ok(path) => path,
        Err(e) => {
            let message = e.to_string();
            let error = UseCaseError::new(UseCaseErrorKind::Runtime, message.clone());
            print_command_error(presenter, command_name(&cli.command), &error, &message);
            return error.exit_code();
        }
    };

    if !is_infobase_command {
        debug!(
            command = command_name(&cli.command),
            output = output_format,
            work_path = %config.work_path.display(),
            "starting command"
        );
        if let Some(path) = &action_log_path {
            debug!(path = %path.display(), "action log file enabled");
        }
    }

    let result = match &cli.command {
        Command::Quality(_) | Command::Version => {
            unreachable!("command is handled before config loading")
        }
        Command::Bootstrap(_) => unreachable!("bootstrap command is handled before config loading"),
        Command::ConfigInit(_) | Command::Download(_) => {
            unreachable!("new command names are normalised in canonical_command")
        }
        Command::Init(_)
        | Command::Config(_)
        | Command::Tools(_)
        | Command::Extensions(_)
        | Command::Build(_)
        | Command::Apply(_)
        | Command::Reset(_)
        | Command::Dbms(_)
        | Command::Standalone(_)
        | Command::Cluster(_)
        | Command::Web(_)
        | Command::DebugServer(_)
        | Command::Diff(_)
        | Command::Load(_)
        | Command::Cache(_)
        | Command::Repo(_)
        | Command::Dist(_)
        | Command::Test(_)
        | Command::Dump(_)
        | Command::Convert(_)
        | Command::Sessions(_)
        | Command::Artifacts(_)
        | Command::Syntax(_)
        | Command::Launch(_)
        | Command::Publish(_)
        | Command::Platforms { .. }
        | Command::Agent(_)
        | Command::Status(_) => execute::execute_command(
            &config,
            &cli.command,
            &command_line_target(&cli, Some(primary_config_path), &config),
            presenter,
            cli.dry_run,
        ),
        Command::Infobase(_) => match download_all {
            Some(export) => {
                execute::execute_download_all_command(&config, export, presenter, cli.dry_run)
            }
            None => execute::execute_prepared_infobase_command(
                &config,
                prepared_infobase
                    .take()
                    .expect("infobase command was prepared before action logging"),
                presenter,
            ),
        },
        Command::RemoveBackup(_) => {
            unreachable!("the background removal is handled before config loading")
        }
    };

    match result {
        Ok(()) => {
            if !is_infobase_command {
                debug!(
                    command = command_name(&cli.command),
                    "command finished successfully"
                );
            }
            0
        }
        Err(e) => {
            // Text command adapters have already rendered the error; text action logs
            // go to stdout, so logging here would duplicate user-facing output.
            if presenter.is_json() && !is_infobase_command {
                error!("{e}");
            }
            e.exit_code()
        }
    }
}

pub(crate) fn load_cli_config(
    cli: &Cli,
) -> Result<crate::config::loader::LoadedConfig, crate::config::loader::ConfigLoadError> {
    let selector = crate::config::model::InfobaseSelector::from_flag(cli.infobase.as_deref());
    let config_path = cli.config.as_deref();
    let workdir = cli.workdir.as_deref();
    if let Command::Dump(args) = &cli.command {
        if args.snapshot_only
            || args.check_merge_baseline.is_some()
            || args.accept_merge_baseline.is_some()
        {
            return crate::config::loader::load_config_for_snapshot_pull(
                config_path,
                workdir,
                &selector,
                args.snapshot_platform_from_sources,
                args.prepare_merge_baseline
                    || args.check_merge_baseline.is_some()
                    || args.accept_merge_baseline.is_some(),
            );
        }
    }
    if let Command::Tools(crate::cli::args::ToolsArgs {
        command: ToolsCommand::Download(download),
    }) = &cli.command
    {
        match &download.command {
            ToolsDownloadCommand::Project { .. } | ToolsDownloadCommand::Vanessa(_) => {
                load_config_for_vanessa_download(config_path, workdir, &selector)
            }
            ToolsDownloadCommand::Yaxunit(_) | ToolsDownloadCommand::ClientMcp(_) => {
                load_config_for_tools_download(config_path, workdir, &selector)
            }
        }
    } else if let Some(operation) = execute::infobase_transfer_operation(&cli.command) {
        load_config_for_infobase_export(config_path, workdir, &selector, operation)
    } else if matches!(&cli.command, Command::Diff(args) if args.against.is_some()) {
        load_config_for_infobase_export(
            config_path,
            workdir,
            &selector,
            crate::domain::capability::Operation::Diff,
        )
    } else if matches!(&cli.command, Command::Test(_)) {
        load_config_for_prepared_test(config_path, workdir, &selector)
    } else if let Some(operation) = match &cli.command {
        Command::Artifacts(_) => Some(crate::domain::capability::Operation::Make),
        Command::Convert(_) => Some(crate::domain::capability::Operation::Convert),
        _ => None,
    } {
        // `make` и `convert` работают с исходниками во временной базе раннера: базу проекта
        // они не выбирают, а `--infobase` у них отвергнут раньше (`global_flags`).
        crate::config::loader::load_config_without_infobase(
            config_path,
            workdir,
            operation,
            cli.dry_run,
        )
    } else if matches!(
        &cli.command,
        Command::Agent(crate::cli::args::AgentArgs {
            command: crate::cli::args::AgentCommand::Status(_)
                | crate::cli::args::AgentCommand::Stop(_)
        })
    ) {
        // `agent status` и `agent stop` только говорят со сторожами: из проекта им нужен ключ
        // агента, а рабочего каталога они не готовят.
        crate::config::loader::load_config_for_inspection(config_path, workdir, &selector, true)
    } else if matches!(&cli.command, Command::Platforms { .. }) {
        // `platforms` только читает: рабочего каталога он не готовит.
        crate::config::loader::load_config_for_inspection(config_path, workdir, &selector, true)
    } else if matches!(&cli.command, Command::Status(_)) {
        crate::config::loader::load_config_for_status(config_path, workdir, &selector)
    } else if matches!(
        &cli.command,
        Command::DebugServer(crate::cli::args::DebugServerArgs {
            command: crate::cli::args::DebugServerCommandArgs::Stop { .. }
                | crate::cli::args::DebugServerCommandArgs::Status { .. }
        })
    ) {
        crate::config::loader::load_config_for_debug_lease_stop(config_path, workdir)
    } else if matches!(
        &cli.command,
        Command::Repo(_)
            | Command::Sessions(_)
            | Command::Infobase(InfobaseArgs {
                command: InfobaseCommand::Check
            })
    ) || matches!(
        &cli.command,
        Command::DebugServer(crate::cli::args::DebugServerArgs {
            command: crate::cli::args::DebugServerCommandArgs::Start { .. }
        })
    ) {
        crate::config::loader::load_config_for_infobase_runtime(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Publish(_)) {
        crate::config::loader::load_config_for_publish(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Launch(_)) {
        load_config_for_launch(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Dbms(_)) {
        crate::config::loader::load_config_for_managed_dbms(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Standalone(_)) {
        crate::config::loader::load_config_for_managed_standalone(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Cluster(_)) {
        crate::config::loader::load_config_for_managed_cluster(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Web(_)) {
        crate::config::loader::load_config_for_managed_web(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Init(args) if args.seeds_a_new_file_base()) {
        crate::config::loader::load_config_for_infobase_runtime(config_path, workdir, &selector)
    } else if matches!(&cli.command, Command::Init(_)) {
        crate::config::loader::load_config_for_infobase_create(
            config_path,
            workdir,
            &selector,
            cli.dry_run,
        )
    } else if cli.dry_run {
        // Превью не создаёт рабочего каталога: проверки те же, готовит `workPath` только
        // применение. Прежде так загружалось одно лишь `extensions --dry-run`.
        load_config_for_preview(config_path, workdir, &selector)
    } else {
        load_config(config_path, workdir, &selector)
    }
}

fn command_name(command: &Command) -> &'static str {
    match command {
        Command::Quality(crate::cli::args::QualityCommand::Run { .. }) => "quality run",
        Command::Quality(crate::cli::args::QualityCommand::Export { .. }) => "quality export",
        Command::Quality(crate::cli::args::QualityCommand::Verify { .. }) => "quality verify",
        Command::Quality(_) => "quality report",
        Command::Version => VERSION_COMMAND,
        Command::Bootstrap(_) => BOOTSTRAP_COMMAND,
        Command::Config(_) | Command::ConfigInit(_) => CONFIG_INIT_COMMAND,
        // Сервер отвечает голой строкой в stderr, имени конверта ему не нужно; здесь оно
        // есть, чтобы имя было у всякой команды.
        Command::Agent(crate::cli::args::AgentArgs {
            command: crate::cli::args::AgentCommand::Keeper(_),
        }) => "agent keeper",
        Command::RemoveBackup(_) => crate::platform::backup_removal::COMMAND,
        _ => execute::command_name(command).as_str(),
    }
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub(crate) struct VersionInfo {
    pub name: &'static str,
    pub version: &'static str,
}

fn run_version_command(presenter: &Presenter) -> i32 {
    let info = VersionInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
    };

    if presenter.is_json() {
        presenter.print_envelope(&Envelope::ok(VERSION_COMMAND, 0, info));
    } else {
        presenter.print_bare(&format!("{} {}", info.name, info.version));
    }

    0
}

fn run_config_command(
    args: &crate::cli::args::ConfigArgs,
    cli: &Cli,
    presenter: &Presenter,
) -> i32 {
    match &args.command {
        ConfigCommand::Init(init_args) => run_config_init(init_args, cli, presenter),
    }
}

fn run_bootstrap(args: &BootstrapArgs, cli: &Cli, presenter: &Presenter) -> i32 {
    if config_flag_was_explicitly_set(cli, presenter) {
        let message =
            "global --config flag is not supported for `clone`; use `clone --project-dir <DIR>` to choose where the generated project is written";
        let error = UseCaseError::new(UseCaseErrorKind::Validation, message);
        print_command_error(presenter, BOOTSTRAP_COMMAND, &error, message);
        return error.exit_code();
    }

    let project_dir = match resolve_bootstrap_project_dir(args.project_dir.as_deref()) {
        Ok(path) => path,
        Err(error) => {
            let message = error.to_string();
            let error = UseCaseError::from(error);
            print_command_error(presenter, BOOTSTRAP_COMMAND, &error, &message);
            return error.exit_code();
        }
    };
    let work_path = project_dir.join(crate::config::model::DEFAULT_WORK_PATH);
    let level = cli.log_level.as_deref().unwrap_or("info");
    let mut _log = None;
    let logging = if presenter.step.is_some() {
        crate::support::logging::step_logging(level, &work_path, false).map(|(path, guard)| {
            _log = guard;
            path
        })
    } else {
        crate::support::logging::init_action_logging(
            level,
            if presenter.is_json() { "json" } else { "text" },
            color_enabled(cli.no_color),
            &work_path,
            cli.dry_run,
        )
    };
    if let Err(error) = logging {
        let message = error.to_string();
        let error = UseCaseError::new(UseCaseErrorKind::Runtime, message.clone());
        print_command_error(presenter, BOOTSTRAP_COMMAND, &error, &message);
        return error.exit_code();
    }

    let request = crate::use_cases::bootstrap_project::BootstrapRequest {
        project_dir,
        connection: args.connection.clone(),
        platform_version: args.platform_version.clone(),
        platform_path: args.platform_path.clone().map(Into::into),
        user: args.user.clone(),
        password: args.password.clone(),
        source_dir: args.source_dir.clone().into(),
        force: args.force,
        dry_run: cli.dry_run,
    };
    // Ctrl+C и SIGTERM — отмена, как у остальных команд: по умолчанию сигнал убил бы
    // раннер под замком, и файл владельца замка пережил бы его.
    let (cancellation, _signal_guard) =
        crate::cli::signal::CliSignalGuard::for_command(presenter.step.as_ref());
    let context = crate::use_cases::context::ExecutionContext::cli(CommandName::Bootstrap)
        .with_cancellation(cancellation);
    let plan = match crate::use_cases::bootstrap_project::plan(request) {
        Ok(plan) => plan,
        Err(failure) => return render_bootstrap_failure(failure, cli, presenter),
    };
    // Замок берётся по настройкам плана до первого файла проекта: занятый каталог
    // отказывает, пока проекта ещё нет. Отказ замка граница печатает сама, с шагом
    // `workspace lock`, как у всякой команды; итог клона — внутри.
    let preview = plan.is_preview();
    let outcome = match execute::with_cli_workspace_lock(
        plan.config(),
        presenter,
        CommandName::Bootstrap,
        // `clone --from` выгружает базу в новый проект — команда записи на ней.
        crate::use_cases::infobase_lock::BaseAccess::Writes,
        preview,
        || {
            Ok(crate::use_cases::bootstrap_project::execute(
                &context, &plan,
            ))
        },
    ) {
        Ok(outcome) => outcome,
        Err(refusal) => return refusal.exit_code(),
    };
    match outcome {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope {
                    ok: true,
                    command: BOOTSTRAP_COMMAND.to_owned(),
                    duration_ms: result.duration_ms,
                    warnings: result.warnings.clone(),
                    warning_details: Vec::new(),
                    steps: Vec::new(),
                    error: None,
                    data: result,
                });
            } else {
                render_bootstrap_text(
                    &result,
                    presenter,
                    true,
                    execute::Requested::from_dry_run(cli.dry_run),
                );
            }
            0
        }
        Err(failure) => render_bootstrap_failure(failure, cli, presenter),
    }
}

/// Отказ `bootstrap` — плана или клона — печатается одной формой и возвращает код выхода.
fn render_bootstrap_failure(
    failure: crate::use_cases::result::UseCaseFailure<crate::domain::bootstrap::BootstrapResult>,
    cli: &Cli,
    presenter: &Presenter,
) -> i32 {
    let error = failure.error;
    if presenter.is_json() {
        if let Some(result) = failure.payload {
            presenter.print_envelope(&failure_envelope(
                BOOTSTRAP_COMMAND,
                result.duration_ms,
                result,
                &error,
            ));
        } else {
            presenter.print_envelope(&failure_envelope(
                BOOTSTRAP_COMMAND,
                0,
                crate::cli::output::RefusalData {
                    message: error.message().to_owned(),
                },
                &error,
            ));
        }
    } else {
        if let Some(result) = failure.payload.as_ref() {
            render_bootstrap_text(
                result,
                presenter,
                false,
                execute::Requested::from_dry_run(cli.dry_run),
            );
        }
        presenter.print_error(&error.to_string());
    }
    error.exit_code()
}

fn resolve_bootstrap_project_dir(
    project_dir: Option<&str>,
) -> Result<std::path::PathBuf, AppError> {
    match project_dir {
        Some(path) => Ok(path.into()),
        None => std::env::current_dir().map_err(|error| {
            AppError::Runtime(format!("failed to resolve current directory: {error}"))
        }),
    }
}

fn run_config_init(args: &ConfigInitArgs, cli: &Cli, presenter: &Presenter) -> i32 {
    if config_flag_was_explicitly_set(cli, presenter) {
        let message =
            "global --config flag is not supported for `init`; use `init --output <FILE>` to choose where the generated config is written";
        let error = UseCaseError::new(UseCaseErrorKind::Validation, message);
        print_command_error(presenter, CONFIG_INIT_COMMAND, &error, message);
        return error.exit_code();
    }

    let project_dir = match std::env::current_dir() {
        Ok(path) => path,
        Err(error) => {
            let message = format!("failed to resolve current directory: {error}");
            let error = UseCaseError::new(UseCaseErrorKind::Runtime, message.clone());
            print_command_error(presenter, CONFIG_INIT_COMMAND, &error, &message);
            return error.exit_code();
        }
    };
    let output_path = args.output.as_deref().unwrap_or("v8project.yaml");

    // `init` объявляет базу, а не выбирает её: адрес приходит либо своим ключом команды,
    // либо глобальным `--infobase` — сайт называет `init --infobase <строка>` рецептом
    // объявления `origin`. Два ключа об одном адресе — отказ, а не тихий выбор одного.
    let declared_by_flag =
        match crate::config::model::InfobaseSelector::from_flag(cli.infobase.as_deref()) {
            crate::config::model::InfobaseSelector::Connection(connection) => Some(connection),
            _ => None,
        };
    let own_key = args
        .connection
        .clone()
        .filter(|connection| !connection.trim().is_empty());
    let connection = match (own_key, declared_by_flag) {
        (Some(_), Some(_)) => {
            let message =
                "--connection and --infobase name the same address for `init`; pass one of them";
            let error = UseCaseError::new(UseCaseErrorKind::Validation, message);
            print_command_error(presenter, CONFIG_INIT_COMMAND, &error, message);
            return error.exit_code();
        }
        (Some(connection), None) => Some(DeclaredOrigin {
            key: OriginKey::Connection,
            connection,
        }),
        (None, Some(connection)) => Some(DeclaredOrigin {
            key: OriginKey::Infobase,
            connection,
        }),
        (None, None) => None,
    };

    let request = ConfigInitRequest {
        project_dir,
        output_path: output_path.into(),
        force: args.force,
        connection,
        format: map_config_format(&args.format),
    };

    match crate::use_cases::config_init::execute(&request) {
        Ok(result) => {
            if presenter.is_json() {
                presenter.print_envelope(&Envelope {
                    ok: true,
                    command: CONFIG_INIT_COMMAND.to_owned(),
                    duration_ms: result.duration_ms(),
                    warnings: result.warnings().to_vec(),
                    warning_details: Vec::new(),
                    steps: Vec::new(),
                    error: None,
                    data: result,
                });
            } else {
                render_config_init_text(&result, presenter);
            }
            0
        }
        Err(error) => {
            let message = error.to_string();
            let error = UseCaseError::from(error);
            print_command_error(presenter, CONFIG_INIT_COMMAND, &error, &message);
            error.exit_code()
        }
    }
}

fn render_config_init_text(
    result: &crate::domain::config_init::ConfigInitResult,
    presenter: &Presenter,
) {
    use crate::domain::config_init::{ConfigInitResult, OriginDeclaration};

    let origin_details = |origin: &OriginDeclaration| {
        let mut lines = vec![format!(
            "origin: {}{}",
            origin.change.as_str(),
            origin
                .connection
                .as_deref()
                .map(|connection| format!(" ({connection})"))
                .unwrap_or_default()
        )];
        if let Some(replaced) = origin.replaced.as_deref() {
            lines.push(format!("upstream: {replaced} (replaced in origin)"));
        }
        lines
    };
    let (details, completion) = match result {
        ConfigInitResult::Project(result) => {
            let mut details = vec![
                format!("path: {}", result.path),
                format!("local path: {}", result.local_path),
                format!("gitignore: {}", result.gitignore_path),
                format!("format: {}", result.format),
            ];
            if result.overwritten {
                details.push("overwritten: yes".to_owned());
            }
            if let Some(platform_version) = result.platform_version.as_deref() {
                details.push(format!("platform version: {platform_version}"));
            }
            for source_set in &result.source_sets {
                details.push(format!(
                    "source-set {}: {} ({})",
                    source_set.name, source_set.path, source_set.source_type
                ));
            }
            details.extend(origin_details(&result.origin));
            for warning in &result.warnings {
                details.push(format!("[warning] {warning}"));
            }
            let completion = if result.warnings.is_empty() {
                "Config written successfully"
            } else {
                "Config written with warnings"
            };
            (details, completion)
        }
        ConfigInitResult::Local(result) => {
            let mut details = vec![
                format!("local path: {}", result.local_path),
                format!("gitignore: {}", result.gitignore_path),
            ];
            details.extend(origin_details(&result.origin));
            details.extend(
                result
                    .warnings
                    .iter()
                    .map(|warning| format!("[warning] {warning}")),
            );
            (
                details,
                "Local layer written; the project file is left as it is",
            )
        }
    };
    let timeline = vec![
        TimelineItem::new(TimelineStatus::Succeeded, "config:").with_detail(details.join("\n")),
        TimelineItem::new(TimelineStatus::Succeeded, completion),
    ];
    presenter.print_timeline(&timeline);
}

fn render_bootstrap_text(
    result: &crate::domain::bootstrap::BootstrapResult,
    presenter: &Presenter,
    succeeded: bool,
    requested: execute::Requested,
) {
    let mut details = vec![
        format!("path: {}", result.path.display()),
        format!("local path: {}", result.local_path.display()),
        format!("gitignore: {}", result.gitignore_path.display()),
        format!("source dir: {}", result.source_dir.display()),
        format!("dumped: {}", if result.dumped { "yes" } else { "no" }),
        format!(
            "provider dispatched: {}",
            if result.provider_dispatched {
                "yes"
            } else {
                "no"
            }
        ),
    ];
    if let Some(message) = result.message.as_deref() {
        details.push(format!(
            "{}: {message}",
            if succeeded { "message" } else { "error" }
        ));
    }
    for warning in &result.warnings {
        details.push(format!("[warning] {warning}"));
    }

    // Превью проекта не заводит, и называть его заведённым нельзя: пути в ответе — те,
    // что были бы написаны. Признак берётся у запроса, а не выводится из
    // `provider_dispatched`: тот говорит, получил ли исполнитель работу, а не было ли
    // превью, и успешный боевой прогон может вернуться без работы исполнителю.
    let label = match (succeeded, requested) {
        (true, execute::Requested::Apply) => "Project cloned successfully",
        (true, execute::Requested::Preview) => "Project clone planned, nothing written",
        (false, _) => "Project clone failed",
    };
    let timeline = vec![
        TimelineItem::new(
            if succeeded {
                TimelineStatus::Succeeded
            } else {
                TimelineStatus::Failed
            },
            "clone:",
        )
        .with_detail(details.join("\n")),
        TimelineItem::new(
            if succeeded {
                TimelineStatus::Succeeded
            } else {
                TimelineStatus::Failed
            },
            label,
        ),
    ];
    presenter.print_timeline(&timeline);
}

fn map_config_format(value: &str) -> ConfigFormatRequest {
    match value {
        "designer" | "DESIGNER" => ConfigFormatRequest::Designer,
        "edt" | "EDT" => ConfigFormatRequest::Edt,
        _ => ConfigFormatRequest::Auto,
    }
}

/// Глобальные ключи, которыми командная строка попадёт в ту же цель, что этот запуск:
/// конфиг абсолютным путём, база не по умолчанию и переопределённый рабочий каталог.
/// Совет отказа, выполненный буквально из другого каталога, бьёт туда же.
pub(crate) fn command_line_target(
    cli: &Cli,
    config_path: Option<std::path::PathBuf>,
    config: &crate::config::model::AppConfig,
) -> CommandLineTarget {
    use crate::config::model::{InfobaseSelector, DEFAULT_INFOBASE_NAME};
    // Строку соединения совет не повторяет: учётных данных загрузчик в ней не пропускает,
    // но адрес чужой базы и незнакомые ему параметры тоже не для журнала, а совет
    // показывают, пишут в журнал и копируют.
    let infobase = match InfobaseSelector::from_flag(cli.infobase.as_deref()) {
        InfobaseSelector::Default => None,
        InfobaseSelector::Name(name) if name == DEFAULT_INFOBASE_NAME => None,
        InfobaseSelector::Name(name) => Some(AdvisedInfobase::Name(name)),
        InfobaseSelector::Connection(_connection) => Some(AdvisedInfobase::SameConnection),
    };
    CommandLineTarget {
        config: config_path,
        infobase,
        // Загрузчик уже разрешил ключ от каталога конфига: абсолютный путь не зависит от
        // того, откуда совет выполнят.
        workdir: cli.workdir.as_ref().map(|_| config.work_path.clone()),
    }
}

/// Сторож живого агента: его вывод уходит в журнал сторожа, ответа команды у него нет.
fn run_agent_keeper(cli: &Cli, keeper: &crate::cli::args::AgentKeeperArgs) -> i32 {
    let level = cli.log_level.as_deref().unwrap_or("info");
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::new(level))
        .try_init();
    crate::platform::agent_keeper::run_keeper(&keeper.key)
}

/// Порядок как у остальных инструментов: запрет сильнее разрешения, а разрешение
/// сильнее догадки. `FORCE_COLOR` нужен тем, кто перенаправляет вывод в средство,
/// которое ANSI отрисует, — в первую очередь CI.
fn color_enabled(no_color_flag: bool) -> bool {
    if no_color_flag || std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::env::var_os("FORCE_COLOR").is_some() || std::io::stdout().is_terminal()
}

fn color_mode(no_color_flag: bool) -> crate::output::presenter::ColorMode {
    if color_enabled(no_color_flag) {
        crate::output::presenter::ColorMode::Enabled
    } else {
        crate::output::presenter::ColorMode::Disabled
    }
}

fn cli_output_format(json_message: bool) -> &'static str {
    if json_message {
        "json"
    } else {
        "text"
    }
}

fn config_flag_was_explicitly_set(cli: &Cli, presenter: &Presenter) -> bool {
    if presenter.step.is_some() {
        return cli.config.is_some();
    }
    std::env::args_os().skip(1).any(|arg| {
        let value = arg.to_string_lossy();
        value == "--config" || value.starts_with("--config=")
    })
}
