use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// MCP request for `build_project`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct McpBuildProjectRequest {
    /// Optional full-rebuild flag from the MCP tool surface.
    #[schemars(description = "Run a full rebuild instead of an incremental build.")]
    pub full_rebuild: Option<bool>,
    /// Optional source-set selector from v8project.yaml.
    #[schemars(description = "Source-set name to build. When omitted, all source-sets are built.")]
    pub source_set: Option<String>,
}

/// MCP request for `run_all_tests`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct McpRunAllTestsRequest {
    /// Optional full-report flag from the MCP tool surface.
    #[schemars(description = "Return the full test report instead of compact summary data.")]
    pub full: Option<bool>,
    /// Test runner to execute. Defaults to `yaxunit`; use `vanessa` for Vanessa Automation.
    #[schemars(description = "Test runner to execute: yaxunit or vanessa. Defaults to yaxunit.")]
    pub runner: Option<String>,
    /// Vanessa Automation profile override. When omitted, tests.va.profile is used.
    #[schemars(description = "Vanessa Automation profile override for runner=vanessa.")]
    pub profile: Option<String>,
    /// Vanessa feature names from the selected profile to run.
    #[schemars(description = "Vanessa feature names to run for runner=vanessa.")]
    pub feature: Vec<String>,
    /// Vanessa tag expressions to include.
    #[schemars(description = "Vanessa tag expressions to include for runner=vanessa.")]
    pub filter_tag: Vec<String>,
    /// Vanessa tag expressions to exclude.
    #[schemars(description = "Vanessa tag expressions to exclude for runner=vanessa.")]
    pub ignore_tag: Vec<String>,
    /// Vanessa scenario name filters.
    #[schemars(description = "Vanessa scenario name filters for runner=vanessa.")]
    pub scenario_filter: Vec<String>,
}

/// MCP request for `run_module_tests`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpRunModuleTestsRequest {
    /// Module name to execute.
    #[schemars(description = "Module name to execute tests for.")]
    pub module_name: String,
    /// Optional full-report flag from the MCP tool surface.
    #[serde(default)]
    #[schemars(description = "Return the full test report instead of compact summary data.")]
    pub full: Option<bool>,
}

/// MCP request for `dump_config`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct McpDumpConfigRequest {
    /// Optional raw dump mode. Null/blank defaults to `INCREMENTAL` in service mappers.
    #[schemars(
        description = "Dump mode. INCREMENTAL (default) dumps changed objects over the source directory; PARTIAL dumps only the listed objects; FULL dumps the whole configuration and replaces the source directory. In a Git working tree a Designer INCREMENTAL dump with a usable description stages changes and checks conflicting destinations before transfer. Other modes check the directory before the dump. If local changes would be lost, save your work, commit or stash it and call again, or run the CLI `pull <SET> --force` for the same source set, which discards it. An unchanged generation answers up_to_date unless there are unresolved removals. In an EDT-format project every mode replaces the project directory."
    )]
    pub mode: Option<String>,
    /// Optional extension name.
    #[schemars(
        description = "Extension name to dump. When omitted, the main configuration is dumped."
    )]
    pub extension: Option<String>,
    /// Requested object list for partial dump.
    #[serde(default)]
    #[schemars(
        description = "Metadata objects for PARTIAL dumps. Use canonical TYPE:NAME selectors (for example Catalog:Items); legacy TYPE.NAME selectors are accepted for compatibility. Selector syntax is validated before the platform is started."
    )]
    pub objects: Vec<String>,
}

/// MCP request for `launch_app`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct McpLaunchAppRequest {
    /// Raw utility alias from the MCP tool surface.
    #[schemars(
        description = "Client type to launch. Examples: mcp, client-mcp; thin-client, thin, tc; thick-client, thick; designer, configurator."
    )]
    pub utility_type: String,
    /// Optional client-side MCP scenario. Use `va` for Vanessa Automation MCP.
    #[schemars(description = "Optional client MCP scenario. Use va for Vanessa Automation.")]
    pub mcp_scenario: Option<String>,
    /// 1C client mode for `utilityType=mcp`: thin, thick, or ordinary. Defaults to thin.
    #[schemars(description = "Client mode for utilityType=mcp: thin, thick, or ordinary.")]
    pub mode: Option<String>,
    /// Optional client MCP config path passed as runMcp=<FILE>.
    #[schemars(description = "Optional client MCP config path passed as runMcp=<FILE>.")]
    pub mcp_config: Option<String>,
    /// Optional client MCP port override.
    #[schemars(description = "Optional client MCP port override.")]
    pub mcp_port: Option<u16>,
    /// Wait until the client MCP endpoint responds to initialize and tools/list.
    #[schemars(
        description = "Wait until the client MCP endpoint responds to initialize and tools/list."
    )]
    pub wait_ready: Option<bool>,
    /// Which address opens the base: web or connection. Thin client only.
    #[schemars(
        description = "Which address opens the base: web for infobase.web.url, connection for infobase.connection. Thin client only; the default is infobase.connection, or infobase.web.url when no connection string is declared."
    )]
    pub via: Option<String>,
}

/// MCP request for `check_syntax_edt`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct McpCheckSyntaxEdtRequest {
    /// Optional project name; when absent, all EDT projects are checked.
    #[schemars(
        description = "EDT project name to check. When omitted, all EDT projects are checked."
    )]
    pub project_name: Option<String>,
}

/// MCP request for `check_syntax_designer_config`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct McpCheckSyntaxDesignerConfigRequest {
    #[schemars(description = "Enable Designer configuration log integrity checks.")]
    pub config_log_integrity: Option<bool>,
    #[schemars(description = "Enable incorrect references checks.")]
    pub incorrect_references: Option<bool>,
    #[schemars(description = "Run checks for thin client context.")]
    pub thin_client: Option<bool>,
    #[schemars(description = "Run checks for web client context.")]
    pub web_client: Option<bool>,
    #[schemars(description = "Run checks for mobile client context.")]
    pub mobile_client: Option<bool>,
    #[schemars(description = "Run checks for server context.")]
    pub server: Option<bool>,
    #[schemars(description = "Run checks for external connection context.")]
    pub external_connection: Option<bool>,
    #[schemars(description = "Run checks for external connection server context.")]
    pub external_connection_server: Option<bool>,
    #[schemars(description = "Run checks for mobile application client context.")]
    pub mobile_app_client: Option<bool>,
    #[schemars(description = "Run checks for mobile application server context.")]
    pub mobile_app_server: Option<bool>,
    #[schemars(description = "Run checks for thick client managed application context.")]
    pub thick_client_managed_application: Option<bool>,
    #[schemars(description = "Run checks for thick client server managed application context.")]
    pub thick_client_server_managed_application: Option<bool>,
    #[schemars(description = "Run checks for thick client ordinary application context.")]
    pub thick_client_ordinary_application: Option<bool>,
    #[schemars(description = "Run checks for thick client server ordinary application context.")]
    pub thick_client_server_ordinary_application: Option<bool>,
    #[schemars(description = "Enable mobile client digital signature checks.")]
    pub mobile_client_digi_sign: Option<bool>,
    #[schemars(description = "Enable distributive modules checks.")]
    pub distributive_modules: Option<bool>,
    #[schemars(description = "Enable unreferenced procedures checks.")]
    pub unreference_procedures: Option<bool>,
    #[schemars(description = "Enable event handler existence checks.")]
    pub handlers_existence: Option<bool>,
    #[schemars(description = "Enable empty handlers checks.")]
    pub empty_handlers: Option<bool>,
    #[schemars(description = "Enable extended modules checks.")]
    pub extended_modules_check: Option<bool>,
    #[schemars(description = "Enable synchronous calls usage checks.")]
    pub check_use_synchronous_calls: Option<bool>,
    #[schemars(description = "Enable modality usage checks.")]
    pub check_use_modality: Option<bool>,
    #[schemars(description = "Enable unsupported functionality checks.")]
    pub unsupported_functional: Option<bool>,
    /// Optional extension selector. Blank values are treated as absent.
    #[schemars(description = "Extension name to check. Blank values are treated as absent.")]
    pub extension: Option<String>,
    /// Optional tri-state all-extensions flag. When omitted, service mappers infer the default
    /// from `extension`.
    #[schemars(description = "Check all extensions instead of a specific extension.")]
    pub all_extensions: Option<bool>,
}

/// MCP request for `check_syntax_designer_modules`.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct McpCheckSyntaxDesignerModulesRequest {
    #[schemars(description = "Run checks for thin client context.")]
    pub thin_client: Option<bool>,
    #[schemars(description = "Run checks for web client context.")]
    pub web_client: Option<bool>,
    #[schemars(description = "Run checks for server context.")]
    pub server: Option<bool>,
    #[schemars(description = "Run checks for external connection context.")]
    pub external_connection: Option<bool>,
    #[schemars(description = "Run checks for thick client ordinary application context.")]
    pub thick_client_ordinary_application: Option<bool>,
    #[schemars(description = "Run checks for mobile application client context.")]
    pub mobile_app_client: Option<bool>,
    #[schemars(description = "Run checks for mobile application server context.")]
    pub mobile_app_server: Option<bool>,
    #[schemars(description = "Run checks for mobile client context.")]
    pub mobile_client: Option<bool>,
    #[schemars(description = "Enable extended modules checks.")]
    pub extended_modules_check: Option<bool>,
    /// Optional extension selector. Blank values are treated as absent.
    #[schemars(description = "Extension name to check. Blank values are treated as absent.")]
    pub extension: Option<String>,
    /// Optional tri-state all-extensions flag. When omitted, service mappers infer the default
    /// from `extension`.
    #[schemars(description = "Check all extensions instead of a specific extension.")]
    pub all_extensions: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::{
        McpCheckSyntaxDesignerConfigRequest, McpDumpConfigRequest, McpLaunchAppRequest,
        McpRunAllTestsRequest, McpRunModuleTestsRequest,
    };

    #[test]
    fn generated_schema_includes_parameter_descriptions() {
        let run_module = schemars::schema_for!(McpRunModuleTestsRequest);
        let run_module_json = serde_json::to_value(run_module).expect("schema json");
        assert_eq!(
            run_module_json["properties"]["moduleName"]["description"],
            "Module name to execute tests for."
        );

        let run_all = schemars::schema_for!(McpRunAllTestsRequest);
        let run_all_json = serde_json::to_value(run_all).expect("schema json");
        assert_eq!(
            run_all_json["properties"]["runner"]["description"],
            "Test runner to execute: yaxunit or vanessa. Defaults to yaxunit."
        );
        assert_eq!(
            run_all_json["properties"]["scenarioFilter"]["description"],
            "Vanessa scenario name filters for runner=vanessa."
        );

        let launch = schemars::schema_for!(McpLaunchAppRequest);
        let launch_json = serde_json::to_value(launch).expect("schema json");
        assert_eq!(
            launch_json["properties"]["utilityType"]["description"],
            "Client type to launch. Examples: mcp, client-mcp; thin-client, thin, tc; thick-client, thick; designer, configurator."
        );
        assert_eq!(
            launch_json["properties"]["waitReady"]["description"],
            "Wait until the client MCP endpoint responds to initialize and tools/list."
        );
        assert!(launch_json["required"]
            .as_array()
            .expect("required fields")
            .iter()
            .any(|field| field == "utilityType"));

        let dump = schemars::schema_for!(McpDumpConfigRequest);
        let dump_json = serde_json::to_value(dump).expect("schema json");
        // Описание режима говорит последствие FULL и выход из отказа, который у MCP есть.
        let mode = dump_json["properties"]["mode"]["description"]
            .as_str()
            .expect("mode description");
        for phrase in [
            "FULL dumps the whole configuration and replaces the source directory",
            "commit or stash it and call again, or run the CLI `pull <SET> --force` for the same source set",
            "In an EDT-format project every mode replaces the project directory",
        ] {
            assert!(mode.contains(phrase), "{phrase:?}: {mode}");
        }
        assert_eq!(
            dump_json["properties"]["objects"]["description"],
            "Metadata objects for PARTIAL dumps. Use canonical TYPE:NAME selectors (for example Catalog:Items); legacy TYPE.NAME selectors are accepted for compatibility. Selector syntax is validated before the platform is started."
        );

        let syntax = schemars::schema_for!(McpCheckSyntaxDesignerConfigRequest);
        let syntax_json = serde_json::to_value(syntax).expect("schema json");
        assert_eq!(
            syntax_json["properties"]["allExtensions"]["description"],
            "Check all extensions instead of a specific extension."
        );
    }
}
