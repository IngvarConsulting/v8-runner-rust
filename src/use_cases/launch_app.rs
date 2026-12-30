use std::path::Path;
use std::time::Duration;

use crate::config::model::AppConfig;
use crate::domain::launch::{
    ClientWaitResult, EpfDiagnostic, EpfLaunchStatus, EpfWaitStatus, ExternalEpfWaitResult,
    LaunchMode, LaunchPlan, LaunchResult, LaunchVia,
};
use crate::domain::next_step::NextStep;
use crate::domain::progress::ProgressPhase;
use crate::domain::runner::{launch_key_alias_matches, LaunchOptions};
use crate::platform::connection::{declared_parameters, split_arg_string, V8Connection};
use crate::platform::enterprise::{
    build_launch_command, normalize_launch_payload_path, ClientAddress, LaunchClientMode,
    LaunchCommand, StartupDialogs,
};
use crate::platform::locator::UtilityType;
use crate::platform::process::{ManagedSpawnMode, ProcessRequest};
use crate::platform::secrets::{
    connection_masked_key, has_url_userinfo, mask_preview_args, mask_url_userinfo,
};
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::use_cases::client_address;
use crate::use_cases::client_mcp_readiness;
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::launch_keys::vanessa_enterprise_launch_keys;
use crate::use_cases::platforms::platform_resolution;
use crate::use_cases::progress::log_live_stage;
use crate::use_cases::request::{
    ClientMcpAddonRequest, ClientMcpMode, ClientMcpOptionsRequest, EnterpriseLaunchTarget,
    LaunchRequest as LaunchArgs, LaunchTargetRequest,
};
use crate::use_cases::result::UseCaseError;
use crate::use_cases::result::{stamp_dispatch, UseCaseFailure, UseCaseResult};
use crate::use_cases::tool_extension;
use tracing::debug;

const LAUNCH_STARTUP_PROBE: Duration = Duration::from_millis(250);

/// Единственный выход сценария: `provider_dispatched` ответа ставит отметка работы команды.
pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &LaunchArgs,
) -> UseCaseResult<LaunchResult> {
    stamp_dispatch(run_launch(context, config, args), context.work())
}

fn epf_wait_error(error: &AppError) -> (EpfWaitStatus, Option<EpfDiagnostic>) {
    if error.cancellation().is_some() {
        return (EpfWaitStatus::Cancelled, None);
    }
    (
        EpfWaitStatus::WaitFailed,
        Some(EpfDiagnostic {
            source: "process".into(),
            event: "wait_failed".into(),
            message: "Не удалось подтвердить завершение клиента.".into(),
        }),
    )
}

fn run_launch(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &LaunchArgs,
) -> UseCaseResult<LaunchResult> {
    debug!(
        command = context.command().as_str(),
        target = ?args.target,
        "executing launch use case"
    );
    if args.target == LaunchTargetRequest::Web {
        return execute_web(context, config, args);
    }
    let (mode, utility, client_mode) = match args.target {
        LaunchTargetRequest::Web => unreachable!("web launches are handled above"),
        LaunchTargetRequest::Designer => (
            LaunchMode::Designer,
            UtilityType::V8,
            LaunchClientMode::Designer,
        ),
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ThinClient) => {
            (LaunchMode::Thin, UtilityType::V8C, LaunchClientMode::Thin)
        }
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ThickClient) => {
            (LaunchMode::Thick, UtilityType::V8, LaunchClientMode::Thick)
        }
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::OrdinaryApplication) => (
            LaunchMode::Ordinary,
            UtilityType::V8,
            LaunchClientMode::Ordinary,
        ),
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ClientMcp { mode }) => {
            client_mcp_launch_shape(mode)
        }
    };

    // Толстый клиент и обычное приложение против автономной цели не запускаются. Отказ
    // называет выход полем: тонкий клиент того же вида запуска.
    client_address::refuse_a_thick_client_on_a_standalone_target(config, client_mode).map_err(
        |error| {
            UseCaseFailure::without_payload(UseCaseError::from(error).with_next(NextStep::command(
                match args.target {
                    LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ClientMcp {
                        ..
                    }) => "launch mcp",
                    LaunchTargetRequest::Enterprise(
                        EnterpriseLaunchTarget::ThickClient
                        | EnterpriseLaunchTarget::OrdinaryApplication
                        | EnterpriseLaunchTarget::ThinClient,
                    )
                    | LaunchTargetRequest::Designer
                    | LaunchTargetRequest::Web => "launch thin",
                },
            )))
        },
    )?;

    if let Some(cancel) = crate::use_cases::interruption::SafePointCancel::noticed(
        context,
        crate::use_cases::interruption::SafePoint::Command,
    ) {
        return Err(UseCaseFailure::without_payload(cancel.into_error()));
    }

    // Путь и адрес разрешаются до поиска утилиты: искать платформу, когда адреса нет,
    // незачем, а отказ про адрес человеку понятнее отказа про платформу.
    let address = client_address::resolve(config, client_mode, args.via)
        .map_err(UseCaseFailure::without_payload)?;
    let via = address.via();
    let web_url = address.web_url();

    // В ответ и в план адрес идёт без пароля из userinfo: argv несёт настоящий,
    // отчёт — замаскированный.
    let reported_url = web_url.map(mask_url_userinfo);

    let launch = effective_launch_options(config, args).map_err(UseCaseFailure::without_payload)?;
    refuse_a_second_debugger(config, &launch).map_err(UseCaseFailure::without_payload)?;
    if launch.c.as_ref().is_some_and(|value| value.contains('\0')) {
        return Err(UseCaseFailure::without_payload(AppError::Validation(
            "--c must not contain NUL".to_owned(),
        )));
    }
    let client_wait =
        client_wait_plan(config, args, &launch).map_err(UseCaseFailure::without_payload)?;
    let readiness_url =
        client_mcp_readiness_url(config, args).map_err(UseCaseFailure::without_payload)?;
    if args.dry_run {
        // Both options report an outcome observed from a running client, which a preview
        // never starts; answering them with a plan would be a fabricated observation.
        let conflicting = if client_wait.is_some() {
            Some("--wait-for-exit")
        } else if readiness_url.is_some() {
            Some("--wait-ready")
        } else {
            None
        };
        if let Some(option) = conflicting {
            return Err(UseCaseFailure::without_payload(AppError::Validation(
                format!(
                    "{option} cannot be combined with launch --dry-run because a preview never starts the client"
                ),
            )));
        }
    }

    let additional_launch_keys = effective_enterprise_launch_keys(config, args, &launch);
    let mut connection = config.v8_connection();
    if args.target == LaunchTargetRequest::Designer
        && connection.unlock_code.is_some()
        && crate::platform::connection::has_unlock_switch(&launch.raw_args)
    {
        return Err(UseCaseFailure::without_payload(AppError::Validation(
            "launch designer: use either unlock-code or an explicit /UC".to_owned(),
        )));
    }
    if args.interactive_login {
        validate_interactive_login(
            &address,
            &connection,
            &additional_launch_keys,
            &launch.raw_args,
        )
        .map_err(UseCaseFailure::without_payload)?;
        connection.user = None;
        connection.password = None;
    }
    let mut utilities = PlatformUtilities::from_config(config);
    let location = utilities
        .locate(utility)
        .map_err(|error| UseCaseFailure::without_payload(AppError::from(error)))?;
    let platform_resolution = Some(platform_resolution(&location));
    let mut command = build_launch_command(
        client_mode,
        &address,
        &connection,
        &additional_launch_keys,
        &launch,
        startup_dialogs(args.target, client_wait.as_ref()),
    );
    if args.interactive_login {
        // With no /N or /P, the default can still admit the OS account without a choice.
        command.args.push("/WA-".to_owned());
    }
    let process_request =
        client_process_request(command, location.path.clone(), client_wait.as_ref());

    // Launch the bundled executable through the same owned process path so macOS
    // associates it with the application and the caller can still cancel startup.
    #[cfg(target_os = "macos")]
    let process_request = {
        let mut request = process_request;
        let bundle = location.installation_root.join("1cv8c.app");
        let executable = bundle.join("Contents/MacOS/1cv8c");
        if matches!(
            args.target,
            LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ThinClient)
        ) && client_wait.is_none()
            && executable.is_file()
        {
            request.program = executable;
        }
        request
    };

    if args.dry_run {
        let connection = config.v8_connection();
        let secrets: Vec<&str> = connection
            .password
            .as_deref()
            .into_iter()
            .chain(connection.designer_code())
            .collect();
        let masked = mask_preview_args(&process_request.args, &secrets);
        log_live_stage(
            ProgressPhase::Preview,
            None,
            "launch: preview",
            "[Launch] preview only, client process not dispatched",
        );
        return Ok(LaunchResult {
            ok: true,
            mode,
            pid: None,
            via,
            binary: process_request.program.clone(),
            platform_resolution,
            url: reported_url.clone(),
            provider_dispatched: false,
            plan: Some(LaunchPlan {
                program: process_request.program.clone(),
                args: masked,
            }),
            message: Some(preview_message(config, args, &process_request.program)),
            mcp_readiness: None,
            external_epf_wait: None,
            client_wait: None,
            debug: launch_debug(&launch, config, via),
        });
    }

    if args.target == LaunchTargetRequest::Designer {
        super::infobase_lock::release_idle_connections(config, context.command().as_str())
            .map_err(UseCaseFailure::without_payload)?;
        if let Some(error) =
            super::interruption::pending_interruption_error(context, "before launching Designer")
        {
            return Err(UseCaseFailure::without_payload(error));
        }
    }

    debug!("[Запуск] Приложение: {}", mode_label(args.target));
    log_live_stage(
        ProgressPhase::Launch,
        None,
        "launch: start",
        "[Launch] starting client process",
    );
    let runner = utilities.runner_for(utility);

    if let Some(plan) = client_wait {
        use crate::platform::epf_dialog::{Block, Observer};
        use std::ops::ControlFlow::{Break, Continue};
        let observer = plan
            .execute_path
            .as_deref()
            .map(|path| Observer::prepare(path, via, &connection));
        let managed = runner
            .spawn_managed(
                &process_request,
                ManagedSpawnMode::Wait,
                Some(context.work()),
            )
            .map_err(|error| UseCaseFailure::without_payload(AppError::from(error)))?;
        let pid = managed.pid();
        // Чем кончилось ожидание уже запущенного клиента. Прерванное ожидание отвечает
        // формой `launch`, и выхода у клиента в нём нет — ни кода, ни истёкшего срока.
        enum WaitEnd {
            Exited(Option<i32>),
            TimedOut(Option<i32>),
            Interrupted(AppError),
            Blocked(Block),
        }
        let monitor = observer.and_then(|observer| observer.start(pid));
        let end = match managed.wait_for_exit(
            &context.process_policy(
                InterruptionSafetyClass::GracefulThenKill,
                Some(Duration::from_millis(plan.timeout_ms)),
            ),
            || monitor.as_ref()?.poll(),
        ) {
            Ok(Break(block)) => WaitEnd::Blocked(block),
            Ok(Continue(outcome)) if outcome.timed_out => WaitEnd::TimedOut(outcome.exit_code),
            Ok(Continue(outcome)) => WaitEnd::Exited(outcome.exit_code),
            Err(error) => WaitEnd::Interrupted(AppError::from(error)),
        };
        let (message, exit_code, timed_out) = match &end {
            WaitEnd::Exited(exit_code) => (
                format!("Thin client exited with status {}", exit_code.unwrap_or(-1)),
                *exit_code,
                false,
            ),
            WaitEnd::TimedOut(exit_code) => (
                format!(
                    "Thin client timed out after {}ms and was terminated",
                    plan.timeout_ms
                ),
                *exit_code,
                true,
            ),
            WaitEnd::Blocked(block) => (block.message().to_owned(), None, false),
            WaitEnd::Interrupted(error) => (
                format!("Thin client wait ended before the client exited on its own: {error}"),
                None,
                false,
            ),
        };
        let wait = ClientWaitResult {
            pid,
            exit_code,
            timed_out,
            output_path: plan.output_path,
            stderr_path: plan.stderr_path.display().to_string(),
        };
        let (external_epf_wait, client_wait) = match plan.execute_path {
            Some(execute_path) => {
                let (status, diagnostic) = match &end {
                    WaitEnd::Exited(_) => (EpfWaitStatus::Exited, None),
                    WaitEnd::TimedOut(_) => (EpfWaitStatus::TimedOut, None),
                    WaitEnd::Interrupted(error) => epf_wait_error(error),
                    WaitEnd::Blocked(block) => (block.status(), Some(block.diagnostic())),
                };
                (
                    Some(Box::new(ExternalEpfWaitResult {
                        execute_path,
                        wait,
                        launch_status: Some(EpfLaunchStatus::Started),
                        wait_status: Some(status),
                        diagnostic,
                    })),
                    None,
                )
            }
            None => (None, Some(Box::new(wait))),
        };
        let result = LaunchResult {
            ok: matches!(end, WaitEnd::Exited(_)),
            mode,
            via,
            pid: Some(pid),
            binary: location.path,
            platform_resolution,
            url: reported_url.clone(),
            provider_dispatched: false,
            plan: None,
            message: Some(message.clone()),
            mcp_readiness: None,
            external_epf_wait,
            client_wait,
            debug: launch_debug(&launch, config, via),
        };
        return match end {
            WaitEnd::Exited(_) => Ok(result),
            WaitEnd::Blocked(_) | WaitEnd::TimedOut(_) => Err(UseCaseFailure::with_payload(
                AppError::Runtime(message),
                result,
            )),
            WaitEnd::Interrupted(error) => Err(UseCaseFailure::after_possible_work(
                error,
                context.work(),
                || result,
            )),
        };
    }

    if let Some(url) = readiness_url {
        let managed = runner
            .spawn_managed(
                &process_request,
                ManagedSpawnMode::Detached,
                Some(context.work()),
            )
            .map_err(|error| UseCaseFailure::without_payload(AppError::from(error)))?;
        let pid = managed.pid();
        let binary = managed.binary().clone();
        let mut result = LaunchResult {
            ok: true,
            mode,
            via,
            pid: Some(pid),
            binary: binary.clone(),
            platform_resolution: platform_resolution.clone(),
            url: reported_url.clone(),
            provider_dispatched: false,
            plan: None,
            message: Some(launch_message(config, args, &binary, pid)),
            mcp_readiness: None,
            external_epf_wait: None,
            client_wait: None,
            debug: launch_debug(&launch, config, via),
        };
        let required_tools = required_mcp_tools(args);
        match client_mcp_readiness::wait_for_readiness(
            context,
            &url,
            required_tools,
            config.client_mcp_wait_ready_timeout_duration(),
        ) {
            Ok(readiness) => {
                result.mcp_readiness = Some(readiness);
                let _ = managed.detach();
                return Ok(result);
            }
            Err(not_ready) => {
                let unready = |readiness: &crate::domain::launch::McpReadinessResult| {
                    readiness
                        .message
                        .clone()
                        .unwrap_or_else(|| "MCP endpoint did not become ready".to_owned())
                };
                let (readiness, message, error) = match not_ready {
                    client_mcp_readiness::NotReady::Failed(readiness) => {
                        let message = unready(&readiness);
                        managed.terminate();
                        let error = AppError::Runtime(message.clone());
                        (readiness, message, error)
                    }
                    // Клиент уже запущен: отмена снимает его и называется отменой его работы.
                    client_mcp_readiness::NotReady::Cancelled(readiness) => {
                        let message = unready(&readiness);
                        let error = AppError::from(managed.cancel()).with_context(message.clone());
                        (readiness, message, error)
                    }
                };
                result.ok = false;
                result.message = Some(format!(
                    "Launched {} via {} (pid {}) but {message}; process terminated",
                    mode_label(args.target),
                    binary.display(),
                    pid
                ));
                result.mcp_readiness = Some(readiness);
                return Err(UseCaseFailure::with_payload(error, result));
            }
        }
    }

    let spawned = runner
        .spawn(&process_request, context.work())
        .map_err(|error| UseCaseFailure::without_payload(AppError::from(error)))?;

    Ok(LaunchResult {
        ok: true,
        mode,
        pid: Some(spawned.pid),
        via,
        binary: spawned.binary.clone(),
        platform_resolution,
        url: reported_url.clone(),
        provider_dispatched: false,
        plan: None,
        message: Some(launch_message(config, args, &spawned.binary, spawned.pid)),
        mcp_readiness: None,
        external_epf_wait: None,
        client_wait: None,
        debug: launch_debug(&launch, config, via),
    })
}

/// Reject opaque native overrides in the opt-in mode. Error messages name only their source.
fn validate_interactive_login(
    address: &ClientAddress,
    connection: &V8Connection,
    configured: &[String],
    supplied: &[String],
) -> Result<(), AppError> {
    let invalid_address = match address.web_url() {
        Some(url) => has_url_userinfo(url),
        None => match connection.infobase_args().as_slice() {
            [key, value] => match key.to_ascii_lowercase().as_str() {
                "/f" | "-f" => false,
                "/s" | "-s" => has_url_userinfo(value.split('\\').next().unwrap_or(value)),
                "/ws" | "-ws" => has_url_userinfo(value),
                "/ibconnectionstring" | "-ibconnectionstring" => {
                    connection_masked_key(value).is_some()
                        || declared_parameters(value).is_none_or(|fields| {
                            fields
                                .iter()
                                .any(|(key, _)| key.eq_ignore_ascii_case("AccessToken"))
                        })
                }
                _ => true,
            },
            _ => true,
        },
    };
    if invalid_address {
        return Err(AppError::Validation(
            "--interactive-login requires a selected infobase address without inline credentials or extra startup switches".to_owned(),
        ));
    }
    for (source, keys) in [
        ("tools.enterprise.additional-launch-keys", configured),
        ("--raw-key", supplied),
    ] {
        if keys
            .iter()
            .any(|argument| raw_overrides_interactive_login(argument))
        {
            return Err(AppError::Validation(format!(
                "--interactive-login cannot be combined with authentication, target, or platform overrides in {source}"
            )));
        }
    }
    Ok(())
}

fn raw_overrides_interactive_login(fragment: &str) -> bool {
    // The existing argument builder discards a leading reserved dialog switch outright.
    let dialog_switch_is_filtered = launch_key_alias_matches(fragment, "disablestartupdialogs");
    connection_masked_key(fragment).is_some()
        || split_arg_string(fragment).iter().any(|arg| {
            if !arg.starts_with(['/', '-']) {
                return false;
            }
            let key = arg.trim_start_matches(['/', '-']).to_ascii_lowercase();
            key.starts_with(['@', 'f'])
                || (key.starts_with('s') && !key.starts_with("slev"))
                || (!dialog_switch_is_filtered
                    && launch_key_alias_matches(arg, "disablestartupdialogs"))
                || [
                    "wa",
                    "ws",
                    "oida",
                    "emailauth",
                    "authoff",
                    "resetsavedauth",
                    "modifypassword",
                    "url",
                    "ibname",
                    "ibconnectionstring",
                    "appautocheck",
                    "apparch",
                ]
                .iter()
                .any(|prefix| key.starts_with(prefix))
        })
}

/// Окна при старте разрешены только интерактивному клиенту предприятия, которого раннер не
/// ждёт: человек ответит на окно лицензии или входа (#784). Ожидаемый клиент, клиент MCP и
/// Конфигуратор запускаются с `/DisableStartupDialogs`
/// (`INV.CLI.AN-INTERACTIVE-CLIENT-MAY-SHOW-STARTUP-DIALOGS`).
fn startup_dialogs(
    target: LaunchTargetRequest,
    client_wait: Option<&ClientWaitPlan>,
) -> StartupDialogs {
    match target {
        LaunchTargetRequest::Enterprise(
            EnterpriseLaunchTarget::ThinClient
            | EnterpriseLaunchTarget::ThickClient
            | EnterpriseLaunchTarget::OrdinaryApplication,
        ) if client_wait.is_none() => StartupDialogs::Shown,
        LaunchTargetRequest::Enterprise(
            EnterpriseLaunchTarget::ThinClient
            | EnterpriseLaunchTarget::ThickClient
            | EnterpriseLaunchTarget::OrdinaryApplication
            | EnterpriseLaunchTarget::ClientMcp { .. },
        )
        | LaunchTargetRequest::Designer
        | LaunchTargetRequest::Web => StartupDialogs::Suppressed,
    }
}

/// The client request: an awaited client mirrors its stderr and skips the startup
/// probe, a detached one is probed; the `/C` value always stays verbatim.
fn client_process_request(
    command: LaunchCommand,
    program: std::path::PathBuf,
    client_wait: Option<&ClientWaitPlan>,
) -> ProcessRequest {
    ProcessRequest {
        stderr_log_path: client_wait.map(|plan| plan.stderr_path.clone()),
        startup_probe: client_wait
            .map(|_| None)
            .unwrap_or(Some(LAUNCH_STARTUP_PROBE)),
        ..command.into_request(program)
    }
}

struct ClientWaitPlan {
    timeout_ms: u64,
    execute_path: Option<String>,
    output_path: String,
    stderr_path: std::path::PathBuf,
}

fn client_wait_plan(
    config: &AppConfig,
    args: &LaunchArgs,
    launch: &LaunchOptions,
) -> Result<Option<ClientWaitPlan>, AppError> {
    let Some(wait) = &launch.external_epf_wait else {
        return Ok(None);
    };
    if !matches!(
        args.target,
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ThinClient)
    ) {
        return Err(AppError::Validation(
            "--wait-for-exit is supported only for `launch thin`".to_owned(),
        ));
    }
    let execute = launch.execute.as_deref();
    if execute.is_none() && launch.c.is_none() {
        return Err(AppError::Validation(
            "--wait-for-exit requires an explicit --execute <external.epf> or --c=<value>"
                .to_owned(),
        ));
    }
    if execute.is_some_and(|path| !path.to_ascii_lowercase().ends_with(".epf")) {
        return Err(AppError::Validation(
            "--wait-for-exit requires --execute to name an external .epf file".to_owned(),
        ));
    }
    let output_path = launch
        .out
        .clone()
        .ok_or_else(|| AppError::Validation("--wait-for-exit requires --output".to_owned()))?;
    if launch
        .raw_args
        .iter()
        .chain(config.tools.enterprise.additional_launch_keys.iter())
        .any(|raw| is_wait_reserved_raw_key(raw))
    {
        return Err(AppError::Validation(
            "--wait-for-exit does not support raw /C, /Execute, or /Out launch keys".to_owned(),
        ));
    }
    Ok(Some(ClientWaitPlan {
        timeout_ms: wait.timeout_ms,
        execute_path: execute.map(|path| normalize_launch_payload_path(Path::new(path))),
        output_path,
        stderr_path: std::path::PathBuf::from(&wait.stderr_output),
    }))
}

fn is_wait_reserved_raw_key(raw: &str) -> bool {
    ["c", "execute", "out"]
        .iter()
        .any(|key| launch_key_alias_matches(raw, key))
}

fn client_mcp_readiness_url(
    config: &AppConfig,
    args: &LaunchArgs,
) -> Result<Option<String>, AppError> {
    let Some(client_mcp) = args.client_mcp.as_ref() else {
        return Ok(None);
    };
    if !client_mcp.wait_ready {
        return Ok(None);
    }
    let Some(port) = client_mcp.port.or(config.tools.client_mcp.port) else {
        return Err(AppError::Validation(
            "launch mcp --wait-ready requires --mcp-port or tools.client_mcp.port".to_owned(),
        ));
    };
    Ok(Some(client_mcp_readiness::endpoint_url(port)))
}

fn required_mcp_tools(args: &LaunchArgs) -> &'static [&'static str] {
    if is_client_mcp_va_launch(args) {
        client_mcp_readiness::VANESSA_MCP_TOOLS
    } else {
        &[]
    }
}

fn append_client_mcp_build_hint(message: &mut String, config: &AppConfig, args: &LaunchArgs) {
    if !is_client_mcp_launch(args) {
        return;
    }
    if let Some(hint) = tool_extension::client_mcp_build_hint(config) {
        message.push_str("; ");
        message.push_str(hint);
    }
}

fn preview_message(config: &AppConfig, args: &LaunchArgs, binary: &Path) -> String {
    let mut message = format!(
        "Previewed {} via {}; client process not dispatched",
        mode_label(args.target),
        binary.display()
    );
    append_client_mcp_build_hint(&mut message, config, args);
    message
}

fn launch_message(config: &AppConfig, args: &LaunchArgs, binary: &Path, pid: u32) -> String {
    let mut message = format!(
        "Launched {} via {} (pid {})",
        mode_label(args.target),
        binary.display(),
        pid
    );
    append_client_mcp_build_hint(&mut message, config, args);
    message
}

fn is_client_mcp_launch(args: &LaunchArgs) -> bool {
    matches!(
        args.target,
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ClientMcp { .. })
    )
}

fn effective_enterprise_launch_keys(
    config: &AppConfig,
    args: &LaunchArgs,
    launch: &LaunchOptions,
) -> Vec<String> {
    if is_client_mcp_va_launch(args) {
        return vanessa_enterprise_launch_keys(
            &config.tools.enterprise.additional_launch_keys,
            launch,
        );
    }
    config.tools.enterprise.additional_launch_keys.clone()
}

fn is_client_mcp_va_launch(args: &LaunchArgs) -> bool {
    args.client_mcp.as_ref().is_some_and(|client_mcp| {
        matches!(
            client_mcp.addon,
            Some(ClientMcpAddonRequest::VanessaAutomation)
        )
    })
}

fn mode_label(target: LaunchTargetRequest) -> &'static str {
    match target {
        LaunchTargetRequest::Designer => "конфигуратор",
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ThinClient) => "тонкий клиент",
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ThickClient) => "толстый клиент",
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::OrdinaryApplication) => {
            "обычное приложение"
        }
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ClientMcp { .. }) => {
            "клиентский MCP-сервер"
        }
        LaunchTargetRequest::Web => "веб-клиент",
    }
}

fn standalone_web_address(
    configured: Option<&str>,
    status: &crate::domain::standalone::StandaloneResult,
    debugging: bool,
) -> Result<String, AppError> {
    if debugging && (!status.ready || status.debug_url.is_none()) {
        return Err(AppError::environment(
            "the standalone web client is not ready for debugging: run `standalone start --debug` or `standalone restart --debug`",
        ));
    }
    configured
        .or_else(|| status.http.as_deref().filter(|_| status.http_ready))
        .map(str::to_owned)
        .ok_or_else(|| {
            AppError::environment(
                "the built-in web client is not ready: check `standalone status` and the ibsrv log",
            )
        })
}

/// Для встроенной публикации без явного адреса берём проверенный URL текущего сервера.
fn execute_web(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &LaunchArgs,
) -> UseCaseResult<LaunchResult> {
    let debugger = args.launch.debugger_url.as_ref();
    let managed_url = if debugger.is_some() {
        crate::use_cases::managed_stand::managed_publication_url(context, config)
            .map_err(UseCaseFailure::without_payload)?
    } else {
        None
    };
    let configured = client_address::web_address(config);
    let address = match managed_url {
        Some(url) => url,
        None if (debugger.is_some() || configured.is_err())
            && crate::use_cases::managed_stand::standalone_publishes_its_own_web_client(config) =>
        {
            let status = crate::use_cases::managed_stand::standalone_status(context, config)
                .map_err(|failure| UseCaseFailure::without_payload(failure.error))?;
            standalone_web_address(configured.ok(), &status, debugger.is_some())
                .map_err(UseCaseFailure::without_payload)?
        }
        None => configured
            .map_err(UseCaseFailure::without_payload)?
            .to_owned(),
    };
    let url = match debugger {
        Some(debugger) => crate::platform::browser::with_http_debug(&address, debugger)
            .map_err(UseCaseFailure::without_payload)?,
        None => address,
    };
    if args.client_mcp.is_some() || args.launch.external_epf_wait.is_some() {
        return Err(UseCaseFailure::without_payload(AppError::Validation(
            "launch web opens a browser and takes no client launch options".to_owned(),
        )));
    }
    // У `launch web` адрес один. Ключ, которому нечего выбирать, отвергается, а не
    // принимается молча: молчаливое согласие читалось бы как выбор.
    if args.via.is_some() {
        return Err(UseCaseFailure::without_payload(AppError::Validation(
            "--via selects the address for the thin client; launch web has only the client address"
                .to_owned(),
        )));
    }
    if let Some(cancel) = crate::use_cases::interruption::SafePointCancel::noticed(
        context,
        crate::use_cases::interruption::SafePoint::Command,
    ) {
        return Err(UseCaseFailure::without_payload(cancel.into_error()));
    }

    let (program, leading) = crate::platform::browser::opener();
    let mut plan_args = leading.clone();
    plan_args.push(url.to_owned());
    // Браузеру идёт настоящий адрес, в отчёт — замаскированный. Считаем один раз:
    // четыре независимых места маскировки разъехались бы.
    let reported_url = mask_url_userinfo(&url);
    if args.dry_run {
        let plan_args: Vec<String> = plan_args.iter().map(|arg| mask_url_userinfo(arg)).collect();
        log_live_stage(
            ProgressPhase::Preview,
            None,
            "launch: preview",
            "[Launch] preview only, browser not opened",
        );
        return Ok(LaunchResult {
            ok: true,
            mode: LaunchMode::Web,
            pid: None,
            via: LaunchVia::Web,
            binary: program.clone(),
            platform_resolution: None,
            url: Some(reported_url.clone()),
            provider_dispatched: false,
            plan: Some(LaunchPlan {
                program,
                args: plan_args,
            }),
            message: Some(format!(
                "Previewed веб-клиент at {reported_url}; browser not opened"
            )),
            mcp_readiness: None,
            external_epf_wait: None,
            client_wait: None,
            debug: launch_debug(&args.launch, config, LaunchVia::Web),
        });
    }

    log_live_stage(
        ProgressPhase::Launch,
        None,
        "launch: web",
        "[Launch] opening the published infobase",
    );
    let pid = crate::platform::browser::open_url(&program, &leading, &url, context.work())
        .map_err(|error| UseCaseFailure::without_payload(AppError::from(error)))?;
    Ok(LaunchResult {
        ok: true,
        mode: LaunchMode::Web,
        pid: Some(pid),
        via: LaunchVia::Web,
        binary: program,
        platform_resolution: None,
        url: Some(reported_url.clone()),
        provider_dispatched: false,
        plan: None,
        message: Some(format!("Opened веб-клиент at {reported_url} (pid {pid})")),
        mcp_readiness: None,
        external_epf_wait: None,
        client_wait: None,
        debug: launch_debug(&args.launch, config, LaunchVia::Web),
    })
}

/// `--debug` ставит `/DEBUG` и `/DEBUGGERURL` сам: такие ключи в `--raw-key` или в
/// `tools.enterprise.additional-launch-keys` дали бы клиенту второй сервер отладки.
pub(super) fn refuse_a_second_debugger(
    config: &AppConfig,
    launch: &LaunchOptions,
) -> Result<(), AppError> {
    if launch.debugger_url.is_none() {
        return Ok(());
    }
    let configured = &config.tools.enterprise.additional_launch_keys;
    let names_a_debugger = |key: &String| {
        ["debug", "debuggerurl"]
            .iter()
            .any(|name| crate::domain::runner::launch_key_alias_matches(key, name))
    };
    if launch.raw_args.iter().any(names_a_debugger) {
        return Err(AppError::Validation(
            "--debug sets /DEBUG and /DEBUGGERURL itself: remove them from --raw-key".to_owned(),
        ));
    }
    if configured.iter().any(names_a_debugger) {
        return Err(AppError::Validation(
            "--debug sets /DEBUG and /DEBUGGERURL itself: tools.enterprise.additional-launch-keys already names a debugger".to_owned(),
        ));
    }
    Ok(())
}

/// Отладка в ответе — тот адрес, что получил клиент.
fn launch_debug(
    launch: &LaunchOptions,
    config: &AppConfig,
    via: LaunchVia,
) -> Option<Box<crate::domain::launch::LaunchDebug>> {
    let url = launch.debugger_url.clone()?;
    let infobase_alias = config
        .infobase
        .cluster
        .as_ref()
        .filter(|cluster| cluster.managed.is_some() && via == LaunchVia::Connection)
        .and_then(|_| config.v8_connection().cluster_address())
        .map(|(_, reference)| reference);
    Some(Box::new(crate::domain::launch::LaunchDebug {
        url,
        infobase_alias,
    }))
}

fn client_mcp_launch_shape(mode: ClientMcpMode) -> (LaunchMode, UtilityType, LaunchClientMode) {
    match mode {
        ClientMcpMode::Thin => (LaunchMode::Mcp, UtilityType::V8C, LaunchClientMode::Thin),
        ClientMcpMode::Thick => (LaunchMode::Mcp, UtilityType::V8, LaunchClientMode::Thick),
        ClientMcpMode::Ordinary => (LaunchMode::Mcp, UtilityType::V8, LaunchClientMode::Ordinary),
    }
}

fn effective_launch_options(
    config: &AppConfig,
    args: &LaunchArgs,
) -> Result<LaunchOptions, AppError> {
    let is_client_mcp = matches!(
        args.target,
        LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ClientMcp { .. })
    );
    let Some(client_mcp) = args.client_mcp.as_ref() else {
        return if is_client_mcp {
            Err(AppError::Validation(
                "launch mcp requires client_mcp options".to_owned(),
            ))
        } else {
            Ok(args.launch.clone())
        };
    };
    if !is_client_mcp {
        return Err(AppError::Validation(
            "client_mcp options are supported only for launch mcp".to_owned(),
        ));
    }

    let mut launch = args.launch.clone();
    let mut payload = build_client_mcp_payload(client_mcp, config.tools.client_mcp.port);
    if matches!(
        client_mcp.addon,
        Some(ClientMcpAddonRequest::VanessaAutomation)
    ) {
        let va_launch = crate::use_cases::vanessa::prepare_client_mcp_launch(config)?;
        crate::use_cases::vanessa::apply_client_mcp_launch(&mut launch, &mut payload, &va_launch);
    }
    launch.c = Some(payload);
    Ok(launch)
}

fn build_client_mcp_payload(
    options: &ClientMcpOptionsRequest,
    configured_port: Option<u16>,
) -> String {
    let mut payload = match options.config_path.as_deref() {
        Some(path) => format!("runMcp={}", normalize_launch_payload_path(Path::new(path))),
        None => "runMcp".to_owned(),
    };
    if let Some(port) = options.port.or(configured_port) {
        payload.push_str(&format!(";mcpPort={port}"));
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::{client_process_request, execute, startup_dialogs, ClientWaitPlan};
    use crate::config::model::{
        AppConfig, EnterpriseToolConfig, PlatformToolConfig, SourceFormat, SourceSetConfig,
        SourceSetPurpose, TestsConfig, ToolExtensionArtifactConfig, ToolExtensionConfig,
        ToolExtensionInput, ToolsConfig,
    };
    use crate::platform::enterprise::StartupDialogs;
    use crate::platform::locator::{ResolutionSource, UtilityLocation, UtilityType};
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use crate::use_cases::platforms::platform_resolution;
    use crate::use_cases::request::{
        ClientMcpMode, ClientMcpOptionsRequest, LaunchRequest, LaunchTargetRequest,
    };
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};
    use tempfile::tempdir;

    #[test]
    fn epf_wait_failure_is_distinct_from_cancellation() {
        use super::{epf_wait_error, AppError, EpfWaitStatus};
        use crate::support::error::CancelledAt;

        let error = crate::platform::process::ProcessError::InterruptedEndUnconfirmed {
            cmd: "client".into(),
            source: std::io::Error::other("wait"),
        };
        let (status, diagnostic) = epf_wait_error(&AppError::from(error));
        assert_eq!(serde_json::to_value(status).unwrap(), "wait_failed");
        let diagnostic = diagnostic.unwrap();
        assert_eq!(diagnostic.source, "process");
        assert_eq!(diagnostic.event, "wait_failed");

        let (status, diagnostic) = epf_wait_error(&AppError::Cancelled {
            message: "cancel".into(),
            at: CancelledAt::Work,
        });
        assert_eq!(status, EpfWaitStatus::Cancelled);
        assert!(diagnostic.is_none());
    }

    /// Both a detached and an awaited client keep the `/C` value verbatim.
    #[test]
    fn client_requests_keep_the_verbatim_launch_parameter() {
        let command = crate::platform::enterprise::LaunchCommand {
            args: vec!["ENTERPRISE".to_owned(), "/C".to_owned(), "\"v\"".to_owned()],
            verbatim_args: vec![2],
        };
        let wait = ClientWaitPlan {
            timeout_ms: 1,
            execute_path: None,
            output_path: String::new(),
            stderr_path: PathBuf::from("client.stderr"),
        };

        let detached = client_process_request(command.clone(), PathBuf::from("1cv8c"), None);
        assert_eq!(detached.windows_verbatim_args, vec![2]);
        assert!(detached.startup_probe.is_some());
        assert_eq!(detached.stderr_log_path, None);

        let awaited = client_process_request(command, PathBuf::from("1cv8c"), Some(&wait));
        assert_eq!(awaited.windows_verbatim_args, vec![2]);
        assert_eq!(awaited.startup_probe, None);
        assert_eq!(
            awaited.stderr_log_path,
            Some(PathBuf::from("client.stderr"))
        );
    }

    #[test]
    fn application_parameter_nul_is_refused_before_platform_lookup() {
        let dir = tempdir().expect("tempdir");
        let config = sample_config(dir.path(), dir.path(), &dir.path().join("missing-platform"));
        let result = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::Enterprise(
                    crate::use_cases::request::EnterpriseLaunchTarget::ThinClient,
                ),
                launch: crate::domain::runner::LaunchOptions {
                    c: Some("bad\0value".into()),
                    ..Default::default()
                },
                client_mcp: None,
                dry_run: false,
            },
        )
        .expect_err("NUL must fail before locating or dispatching the platform");
        assert!(result.error.to_string().contains("must not contain NUL"));
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;

        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod");
    }

    #[cfg(unix)]
    fn write_script(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create dirs");
        }
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("write script");
        make_executable(path);
    }

    #[cfg(unix)]
    fn write_logging_script(path: &Path, args_log: &Path) {
        let staged_log = args_log.with_extension("tmp");
        write_script(
            path,
            &format!(
                "printf '%s\n' \"$@\" > '{}'\nmv '{}' '{}'\nsleep 1",
                staged_log.display(),
                staged_log.display(),
                args_log.display()
            ),
        );
    }

    fn read_args_log(path: &Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(args) = fs::read_to_string(path) {
                if !args.is_empty() {
                    return args;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for args log '{}'", path.display())
    }

    #[test]
    fn launch_resolution_serializes_all_sources_and_unknown_version_as_null() {
        for (source, expected_source) in [
            (ResolutionSource::Explicit, "explicit"),
            (ResolutionSource::DefaultRoot, "default-root"),
            (ResolutionSource::Path, "path"),
        ] {
            let resolution = platform_resolution(&UtilityLocation {
                utility: UtilityType::V8,
                path: PathBuf::from("/opt/1cv8/bin/1cv8"),
                version: None,
                source,
                installation_root: PathBuf::from("/opt/1cv8"),
                chosen_by: crate::domain::platforms::PlatformChoice::Newest,
            });
            let json = serde_json::to_value(resolution).expect("resolution JSON");

            assert_eq!(json["source"], expected_source);
            assert!(json["version"].is_null());
        }
    }

    fn sample_config(base_path: &Path, work_path: &Path, platform_path: &Path) -> AppConfig {
        AppConfig {
            local_path: base_path.join(".local"),
            base_path: base_path.to_path_buf(),
            work_path: work_path.to_path_buf(),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: PathBuf::from("."),
            }],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: Some(platform_path.to_path_buf()),
                    strict: false,
                    version: None,
                },
                enterprise: EnterpriseToolConfig::default(),
                edt_cli: Default::default(),
                ..Default::default()
            },
            tests: TestsConfig::default(),
        }
    }

    #[test]
    fn standalone_web_launch_uses_the_probed_address_without_requiring_debug() {
        let mut status: crate::domain::standalone::StandaloneResult =
            serde_json::from_value(serde_json::json!({
                "ok": true, "infobase": "origin", "state": "started_by_this_copy",
                "action": "reported", "ready": true, "duration_ms": 0,
                "http": "http://127.0.0.1:24302/"
            }))
            .unwrap();
        let external = "https://example.org/demo";
        assert!(super::standalone_web_address(None, &status, false).is_err());
        assert_eq!(
            super::standalone_web_address(Some(external), &status, false).unwrap(),
            external
        );
        status.http_ready = true;
        assert_eq!(
            super::standalone_web_address(None, &status, false).unwrap(),
            "http://127.0.0.1:24302/"
        );
        assert!(super::standalone_web_address(None, &status, true).is_err());
        status.debug_url = Some("http://127.0.0.1:24319".to_owned());
        assert_eq!(
            super::standalone_web_address(Some(external), &status, true).unwrap(),
            external
        );
    }

    #[test]
    fn direct_managed_cluster_debug_reports_the_registered_ref() {
        use crate::domain::launch::{DebuggerUrl, LaunchVia};
        use crate::domain::runner::LaunchOptions;

        let path = std::path::Path::new(".");
        let mut config = sample_config(path, path, path);
        config.infobase_name = Some("origin".to_owned());
        config.infobase.connection = "Srvr=127.0.0.1:24141;Ref=registered-demo".to_owned();
        config.infobase.cluster =
            Some(serde_yaml::from_str("managed: {name: registered-demo}").unwrap());
        let launch = LaunchOptions {
            debugger_url: DebuggerUrl::parse("http://127.0.0.1:24150"),
            ..Default::default()
        };
        let reply = super::launch_debug(&launch, &config, LaunchVia::Connection).unwrap();
        assert_eq!(reply.infobase_alias.as_deref(), Some("registered-demo"));
        let via_web = super::launch_debug(&launch, &config, LaunchVia::Web).unwrap();
        assert_eq!(via_web.infobase_alias, None);
        config.infobase.cluster = None;
        let external = super::launch_debug(&launch, &config, LaunchVia::Connection).unwrap();
        assert_eq!(external.infobase_alias, None);
    }

    #[cfg(unix)]
    #[test]
    fn thin_launch_app_appends_enterprise_additional_keys() {
        let dir = tempdir().expect("tempdir");
        let args_log = dir.path().join("thin.args.log");
        let platform_dir = dir.path().join("platform");
        write_logging_script(&platform_dir.join("bin").join("1cv8c"), &args_log);

        let mut config = sample_config(dir.path(), dir.path(), &platform_dir);
        config.tools.enterprise.additional_launch_keys = vec!["/TESTMANAGER".to_owned()];

        let result = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::thin_client(),
                launch: Default::default(),
                client_mcp: None,
                dry_run: false,
            },
        )
        .expect("launch succeeds");

        assert!(result.ok);
        let args = read_args_log(&args_log);
        assert!(args.contains("ENTERPRISE"));
        assert!(args.contains("/TESTMANAGER"));
    }

    #[cfg(unix)]
    #[test]
    fn dry_run_launch_plans_the_client_without_spawning_it() {
        let dir = tempdir().expect("tempdir");
        let args_log = dir.path().join("preview.args.log");
        let platform_dir = dir.path().join("platform");
        write_logging_script(&platform_dir.join("bin").join("1cv8c"), &args_log);

        let mut config = sample_config(dir.path(), dir.path(), &platform_dir);
        config.tools.enterprise.additional_launch_keys = vec!["/TESTMANAGER".to_owned()];

        let result = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::thin_client(),
                launch: Default::default(),
                client_mcp: None,
                dry_run: true,
            },
        )
        .expect("preview succeeds");

        assert!(result.ok);
        assert!(!result.provider_dispatched);
        assert!(result.pid.is_none());
        let plan = result.plan.expect("preview plan");
        assert!(
            plan.program.ends_with("platform/bin/1cv8c"),
            "{:?}",
            plan.program
        );
        assert!(plan.args.contains(&"ENTERPRISE".to_owned()));
        assert!(plan.args.contains(&"/TESTMANAGER".to_owned()));
        assert!(
            !args_log.exists(),
            "preview must not dispatch the client process"
        );
    }

    #[cfg(unix)]
    #[test]
    fn dry_run_launch_plan_masks_the_infobase_password() {
        let dir = tempdir().expect("tempdir");
        let platform_dir = dir.path().join("platform");
        write_script(&platform_dir.join("bin").join("1cv8c"), "sleep 1");

        let mut config = sample_config(dir.path(), dir.path(), &platform_dir);
        config.infobase.user = Some("Администратор".to_owned());
        config.infobase.password = Some("s3cret".to_owned());

        let result = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::thin_client(),
                launch: Default::default(),
                client_mcp: None,
                dry_run: true,
            },
        )
        .expect("preview succeeds");

        let plan = result.plan.expect("preview plan");
        let rendered = plan.args.join(" ");
        assert!(
            !rendered.contains("s3cret"),
            "password leaked into the preview: {rendered}"
        );
        assert!(rendered.contains("/N Администратор"));
        assert!(rendered.contains("/P ***"));
    }

    #[cfg(unix)]
    #[test]
    fn dry_run_launch_refuses_options_that_observe_a_running_client() {
        let dir = tempdir().expect("tempdir");
        let platform_dir = dir.path().join("platform");
        write_script(&platform_dir.join("bin").join("1cv8c"), "sleep 1");

        let mut config = sample_config(dir.path(), dir.path(), &platform_dir);
        config.tools.client_mcp.port = Some(9874);

        let error = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::client_mcp_with_mode(ClientMcpMode::Thin),
                launch: Default::default(),
                client_mcp: Some(ClientMcpOptionsRequest {
                    wait_ready: true,
                    ..ClientMcpOptionsRequest::default()
                }),
                dry_run: true,
            },
        )
        .expect_err("preview cannot wait for a client it never starts");

        assert!(error
            .error
            .to_string()
            .contains("--wait-ready cannot be combined with launch --dry-run"));
    }

    #[cfg(unix)]
    #[test]
    fn designer_launch_app_does_not_append_enterprise_additional_keys() {
        let dir = tempdir().expect("tempdir");
        let args_log = dir.path().join("designer.args.log");
        let platform_dir = dir.path().join("platform");
        write_logging_script(&platform_dir.join("bin").join("1cv8"), &args_log);

        let mut config = sample_config(dir.path(), dir.path(), &platform_dir);
        config.tools.enterprise.additional_launch_keys = vec!["/TESTMANAGER".to_owned()];

        let result = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::designer(),
                launch: Default::default(),
                client_mcp: None,
                dry_run: false,
            },
        )
        .expect("launch succeeds");

        assert!(result.ok);
        let args = read_args_log(&args_log);
        assert!(args.contains("DESIGNER"));
        assert!(args.contains("/DisableStartupDialogs"));
        assert!(!args.contains("/TESTMANAGER"));
    }

    /// Окна при старте получает только интерактивный клиент предприятия без ожидания (#784):
    /// Конфигуратор, клиент MCP и ожидаемый клиент остаются с `/DisableStartupDialogs`.
    #[test]
    fn only_an_interactive_enterprise_client_may_show_startup_dialogs() {
        let wait = ClientWaitPlan {
            timeout_ms: 1,
            execute_path: None,
            output_path: String::new(),
            stderr_path: std::path::PathBuf::new(),
        };
        for target in [
            LaunchTargetRequest::thin_client(),
            LaunchTargetRequest::thick_client(),
            LaunchTargetRequest::ordinary_application(),
        ] {
            assert_eq!(
                startup_dialogs(target, None),
                StartupDialogs::Shown,
                "{target:?}"
            );
            assert_eq!(
                startup_dialogs(target, Some(&wait)),
                StartupDialogs::Suppressed,
                "{target:?} awaited"
            );
        }
        assert_eq!(
            startup_dialogs(LaunchTargetRequest::designer(), None),
            StartupDialogs::Suppressed
        );
        assert_eq!(
            startup_dialogs(LaunchTargetRequest::client_mcp(), None),
            StartupDialogs::Suppressed
        );
    }

    #[cfg(unix)]
    #[test]
    fn ordinary_launch_app_uses_enterprise_binary_and_ordinary_mode_key() {
        let dir = tempdir().expect("tempdir");
        let args_log = dir.path().join("ordinary.args.log");
        let platform_dir = dir.path().join("platform");
        write_logging_script(&platform_dir.join("bin").join("1cv8"), &args_log);

        let config = sample_config(dir.path(), dir.path(), &platform_dir);

        let result = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::ordinary_application(),
                launch: Default::default(),
                client_mcp: None,
                dry_run: false,
            },
        )
        .expect("launch succeeds");

        assert!(result.ok);
        let args = read_args_log(&args_log);
        assert!(args.contains("ENTERPRISE"));
        assert!(args.contains("/RunModeOrdinaryApplication"));
        assert!(!args.contains("/DisableStartupDialogs"));
    }

    #[cfg(unix)]
    #[test]
    fn client_mcp_launch_does_not_prepare_configured_tool_extension() {
        let dir = tempdir().expect("tempdir");
        let args_log = dir.path().join("mcp.args.log");
        let platform_dir = dir.path().join("platform");
        write_logging_script(&platform_dir.join("bin").join("1cv8c"), &args_log);

        let mut config = sample_config(dir.path(), dir.path(), &platform_dir);
        config.tools.client_mcp.port = Some(9874);
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig {
                path: dir.path().join("client_mcp.cfe"),
            }),
        });

        let result = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::client_mcp_with_mode(ClientMcpMode::Thin),
                launch: Default::default(),
                client_mcp: Some(ClientMcpOptionsRequest::default()),
                dry_run: false,
            },
        )
        .expect("launch succeeds");

        assert!(result.ok);
        assert!(result
            .message
            .as_deref()
            .expect("message")
            .contains("v8-runner build"));
        let args = read_args_log(&args_log);
        assert!(args.contains("ENTERPRISE"));
        assert!(args.contains(&format!(
            "/C\n{}",
            crate::platform::enterprise::encode_launch_parameter("runMcp;mcpPort=9874")
        )));
        assert!(!args.contains("/LoadCfg"));
        assert!(!args.contains("-Extension"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_inconsistent_client_mcp_request_state_before_locating_platform() {
        let dir = tempdir().expect("tempdir");
        let platform_dir = dir.path().join("missing-platform");
        let config = sample_config(dir.path(), dir.path(), &platform_dir);

        let missing_options = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::client_mcp_with_mode(ClientMcpMode::Thin),
                launch: Default::default(),
                client_mcp: None,
                dry_run: false,
            },
        )
        .expect_err("client_mcp options are required");
        assert!(
            missing_options
                .error
                .to_string()
                .contains("launch mcp requires client_mcp options"),
            "{missing_options:?}"
        );

        let unexpected_options = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::thin_client(),
                launch: Default::default(),
                client_mcp: Some(ClientMcpOptionsRequest::default()),
                dry_run: false,
            },
        )
        .expect_err("client_mcp options are rejected for non-mcp launch");
        assert!(
            unexpected_options
                .error
                .to_string()
                .contains("client_mcp options are supported only for launch mcp"),
            "{unexpected_options:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn wait_ready_requires_effective_client_mcp_port_before_locating_platform() {
        let dir = tempdir().expect("tempdir");
        let platform_dir = dir.path().join("missing-platform");
        let config = sample_config(dir.path(), dir.path(), &platform_dir);

        let error = execute(
            &ExecutionContext::cli(CommandName::Launch),
            &config,
            &LaunchRequest {
                interactive_login: false,
                via: None,
                target: LaunchTargetRequest::client_mcp_with_mode(ClientMcpMode::Thin),
                launch: Default::default(),
                client_mcp: Some(ClientMcpOptionsRequest {
                    wait_ready: true,
                    ..ClientMcpOptionsRequest::default()
                }),
                dry_run: false,
            },
        )
        .expect_err("wait-ready without port should fail before platform lookup");

        assert!(
            error
                .error
                .to_string()
                .contains("launch mcp --wait-ready requires --mcp-port or tools.client_mcp.port"),
            "{error:?}"
        );
    }
}
