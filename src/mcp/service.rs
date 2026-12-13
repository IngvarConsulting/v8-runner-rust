use serde::Serialize;
use serde_json::{json, Value};
use std::time::Instant;

use crate::command_envelope::{test_envelope, Envelope, EnvelopeError};
use crate::config::model::AppConfig;
use crate::domain::launch::LaunchVia;
use crate::domain::runner::{
    ExecutionPolicy, LaunchClientModeRequest, LaunchOptions, RunnerKind, RunnerOutputFormat,
    RunnerProfile, ScenarioExecutionRequest,
};
use crate::domain::syntax::SyntaxCheckResult;
use crate::mcp::context::McpCallContext;
use crate::mcp::error::{
    McpBusinessError, McpBusinessErrorKind, McpBusinessFailure, McpInternalError, McpServiceError,
    McpServiceResult,
};
use crate::mcp::port::{DefaultMcpUseCasePort, McpUseCasePort};
use crate::mcp::request::{
    McpBuildProjectRequest, McpCheckSyntaxDesignerConfigRequest,
    McpCheckSyntaxDesignerModulesRequest, McpCheckSyntaxEdtRequest, McpDumpConfigRequest,
    McpLaunchAppRequest, McpRunAllTestsRequest, McpRunModuleTestsRequest,
};
use crate::support::adapter_input::{
    normalize_edt_projects, normalize_extension_scope, normalize_optional_string,
    normalize_required_string, parse_launch_target, parse_optional_dump_mode, LaunchModeAliases,
    RawValueError, RawValueProblem,
};
use crate::support::path::is_safe_path_segment;
use crate::use_cases::context::{CommandName, ExecutionContext, ExecutionTransport};
use crate::use_cases::request::{
    effective_test_timeouts, BuildRequest, ClientMcpAddonRequest, ClientMcpMode,
    ClientMcpOptionsRequest, DesignerClientScope, DesignerClientScopes, DesignerConfigCheck,
    DesignerConfigChecks, DesignerConfigSyntaxRequest, DumpModeRequest, DumpRequest, ForceWayOut,
    LaunchRequest, PushMode, SyntaxRequest, SyntaxTargetRequest, TestBuildPolicy, TestRequest,
    TestScopeRequest,
};
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind, UseCaseFailure, UseCaseResult};
use crate::use_cases::transport::BoundaryNote;

type McpCommandEnvelope = Envelope<Value>;

/// MCP-facing service layer over transport-neutral use cases.
#[derive(Debug)]
pub struct McpService<'a, P = DefaultMcpUseCasePort> {
    config: &'a AppConfig,
    port: P,
}

impl<'a, P> McpService<'a, P>
where
    P: McpUseCasePort,
{
    /// Creates an MCP service with a custom use-case port.
    pub const fn with_port(config: &'a AppConfig, port: P) -> Self {
        Self { config, port }
    }

    /// Executes the `build_project` MCP tool.
    pub fn build_project(
        &self,
        call_context: McpCallContext,
        request: &McpBuildProjectRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Build)
            .map_err(McpServiceError::Internal)?;
        let use_case_request = BuildRequest {
            // The MCP surface exposes no preview input, as for `infobase --dry-run`.
            dry_run: false,
            // `push --force` — ключ командной строки: отказы MCP называют его командой, а
            // `full_rebuild` проходит проверки памяти и поколения, как `push --full`.
            load: if request.full_rebuild.unwrap_or(false) {
                PushMode::Full
            } else {
                PushMode::Changes
            },
            source_set: request.source_set.clone(),
            // `push --no-apply` — ключ только командной строки: `build_project` применяет
            // всегда (`INV.CLI.APPLY-IS-A-SEPARATE-STEP`).
            apply: crate::use_cases::request::ApplyPolicy::Apply,
        };

        let answer = self
            .port
            .build_project(&context, self.config, &use_case_request);
        with_boundary_warnings(
            answer.notes,
            match answer.outcome {
                Ok(result) => ok_envelope(CommandName::Build, result.duration_ms, result)
                    .map_err(McpServiceError::Internal),
                Err(failure) => Err(map_use_case_failure_envelope(
                    failure,
                    |result| err_envelope(CommandName::Build, result.duration_ms, result),
                    |error| fallback_error_envelope(CommandName::Build, "build_project", error),
                )),
            },
        )
    }

    /// Executes the `run_all_tests` MCP tool.
    pub fn run_all_tests(
        &self,
        call_context: McpCallContext,
        request: &McpRunAllTestsRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Test)
            .map_err(McpServiceError::Internal)?;
        let (effective_config, use_case_request) = map_run_all_tests_request(self.config, request)?;

        let answer = self
            .port
            .run_tests(&context, &effective_config, &use_case_request);
        with_boundary_warnings(
            answer.notes,
            match answer.outcome {
                Ok(result) => {
                    mcp_value_envelope(test_envelope(&result)).map_err(McpServiceError::Internal)
                }
                Err(failure) => Err(map_use_case_failure_envelope(
                    failure,
                    |result| mcp_value_envelope(test_envelope(&result)),
                    |error| fallback_error_envelope(CommandName::Test, "run_all_tests", error),
                )),
            },
        )
    }

    /// Executes the `run_module_tests` MCP tool.
    pub fn run_module_tests(
        &self,
        call_context: McpCallContext,
        request: &McpRunModuleTestsRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Test)
            .map_err(McpServiceError::Internal)?;
        let module_name =
            normalize_required_string(&request.module_name, "module_name").map_err(|error| {
                let message = error.message().to_owned();
                let business_error = McpBusinessError::from_use_case(&UseCaseError::from(error));
                McpServiceError::Business(McpBusinessFailure::new(
                    business_error.clone(),
                    adapter_error_envelope(
                        CommandName::Test,
                        McpRefusalData::new("run_module_tests", &message).with_field("module_name"),
                        business_error,
                    ),
                ))
            })?;
        let use_case_request = TestRequest {
            execution: TestRequest::default_execution(),
            full: request.full.unwrap_or(false),
            build_policy: TestBuildPolicy::BuildFirst,
            source_set: None,
            scope: TestScopeRequest::Module { name: module_name },
        };

        let answer = self
            .port
            .run_tests(&context, self.config, &use_case_request);
        with_boundary_warnings(
            answer.notes,
            match answer.outcome {
                Ok(result) => {
                    mcp_value_envelope(test_envelope(&result)).map_err(McpServiceError::Internal)
                }
                Err(failure) => Err(map_use_case_failure_envelope(
                    failure,
                    |result| mcp_value_envelope(test_envelope(&result)),
                    |error| fallback_error_envelope(CommandName::Test, "run_module_tests", error),
                )),
            },
        )
    }

    /// Executes the `dump_config` MCP tool.
    pub fn dump_config(
        &self,
        call_context: McpCallContext,
        request: &McpDumpConfigRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Dump)
            .map_err(McpServiceError::Internal)?;
        let use_case_request = DumpRequest {
            // The MCP surface exposes no preview input, as for `infobase --dry-run`.
            dry_run: false,
            mode: parse_optional_dump_mode(request.mode.as_deref(), DumpModeRequest::Incremental)
                .map_err(|error| {
                let message = error.message().to_owned();
                let business_error = raw_value_business_error(&error);
                let mode = request
                    .mode
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("FULL")
                    .to_owned();
                let data_message = request.mode.as_deref().map_or_else(
                    || "dump mode is invalid".to_owned(),
                    |value| format!("unsupported dump mode: {value}"),
                );
                McpServiceError::Business(McpBusinessFailure::new(
                    business_error.clone(),
                    adapter_error_envelope(
                        CommandName::Dump,
                        McpRefusalData::new("dump_config", &data_message)
                            .with_field("mode")
                            .with_mode(mode)
                            .with_errors(vec![message]),
                        business_error,
                    ),
                ))
            })?,
            source_set: None,
            extension: normalize_optional_string(request.extension.as_deref()),
            objects: request.objects.clone(),
            // У MCP согласия взять неоткуда: инструмент работает без человека
            // у экрана, а уничтожение незафиксированной работы требует его решения.
            discard_uncommitted: false,
            // У той же цели в командной строке есть `pull <SET> --force`: отказ назовёт его
            // с глобальными ключами, с которыми запущен сервер.
            force_way_out: ForceWayOut::PullForce,
        };

        let answer = self
            .port
            .dump_config(&context, self.config, &use_case_request);
        with_boundary_warnings(
            answer.notes,
            match answer.outcome {
                Ok(result) => ok_envelope(CommandName::Dump, result.duration_ms, result)
                    .map_err(McpServiceError::Internal),
                Err(failure) => Err(map_use_case_failure_envelope(
                    failure,
                    |result| err_envelope(CommandName::Dump, result.duration_ms, result),
                    |error| {
                        let mut envelope =
                            fallback_error_envelope(CommandName::Dump, "dump_config", error)?;
                        envelope.data["requested_mode"] =
                            json!(render_dump_mode(use_case_request.mode));
                        Ok(envelope)
                    },
                )),
            },
        )
    }

    /// Executes the `launch_app` MCP tool.
    pub fn launch_app(
        &self,
        call_context: McpCallContext,
        request: &McpLaunchAppRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Launch)
            .map_err(McpServiceError::Internal)?;
        let use_case_request = map_launch_app_request(request)?;
        let started = Instant::now();

        let answer = self
            .port
            .launch_app(&context, self.config, &use_case_request);
        with_boundary_warnings(
            answer.notes,
            match answer.outcome {
                Ok(result) => ok_envelope(
                    CommandName::Launch,
                    started.elapsed().as_millis() as u64,
                    result,
                )
                .map_err(McpServiceError::Internal),
                Err(failure) => Err(map_use_case_failure_envelope(
                    failure,
                    |result| {
                        err_envelope(
                            CommandName::Launch,
                            started.elapsed().as_millis() as u64,
                            result,
                        )
                    },
                    |error| fallback_error_envelope(CommandName::Launch, "launch_app", error),
                )),
            },
        )
    }

    /// Executes the `check_syntax_edt` MCP tool.
    pub fn check_syntax_edt(
        &self,
        call_context: McpCallContext,
        request: &McpCheckSyntaxEdtRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Syntax)
            .map_err(McpServiceError::Internal)?;
        let use_case_request = normalize_check_syntax_edt_request(request);

        let answer = self
            .port
            .check_syntax(&context, self.config, &use_case_request);
        with_boundary_warnings(answer.notes, map_syntax_use_case_result(answer.outcome))
    }

    /// Executes the `check_syntax_designer_config` MCP tool.
    pub fn check_syntax_designer_config(
        &self,
        call_context: McpCallContext,
        request: &McpCheckSyntaxDesignerConfigRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Syntax)
            .map_err(McpServiceError::Internal)?;
        let use_case_request = SyntaxRequest {
            target: SyntaxTargetRequest::DesignerConfig(
                map_designer_config_request(request).map_err(|error| {
                    invalid_syntax_request(error, "check_syntax_designer_config")
                })?,
            ),
            // Превью сервер не предлагает: ключа нет в опубликованной поверхности.
            dry_run: false,
        };

        let answer = self
            .port
            .check_syntax(&context, self.config, &use_case_request);
        with_boundary_warnings(
            answer.notes,
            match answer.outcome {
                Ok(result) => ok_envelope(CommandName::Syntax, result.duration_ms, result)
                    .map_err(McpServiceError::Internal),
                Err(failure) => Err(map_use_case_failure_envelope(
                    failure,
                    |result| err_envelope(CommandName::Syntax, result.duration_ms, result),
                    |error| {
                        fallback_error_envelope(
                            CommandName::Syntax,
                            "check_syntax_designer_config",
                            error,
                        )
                    },
                )),
            },
        )
    }

    /// Executes the `check_syntax_designer_modules` MCP tool.
    pub fn check_syntax_designer_modules(
        &self,
        call_context: McpCallContext,
        request: &McpCheckSyntaxDesignerModulesRequest,
    ) -> McpServiceResult<McpCommandEnvelope> {
        let context = execution_context(call_context, CommandName::Syntax)
            .map_err(McpServiceError::Internal)?;
        let use_case_request = SyntaxRequest {
            target: SyntaxTargetRequest::DesignerConfig(
                map_designer_modules_request(request).map_err(|error| {
                    invalid_syntax_request(error, "check_syntax_designer_modules")
                })?,
            ),
            dry_run: false,
        };

        let answer = self
            .port
            .check_syntax(&context, self.config, &use_case_request);
        with_boundary_warnings(
            answer.notes,
            match answer.outcome {
                Ok(result) => ok_envelope(CommandName::Syntax, result.duration_ms, result)
                    .map_err(McpServiceError::Internal),
                Err(failure) => Err(map_use_case_failure_envelope(
                    failure,
                    |result| err_envelope(CommandName::Syntax, result.duration_ms, result),
                    |error| {
                        fallback_error_envelope(
                            CommandName::Syntax,
                            "check_syntax_designer_modules",
                            error,
                        )
                    },
                )),
            },
        )
    }
}

fn map_run_all_tests_request(
    config: &AppConfig,
    request: &McpRunAllTestsRequest,
) -> Result<(AppConfig, TestRequest), McpServiceError<McpCommandEnvelope>> {
    let runner = normalize_optional_string(request.runner.as_deref())
        .unwrap_or_else(|| "yaxunit".to_owned())
        .to_ascii_lowercase();
    match runner.as_str() {
        "yaxunit" | "yax-unit" => {
            reject_vanessa_run_all_options_for_yaxunit(request)?;
            Ok((
                config.clone(),
                TestRequest {
                    execution: TestRequest::default_execution(),
                    full: request.full.unwrap_or(false),
                    build_policy: TestBuildPolicy::BuildFirst,
                    source_set: None,
                    scope: TestScopeRequest::All,
                },
            ))
        }
        "vanessa" | "va" => {
            let effective_config = effective_vanessa_run_all_config(config, request)?;
            let execution = build_vanessa_run_all_execution(&effective_config)?;
            Ok((
                effective_config,
                TestRequest {
                    execution,
                    full: request.full.unwrap_or(false),
                    build_policy: TestBuildPolicy::BuildFirst,
                    source_set: None,
                    scope: TestScopeRequest::All,
                },
            ))
        }
        other => Err(test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                format!("unsupported test runner: {other}"),
            ),
            "run_all_tests",
            "runner",
        )),
    }
}

fn reject_vanessa_run_all_options_for_yaxunit(
    request: &McpRunAllTestsRequest,
) -> Result<(), McpServiceError<McpCommandEnvelope>> {
    if normalize_optional_string(request.profile.as_deref()).is_some()
        || !normalize_string_list(&request.feature).is_empty()
        || !normalize_string_list(&request.filter_tag).is_empty()
        || !normalize_string_list(&request.ignore_tag).is_empty()
        || !normalize_string_list(&request.scenario_filter).is_empty()
    {
        return Err(test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                "profile, feature, filterTag, ignoreTag, and scenarioFilter are supported only when runner is vanessa",
            ),
            "run_all_tests",
            "runner",
        ));
    }
    Ok(())
}

fn effective_vanessa_run_all_config(
    config: &AppConfig,
    request: &McpRunAllTestsRequest,
) -> Result<AppConfig, McpServiceError<McpCommandEnvelope>> {
    let mut config = config.clone();
    if let Some(profile) = normalize_optional_string(request.profile.as_deref()) {
        config.tests.va.profile = Some(profile);
    }

    let features = normalize_string_list(&request.feature);
    let filter_tags = normalize_string_list(&request.filter_tag);
    let ignore_tags = normalize_string_list(&request.ignore_tag);
    let scenario_filter = normalize_string_list(&request.scenario_filter);
    if features.is_empty()
        && filter_tags.is_empty()
        && ignore_tags.is_empty()
        && scenario_filter.is_empty()
    {
        return Ok(config);
    }

    let profile_id = config.tests.va.profile.clone().ok_or_else(|| {
        test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                "tests.va.profile is not configured",
            ),
            "run_all_tests",
            "profile",
        )
    })?;
    let profile = config
        .tests
        .va
        .profiles
        .get_mut(&profile_id)
        .ok_or_else(|| {
            test_adapter_business_error(
                UseCaseError::new(
                    UseCaseErrorKind::Validation,
                    format!("unknown Vanessa Automation profile '{profile_id}'"),
                ),
                "run_all_tests",
                "profile",
            )
        })?;
    if !features.is_empty() {
        profile.features_to_run = features;
    }
    if !filter_tags.is_empty() {
        profile.filter_tags = filter_tags;
    }
    if !ignore_tags.is_empty() {
        profile.ignore_tags = ignore_tags;
    }
    if !scenario_filter.is_empty() {
        profile.scenario_filter = scenario_filter;
    }
    Ok(config)
}

fn build_vanessa_run_all_execution(
    config: &AppConfig,
) -> Result<ScenarioExecutionRequest, McpServiceError<McpCommandEnvelope>> {
    let profile_id = config.tests.va.profile.as_deref().ok_or_else(|| {
        test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                "tests.va.profile is not configured",
            ),
            "run_all_tests",
            "profile",
        )
    })?;
    if !config.tests.va.profiles.contains_key(profile_id) {
        return Err(test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                format!("unknown Vanessa Automation profile '{profile_id}'"),
            ),
            "run_all_tests",
            "profile",
        ));
    }
    if !is_safe_path_segment(profile_id) {
        return Err(test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                format!("tests.va.profile contains unsafe path characters: {profile_id}"),
            ),
            "run_all_tests",
            "profile",
        ));
    }
    if config.tools.va.epf_path.is_none() {
        return Err(test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                "tools.va.epf_path is not configured",
            ),
            "run_all_tests",
            "runner",
        ));
    }
    if config.tests.va.params_path.is_none() {
        return Err(test_adapter_business_error(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                "tests.va.params_path is not configured",
            ),
            "run_all_tests",
            "runner",
        ));
    }

    Ok(ScenarioExecutionRequest {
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
        launch: LaunchOptions {
            c: Some("StartFeaturePlayer;VAParams={params_path}".to_owned()),
            execute: Some("{epf_path}".to_owned()),
            ..LaunchOptions::default()
        },
    })
}

fn normalize_string_list(values: &[String]) -> Vec<String> {
    values
        .iter()
        .filter_map(|value| normalize_optional_string(Some(value.as_str())))
        .collect()
}

fn map_launch_app_request(
    request: &McpLaunchAppRequest,
) -> Result<LaunchRequest, McpServiceError<McpCommandEnvelope>> {
    let utility_type = normalize_required_string(&request.utility_type, "utilityType")
        .map_err(|error| launch_adapter_business_error(error, "utilityType"))?;
    if utility_type.eq_ignore_ascii_case("mcp")
        || utility_type.eq_ignore_ascii_case("client_mcp")
        || utility_type.eq_ignore_ascii_case("client-mcp")
    {
        let mode = map_mcp_launch_mode(request.mode.as_deref())?;
        let config_path = map_mcp_config_path(request.mcp_config.as_deref())?;
        let port = map_mcp_port(request.mcp_port)?;
        return Ok(LaunchRequest {
            interactive_login: false,
            target: crate::use_cases::request::LaunchTargetRequest::client_mcp_with_mode(mode),
            launch: LaunchOptions::default(),
            client_mcp: Some(ClientMcpOptionsRequest {
                config_path,
                port,
                addon: map_mcp_launch_addon(request.mcp_scenario.as_deref())?,
                wait_ready: request.wait_ready.unwrap_or(false),
            }),
            via: map_launch_via_input(request.via.as_deref())
                .map_err(|error| launch_adapter_business_error(error, "via"))?,
            // Preview is a CLI capability; the MCP surface exposes no preview input,
            // exactly as it does not for `infobase --dry-run`.
            dry_run: false,
        });
    }

    if normalize_optional_string(request.mcp_config.as_deref()).is_some()
        || request.mcp_port.is_some()
        || normalize_optional_string(request.mode.as_deref()).is_some()
        || normalize_optional_string(request.mcp_scenario.as_deref()).is_some()
        || request.wait_ready.unwrap_or(false)
    {
        let error = RawValueError::unsupported(
            "mcpConfig, mcpPort, mode, mcpScenario, and waitReady are supported only when utilityType is mcp",
        );
        return Err(launch_adapter_business_error(error, "utilityType"));
    }

    let target = parse_launch_target(&utility_type, "utilityType", LaunchModeAliases::Mcp)
        .map_err(|error| launch_adapter_business_error(error, "utilityType"))?;
    Ok(LaunchRequest {
        interactive_login: false,
        target,
        launch: LaunchOptions::default(),
        client_mcp: None,
        via: map_launch_via_input(request.via.as_deref())
            .map_err(|error| launch_adapter_business_error(error, "via"))?,
        dry_run: false,
    })
}

fn map_mcp_config_path(
    raw: Option<&str>,
) -> Result<Option<String>, McpServiceError<McpCommandEnvelope>> {
    let config_path = normalize_optional_string(raw);
    if config_path
        .as_deref()
        .is_some_and(|path| path.contains(';'))
    {
        return Err(launch_adapter_business_error(
            RawValueError::unsupported("mcpConfig must not contain ';' because the /C runMcp payload is semicolon-delimited"),
            "mcpConfig",
        ));
    }
    Ok(config_path)
}

fn map_mcp_port(port: Option<u16>) -> Result<Option<u16>, McpServiceError<McpCommandEnvelope>> {
    if port == Some(0) {
        return Err(launch_adapter_business_error(
            RawValueError::unsupported("mcpPort must be greater than or equal to 1"),
            "mcpPort",
        ));
    }
    Ok(port)
}

fn map_launch_via_input(value: Option<&str>) -> Result<Option<LaunchVia>, RawValueError> {
    let Some(value) = normalize_optional_string(value) else {
        return Ok(None);
    };
    LaunchVia::parse(&value)
        .map(Some)
        .ok_or_else(|| RawValueError::unsupported("via accepts only `web` or `connection`"))
}

fn map_mcp_launch_mode(
    raw: Option<&str>,
) -> Result<ClientMcpMode, McpServiceError<McpCommandEnvelope>> {
    let mode = normalize_optional_string(raw)
        .unwrap_or_else(|| "thin".to_owned())
        .to_ascii_lowercase();
    match mode.as_str() {
        "thin" => Ok(ClientMcpMode::Thin),
        "thick" => Ok(ClientMcpMode::Thick),
        "ordinary" => Ok(ClientMcpMode::Ordinary),
        other => Err(launch_adapter_business_error(
            RawValueError::unsupported(format!("unsupported launch mode: {other}")),
            "mode",
        )),
    }
}

fn map_mcp_launch_addon(
    raw: Option<&str>,
) -> Result<Option<ClientMcpAddonRequest>, McpServiceError<McpCommandEnvelope>> {
    let addon = normalize_optional_string(raw).map(|value| value.to_ascii_lowercase());
    match addon.as_deref() {
        Some("va") => Ok(Some(ClientMcpAddonRequest::VanessaAutomation)),
        Some(other) => Err(launch_adapter_business_error(
            RawValueError::unsupported(format!("unsupported launch mcpScenario: {other}")),
            "mcpScenario",
        )),
        None => Ok(None),
    }
}

fn launch_adapter_business_error(
    error: RawValueError,
    field: &'static str,
) -> McpServiceError<McpCommandEnvelope> {
    let message = error.message().to_owned();
    let business_error = raw_value_business_error(&error);
    McpServiceError::Business(McpBusinessFailure::new(
        business_error.clone(),
        adapter_error_envelope(
            CommandName::Launch,
            McpRefusalData::new("launch_app", &message).with_field(field),
            business_error,
        ),
    ))
}

fn test_adapter_business_error(
    error: UseCaseError,
    tool: &'static str,
    field: &'static str,
) -> McpServiceError<McpCommandEnvelope> {
    let message = error.message().to_owned();
    let business_error = McpBusinessError::from_use_case(&error);
    McpServiceError::Business(McpBusinessFailure::new(
        business_error.clone(),
        adapter_error_envelope(
            CommandName::Test,
            McpRefusalData::new(tool, &message).with_field(field),
            business_error,
        ),
    ))
}

pub(crate) fn check_infobase(
    config: &AppConfig,
    call: McpCallContext,
) -> McpServiceResult<McpCommandEnvelope> {
    let command = CommandName::InfobaseCheck;
    let context = execution_context(call, command).map_err(McpServiceError::Internal)?;
    let started = Instant::now();
    match crate::use_cases::infobase_check::check(&context, config) {
        Ok(result) => ok_envelope(command, crate::support::time::elapsed_ms(started), result)
            .map_err(McpServiceError::Internal),
        Err(error) => {
            let business_error = McpBusinessError::from_use_case(&error);
            let mut response = if context.work().given() {
                let data = crate::use_cases::infobase_check::ConnectionChecked::default();
                err_envelope(command, 0, data)
                    .map_err(McpServiceError::Internal)?
                    .with_error(envelope_error(&business_error))
            } else {
                let data = McpRefusalData::new("check_infobase", error.message());
                adapter_error_envelope(command, data, business_error.clone())
            };
            response.duration_ms = crate::support::time::elapsed_ms(started);
            Err(McpServiceError::Business(McpBusinessFailure::new(
                business_error,
                response,
            )))
        }
    }
}

pub(crate) fn execution_context(
    call_context: McpCallContext,
    command: CommandName,
) -> Result<ExecutionContext, McpInternalError> {
    match call_context.transport() {
        transport @ (ExecutionTransport::McpStdio | ExecutionTransport::McpHttp) => {
            Ok(ExecutionContext::new(command, transport)
                .with_command_line(call_context.command_line().clone())
                .with_edt_timeout(call_context.edt_timeout())
                .with_cancellation(call_context.cancellation())
                .with_abandonment(call_context.abandonment()))
        }
        ExecutionTransport::Cli => Err(McpInternalError::new(format!(
            "mcp service received non-MCP transport for {}",
            command.as_str()
        ))),
    }
}

fn ok_envelope<T: Serialize>(
    command: CommandName,
    duration_ms: u64,
    data: T,
) -> Result<McpCommandEnvelope, McpInternalError> {
    mcp_value_envelope(Envelope::ok(command.as_str(), duration_ms, data))
}

fn err_envelope<T: Serialize>(
    command: CommandName,
    duration_ms: u64,
    data: T,
) -> Result<McpCommandEnvelope, McpInternalError> {
    mcp_value_envelope(Envelope::err(command.as_str(), duration_ms, data))
}

fn mcp_value_envelope<T: Serialize>(
    envelope: Envelope<T>,
) -> Result<McpCommandEnvelope, McpInternalError> {
    let Envelope {
        ok,
        command,
        duration_ms,
        data,
        warnings,
        warning_details,
        steps,
        error,
    } = envelope;
    let data = serde_json::to_value(data).map_err(|error| {
        McpInternalError::new(format!("failed to serialize command data: {error}"))
    })?;
    Ok(Envelope {
        ok,
        command,
        duration_ms,
        data,
        warnings,
        warning_details,
        steps,
        error,
    })
}

/// Ответ инструмента несёт сказанное границей в `warnings` так же, как ответ командной
/// строки той же команды: после предупреждений самой команды — и в успехе, и в отказе.
/// Ответа без конверта у границы нет, и сказанное ею остаётся в журнале сервера.
pub(crate) fn with_boundary_warnings(
    notes: Vec<BoundaryNote>,
    response: McpServiceResult<McpCommandEnvelope>,
) -> McpServiceResult<McpCommandEnvelope> {
    if notes.is_empty() {
        return response;
    }
    match response {
        Ok(mut envelope) => {
            follow_with_notes(&mut envelope, notes);
            Ok(envelope)
        }
        Err(McpServiceError::Business(mut failure)) => {
            follow_with_notes(&mut failure.response, notes);
            Err(McpServiceError::Business(failure))
        }
        Err(internal) => {
            log_undelivered_notes(&notes);
            Err(internal)
        }
    }
}

fn follow_with_notes(envelope: &mut McpCommandEnvelope, notes: Vec<BoundaryNote>) {
    envelope.follow_with(notes.iter().map(|note| &note.warning));
}

/// Сказанное границей, которому не досталось конверта: граница уже могла сменить метку,
/// и это не должно пропасть бесследно.
pub(crate) fn log_undelivered_notes(notes: &[BoundaryNote]) {
    for note in notes {
        tracing::warn!("{}", note.message());
    }
}

fn map_use_case_failure_envelope<TPayload, FPayload, FFallback>(
    failure: UseCaseFailure<TPayload>,
    payload_mapper: FPayload,
    fallback_response: FFallback,
) -> McpServiceError<McpCommandEnvelope>
where
    FPayload: FnOnce(TPayload) -> Result<McpCommandEnvelope, McpInternalError>,
    FFallback: FnOnce(&UseCaseError) -> Result<McpCommandEnvelope, McpInternalError>,
{
    let error = failure.error;
    let business_error = McpBusinessError::from_use_case(&error);
    let response = match failure.payload {
        Some(payload) => payload_mapper(payload),
        None => fallback_response(&error),
    };
    match response {
        Ok(response) => McpServiceError::Business(McpBusinessFailure::new(
            business_error.clone(),
            response.with_error(envelope_error(&business_error)),
        )),
        Err(error) => McpServiceError::Internal(error),
    }
}

fn fallback_error_envelope(
    command: CommandName,
    tool: &'static str,
    error: &UseCaseError,
) -> Result<McpCommandEnvelope, McpInternalError> {
    mcp_value_envelope(Envelope::err(
        command.as_str(),
        0,
        McpRefusalData::new(tool, error.message()),
    ))
}

/// `data` отказа адаптера MCP.
///
/// Отказ случается до сценария: вход клиента не разобран, команда не начиналась. Форма
/// называет инструмент, по которому пришёл вызов, и — когда адаптер это знает — поле
/// входа, из-за которого вызов отклонён.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct McpRefusalData {
    pub message: String,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors: Option<Vec<String>>,
}

impl McpRefusalData {
    fn new(tool: &str, message: &str) -> Self {
        Self {
            message: message.to_owned(),
            tool: tool.to_owned(),
            field: None,
            mode: None,
            errors: None,
        }
    }

    fn with_field(mut self, field: &str) -> Self {
        self.field = Some(field.to_owned());
        self
    }

    fn with_mode(mut self, mode: String) -> Self {
        self.mode = Some(mode);
        self
    }

    fn with_errors(mut self, errors: Vec<String>) -> Self {
        self.errors = Some(errors);
        self
    }
}

fn adapter_error_envelope(
    command: CommandName,
    data: McpRefusalData,
    business_error: McpBusinessError,
) -> McpCommandEnvelope {
    let data = serde_json::to_value(data).expect("refusal data serializes");
    Envelope::err(command.as_str(), 0, data).with_error(envelope_error(&business_error))
}

/// Каждое поле отказа MCP названо здесь по имени: новое поле, забытое переводом, не
/// компилируется, а не пропадает из конверта молча.
fn envelope_error(error: &McpBusinessError) -> EnvelopeError {
    let McpBusinessError {
        code,
        kind,
        message,
        next,
        platform_release,
        layer,
    } = error;
    EnvelopeError {
        platform_release: platform_release.clone(),
        layer: *layer,
        ..EnvelopeError::new((*code).into(), (*kind).into(), message.clone())
            .with_next(next.clone())
    }
}

fn invalid_syntax_request(
    error: UseCaseError,
    tool: &'static str,
) -> McpServiceError<McpCommandEnvelope> {
    let message = error.message().to_owned();
    let business_error = McpBusinessError::from_use_case(&error);
    McpServiceError::Business(McpBusinessFailure::new(
        business_error.clone(),
        adapter_error_envelope(
            CommandName::Syntax,
            McpRefusalData::new(tool, &message).with_errors(vec![message.clone()]),
            business_error,
        ),
    ))
}

/// Код отказа берётся из типизированной причины, а не из сравнения текста сообщения:
/// решать прозой нельзя (`DEC.2026-09-12.TOOL-PROSE-NEVER-DECIDES`).
fn raw_value_business_error(error: &RawValueError) -> McpBusinessError {
    let code = match error.problem() {
        RawValueProblem::Blank => crate::mcp::error::McpErrorCode::InvalidArgument,
        RawValueProblem::Unsupported => crate::mcp::error::McpErrorCode::UnsupportedValue,
    };

    McpBusinessError {
        code,
        kind: McpBusinessErrorKind::Validation,
        message: error.message().to_owned(),
        next: None,
        platform_release: None,
        layer: None,
    }
}

fn map_designer_config_request(
    request: &McpCheckSyntaxDesignerConfigRequest,
) -> Result<DesignerConfigSyntaxRequest, UseCaseError> {
    let scope = normalize_extension_scope(request.extension.as_deref(), request.all_extensions);
    Ok(DesignerConfigSyntaxRequest::new(
        DesignerConfigChecks::new(
            [
                (request.config_log_integrity == Some(true))
                    .then_some(DesignerConfigCheck::ConfigLogIntegrity),
                (request.incorrect_references == Some(true))
                    .then_some(DesignerConfigCheck::IncorrectReferences),
                (request.mobile_client_digi_sign == Some(true))
                    .then_some(DesignerConfigCheck::MobileClientDigiSign),
                (request.distributive_modules == Some(true))
                    .then_some(DesignerConfigCheck::DistributiveModules),
                (request.unreference_procedures != Some(false))
                    .then_some(DesignerConfigCheck::UnreferenceProcedures),
                (request.handlers_existence != Some(false))
                    .then_some(DesignerConfigCheck::HandlersExistence),
                (request.empty_handlers != Some(false))
                    .then_some(DesignerConfigCheck::EmptyHandlers),
                (request.unsupported_functional == Some(true))
                    .then_some(DesignerConfigCheck::UnsupportedFunctional),
            ]
            .into_iter()
            .flatten(),
        ),
        DesignerClientScopes::new(
            [
                (request.thin_client != Some(false)).then_some(DesignerClientScope::ThinClient),
                (request.web_client == Some(true)).then_some(DesignerClientScope::WebClient),
                (request.mobile_client == Some(true)).then_some(DesignerClientScope::MobileClient),
                (request.server != Some(false)).then_some(DesignerClientScope::Server),
                (request.external_connection == Some(true))
                    .then_some(DesignerClientScope::ExternalConnection),
                (request.external_connection_server == Some(true))
                    .then_some(DesignerClientScope::ExternalConnectionServer),
                (request.mobile_app_client == Some(true))
                    .then_some(DesignerClientScope::MobileAppClient),
                (request.mobile_app_server == Some(true))
                    .then_some(DesignerClientScope::MobileAppServer),
                (request.thick_client_managed_application == Some(true))
                    .then_some(DesignerClientScope::ThickClientManagedApplication),
                (request.thick_client_server_managed_application == Some(true))
                    .then_some(DesignerClientScope::ThickClientServerManagedApplication),
                (request.thick_client_ordinary_application == Some(true))
                    .then_some(DesignerClientScope::ThickClientOrdinaryApplication),
                (request.thick_client_server_ordinary_application == Some(true))
                    .then_some(DesignerClientScope::ThickClientServerOrdinaryApplication),
            ]
            .into_iter()
            .flatten(),
        ),
        crate::use_cases::request::ExtendedModulesPolicy::from_mcp_flags(
            request.extended_modules_check,
            request.check_use_synchronous_calls,
            request.check_use_modality,
        )?,
        scope,
    ))
}

/// Инструмент проверки модулей исполняется той же `/CheckConfig`: её режимы покрывают
/// режимы проверки модулей целиком. Проверки конфигурации остаются пустыми — профиль
/// соседнего инструмента сюда не подмешивается, иначе два умолчания слились бы в одно, —
/// а требование «хотя бы один режим» сохраняется: явно выключив все режимы, вызывающий
/// получает отказ, а не подставленный профиль.
fn map_designer_modules_request(
    request: &McpCheckSyntaxDesignerModulesRequest,
) -> Result<DesignerConfigSyntaxRequest, UseCaseError> {
    let scope = normalize_extension_scope(request.extension.as_deref(), request.all_extensions);
    let request = DesignerConfigSyntaxRequest::new(
        DesignerConfigChecks::new([]),
        DesignerClientScopes::new(
            [
                (request.thin_client != Some(false)).then_some(DesignerClientScope::ThinClient),
                (request.web_client == Some(true)).then_some(DesignerClientScope::WebClient),
                (request.server != Some(false)).then_some(DesignerClientScope::Server),
                (request.external_connection == Some(true))
                    .then_some(DesignerClientScope::ExternalConnection),
                (request.thick_client_ordinary_application == Some(true))
                    .then_some(DesignerClientScope::ThickClientOrdinaryApplication),
                (request.mobile_app_client == Some(true))
                    .then_some(DesignerClientScope::MobileAppClient),
                (request.mobile_app_server == Some(true))
                    .then_some(DesignerClientScope::MobileAppServer),
                (request.mobile_client == Some(true)).then_some(DesignerClientScope::MobileClient),
            ]
            .into_iter()
            .flatten(),
        ),
        crate::use_cases::request::ExtendedModulesPolicy::basic(
            request.extended_modules_check != Some(false),
        ),
        scope,
    );
    if request.names_no_mode() {
        return Err(UseCaseError::new(
            UseCaseErrorKind::Validation,
            crate::use_cases::request::MODULES_WITHOUT_MODES_ERROR,
        ));
    }
    Ok(request)
}

pub(crate) fn normalize_check_syntax_edt_request(
    request: &McpCheckSyntaxEdtRequest,
) -> SyntaxRequest {
    SyntaxRequest {
        target: SyntaxTargetRequest::Edt {
            projects: normalize_edt_projects(request.project_name.as_deref()),
        },
        dry_run: false,
    }
}

pub(crate) fn map_syntax_use_case_result(
    result: UseCaseResult<SyntaxCheckResult>,
) -> McpServiceResult<McpCommandEnvelope> {
    match result {
        Ok(result) => ok_envelope(CommandName::Syntax, result.duration_ms, result)
            .map_err(McpServiceError::Internal),
        Err(failure) => Err(map_use_case_failure_envelope(
            failure,
            |result| err_envelope(CommandName::Syntax, result.duration_ms, result),
            |error| fallback_error_envelope(CommandName::Syntax, "check_syntax_edt", error),
        )),
    }
}

fn render_dump_mode(mode: DumpModeRequest) -> &'static str {
    match mode {
        DumpModeRequest::Full => "FULL",
        DumpModeRequest::Incremental => "INCREMENTAL",
        DumpModeRequest::Partial => "PARTIAL",
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    use crate::mcp::request::McpCheckSyntaxDesignerConfigRequest;
    use crate::use_cases::request::DesignerConfigSyntaxRequest;

    /// Умолчания инструмента и профиль команды — один и тот же набор режимов. Держать их
    /// порознь нельзя: разойдутся молча.
    #[test]
    fn the_designer_config_tool_defaults_to_the_same_profile_as_the_command() {
        let request = McpCheckSyntaxDesignerConfigRequest::default();

        let mapped = map_designer_config_request(&request).expect("request");

        // Область расширений приходит от вызывающего, режимы — от общего профиля.
        assert_eq!(
            mapped,
            DesignerConfigSyntaxRequest::default_profile(mapped.extension_scope().clone())
        );
    }

    /// Явно выключив все режимы, вызывающий получает отказ синонима, а не профиль.
    #[test]
    fn the_modules_tool_refuses_when_every_mode_is_switched_off() {
        let request = McpCheckSyntaxDesignerModulesRequest {
            thin_client: Some(false),
            server: Some(false),
            extended_modules_check: Some(false),
            ..Default::default()
        };

        let error = map_designer_modules_request(&request).expect_err("refusal");

        assert!(
            error.message().contains("requires at least one mode flag"),
            "{}",
            error.message()
        );
    }
}

/// Сказанное границей в тестах ответа.
#[cfg(test)]
pub(crate) fn boundary_note(message: &str) -> BoundaryNote {
    BoundaryNote {
        phase: crate::domain::infobase_export::InfobaseTransferPhase::InfobaseOwner,
        warning: crate::domain::warning::Warning::Plain(message.to_owned()),
    }
}

#[cfg(test)]
mod envelope_tests {
    use super::*;
    use crate::domain::next_step::NextStep;
    use crate::support::error::CapabilityReason;
    use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};

    /// Шаг из отказа доезжает и до MCP: род и код у него свои и уже, а выход из отказа —
    /// тот же самый, он про предмет, а не про транспорт.
    #[test]
    fn the_mcp_envelope_carries_the_next_step_of_a_refusal() {
        let error = UseCaseError::new(
            UseCaseErrorKind::Capability(CapabilityReason::Target),
            "the thick client and the ordinary application are not launched against a standalone server",
        )
        .with_next(NextStep::command("launch thin"));

        let business = McpBusinessError::from_use_case(&error);
        let envelope = envelope_error(&business);

        let rendered = serde_json::to_value(&envelope).expect("envelope error serializes");
        assert_eq!(rendered["next"]["command"], "launch thin", "{rendered}");
        // Словарь MCP уже: кода возможности у него нет, и это граница, а не потеря.
        assert_eq!(rendered["kind"], "runtime", "{rendered}");
    }

    /// Сказанное границей есть и в `warnings` отказа, после предупреждений команды: ответ,
    /// который не удался после записи в базу другой копии, всё равно её называет.
    #[test]
    fn a_boundary_warning_reaches_a_refusal_too() {
        let refusal = map_use_case_failure_envelope::<(), _, _>(
            crate::use_cases::result::UseCaseFailure::without_payload(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "refused",
            )),
            |()| unreachable!("no payload"),
            |error| {
                let mut envelope =
                    fallback_error_envelope(CommandName::Build, "build_project", error)?;
                envelope.warnings.push("own".to_owned());
                Ok(envelope)
            },
        );

        let coded = crate::domain::warning::CodedWarning::InfobaseOfAnotherCopy {
            message: "coded".to_owned(),
            name: Some("origin".to_owned()),
            address: "file:/srv/ib".to_owned(),
            owners: Vec::new(),
        };
        let notes = vec![
            boundary_note("boundary"),
            BoundaryNote {
                phase: crate::domain::infobase_export::InfobaseTransferPhase::InfobaseOwner,
                warning: crate::domain::warning::Warning::Coded(coded.clone()),
            },
        ];

        let answered = with_boundary_warnings(notes, Err(refusal));

        let Err(McpServiceError::Business(failure)) = answered else {
            panic!("a refusal stays a refusal");
        };
        assert_eq!(failure.response.warnings, ["own", "boundary", "coded"]);
        assert_eq!(failure.response.warning_details, [coded]);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::McpService;
    use crate::config::model::{
        AppConfig, PlatformToolConfig, SourceFormat, SourceSetConfig, SourceSetPurpose,
        TestsConfig, ToolsConfig,
    };
    use crate::domain::build::{BuildMode, BuildResult, BuildStep};
    use crate::domain::dump::{DumpMode, DumpResult, ReportedDumpMode};
    use crate::domain::execution::{ExecutionStepKind, StepResult};
    use crate::domain::issue::{Issue, IssueSeverity, ModuleIssue};
    use crate::domain::launch::{
        LaunchMode, LaunchResult, LaunchVia, PlatformResolution, PlatformResolutionSource,
    };
    use crate::domain::runner::RunnerKind;
    use crate::domain::syntax::{SyntaxCheckResult, SyntaxCheckStatus, SyntaxIssueSummary};
    use crate::domain::test::{
        RetainedPaths, TestCase, TestOutputMode, TestReport, TestRunResult, TestStatus, TestSuite,
        TestSummary, TestTarget,
    };
    use crate::mcp::context::McpCallContext;
    use crate::mcp::error::{McpErrorCode, McpServiceError};
    use crate::mcp::port::{McpUseCasePort, PortAnswer};
    use crate::mcp::request::{
        McpBuildProjectRequest, McpCheckSyntaxDesignerConfigRequest,
        McpCheckSyntaxDesignerModulesRequest, McpCheckSyntaxEdtRequest, McpDumpConfigRequest,
        McpLaunchAppRequest, McpRunAllTestsRequest, McpRunModuleTestsRequest,
    };
    use crate::support::adapter_input::normalize_extension_scope;
    use crate::use_cases::context::{CommandName, ExecutionContext, ExecutionTransport};
    use crate::use_cases::request::{
        BuildRequest, ClientMcpAddonRequest, ClientMcpMode, DesignerClientScope, DumpModeRequest,
        DumpRequest, LaunchRequest, LaunchTargetRequest, PushMode, SyntaxExtensionScope,
        SyntaxRequest, SyntaxTargetRequest, TestRequest, TestScopeRequest,
    };
    use crate::use_cases::result::{UseCaseError, UseCaseErrorKind, UseCaseFailure, UseCaseResult};

    #[derive(Default)]
    struct StubPort {
        build_result: RefCell<Option<UseCaseResult<BuildResult>>>,
        test_result: RefCell<Option<UseCaseResult<TestRunResult>>>,
        dump_result: RefCell<Option<UseCaseResult<DumpResult>>>,
        launch_result: RefCell<Option<UseCaseResult<LaunchResult>>>,
        syntax_result: RefCell<Option<UseCaseResult<SyntaxCheckResult>>>,
        build_requests: RefCell<Vec<(ExecutionContext, BuildRequest)>>,
        test_requests: RefCell<Vec<(ExecutionContext, TestRequest)>>,
        test_configs: RefCell<Vec<AppConfig>>,
        dump_requests: RefCell<Vec<(ExecutionContext, DumpRequest)>>,
        launch_requests: RefCell<Vec<(ExecutionContext, LaunchRequest)>>,
        syntax_requests: RefCell<Vec<(ExecutionContext, SyntaxRequest)>>,
        test_notes: Vec<crate::use_cases::transport::BoundaryNote>,
    }

    impl StubPort {
        fn with_build_result(result: UseCaseResult<BuildResult>) -> Self {
            Self {
                build_result: RefCell::new(Some(result)),
                ..Self::default()
            }
        }

        fn with_test_result(result: UseCaseResult<TestRunResult>) -> Self {
            Self {
                test_result: RefCell::new(Some(result)),
                ..Self::default()
            }
        }

        fn with_dump_result(result: UseCaseResult<DumpResult>) -> Self {
            Self {
                dump_result: RefCell::new(Some(result)),
                ..Self::default()
            }
        }

        fn with_launch_result(result: UseCaseResult<LaunchResult>) -> Self {
            Self {
                launch_result: RefCell::new(Some(result)),
                ..Self::default()
            }
        }

        fn with_syntax_result(result: UseCaseResult<SyntaxCheckResult>) -> Self {
            Self {
                syntax_result: RefCell::new(Some(result)),
                ..Self::default()
            }
        }
    }

    impl McpUseCasePort for StubPort {
        fn build_project(
            &self,
            context: &ExecutionContext,
            _config: &AppConfig,
            request: &BuildRequest,
        ) -> PortAnswer<BuildResult> {
            self.build_requests
                .borrow_mut()
                .push((context.clone(), request.clone()));
            self.build_result
                .borrow_mut()
                .take()
                .expect("missing build result")
                .into()
        }

        fn run_tests(
            &self,
            context: &ExecutionContext,
            config: &AppConfig,
            request: &TestRequest,
        ) -> PortAnswer<TestRunResult> {
            self.test_requests
                .borrow_mut()
                .push((context.clone(), request.clone()));
            self.test_configs.borrow_mut().push(config.clone());
            let outcome = self
                .test_result
                .borrow_mut()
                .take()
                .expect("missing test result");
            PortAnswer {
                outcome,
                notes: self.test_notes.clone(),
            }
        }

        fn dump_config(
            &self,
            context: &ExecutionContext,
            _config: &AppConfig,
            request: &DumpRequest,
        ) -> PortAnswer<DumpResult> {
            self.dump_requests
                .borrow_mut()
                .push((context.clone(), request.clone()));
            self.dump_result
                .borrow_mut()
                .take()
                .expect("missing dump result")
                .into()
        }

        fn launch_app(
            &self,
            context: &ExecutionContext,
            _config: &AppConfig,
            request: &LaunchRequest,
        ) -> PortAnswer<LaunchResult> {
            self.launch_requests
                .borrow_mut()
                .push((context.clone(), request.clone()));
            self.launch_result
                .borrow_mut()
                .take()
                .expect("missing launch result")
                .into()
        }

        fn check_syntax(
            &self,
            context: &ExecutionContext,
            _config: &AppConfig,
            request: &SyntaxRequest,
        ) -> PortAnswer<SyntaxCheckResult> {
            self.syntax_requests
                .borrow_mut()
                .push((context.clone(), request.clone()));
            self.syntax_result
                .borrow_mut()
                .take()
                .expect("missing syntax result")
                .into()
        }
    }

    #[test]
    fn build_project_maps_success_request_and_response() {
        let port = StubPort::with_build_result(Ok(BuildResult {
            detection: Default::default(),
            provider: None,
            provider_dispatched: true,
            ok: true,
            steps: vec![BuildStep {
                source_set: "main".to_owned(),
                mode: BuildMode::Full,
                ok: true,
                message: Some("loaded".to_owned()),
                duration_ms: 17,
                applied: true,
            }],
            duration_ms: 42,
            sessions: None,
        }));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .build_project(
                McpCallContext::stdio(),
                &McpBuildProjectRequest {
                    full_rebuild: Some(true),
                    source_set: Some("main".to_owned()),
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.command, "push");
        assert_eq!(response.duration_ms, 42);
        assert_eq!(response.data["ok"], true);
        assert_eq!(response.data["steps"][0]["mode"], "full");
        let requests = service.port.build_requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0.command(), CommandName::Build);
        assert_eq!(requests[0].0.transport(), ExecutionTransport::McpStdio);
        assert_eq!(requests[0].1.load, PushMode::Full);
        assert_eq!(requests[0].1.source_set.as_deref(), Some("main"));
    }

    #[test]
    fn build_project_maps_failure_payload_into_business_failure() {
        let port = StubPort::with_build_result(Err(UseCaseFailure::with_payload(
            UseCaseError::new(UseCaseErrorKind::Runtime, "builder failed"),
            BuildResult {
                detection: Default::default(),
                provider: None,
                provider_dispatched: true,
                ok: false,
                steps: vec![BuildStep {
                    source_set: "main".to_owned(),
                    mode: BuildMode::Full,
                    ok: false,
                    message: Some("broken".to_owned()),
                    duration_ms: 9,
                    applied: true,
                }],
                duration_ms: 19,
                sessions: None,
            },
        )));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let error = service
            .build_project(McpCallContext::http(), &McpBuildProjectRequest::default())
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::RuntimeFailure);
                assert!(!failure.response.ok);
                assert_eq!(failure.response.command, "push");
                assert_eq!(failure.response.duration_ms, 19);
                assert_eq!(failure.response.data["steps"][0]["ok"], false);
                assert_eq!(
                    failure
                        .response
                        .error
                        .as_ref()
                        .map(|error| error.code.as_str()),
                    Some("runtime_failure")
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn run_all_tests_maps_success_response() {
        let mut result = sample_test_result(true);
        if let Some(report) = result.execution.payload.as_mut() {
            report.summary.errors = 2;
        }
        let port = StubPort::with_test_result(Ok(result));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .run_all_tests(
                McpCallContext::stdio(),
                &McpRunAllTestsRequest {
                    full: Some(true),
                    ..McpRunAllTestsRequest::default()
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.command, "test");
        assert_eq!(response.duration_ms, 120);
        assert_eq!(response.data["report"]["summary"]["total"], 3);
        assert_eq!(response.data["report"]["summary"]["passed"], 2);
        assert_eq!(response.data["report"]["summary"]["failed"], 1);
        assert!(response.error.is_none());
        let requests = service.port.test_requests.borrow();
        assert!(requests[0].1.full);
        assert_eq!(requests[0].1.scope, TestScopeRequest::All);
        assert_eq!(requests[0].1.execution.profile.kind, RunnerKind::YaXUnit);
    }

    /// Сказанное границей идёт в `warnings` после предупреждений самой команды — порядок
    /// ответа командной строки (`Presenter::print_envelope`), в успехе и в отказе.
    #[test]
    fn boundary_notes_follow_the_command_warnings_like_the_cli() {
        for succeeded in [true, false] {
            let mut result = sample_test_result(succeeded);
            result.warnings = vec!["own".to_owned()];
            let outcome = if succeeded {
                Ok(result)
            } else {
                Err(UseCaseFailure::with_payload(
                    UseCaseError::new(UseCaseErrorKind::Validation, "refused"),
                    result,
                ))
            };
            let port = StubPort {
                test_notes: vec![super::boundary_note("boundary")],
                ..StubPort::with_test_result(outcome)
            };
            let config = sample_config();
            let service = McpService::with_port(&config, port);

            let envelope = match service
                .run_all_tests(McpCallContext::stdio(), &McpRunAllTestsRequest::default())
            {
                Ok(envelope) => envelope,
                Err(McpServiceError::Business(failure)) => failure.response,
                Err(McpServiceError::Internal(error)) => panic!("{error:?}"),
            };

            assert_eq!(envelope.warnings, ["own", "boundary"], "ok={succeeded}");
        }
    }

    #[test]
    fn run_all_tests_maps_vanessa_request_with_profile_overrides() {
        let port = StubPort::with_test_result(Ok(sample_test_result(true)));
        let mut config = sample_config();
        config.tools.va.epf_path = Some(PathBuf::from("/tmp/va.epf"));
        config.tests.va.params_path = Some(PathBuf::from("/tmp/va.json"));
        config.tests.va.profile = Some("smoke".to_owned());
        config.tests.va.profiles.insert(
            "acceptance".to_owned(),
            crate::config::model::VanessaProfileConfig::default(),
        );
        let service = McpService::with_port(&config, port);

        let response = service
            .run_all_tests(
                McpCallContext::stdio(),
                &McpRunAllTestsRequest {
                    full: Some(true),
                    runner: Some("vanessa".to_owned()),
                    profile: Some("acceptance".to_owned()),
                    feature: vec!["login".to_owned(), " ".to_owned()],
                    filter_tag: vec!["@smoke".to_owned()],
                    ignore_tag: vec!["@draft".to_owned()],
                    scenario_filter: vec!["Проверка логина".to_owned()],
                },
            )
            .expect("success");

        assert!(response.ok);
        let requests = service.port.test_requests.borrow();
        assert!(requests[0].1.full);
        assert_eq!(requests[0].1.scope, TestScopeRequest::All);
        assert_eq!(requests[0].1.execution.profile.kind, RunnerKind::Vanessa);
        assert_eq!(requests[0].1.execution.profile.id, "acceptance");
        assert_eq!(
            requests[0].1.execution.launch.c.as_deref(),
            Some("StartFeaturePlayer;VAParams={params_path}")
        );
        assert_eq!(
            requests[0].1.execution.launch.execute.as_deref(),
            Some("{epf_path}")
        );

        let configs = service.port.test_configs.borrow();
        let profile = configs[0]
            .tests
            .va
            .profiles
            .get("acceptance")
            .expect("acceptance profile");
        assert_eq!(profile.features_to_run, ["login"]);
        assert_eq!(profile.filter_tags, ["@smoke"]);
        assert_eq!(profile.ignore_tags, ["@draft"]);
        assert_eq!(profile.scenario_filter, ["Проверка логина"]);
    }

    #[test]
    fn run_all_tests_rejects_vanessa_options_for_yaxunit() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_test_result(Ok(sample_test_result(true))),
        );

        let error = service
            .run_all_tests(
                McpCallContext::stdio(),
                &McpRunAllTestsRequest {
                    profile: Some("smoke".to_owned()),
                    ..McpRunAllTestsRequest::default()
                },
            )
            .expect_err("expected validation failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::InvalidArgument);
                assert_eq!(failure.response.command, "test");
                assert_eq!(failure.response.data["field"], "runner");
                assert_eq!(service.port.test_requests.borrow().len(), 0);
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn run_all_tests_ignores_blank_vanessa_options_for_yaxunit() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_test_result(Ok(sample_test_result(true))),
        );

        let response = service
            .run_all_tests(
                McpCallContext::stdio(),
                &McpRunAllTestsRequest {
                    profile: Some(" ".to_owned()),
                    feature: vec![" ".to_owned()],
                    filter_tag: vec!["".to_owned()],
                    ignore_tag: vec![" \t ".to_owned()],
                    scenario_filter: vec![" ".to_owned()],
                    ..McpRunAllTestsRequest::default()
                },
            )
            .expect("blank Vanessa options are omitted");

        assert!(response.ok);
        let requests = service.port.test_requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1.execution.profile.kind, RunnerKind::YaXUnit);
    }

    #[test]
    fn run_all_tests_maps_failure_payload_into_business_failure() {
        let mut result = sample_test_result(false);
        result
            .execution
            .diagnostics
            .push("enterprise exited non-zero".to_owned());
        let port = StubPort::with_test_result(Err(UseCaseFailure::with_payload(
            UseCaseError::new(UseCaseErrorKind::Runtime, "tests failed"),
            result,
        )));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let error = service
            .run_all_tests(McpCallContext::stdio(), &McpRunAllTestsRequest::default())
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::RuntimeFailure);
                assert!(!failure.response.ok);
                assert_eq!(failure.response.command, "test");
                assert!(failure.response.data["diagnostics"]
                    .as_array()
                    .expect("diagnostics")
                    .contains(&json!("enterprise exited non-zero")));
                assert_eq!(
                    failure
                        .response
                        .error
                        .as_ref()
                        .map(|error| error.code.as_str()),
                    Some("runtime_failure")
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn run_module_tests_maps_success_module_scope() {
        let port = StubPort::with_test_result(Ok(sample_test_result(true)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .run_module_tests(
                McpCallContext::http(),
                &McpRunModuleTestsRequest {
                    module_name: "Smoke".to_owned(),
                    full: Some(false),
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.command, "test");
        let requests = service.port.test_requests.borrow();
        assert_eq!(requests[0].0.transport(), ExecutionTransport::McpHttp);
        assert_eq!(
            requests[0].1.scope,
            TestScopeRequest::Module {
                name: "Smoke".to_owned()
            }
        );
    }

    #[test]
    fn run_module_tests_rejects_blank_module_name_as_business_failure() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_test_result(Ok(sample_test_result(true))),
        );

        let error = service
            .run_module_tests(
                McpCallContext::stdio(),
                &McpRunModuleTestsRequest {
                    module_name: "   ".to_owned(),
                    full: None,
                },
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::InvalidArgument);
                assert_eq!(failure.response.command, "test");
                assert_eq!(
                    failure.response.data["message"],
                    "module_name must not be blank"
                );
                assert_eq!(failure.response.data["tool"], "run_module_tests");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn dump_config_maps_success_and_incremental_default_mode() {
        let port = StubPort::with_dump_result(Ok(DumpResult {
            provider: None,
            provider_dispatched: true,
            up_to_date: false,
            ok: true,
            source_set: Some("main".to_owned()),
            extension: None,
            selectors: None,
            requested_mode: DumpMode::Incremental,
            mode: ReportedDumpMode::Incremental,
            mode_reason: None,
            target_path: PathBuf::from("/tmp/out"),
            platform_log_path: None,
            duration_ms: 33,
            message: None,
            losses: None,
        }));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .dump_config(
                McpCallContext::stdio(),
                &McpDumpConfigRequest {
                    mode: None,
                    extension: Some(" ".to_owned()),
                    objects: vec!["Catalog.Item".to_owned()],
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.command, "pull");
        assert_eq!(response.data["mode"], "INCREMENTAL");
        let requests = service.port.dump_requests.borrow();
        assert_eq!(requests[0].1.mode, DumpModeRequest::Incremental);
        assert_eq!(requests[0].1.extension, None);
        assert_eq!(requests[0].1.objects, vec!["Catalog.Item".to_owned()]);
    }

    #[test]
    fn dump_config_failure_with_missing_mode_keeps_incremental_request_and_payload_mode() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_dump_result(Err(UseCaseFailure::with_payload(
                UseCaseError::new(UseCaseErrorKind::Runtime, "dump failed"),
                DumpResult {
                    provider: None,
                    provider_dispatched: true,
                    up_to_date: false,
                    ok: false,
                    source_set: Some("main".to_owned()),
                    extension: None,
                    selectors: None,
                    requested_mode: DumpMode::Incremental,
                    mode: ReportedDumpMode::Incremental,
                    mode_reason: None,
                    target_path: PathBuf::from("/tmp/out"),
                    platform_log_path: None,
                    duration_ms: 3,
                    message: Some("dump failed".to_owned()),
                    losses: None,
                },
            ))),
        );

        let error = service
            .dump_config(
                McpCallContext::stdio(),
                &McpDumpConfigRequest {
                    mode: None,
                    extension: None,
                    objects: vec![],
                },
            )
            .expect_err("expected failure");

        let requests = service.port.dump_requests.borrow();
        assert_eq!(requests[0].1.mode, DumpModeRequest::Incremental);
        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.response.command, "pull");
                assert_eq!(failure.response.data["mode"], "INCREMENTAL");
                assert_eq!(failure.response.data["message"], "dump failed");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn dump_config_failure_with_blank_mode_uses_incremental_fallback_response() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_dump_result(Err(UseCaseFailure::without_payload(UseCaseError::new(
                UseCaseErrorKind::Validation,
                "dump failed",
            )))),
        );

        let error = service
            .dump_config(
                McpCallContext::stdio(),
                &McpDumpConfigRequest {
                    mode: Some("   ".to_owned()),
                    extension: None,
                    objects: vec![],
                },
            )
            .expect_err("expected failure");

        let requests = service.port.dump_requests.borrow();
        assert_eq!(requests[0].1.mode, DumpModeRequest::Incremental);
        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.response.command, "pull");
                assert_eq!(failure.response.data["requested_mode"], "INCREMENTAL");
                assert_eq!(failure.response.data["message"], "dump failed");
                assert_eq!(failure.response.data["tool"], "dump_config");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn dump_config_rejects_invalid_mode_as_business_failure() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_dump_result(Ok(DumpResult {
                provider: None,
                provider_dispatched: true,
                up_to_date: false,
                ok: true,
                source_set: None,
                extension: None,
                selectors: None,
                requested_mode: DumpMode::Incremental,
                mode: ReportedDumpMode::Incremental,
                mode_reason: None,
                target_path: PathBuf::from("/tmp/out"),
                platform_log_path: None,
                duration_ms: 1,
                message: None,
                losses: None,
            })),
        );

        let error = service
            .dump_config(
                McpCallContext::stdio(),
                &McpDumpConfigRequest {
                    mode: Some("garbage".to_owned()),
                    extension: None,
                    objects: vec![],
                },
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::UnsupportedValue);
                assert_eq!(failure.response.command, "pull");
                assert_eq!(failure.response.data["mode"], "garbage");
                assert_eq!(
                    failure.response.data["errors"][0],
                    "unsupported dump mode: garbage"
                );
                assert_eq!(
                    failure
                        .response
                        .error
                        .as_ref()
                        .map(|error| error.code.as_str()),
                    Some("unsupported_value")
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn dump_config_partial_success_preserves_partial_mode_and_warning_message() {
        let port = StubPort::with_dump_result(Ok(DumpResult {
            provider: None,
            provider_dispatched: true,
            up_to_date: false,
            ok: true,
            source_set: Some("main".to_owned()),
            extension: None,
            selectors: None,
            requested_mode: DumpMode::Partial,
            mode: ReportedDumpMode::Partial,
            mode_reason: None,
            target_path: PathBuf::from("/tmp/out"),
            platform_log_path: None,
            duration_ms: 14,
            message: Some(
                "IBCMD does not support object-scoped partial dump; ran incremental export for source-set 'main' instead"
                    .to_owned(),
            ),
            losses: None,
        }));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .dump_config(
                McpCallContext::stdio(),
                &McpDumpConfigRequest {
                    mode: Some("PARTIAL".to_owned()),
                    extension: None,
                    objects: vec!["  Catalog.Item  ".to_owned()],
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.data["mode"], "PARTIAL");
        assert!(response.data["message"]
            .as_str()
            .expect("message")
            .contains("IBCMD does not support object-scoped partial dump"));
        let requests = service.port.dump_requests.borrow();
        assert_eq!(requests[0].1.mode, DumpModeRequest::Partial);
        assert_eq!(requests[0].1.objects, vec!["  Catalog.Item  ".to_owned()]);
    }

    #[test]
    fn dump_config_partial_failure_payload_preserves_partial_mode_and_warning() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_dump_result(Err(UseCaseFailure::with_payload(
                UseCaseError::new(
                    UseCaseErrorKind::Platform,
                    "IBCMD does not support object-scoped partial dump; export failed",
                ),
                DumpResult {
                    provider: None,
                    provider_dispatched: true,
                    up_to_date: false,
                    ok: false,
                    source_set: Some("main".to_owned()),
                    extension: None,
                    selectors: None,
                    requested_mode: DumpMode::Partial,
                    mode: ReportedDumpMode::Partial,
                    mode_reason: None,
                    target_path: PathBuf::from("/tmp/out"),
                    platform_log_path: None,
                    duration_ms: 3,
                    message: Some(
                        "IBCMD does not support object-scoped partial dump; export failed"
                            .to_owned(),
                    ),
                    losses: None,
                },
            ))),
        );

        let error = service
            .dump_config(
                McpCallContext::stdio(),
                &McpDumpConfigRequest {
                    mode: Some("PARTIAL".to_owned()),
                    extension: None,
                    objects: vec!["Catalog.Item".to_owned()],
                },
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.response.data["mode"], "PARTIAL");
                assert!(failure.response.data["message"]
                    .as_str()
                    .expect("message")
                    .contains("IBCMD does not support object-scoped partial dump"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn launch_app_maps_supported_aliases() {
        let cases = [
            (
                "designer",
                LaunchMode::Designer,
                LaunchTargetRequest::designer(),
            ),
            (
                "configurator",
                LaunchMode::Designer,
                LaunchTargetRequest::designer(),
            ),
            (
                " 1CV8 ",
                LaunchMode::Designer,
                LaunchTargetRequest::designer(),
            ),
            (
                "конфигуратор",
                LaunchMode::Designer,
                LaunchTargetRequest::designer(),
            ),
            ("thin", LaunchMode::Thin, LaunchTargetRequest::thin_client()),
            (
                "thin-client",
                LaunchMode::Thin,
                LaunchTargetRequest::thin_client(),
            ),
            (
                "thin client",
                LaunchMode::Thin,
                LaunchTargetRequest::thin_client(),
            ),
            (
                "THIN_CLIENT",
                LaunchMode::Thin,
                LaunchTargetRequest::thin_client(),
            ),
            ("tc", LaunchMode::Thin, LaunchTargetRequest::thin_client()),
            (
                "1cv8c",
                LaunchMode::Thin,
                LaunchTargetRequest::thin_client(),
            ),
            (
                "  тонкий клиент  ",
                LaunchMode::Thin,
                LaunchTargetRequest::thin_client(),
            ),
            (
                "тонкий",
                LaunchMode::Thin,
                LaunchTargetRequest::thin_client(),
            ),
            (
                "thick",
                LaunchMode::Thick,
                LaunchTargetRequest::thick_client(),
            ),
            (
                "thick-client",
                LaunchMode::Thick,
                LaunchTargetRequest::thick_client(),
            ),
            (
                "thick client",
                LaunchMode::Thick,
                LaunchTargetRequest::thick_client(),
            ),
            (
                "THICK_CLIENT",
                LaunchMode::Thick,
                LaunchTargetRequest::thick_client(),
            ),
            (
                " толстый клиент ",
                LaunchMode::Thick,
                LaunchTargetRequest::thick_client(),
            ),
            (
                "толстый",
                LaunchMode::Thick,
                LaunchTargetRequest::thick_client(),
            ),
        ];

        for (alias, result_mode, request_mode) in cases {
            let port = StubPort::with_launch_result(Ok(LaunchResult {
                via: LaunchVia::Connection,
                ok: true,
                mode: result_mode,
                pid: Some(42),
                binary: PathBuf::from("/opt/1cv8"),
                url: None,
                platform_resolution: Some(sample_platform_resolution("/opt/1cv8")),
                provider_dispatched: true,
                plan: None,
                message: None,
                mcp_readiness: None,
                external_epf_wait: None,
                client_wait: None,
                debug: None,
            }));
            let config = sample_config();
            let service = McpService::with_port(&config, port);

            let response = service
                .launch_app(
                    McpCallContext::http(),
                    &McpLaunchAppRequest {
                        utility_type: alias.to_owned(),
                        ..McpLaunchAppRequest::default()
                    },
                )
                .expect("success");

            assert!(response.ok, "alias {alias}");
            assert_eq!(response.command, "launch");
            let requests = service.port.launch_requests.borrow();
            assert_eq!(requests[0].1.target, request_mode, "alias {alias}");
        }
    }

    #[test]
    fn launch_app_maps_client_mcp_vanessa_options() {
        let port = StubPort::with_launch_result(Ok(LaunchResult {
            via: LaunchVia::Connection,
            ok: true,
            mode: LaunchMode::Mcp,
            pid: Some(42),
            binary: PathBuf::from("/opt/1cv8"),
            url: None,
            platform_resolution: Some(sample_platform_resolution("/opt/1cv8")),
            provider_dispatched: true,
            plan: None,
            message: None,
            mcp_readiness: None,
            external_epf_wait: None,
            client_wait: None,
            debug: None,
        }));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .launch_app(
                McpCallContext::http(),
                &McpLaunchAppRequest {
                    via: None,
                    utility_type: "mcp".to_owned(),
                    mcp_scenario: Some("va".to_owned()),
                    mode: Some("ordinary".to_owned()),
                    mcp_config: Some("/tmp/mcp.json".to_owned()),
                    mcp_port: Some(1550),
                    wait_ready: Some(true),
                },
            )
            .expect("success");

        assert!(response.ok);
        let requests = service.port.launch_requests.borrow();
        assert_eq!(
            requests[0].1.target,
            LaunchTargetRequest::client_mcp_with_mode(ClientMcpMode::Ordinary)
        );
        assert_eq!(
            requests[0].1.client_mcp.as_ref().expect("client mcp"),
            &crate::use_cases::request::ClientMcpOptionsRequest {
                config_path: Some("/tmp/mcp.json".to_owned()),
                port: Some(1550),
                addon: Some(ClientMcpAddonRequest::VanessaAutomation),
                wait_ready: true,
            }
        );
    }

    #[test]
    fn launch_app_rejects_mcp_options_for_non_mcp_utility() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_launch_result(Ok(LaunchResult {
                via: LaunchVia::Connection,
                ok: true,
                mode: LaunchMode::Thin,
                pid: Some(42),
                binary: PathBuf::from("/opt/1cv8c"),
                url: None,
                platform_resolution: Some(sample_platform_resolution("/opt/1cv8c")),
                provider_dispatched: true,
                plan: None,
                message: None,
                mcp_readiness: None,
                external_epf_wait: None,
                client_wait: None,
                debug: None,
            })),
        );

        let error = service
            .launch_app(
                McpCallContext::http(),
                &McpLaunchAppRequest {
                    utility_type: "thin".to_owned(),
                    wait_ready: Some(true),
                    ..McpLaunchAppRequest::default()
                },
            )
            .expect_err("expected mcp-only option failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::UnsupportedValue);
                assert_eq!(
                    failure.response.data["message"],
                    "mcpConfig, mcpPort, mode, mcpScenario, and waitReady are supported only when utilityType is mcp"
                );
                assert_eq!(failure.response.data["field"], "utilityType");
                assert_eq!(service.port.launch_requests.borrow().len(), 0);
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn launch_app_ignores_blank_mcp_string_options_for_non_mcp_utility() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_launch_result(Ok(LaunchResult {
                via: LaunchVia::Connection,
                ok: true,
                mode: LaunchMode::Thin,
                pid: Some(42),
                binary: PathBuf::from("/opt/1cv8c"),
                url: None,
                platform_resolution: Some(sample_platform_resolution("/opt/1cv8c")),
                provider_dispatched: true,
                plan: None,
                message: None,
                mcp_readiness: None,
                external_epf_wait: None,
                client_wait: None,
                debug: None,
            })),
        );

        let response = service
            .launch_app(
                McpCallContext::http(),
                &McpLaunchAppRequest {
                    utility_type: "thin".to_owned(),
                    mcp_config: Some(" ".to_owned()),
                    mode: Some("".to_owned()),
                    mcp_scenario: Some(" \t ".to_owned()),
                    ..McpLaunchAppRequest::default()
                },
            )
            .expect("blank MCP string options are omitted");

        assert!(response.ok);
        let requests = service.port.launch_requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1.target, LaunchTargetRequest::thin_client());
    }

    #[test]
    fn launch_app_rejects_semicolon_in_mcp_config_path() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_launch_result(Ok(LaunchResult {
                via: LaunchVia::Connection,
                ok: true,
                mode: LaunchMode::Mcp,
                pid: Some(42),
                binary: PathBuf::from("/opt/1cv8"),
                url: None,
                platform_resolution: Some(sample_platform_resolution("/opt/1cv8")),
                provider_dispatched: true,
                plan: None,
                message: None,
                mcp_readiness: None,
                external_epf_wait: None,
                client_wait: None,
                debug: None,
            })),
        );

        let error = service
            .launch_app(
                McpCallContext::http(),
                &McpLaunchAppRequest {
                    utility_type: "mcp".to_owned(),
                    mcp_config: Some("/tmp/mcp.json;debug=true".to_owned()),
                    ..McpLaunchAppRequest::default()
                },
            )
            .expect_err("expected mcp config validation failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::UnsupportedValue);
                assert_eq!(
                    failure.response.data["message"],
                    "mcpConfig must not contain ';' because the /C runMcp payload is semicolon-delimited"
                );
                assert_eq!(service.port.launch_requests.borrow().len(), 0);
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn launch_app_rejects_zero_mcp_port() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_launch_result(Ok(LaunchResult {
                via: LaunchVia::Connection,
                ok: true,
                mode: LaunchMode::Mcp,
                pid: Some(42),
                binary: PathBuf::from("/opt/1cv8"),
                url: None,
                platform_resolution: Some(sample_platform_resolution("/opt/1cv8")),
                provider_dispatched: true,
                plan: None,
                message: None,
                mcp_readiness: None,
                external_epf_wait: None,
                client_wait: None,
                debug: None,
            })),
        );

        let error = service
            .launch_app(
                McpCallContext::http(),
                &McpLaunchAppRequest {
                    utility_type: "mcp".to_owned(),
                    mcp_port: Some(0),
                    ..McpLaunchAppRequest::default()
                },
            )
            .expect_err("expected mcp port validation failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::UnsupportedValue);
                assert_eq!(
                    failure.response.data["message"],
                    "mcpPort must be greater than or equal to 1"
                );
                assert_eq!(service.port.launch_requests.borrow().len(), 0);
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn launch_app_rejects_blank_alias_with_consistent_validation_message() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_launch_result(Ok(LaunchResult {
                via: LaunchVia::Connection,
                ok: true,
                mode: LaunchMode::Designer,
                pid: None,
                binary: PathBuf::from("/opt/1cv8"),
                url: None,
                platform_resolution: Some(sample_platform_resolution("/opt/1cv8")),
                provider_dispatched: true,
                plan: None,
                message: None,
                mcp_readiness: None,
                external_epf_wait: None,
                client_wait: None,
                debug: None,
            })),
        );

        let error = service
            .launch_app(
                McpCallContext::stdio(),
                &McpLaunchAppRequest {
                    utility_type: "   ".to_owned(),
                    ..McpLaunchAppRequest::default()
                },
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::InvalidArgument);
                assert_eq!(failure.error.message, "utilityType must not be blank");
                assert_eq!(
                    failure.response.data["message"],
                    "utilityType must not be blank"
                );
                assert_eq!(failure.response.data["tool"], "launch_app");
                assert_eq!(failure.response.data["field"], "utilityType");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn launch_app_rejects_unknown_alias_as_business_failure() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_launch_result(Ok(LaunchResult {
                via: LaunchVia::Connection,
                ok: true,
                mode: LaunchMode::Designer,
                pid: None,
                binary: PathBuf::from("/opt/1cv8"),
                url: None,
                platform_resolution: Some(sample_platform_resolution("/opt/1cv8")),
                provider_dispatched: true,
                plan: None,
                message: None,
                mcp_readiness: None,
                external_epf_wait: None,
                client_wait: None,
                debug: None,
            })),
        );

        let error = service
            .launch_app(
                McpCallContext::stdio(),
                &McpLaunchAppRequest {
                    utility_type: "unknown".to_owned(),
                    ..McpLaunchAppRequest::default()
                },
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::UnsupportedValue);
                assert_eq!(
                    failure.response.data["message"],
                    "unsupported launch utilityType: unknown"
                );
                assert_eq!(failure.response.data["field"], "utilityType");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_edt_maps_blank_project_to_all_projects() {
        let port = StubPort::with_syntax_result(Ok(sample_syntax_result(SyntaxCheckStatus::Clean)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .check_syntax_edt(
                McpCallContext::stdio(),
                &McpCheckSyntaxEdtRequest {
                    project_name: Some(" ".to_owned()),
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.command, "check");
        let requests = service.port.syntax_requests.borrow();
        assert_eq!(
            requests[0].1.target,
            SyntaxTargetRequest::Edt { projects: vec![] }
        );
    }

    #[test]
    fn check_syntax_edt_maps_failure_without_payload() {
        let port = StubPort::with_syntax_result(Err(UseCaseFailure::without_payload(
            UseCaseError::new(UseCaseErrorKind::Validation, "edt project not found"),
        )));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let error = service
            .check_syntax_edt(
                McpCallContext::stdio(),
                &McpCheckSyntaxEdtRequest::default(),
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::InvalidArgument);
                assert_eq!(failure.response.data["message"], "edt project not found");
                assert_eq!(failure.response.data["tool"], "check_syntax_edt");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn normalize_extension_scope_covers_tri_state_matrix() {
        let cases = [
            (None, None, SyntaxExtensionScope::AllExtensions),
            (None, Some(false), SyntaxExtensionScope::MainConfiguration),
            (None, Some(true), SyntaxExtensionScope::AllExtensions),
            (
                Some(" Ext "),
                None,
                SyntaxExtensionScope::SingleExtension {
                    name: "Ext".to_owned(),
                },
            ),
            (
                Some(" Ext "),
                Some(false),
                SyntaxExtensionScope::SingleExtension {
                    name: "Ext".to_owned(),
                },
            ),
            (
                Some(" Ext "),
                Some(true),
                SyntaxExtensionScope::SingleExtensionAndAll {
                    name: "Ext".to_owned(),
                },
            ),
            (Some(" "), None, SyntaxExtensionScope::AllExtensions),
        ];

        for (extension, all_extensions, expected) in cases {
            assert_eq!(
                normalize_extension_scope(extension, all_extensions),
                expected
            );
        }
    }

    #[test]
    fn check_syntax_designer_config_maps_normalized_defaults() {
        let port = StubPort::with_syntax_result(Ok(sample_syntax_result(SyntaxCheckStatus::Clean)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .check_syntax_designer_config(
                McpCallContext::http(),
                &McpCheckSyntaxDesignerConfigRequest {
                    extension: None,
                    ..McpCheckSyntaxDesignerConfigRequest::default()
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.command, "check");
        let requests = service.port.syntax_requests.borrow();
        match &requests[0].1.target {
            SyntaxTargetRequest::DesignerConfig(request) => {
                assert!(request.has_client_scope(DesignerClientScope::ThinClient));
                assert!(request.has_client_scope(DesignerClientScope::Server));
                assert!(request.extended_modules().is_enabled());
                assert!(request.extension_scope().includes_all_extensions());
            }
            other => panic!("unexpected target: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_designer_config_uses_extension_scope_helper() {
        let port = StubPort::with_syntax_result(Ok(sample_syntax_result(SyntaxCheckStatus::Clean)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        service
            .check_syntax_designer_config(
                McpCallContext::http(),
                &McpCheckSyntaxDesignerConfigRequest {
                    extension: Some(" Ext ".to_owned()),
                    all_extensions: Some(true),
                    ..McpCheckSyntaxDesignerConfigRequest::default()
                },
            )
            .expect("success");

        let requests = service.port.syntax_requests.borrow();
        match &requests[0].1.target {
            SyntaxTargetRequest::DesignerConfig(request) => {
                assert_eq!(request.extension_scope().extension(), Some("Ext"));
                assert!(request.extension_scope().includes_all_extensions());
            }
            other => panic!("unexpected target: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_designer_config_rejects_sync_dependency_without_calling_use_case() {
        let port = StubPort::with_syntax_result(Ok(sample_syntax_result(SyntaxCheckStatus::Clean)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let error = service
            .check_syntax_designer_config(
                McpCallContext::stdio(),
                &McpCheckSyntaxDesignerConfigRequest {
                    extended_modules_check: Some(false),
                    check_use_synchronous_calls: Some(true),
                    ..McpCheckSyntaxDesignerConfigRequest::default()
                },
            )
            .expect_err("expected failure");

        assert!(service.port.syntax_requests.borrow().is_empty());
        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::InvalidArgument);
                assert_eq!(
                    failure.response.data["message"],
                    "checkUseSynchronousCalls requires extendedModulesCheck=true"
                );
                assert_eq!(
                    failure.response.data["errors"][0],
                    "checkUseSynchronousCalls requires extendedModulesCheck=true"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_designer_config_rejects_modality_dependency_without_calling_use_case() {
        let port = StubPort::with_syntax_result(Ok(sample_syntax_result(SyntaxCheckStatus::Clean)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let error = service
            .check_syntax_designer_config(
                McpCallContext::stdio(),
                &McpCheckSyntaxDesignerConfigRequest {
                    extended_modules_check: Some(false),
                    check_use_modality: Some(true),
                    ..McpCheckSyntaxDesignerConfigRequest::default()
                },
            )
            .expect_err("expected failure");

        assert!(service.port.syntax_requests.borrow().is_empty());
        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::InvalidArgument);
                assert_eq!(
                    failure.response.data["message"],
                    "checkUseModality requires extendedModulesCheck=true"
                );
                assert_eq!(
                    failure.response.data["errors"][0],
                    "checkUseModality requires extendedModulesCheck=true"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_designer_config_maps_failure_payload_into_business_failure() {
        let port = StubPort::with_syntax_result(Err(UseCaseFailure::with_payload(
            UseCaseError::new(UseCaseErrorKind::Platform, "designer failed"),
            sample_syntax_result(SyntaxCheckStatus::ToolFailed),
        )));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let error = service
            .check_syntax_designer_config(
                McpCallContext::stdio(),
                &McpCheckSyntaxDesignerConfigRequest::default(),
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::PlatformFailure);
                assert_eq!(failure.response.data["status"], "tool_failed");
                assert_eq!(failure.response.data["stderr"], "designer stderr");
                assert_eq!(failure.response.data["log_read_warning"], "log truncated");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_designer_modules_maps_success_request() {
        let port =
            StubPort::with_syntax_result(Ok(sample_syntax_result(SyntaxCheckStatus::IssuesFound)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let response = service
            .check_syntax_designer_modules(
                McpCallContext::http(),
                &McpCheckSyntaxDesignerModulesRequest {
                    extension: Some("Ext".to_owned()),
                    all_extensions: Some(false),
                    ..McpCheckSyntaxDesignerModulesRequest::default()
                },
            )
            .expect("success");

        assert!(response.ok);
        assert_eq!(response.data["status"], "issues_found");
        let requests = service.port.syntax_requests.borrow();
        match &requests[0].1.target {
            SyntaxTargetRequest::DesignerConfig(request) => {
                assert!(request.has_client_scope(DesignerClientScope::ThinClient));
                assert!(request.has_client_scope(DesignerClientScope::Server));
                assert_eq!(request.extension_scope().extension(), Some("Ext"));
                assert!(!request.extension_scope().includes_all_extensions());
            }
            other => panic!("unexpected target: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_designer_modules_uses_extension_scope_helper() {
        let port = StubPort::with_syntax_result(Ok(sample_syntax_result(SyntaxCheckStatus::Clean)));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        service
            .check_syntax_designer_modules(
                McpCallContext::http(),
                &McpCheckSyntaxDesignerModulesRequest {
                    extension: Some(" ".to_owned()),
                    all_extensions: None,
                    ..McpCheckSyntaxDesignerModulesRequest::default()
                },
            )
            .expect("success");

        let requests = service.port.syntax_requests.borrow();
        match &requests[0].1.target {
            SyntaxTargetRequest::DesignerConfig(request) => {
                assert_eq!(request.extension_scope().extension(), None);
                assert!(request.extension_scope().includes_all_extensions());
            }
            other => panic!("unexpected target: {other:?}"),
        }
    }

    #[test]
    fn check_syntax_designer_modules_maps_failure_without_payload() {
        let port = StubPort::with_syntax_result(Err(UseCaseFailure::without_payload(
            UseCaseError::new(UseCaseErrorKind::Validation, "no syntax modes selected"),
        )));
        let config = sample_config();
        let service = McpService::with_port(&config, port);

        let error = service
            .check_syntax_designer_modules(
                McpCallContext::stdio(),
                &McpCheckSyntaxDesignerModulesRequest::default(),
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Business(failure) => {
                assert_eq!(failure.error.code, McpErrorCode::InvalidArgument);
                assert_eq!(failure.response.data["message"], "no syntax modes selected");
                assert_eq!(
                    failure.response.data["tool"],
                    "check_syntax_designer_modules"
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn rejects_non_mcp_transport_as_internal_error() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_build_result(Ok(BuildResult {
                detection: Default::default(),
                provider: None,
                provider_dispatched: true,
                ok: true,
                steps: vec![],
                duration_ms: 0,
                sessions: None,
            })),
        );

        let error = service
            .build_project(
                McpCallContext::new(ExecutionTransport::Cli),
                &McpBuildProjectRequest::default(),
            )
            .expect_err("expected failure");

        match error {
            McpServiceError::Internal(error) => {
                assert_eq!(error.code, McpErrorCode::Internal);
                assert!(error.message.contains("non-MCP transport"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn internal_error_is_not_confused_with_business_failure() {
        let config = sample_config();
        let service = McpService::with_port(
            &config,
            StubPort::with_build_result(Ok(BuildResult {
                detection: Default::default(),
                provider: None,
                provider_dispatched: true,
                ok: true,
                steps: vec![],
                duration_ms: 0,
                sessions: None,
            })),
        );

        let error = service
            .build_project(
                McpCallContext::new(ExecutionTransport::Cli),
                &McpBuildProjectRequest::default(),
            )
            .expect_err("expected failure");

        assert!(matches!(error, McpServiceError::Internal(_)));
        assert!(!matches!(error, McpServiceError::Business(_)));
    }

    fn sample_config() -> AppConfig {
        AppConfig {
            local_path: PathBuf::from("/tmp/project").join(".local"),
            base_path: PathBuf::from("/tmp/project"),
            work_path: PathBuf::from("/tmp/work"),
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
                path: Path::new("src").to_path_buf(),
            }],
            tools: ToolsConfig {
                platform: PlatformToolConfig::default(),
                enterprise: Default::default(),
                edt_cli: Default::default(),
                ..Default::default()
            },
            mcp: Default::default(),
            tests: TestsConfig::default(),
        }
    }

    fn sample_platform_resolution(path: &str) -> PlatformResolution {
        PlatformResolution {
            path: PathBuf::from(path),
            version: Some("8.3.25.1234".to_owned()),
            source: PlatformResolutionSource::Explicit,
            installation_root: PathBuf::from("/opt"),
        }
    }

    fn sample_test_result(ok: bool) -> TestRunResult {
        let retained = RetainedPaths {
            run_dir: PathBuf::from("/tmp/run"),
            config_json: PathBuf::from("/tmp/config.json"),
            junit_xml: Some(PathBuf::from("/tmp/junit.xml")),
            yaxunit_log: PathBuf::from("/tmp/yaxunit.log"),
            platform_log: PathBuf::from("/tmp/platform.log"),
            sentinel: PathBuf::from("/tmp/sentinel"),
        };
        let report = TestReport {
            summary: TestSummary {
                total: 3,
                passed: 2,
                failed: 1,
                skipped: 0,
                errors: 0,
            },
            suites: vec![TestSuite {
                name: "Smoke".to_owned(),
                package: None,
                class_name: None,
                context: None,
                tags: Vec::new(),
                problems: Vec::new(),
                cases: vec![
                    TestCase {
                        name: "ok".to_owned(),
                        class_name: None,
                        context: None,
                        tags: Vec::new(),
                        status: TestStatus::Passed,
                        duration_ms: 10,
                        failure_message: None,
                        stack_trace: None,
                        problems: Vec::new(),
                    },
                    TestCase {
                        name: "fail".to_owned(),
                        class_name: Some("Smoke".to_owned()),
                        context: None,
                        tags: Vec::new(),
                        status: TestStatus::Failed,
                        duration_ms: 11,
                        failure_message: Some("assert".to_owned()),
                        stack_trace: Some("trace".to_owned()),
                        problems: Vec::new(),
                    },
                ],
                duration_ms: 21,
            }],
            extracted_errors: (!ok)
                .then_some(vec!["assert".to_owned()])
                .unwrap_or_default(),
        };
        let mut outcome = crate::domain::execution::ExecutionOutcome::new(if ok {
            crate::domain::execution::ExecutionStatus::Succeeded
        } else {
            crate::domain::execution::ExecutionStatus::Failed
        })
        .with_metrics(crate::domain::execution::ExecutionMetrics::from(
            &report.summary,
        ))
        .with_payload(report);
        if !ok {
            outcome = outcome.with_errors(vec![crate::domain::test::test_execution_error(
                crate::domain::test::TestErrorKind::TestFailures,
                "Tests failed",
            )]);
        }
        outcome = outcome.with_artifacts(retained.into_artifact_set());

        TestRunResult::from_outcome(
            outcome,
            TestTarget::All,
            TestOutputMode::Full,
            vec![],
            if ok {
                vec![]
            } else {
                vec![
                    StepResult::failed("test", ExecutionStepKind::PlatformCommand, 120)
                        .with_message("boom")
                        .with_errors(vec![crate::domain::test::test_execution_error(
                            crate::domain::test::TestErrorKind::TestFailures,
                            "boom",
                        )]),
                ]
            },
            120,
        )
    }

    fn sample_syntax_result(status: SyntaxCheckStatus) -> SyntaxCheckResult {
        SyntaxCheckResult {
            provider: None,
            provider_dispatched: true,
            message: None,
            status,
            exit_code: if matches!(status, SyntaxCheckStatus::Clean) {
                0
            } else {
                1
            },
            check_name: crate::domain::syntax::CheckName::DesignerConfig,
            issues: if matches!(status, SyntaxCheckStatus::IssuesFound) {
                vec![Issue::Module(ModuleIssue {
                    path: "src/CommonModule.bsl".to_owned(),
                    line: Some(10),
                    column: Some(4),
                    message: "broken".to_owned(),
                    severity: IssueSeverity::Error,
                })]
            } else {
                vec![]
            },
            summary: SyntaxIssueSummary {
                errors: usize::from(matches!(status, SyntaxCheckStatus::IssuesFound)),
                warnings: 0,
                info: 0,
            },
            duration_ms: 55,
            platform_log_path: None,
            stderr: matches!(status, SyntaxCheckStatus::ToolFailed)
                .then_some("designer stderr".to_owned()),
            log_read_warning: matches!(status, SyntaxCheckStatus::ToolFailed)
                .then_some("log truncated".to_owned()),
        }
    }

    /// Конверт ответа MCP несёт слой отказа так же, как сам отказ MCP: перевод в конверт
    /// его не теряет (`INV.WIRE.AN-ENVIRONMENT-REFUSAL-NAMES-ITS-LAYER`).
    #[test]
    fn the_mcp_response_envelope_keeps_the_environment_layer() {
        use crate::platform::agent::AgentError;
        use crate::support::error::{AppError, EnvironmentLayer};
        use crate::use_cases::result::UseCaseError;

        let error = UseCaseError::from(AppError::from(AgentError::PortTaken {
            port: 1543,
            detail: "taken".to_owned(),
        }));
        let business = super::McpBusinessError::from_use_case(&error);
        assert_eq!(business.layer, Some(EnvironmentLayer::AgentStart));

        let envelope = super::envelope_error(&business);

        assert_eq!(envelope.layer, Some(EnvironmentLayer::AgentStart));
        assert_eq!(envelope.message, business.message);
    }
}
