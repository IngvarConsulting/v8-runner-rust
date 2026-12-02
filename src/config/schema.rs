#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::{schema_for, JsonSchema};
use serde::de::Error as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::model::INFOBASE_NAME_PATTERN;

pub const MAIN_CONFIG_SCHEMA_PATH: &str = "docs/schemas/v8project.schema.json";
pub const LOCAL_CONFIG_SCHEMA_PATH: &str = "docs/schemas/v8project.local.schema.json";

const REPOSITORY_RAW_SCHEMA_BASE: &str =
    "https://raw.githubusercontent.com/IngvarConsulting/v8-runner-rust/master/docs/schemas";

pub fn main_config_schema_url() -> String {
    schema_url("v8project.schema.json")
}

pub fn local_config_schema_url() -> String {
    schema_url("v8project.local.schema.json")
}

pub fn main_config_schema_json() -> Value {
    let mut schema = serde_json::to_value(schema_for!(MainConfigSchema)).expect("schema json");
    set_schema_id(&mut schema, &main_config_schema_url());
    // The deprecated project infobase shares the local syntax except for this machine-local choice.
    if let Some(properties) = schema_object_mut(&mut schema, &["InfobaseSchema"])
        .and_then(|definition| definition.get_mut("properties"))
        .and_then(Value::as_object_mut)
    {
        properties.remove("debug");
    }
    if let Some(definitions) = schema.get_mut("$defs").and_then(Value::as_object_mut) {
        definitions.remove("InfobaseDebugConfig");
    }
    add_tool_extension_schema_constraints(&mut schema);
    add_numeric_runtime_bounds(&mut schema);
    schema
}

pub fn local_config_schema_json() -> Value {
    let mut schema =
        serde_json::to_value(schema_for!(LocalOverlayConfigSchema)).expect("schema json");
    set_schema_id(&mut schema, &local_config_schema_url());
    add_tool_extension_schema_constraints(&mut schema);
    add_numeric_runtime_bounds(&mut schema);
    schema
}

pub fn validate_main_config_schema_boundary(
    root: serde_yaml::Value,
) -> Result<(), serde_yaml::Error> {
    serde_yaml::from_value::<MainConfigSchema>(root).map(|_| ())
}

pub fn validate_local_overlay_schema_boundary(
    root: serde_yaml::Value,
) -> Result<(), serde_yaml::Error> {
    serde_yaml::from_value::<LocalOverlayConfigSchema>(root).map(|_| ())
}

pub fn schema_json_pretty(schema: &Value) -> String {
    let mut text = serde_json::to_string_pretty(schema).expect("schema json");
    text.push('\n');
    text
}

fn schema_url(file_name: &str) -> String {
    format!("{REPOSITORY_RAW_SCHEMA_BASE}/{file_name}")
}

fn set_schema_id(schema: &mut Value, id: &str) {
    let object = schema.as_object_mut().expect("root schema object");
    object.insert("$id".to_owned(), Value::String(id.to_owned()));
}

fn add_tool_extension_schema_constraints(schema: &mut Value) {
    if let Some(object) = schema_object_mut(schema, &["ToolExtensionSchema"]) {
        object.insert(
            "oneOf".to_owned(),
            json!([
                {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "name": { "type": "string" },
                        "source": { "$ref": "#/$defs/ToolExtensionSourceSchema" },
                        "artifact": { "type": "null" }
                    },
                    "required": ["name", "source"]
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "name": { "type": "string" },
                        "source": { "type": "null" },
                        "artifact": { "$ref": "#/$defs/ToolExtensionArtifactSchema" }
                    },
                    "required": ["name", "artifact"]
                }
            ]),
        );
    }

    allow_null_property(schema, &["PartialClientMcpToolSchema"], "extension");
    allow_null_property(schema, &["ToolExtensionSchema"], "source");
    allow_null_property(schema, &["ToolExtensionSchema"], "artifact");
    allow_null_property(schema, &["PartialToolExtensionSchema"], "source");
    allow_null_property(schema, &["PartialToolExtensionSchema"], "artifact");
    reject_multiple_non_null_properties(
        schema,
        &["PartialToolExtensionSchema"],
        &["source", "artifact"],
    );
    reject_multiple_null_properties(
        schema,
        &["PartialToolExtensionSchema"],
        &["source", "artifact"],
    );
}

fn reject_multiple_non_null_properties(schema: &mut Value, def_path: &[&str], names: &[&str]) {
    let Some(object) = schema_object_mut(schema, def_path) else {
        return;
    };
    let all_of = object
        .entry("allOf")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .expect("schema allOf array");

    for i in 0..names.len() {
        for j in (i + 1)..names.len() {
            all_of.push(json!({
                "not": {
                    "allOf": [
                        {
                            "required": [names[i]],
                            "properties": {
                                names[i]: { "not": { "type": "null" } }
                            }
                        },
                        {
                            "required": [names[j]],
                            "properties": {
                                names[j]: { "not": { "type": "null" } }
                            }
                        }
                    ]
                }
            }));
        }
    }
}

fn reject_multiple_null_properties(schema: &mut Value, def_path: &[&str], names: &[&str]) {
    let Some(object) = schema_object_mut(schema, def_path) else {
        return;
    };
    let all_of = object
        .entry("allOf")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .expect("schema allOf array");

    for i in 0..names.len() {
        for j in (i + 1)..names.len() {
            all_of.push(json!({
                "not": {
                    "allOf": [
                        {
                            "required": [names[i]],
                            "properties": {
                                names[i]: { "type": "null" }
                            }
                        },
                        {
                            "required": [names[j]],
                            "properties": {
                                names[j]: { "type": "null" }
                            }
                        }
                    ]
                }
            }));
        }
    }
}

fn allow_null_property(schema: &mut Value, def_path: &[&str], property: &str) {
    let Some(object) = schema_object_mut(schema, def_path) else {
        return;
    };
    let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(current) = properties.remove(property) else {
        return;
    };
    let description = current.get("description").cloned();

    let mut replacement = json!({
            "anyOf": [
                current,
                { "type": "null" }
            ]
    });
    if let (Some(object), Some(description)) = (replacement.as_object_mut(), description) {
        object.insert("description".to_owned(), description);
    }

    properties.insert(property.to_owned(), replacement);
}

fn add_numeric_runtime_bounds(schema: &mut Value) {
    set_numeric_bounds(
        schema,
        &["McpExecutionSchema"],
        "admission_timeout_ms",
        Some(1),
        Some(86_400_000),
    );
    set_numeric_bounds(
        schema,
        &["EdtCliSchema"],
        "startup_timeout_ms",
        Some(1),
        None,
    );
    set_numeric_bounds(
        schema,
        &["EdtCliSchema"],
        "command_timeout_ms",
        Some(1),
        None,
    );
    set_numeric_bounds(
        schema,
        &["DesignerAgentSchema"],
        "startup_timeout_ms",
        Some(1),
        None,
    );
    set_numeric_bounds(
        schema,
        &["DesignerAgentSchema"],
        "port",
        Some(1),
        Some(65_535),
    );
    for def in ["ClientMcpToolSchema", "PartialClientMcpToolSchema"] {
        set_numeric_bounds(schema, &[def], "port", Some(1), None);
        set_numeric_bounds(
            schema,
            &[def],
            "wait_ready_timeout_ms",
            Some(1),
            Some(86_400_000),
        );
    }
    for name in ["max_sessions", "idle_ttl_secs"] {
        set_numeric_bounds(schema, &["McpHttpSchema"], name, Some(1), None);
    }
    for name in ["max_concurrent_calls", "shutdown_grace_period_secs"] {
        set_numeric_bounds(schema, &["McpExecutionSchema"], name, Some(1), None);
    }
    set_numeric_bounds(
        schema,
        &["TestsSchema"],
        "execution_timeout_seconds",
        Some(1),
        Some(86_400),
    );
    for name in ["startup_ms", "run_ms", "total_ms"] {
        set_numeric_bounds(schema, &["ExecutionTimeoutsSchema"], name, Some(1), None);
    }
}

fn set_numeric_bounds(
    schema: &mut Value,
    def_path: &[&str],
    property: &str,
    minimum: Option<u64>,
    maximum: Option<u64>,
) {
    let Some(object) = schema_object_mut(schema, def_path) else {
        return;
    };
    let Some(property) = object
        .get_mut("properties")
        .and_then(Value::as_object_mut)
        .and_then(|properties| properties.get_mut(property))
        .and_then(Value::as_object_mut)
    else {
        return;
    };

    if let Some(minimum) = minimum {
        property.insert("minimum".to_owned(), Value::from(minimum));
    }
    if let Some(maximum) = maximum {
        property.insert("maximum".to_owned(), Value::from(maximum));
    }
}

fn schema_object_mut<'a>(
    schema: &'a mut Value,
    def_path: &[&str],
) -> Option<&'a mut serde_json::Map<String, Value>> {
    let mut object = schema.as_object_mut().expect("root schema object");
    for def in def_path {
        object = object
            .get_mut("$defs")
            .and_then(Value::as_object_mut)
            .and_then(|defs| defs.get_mut(*def))
            .and_then(Value::as_object_mut)?;
    }
    Some(object)
}

fn deserialize_non_null_optional<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    let value = Option::<serde_yaml::Value>::deserialize(deserializer)?
        .ok_or_else(|| D::Error::custom("null is not allowed for this field"))?;
    T::deserialize(value).map(Some).map_err(D::Error::custom)
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MainConfigSchema {
    /// Working directory for what the runner can compute again: logs, temporary files, the
    /// dump stage, caches. Relative to the directory of v8project.yaml; `.build/v8-runner` by
    /// default. The memory of the infobase lives under localPath, not here.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PathBuf")]
    work_path: Option<PathBuf>,
    /// Directory of the personal state of this checkout: data of managed stands and the
    /// default file infobase. Deleting workPath leaves it intact. Relative to the directory of
    /// v8project.yaml; `.local` by default. It must not hold that directory or a source set,
    /// and must not overlap workPath or infobase.standalone.exchange.dir.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PathBuf")]
    local_path: Option<PathBuf>,
    /// Source format used by project source sets when a nested source does not override it.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "SourceFormatSchema")]
    format: Option<SourceFormatSchema>,
    /// Per-operation executor overrides. A missing key means the default chain from the
    /// capability matrix; a present key means exactly that provider and no fallback.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ProvidersSchema")]
    providers: Option<ProvidersSchema>,
    /// One-cycle synonym for `infobases.origin` of v8project.local.yaml: which infobase a
    /// checkout is attached to is known to the machine, not to the project.
    #[deprecated = "declare the infobase as infobases.origin in v8project.local.yaml"]
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "InfobaseSchema")]
    infobase: Option<InfobaseSchema>,
    /// Карта баз слитого документа. В проектном файле её нет — отказ до границы, — и в
    /// опубликованную схему она не входит; поле есть только ради проверки слитого корня.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    infobases: Option<BTreeMap<String, InfobaseSchema>>,
    /// `working-copy` живёт в местном слое: в опубликованную схему проектного файла он не
    /// входит, поле есть только ради проверки слитого корня.
    #[serde(
        rename = "working-copy",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(skip)]
    working_copy: Option<PathBuf>,
    /// Project source sets to build, test, dump, or materialize.
    #[serde(rename = "source-set", default)]
    source_sets: Vec<SourceSetSchema>,
    /// Settings of `push`: how sources reach the infobase. The section takes no keys today:
    /// `partialLoadThreshold` is refused by name — delete the line; a full load on demand
    /// is `push --full`.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "BuildSchema")]
    push: Option<BuildSchema>,
    /// Previous spelling of `push`; accepted for one release cycle.
    #[deprecated = "name the section by its command: push"]
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "BuildSchema")]
    build: Option<BuildSchema>,
    /// External tool discovery and launch settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ToolsSchema")]
    tools: Option<ToolsSchema>,
    /// MCP server transport and execution settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "McpSchema")]
    mcp: Option<McpSchema>,
    /// Test runner defaults and profile settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "TestsSchema")]
    tests: Option<TestsSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LocalOverlayConfigSchema {
    /// Machine-local working directory override.
    #[serde(
        rename = "workPath",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PathBuf")]
    work_path: Option<PathBuf>,
    /// Machine-local directory of the personal state of this checkout: data of managed stands
    /// and the default file infobase. Relative to the directory of v8project.yaml.
    #[serde(
        rename = "localPath",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PathBuf")]
    local_path: Option<PathBuf>,
    /// Infobases of this checkout by name, like remotes of a repository; commands work
    /// with `origin` unless `--infobase` names another one. A name is a plain identifier:
    /// it becomes a directory under workPath.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(
        with = "BTreeMap<String, InfobaseSchema>",
        extend("propertyNames" = json!({ "pattern": INFOBASE_NAME_PATTERN }))
    )]
    infobases: Option<BTreeMap<String, InfobaseSchema>>,
    /// The working copy this checkout acts as for the owner marker of a file infobase: a
    /// generated projection names the checkout it was made from, which must declare the
    /// same infobase. A relative path is resolved against this file's directory.
    #[serde(
        rename = "working-copy",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PathBuf")]
    working_copy: Option<PathBuf>,
    /// One-cycle synonym for `infobases.origin`.
    #[deprecated = "declare the infobase as infobases.origin"]
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "InfobaseSchema")]
    infobase: Option<InfobaseSchema>,
    /// Machine-local tool discovery and launch overrides.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PartialToolsSchema")]
    tools: Option<PartialToolsSchema>,
    /// Machine-local test runner overrides.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PartialTestsSchema")]
    tests: Option<PartialTestsSchema>,
    /// Machine-local executor overrides for an experiment or a workaround.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ProvidersSchema")]
    providers: Option<ProvidersSchema>,
    /// Machine-local MCP runtime overrides.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PartialMcpSchema")]
    mcp: Option<PartialMcpSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum SourceFormatSchema {
    Designer,
    Edt,
}

/// Executors the runner can dispatch to. Names say who does the work, not how it is started.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum ProviderSchema {
    Designer,
    Agent,
    Ibcmd,
    IbcmdRs,
    Webinst,
}

/// One optional override per operation that has a choice of executor.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct ProvidersSchema {
    /// Executor for `infobase create`.
    #[serde(
        rename = "infobase.create",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    infobase_create: Option<ProviderSchema>,
    /// Previous spelling of `infobase.create`; accepted for one release cycle.
    #[deprecated = "name the executor by its command: providers.infobase.create"]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    init: Option<ProviderSchema>,
    /// Executor for `push`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    push: Option<ProviderSchema>,
    /// Previous spelling of `push`; accepted for one release cycle.
    #[deprecated = "name the executor by its command: providers.push"]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    build: Option<ProviderSchema>,
    /// Executor for `apply`: the same row as `push`, set apart for when the apply should go
    /// another way than the load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    apply: Option<ProviderSchema>,
    /// Executor for `reset`: the Designer `/RollbackCfg` or `ibcmd config reset`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reset: Option<ProviderSchema>,
    /// Executor for `diff` on a file infobase. Comparison reports require Designer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diff: Option<ProviderSchema>,
    /// Executor for `upload`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    upload: Option<ProviderSchema>,
    /// Previous spelling of `upload`; accepted for one release cycle.
    #[deprecated = "name the executor by its command: providers.upload"]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    load: Option<ProviderSchema>,
    /// Executor for `pull`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pull: Option<ProviderSchema>,
    /// Previous spelling of `pull`; accepted for one release cycle.
    #[deprecated = "name the executor by its command: providers.pull"]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dump: Option<ProviderSchema>,
    /// Executor for `extensions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extensions: Option<ProviderSchema>,
    /// Executor for `download`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    download: Option<ProviderSchema>,
    /// Previous spelling of `download`; accepted for one release cycle.
    #[deprecated = "name the executor by its command: providers.download"]
    #[serde(
        rename = "infobase.configuration.export",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    infobase_configuration_export: Option<ProviderSchema>,
    /// Executor for `infobase dump`.
    #[serde(
        rename = "infobase.dump",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    infobase_dump: Option<ProviderSchema>,
    /// Executor for `infobase restore`.
    #[serde(
        rename = "infobase.restore",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    infobase_restore: Option<ProviderSchema>,
    /// Executor for `make`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    make: Option<ProviderSchema>,
    /// Executor for the package directions of `convert`. Accepted by the schema so validation
    /// can say the operation has no choice while `ibcmd` is its only executor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    convert: Option<ProviderSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfobaseSchema {
    /// 1C infobase connection string without embedded user or password: `File=…` for a file
    /// infobase, `Srvr=…;Ref=…` for a cluster; next to `standalone` it is the server's direct
    /// gate address or empty.
    #[serde(default)]
    connection: String,
    /// Optional infobase user name passed to platform utilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    /// Optional infobase password passed to platform utilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    /// Optional DBMS settings for server-based infobases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dbms: Option<InfobaseDbmsSchema>,
    /// Client address and web-server publication settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    web: Option<InfobaseWebSchema>,
    /// Native debugger endpoint chosen in the local profile for this infobase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    debug: Option<crate::config::model::InfobaseDebugConfig>,
    /// Standalone server (`ibsrv`); declares the target kind. The Designer reaches it by
    /// `connection` — the direct gate `Srvr=<host>:<port>;Ref=<name>`; the agent by its SSH
    /// `gate`. At least one of the two is declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    standalone: Option<InfobaseStandaloneSchema>,
    /// The cluster around a server infobase: the administration server (`ras`) address and
    /// the two administrator levels above the infobase user — cluster and central server.
    /// Each operation asks only for the level it needs; a file infobase and a standalone
    /// server have no cluster and refuse the section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cluster: Option<InfobaseClusterSchema>,
}

/// A standalone server (`ibsrv`) as the target.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct InfobaseStandaloneSchema {
    /// The runner starts this server itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed: Option<ManagedServerSchema>,
    /// `host:port` or `[v6]:port` of the server's SSH gate (`ibsrv --enable-ssh-gate`); the
    /// port is required — `ibsrv` listens on 1543 unless told otherwise. Optional when
    /// `connection` declares the direct gate: the agent then is not offered.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    gate: Option<String>,
    /// SHA256 fingerprint the gate must present, as `SHA256:<base64>`.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    host_fingerprint: Option<String>,
    /// How files travel between the runner and the gate user's directory: `sftp` through
    /// the gate, or `{ dir: … }` — that directory as the runner sees it. Required when
    /// `gate` is declared without `connection`; the Designer by the direct gate reads and
    /// writes files on the runner's side and needs no channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exchange: Option<InfobaseStandaloneExchangeSchema>,
}

/// The declared file channel to a standalone server.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
enum InfobaseStandaloneExchangeSchema {
    /// A named channel: `sftp` — the SFTP subsystem of the gate's SSH connection.
    Named(InfobaseStandaloneExchangeChannelSchema),
    /// The gate user's directory (`<users-data>/<user>` of `ibsrv`) as the runner sees it.
    Dir {
        /// The gate user's directory as the runner sees it.
        dir: PathBuf,
    },
}

/// Named exchange channels.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum InfobaseStandaloneExchangeChannelSchema {
    Sftp,
}

/// Web server a publication is written to.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum WebServerKindSchema {
    Iis,
    Apache2,
    Apache22,
    Apache24,
}

/// Publication and client-address settings for the target infobase.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfobaseWebSchema {
    /// Publish to a private Apache for a local file infobase or a managed cluster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed: Option<bool>,
    /// Web server to publish on with `v8-runner publish`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<WebServerKindSchema>,
    /// Virtual directory name (`webinst -wsdir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wsdir: Option<String>,
    /// Physical directory the publication is written to (`webinst -dir`); must exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dir: Option<PathBuf>,
    /// Web server configuration file (`webinst -confpath`); required for apache2 and apache22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conf: Option<PathBuf>,
    /// Use OS authentication (`webinst -osauth`); IIS only.
    #[serde(default, rename = "os-auth", skip_serializing_if = "Option::is_none")]
    os_auth: Option<bool>,
    /// Address a client or a browser opens the infobase at; `launch web` uses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    /// Direct HTTP debugger address used by the publication and web client.
    #[serde(
        default,
        rename = "debugger-url",
        skip_serializing_if = "Option::is_none"
    )]
    debugger_url: Option<crate::domain::launch::DebuggerUrl>,
}

/// The cluster section of a server infobase: three credential levels lie side by side in
/// the local layer, the infobase user in the infobase section itself.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfobaseClusterSchema {
    /// The runner starts this cluster itself; `connection` is not declared next to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed: Option<ManagedServerSchema>,
    /// Administration server (`ras`) address as `host[:port]`, the host a name or an IPv4
    /// address: `rac` and `ras` accept nothing else, so an IPv6 address is refused. It goes
    /// to `rac` as is, so the port default (1545) stays with the platform. Left empty, the
    /// runner is to start its own `ras` against `agent.address` or the host of `Srvr=` and
    /// refuse an IPv6 host there (#213); validation does not check `Srvr=` for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ras: Option<String>,
    /// Cluster administrator name; `sessions` (#212) and `infobase create` in a cluster (#204)
    /// will ask for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    /// Cluster administrator password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    /// The central server agent (`ragent`) and its administrator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<InfobaseClusterAgentSchema>,
}

/// The central server agent of the cluster and its administrator.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfobaseClusterAgentSchema {
    /// Agent address as `host[:port]` when it differs from the host of `Srvr=` with the
    /// platform default port (1540); the runner's own `ras` connects to it. The host is a
    /// name or an IPv4 address: an IPv6 address is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<String>,
    /// Central server administrator name; no runner operation asks for it by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    /// Central server administrator password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
}

/// A server the runner starts itself.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct ManagedServerSchema {
    /// Name of the infobase on the server, `Ref=`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// File infobase of a standalone server; not for `cluster.managed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    db_path: Option<String>,
}

/// `dbms.managed`: an empty map; the runner starts this PostgreSQL itself.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ManagedDbmsSchema {}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InfobaseDbmsSchema {
    /// The runner starts this PostgreSQL itself; `kind`, `server`, `user` and `password` are
    /// refused next to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managed: Option<ManagedDbmsSchema>,
    /// DBMS kind passed to `ibcmd --dbms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    /// DBMS server passed to `ibcmd --database-server`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<String>,
    /// Physical database name passed to `ibcmd --database-name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Optional DBMS user passed to `ibcmd --database-user`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<String>,
    /// Optional DBMS password passed to `ibcmd --database-password`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
    /// National settings of a new infobase in a cluster, `Locale=` of `CREATEINFOBASE`
    /// (measurement #181 passed with `ru`; the value must suit the database). `infobase create` in a cluster requires it: without it the platform
    /// leaves an abandoned database in the DBMS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locale: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SourceSetSchema {
    /// Source-set name used by CLI filters and diagnostics.
    name: String,
    /// Source-set type: configuration, extension, external data processors, or external reports.
    #[serde(rename = "type")]
    purpose: SourceSetPurposeSchema,
    /// Source path relative to the primary config directory or an EDT project path.
    path: PathBuf,
    /// Names of the configuration and extensions required before this extension.
    #[serde(rename = "dependsOn", default, skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum SourceSetPurposeSchema {
    Configuration,
    Extension,
    ExternalDataProcessors,
    ExternalReports,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BuildSchema {}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ToolsSchema {
    /// Platform executable discovery settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PlatformToolSchema")]
    platform: Option<PlatformToolSchema>,
    /// Enterprise client launch settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "EnterpriseToolSchema")]
    enterprise: Option<EnterpriseToolSchema>,
    /// EDT CLI discovery and execution settings.
    #[serde(
        rename = "edt_cli",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "EdtCliSchema")]
    edt_cli: Option<EdtCliSchema>,
    /// Designer agent endpoint: the agent the runner launches, or one to attach to.
    #[serde(
        rename = "designer_agent",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "DesignerAgentSchema")]
    designer_agent: Option<DesignerAgentSchema>,
    /// onec-client-mcp tool settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ClientMcpToolSchema")]
    client_mcp: Option<ClientMcpToolSchema>,
    /// Vanessa Automation tool settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "VanessaToolSchema")]
    va: Option<VanessaToolSchema>,
    /// PostgreSQL build for 1C.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PostgresToolSchema")]
    postgres: Option<PostgresToolSchema>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    apache: Option<ApacheToolSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PartialToolsSchema {
    /// Machine-local platform executable discovery settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PlatformToolSchema")]
    platform: Option<PlatformToolSchema>,
    /// Machine-local enterprise client launch settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "EnterpriseToolSchema")]
    enterprise: Option<EnterpriseToolSchema>,
    /// Machine-local EDT CLI discovery and execution settings.
    #[serde(
        rename = "edt_cli",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "EdtCliSchema")]
    edt_cli: Option<EdtCliSchema>,
    /// Designer agent endpoint: the agent the runner launches, or one to attach to.
    #[serde(
        rename = "designer_agent",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "DesignerAgentSchema")]
    designer_agent: Option<DesignerAgentSchema>,
    /// Machine-local onec-client-mcp tool settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PartialClientMcpToolSchema")]
    client_mcp: Option<PartialClientMcpToolSchema>,
    /// Machine-local Vanessa Automation tool settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "VanessaToolSchema")]
    va: Option<VanessaToolSchema>,
    /// PostgreSQL build for 1C.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PostgresToolSchema")]
    postgres: Option<PostgresToolSchema>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    apache: Option<ApacheToolSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlatformToolSchema {
    /// Platform binary, installation `bin` directory, or platform root discovery hint. When set, platform discovery uses only this path and never falls back to default roots or PATH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    /// Enforce `version` for a configured `path`. Without `path`, `version` is applied to normal default-root and PATH discovery.
    #[serde(default)]
    strict: bool,
    /// Platform version requirement. Without `path`, it filters normal discovery; with `path`, it is ignored unless `strict` is true. `sources` selects the release that writes the sources format of the main Configuration set (DESIGNER format only) and refuses with `platform_release_missing` when it is not installed, inside `path` too, where `strict: true` keeps its boundary guarantees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct EnterpriseToolSchema {
    /// Additional command-line keys appended to enterprise client launches.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>")]
    additional_launch_keys: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct EdtCliSchema {
    /// Path to `1cedtcli`, EDT installation root, or version-like discovery hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    /// Optional EDT version hint used for auto-discovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    /// Use long-lived interactive `1cedtcli` processes instead of one-shot invocations.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "bool")]
    interactive_mode: Option<bool>,
    /// Eagerly prewarm the shared EDT session on MCP server startup.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "bool")]
    auto_start: Option<bool>,
    /// Time limit for EDT startup until the prompt is ready, in milliseconds.
    #[serde(
        rename = "startup_timeout_ms",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u64")]
    startup_timeout_ms: Option<u64>,
    /// Default timeout for interactive EDT commands, in milliseconds.
    #[serde(
        rename = "command_timeout_ms",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u64")]
    command_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct DesignerAgentSchema {
    /// `host:port` or `[v6]:port` of a Designer agent started outside the runner (attached
    /// mode); the port is required. Excludes `port` and `host-key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attach: Option<String>,
    /// `AgentBaseDir` of the attached agent: where its commands read and write files. Needs `attach`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_dir: Option<PathBuf>,
    /// Port the runner-launched agent listens on (managed mode). Absent: a free loopback port for each launch.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u16")]
    port: Option<u16>,
    /// Private host key file for the runner-launched agent. Absent: a one-time ED25519 key generated by the runner for each launch and pinned for the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host_key: Option<PathBuf>,
    /// SHA256 fingerprint the attached agent must present, as `SHA256:<base64>`. Attached mode only.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    host_fingerprint: Option<String>,
    /// Time limit for the runner-launched agent to accept the first authenticated session, in milliseconds.
    #[serde(
        rename = "startup_timeout_ms",
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u64")]
    startup_timeout_ms: Option<u64>,
    /// Whether the runner-launched agent outlives the command and serves the next one (managed mode). Absent: it does; `false`: every command removes its own agent.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "bool")]
    live: Option<bool>,
    /// How many live agents one OS account keeps at most (managed mode), from 1. Absent: 2.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u8", range(min = 1))]
    live_max: Option<u8>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ClientMcpToolSchema {
    /// Default port passed to onec-client-mcp-devkit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    /// Optional wait-ready timeout in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait_ready_timeout_ms: Option<u64>,
    /// Optional tool extension prepared by `push` for client MCP launches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extension: Option<ToolExtensionSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct PartialClientMcpToolSchema {
    /// Machine-local default port passed to onec-client-mcp-devkit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    /// Machine-local wait-ready timeout in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait_ready_timeout_ms: Option<u64>,
    /// Machine-local override or reset for the client MCP tool extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PartialToolExtensionSchema")]
    extension: Option<PartialToolExtensionSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ToolExtensionSchema {
    /// Extension name in the target infobase.
    name: String,
    /// Source-backed extension input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ToolExtensionSourceSchema")]
    source: Option<ToolExtensionSourceSchema>,
    /// Artifact-backed `.cfe` extension input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ToolExtensionArtifactSchema")]
    artifact: Option<ToolExtensionArtifactSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct PartialToolExtensionSchema {
    /// Machine-local extension name override.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    name: Option<String>,
    /// Machine-local source-backed extension input or branch-switch reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PartialToolExtensionSourceSchema")]
    source: Option<PartialToolExtensionSourceSchema>,
    /// Machine-local artifact-backed `.cfe` extension input or branch-switch reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ToolExtensionArtifactSchema")]
    artifact: Option<ToolExtensionArtifactSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ToolExtensionSourceBranchSchema {
    /// Extension name for the source-backed branch.
    name: String,
    /// Source-backed extension branch.
    source: ToolExtensionSourceSchema,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ToolExtensionArtifactBranchSchema {
    /// Extension name for the artifact-backed branch.
    name: String,
    /// Artifact-backed extension branch.
    artifact: ToolExtensionArtifactSchema,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ToolExtensionSourceSchema {
    /// Path to extension sources.
    path: PathBuf,
    /// Optional source format; when omitted, the project-level format is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<SourceFormatSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct PartialToolExtensionSourceSchema {
    /// Machine-local path override for extension sources.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "PathBuf")]
    path: Option<PathBuf>,
    /// Machine-local source format override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<SourceFormatSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ToolExtensionArtifactSchema {
    /// Path to a `.cfe` extension artifact.
    path: PathBuf,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ApacheToolSchema {
    /// Apache 2.4 executable, installation root or bin directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct PostgresToolSchema {
    /// Directory of the build, or its `bin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct VanessaToolSchema {
    /// Path to the Vanessa Automation external data processor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    epf_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct McpSchema {
    /// MCP HTTP transport settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "McpHttpSchema")]
    http: Option<McpHttpSchema>,
    /// Shared execution limits for MCP calls.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "McpExecutionSchema")]
    execution: Option<McpExecutionSchema>,
}

type PartialMcpSchema = McpSchema;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct McpHttpSchema {
    /// Socket address for the MCP HTTP listener.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    bind_address: Option<String>,
    /// URL path that serves MCP HTTP requests.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    path: Option<String>,
    /// Whether MCP HTTP sessions keep state across requests.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "bool")]
    stateful_sessions: Option<bool>,
    /// Maximum number of tracked HTTP sessions.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "usize")]
    max_sessions: Option<usize>,
    /// Idle HTTP session eviction timeout in seconds.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u64")]
    idle_ttl_secs: Option<u64>,
    /// Host header values the HTTP listener answers besides the loopback.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>")]
    allowed_hosts: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct McpExecutionSchema {
    /// Maximum number of MCP calls allowed to execute concurrently.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "usize")]
    max_concurrent_calls: Option<usize>,
    /// Grace period for shutdown drain in seconds.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u64")]
    shutdown_grace_period_secs: Option<u64>,
    /// How long an MCP call may wait for a free execution slot, in milliseconds.
    ///
    /// Bounds admission only: a call that already holds a slot runs to its terminal outcome.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u64")]
    admission_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct TestsSchema {
    /// Default test execution timeout in seconds.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "u64")]
    execution_timeout_seconds: Option<u64>,
    /// YAxUnit test runner settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "YaxunitTestSchema")]
    yaxunit: Option<YaxunitTestSchema>,
    /// Vanessa Automation test runner settings.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "VanessaTestSchema")]
    va: Option<VanessaTestSchema>,
}

type PartialTestsSchema = TestsSchema;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct YaxunitTestSchema {
    /// YAxUnit startup, run, and total timeout overrides.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ExecutionTimeoutsSchema")]
    timeouts: Option<ExecutionTimeoutsSchema>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct VanessaTestSchema {
    /// Path to generated Vanessa parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    params_path: Option<PathBuf>,
    /// Vanessa profile name to use by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    /// Stop the Vanessa test run after the first failure.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "bool")]
    fail_fast: Option<bool>,
    /// Vanessa startup, run, and total timeout overrides.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "ExecutionTimeoutsSchema")]
    timeouts: Option<ExecutionTimeoutsSchema>,
    /// Named Vanessa profiles available to CLI and MCP test runs.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "BTreeMap<String, VanessaProfileSchema>")]
    profiles: Option<BTreeMap<String, VanessaProfileSchema>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct VanessaProfileSchema {
    /// Feature file or directory used by this Vanessa profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    feature_path: Option<PathBuf>,
    /// Explicit feature files or directories to run.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>")]
    features_to_run: Option<Vec<String>>,
    /// Tags included by this Vanessa profile.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>")]
    filter_tags: Option<Vec<String>>,
    /// Tags ignored by this Vanessa profile.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>")]
    ignore_tags: Option<Vec<String>>,
    /// Scenario name filters used by this Vanessa profile.
    #[serde(
        default,
        deserialize_with = "deserialize_non_null_optional",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<String>")]
    scenario_filter: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct ExecutionTimeoutsSchema {
    /// Startup timeout in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    startup_ms: Option<u64>,
    /// Main execution timeout in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run_ms: Option<u64>,
    /// Total execution timeout in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    total_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use crate::config::loader::{load_config, ConfigLoadError};
    use crate::config::model::InfobaseSelector;
    use crate::support::path::normalize_windows_verbatim_path;

    use super::{
        local_config_schema_json, main_config_schema_json, schema_json_pretty,
        LOCAL_CONFIG_SCHEMA_PATH, MAIN_CONFIG_SCHEMA_PATH,
    };
    use std::path::Path;

    const REMOVED_SCHEMA_ALIAS_PROPERTIES: &[&str] = &[
        "basePath",
        "executionTimeout",
        "execution_timeout_ms",
        "edt-cli",
        "additional_launch_keys",
        "additionalLaunchKeys",
        "startup-timeout-ms",
        "command-timeout-ms",
    ];

    #[test]
    fn generated_schema_artifacts_are_current() {
        maybe_update_schema_artifacts();

        assert_schema_file(MAIN_CONFIG_SCHEMA_PATH, &main_config_schema_json());
        assert_schema_file(LOCAL_CONFIG_SCHEMA_PATH, &local_config_schema_json());
    }

    #[test]
    fn provider_keys_match_the_command_vocabulary() {
        use std::collections::BTreeSet;

        let expected = BTreeSet::from([
            "apply",
            "convert",
            "diff",
            "download",
            "extensions",
            "infobase.create",
            "infobase.dump",
            "infobase.restore",
            "make",
            "pull",
            "push",
            "reset",
            "upload",
        ]);
        let synonyms = BTreeSet::from([
            "build",
            "dump",
            "infobase.configuration.export",
            "init",
            "load",
        ]);

        for schema in [main_config_schema_json(), local_config_schema_json()] {
            let properties = schema["$defs"]["ProvidersSchema"]["properties"]
                .as_object()
                .expect("provider key properties");
            let (deprecated, active): (BTreeSet<_>, BTreeSet<_>) = properties
                .keys()
                .map(String::as_str)
                .partition(|&name| properties[name]["deprecated"].as_bool() == Some(true));

            assert_eq!(active, expected);
            assert_eq!(deprecated, synonyms);
        }
    }

    #[test]
    fn provider_keys_without_a_config_entry_are_refused_at_load() {
        for key in ["syntax", "publish", "check", "sessions"] {
            let overlay = format!("providers:\n  {key}: designer\n");
            let config = format!("{}{overlay}", minimal_project_config_without_base_path());

            let expected = format!("unknown field `{key}`");

            assert_config_loader_error(&config, &expected);
            let error = assert_overlay_loader_error(&overlay);
            assert!(
                matches!(&error, ConfigLoadError::LocalOverlayUnsupportedShape(message) if message.contains(&expected)),
                "{error}"
            );
        }
    }

    #[test]
    fn generated_schemas_omit_removed_alias_properties() {
        for schema in [main_config_schema_json(), local_config_schema_json()] {
            for alias in REMOVED_SCHEMA_ALIAS_PROPERTIES {
                assert_no_object_key(&schema, alias);
            }
        }
    }

    #[test]
    fn native_debugger_endpoint_is_only_in_the_local_schema() {
        let main = main_config_schema_json();
        let local = local_config_schema_json();
        assert!(main["$defs"]["InfobaseSchema"]["properties"]["debug"].is_null());
        assert!(local["$defs"]["InfobaseSchema"]["properties"]["debug"].is_object());
    }

    /// Синоним помечен в обеих схемах, а карта принимает только имена-идентификаторы
    /// (`INV.CONFIG.A-KEY-SYNONYM-IS-MARKED-DEPRECATED-IN-THE-SCHEMA`,
    /// `INV.CONFIG.AN-INFOBASE-NAME-IS-A-PLAIN-IDENTIFIER`).
    #[test]
    fn the_infobase_synonym_is_deprecated_and_the_map_keys_are_identifiers() {
        let main_schema = main_config_schema_json();
        assert_eq!(
            main_schema["properties"]["infobase"]["deprecated"],
            serde_json::Value::Bool(true)
        );
        assert!(
            !main_schema["required"]
                .as_array()
                .is_some_and(|required| required.iter().any(|key| key == "infobase")),
            "the project file no longer requires a base section"
        );
        assert!(
            main_schema["properties"].get("infobases").is_none(),
            "the map lives in the local layer only"
        );

        let local_schema = local_config_schema_json();
        assert_eq!(
            local_schema["properties"]["infobase"]["deprecated"],
            serde_json::Value::Bool(true)
        );
        let map = &local_schema["properties"]["infobases"];
        assert_eq!(
            map["propertyNames"]["pattern"],
            serde_json::Value::String(super::INFOBASE_NAME_PATTERN.to_owned())
        );
        assert_eq!(
            map["additionalProperties"]["$ref"],
            "#/$defs/InfobaseSchema"
        );
        let section = &local_schema["$defs"]["InfobaseSchema"]["properties"];
        assert!(
            section.get("standalone").is_some(),
            "the local layer declares whole sections, a standalone server included"
        );
    }

    /// Корневые синонимы сворачивает загрузчик, а не `serde`, и обход модели в
    /// `tests/config_schema_synonyms.rs` их не видит: каждый из списка загрузчика есть в
    /// схеме проектного файла с `deprecated: true`, а в схеме слоя — если она его называет
    /// (`INV.CONFIG.A-KEY-SYNONYM-IS-MARKED-DEPRECATED-IN-THE-SCHEMA`).
    #[test]
    fn every_root_synonym_the_loader_folds_is_deprecated_in_the_schema() {
        let main_schema = main_config_schema_json();
        let local_schema = local_config_schema_json();
        for (previous, current) in crate::config::loader::ROOT_SECTION_SYNONYMS {
            assert_eq!(
                main_schema["properties"][previous]["deprecated"],
                serde_json::Value::Bool(true),
                "`{previous}` (now `{current}`) in the project schema"
            );
            if let Some(entry) = local_schema["properties"].get(previous) {
                assert_eq!(
                    entry["deprecated"],
                    serde_json::Value::Bool(true),
                    "`{previous}` (now `{current}`) in the local schema"
                );
            }
        }
        assert_eq!(
            main_schema["properties"]["build"]["deprecated"],
            serde_json::Value::Bool(true),
            "the previous name of the push section"
        );
    }

    #[test]
    fn generated_schemas_include_user_facing_field_descriptions() {
        let main_schema = main_config_schema_json();
        assert_property_description_contains(&main_schema, &[], "workPath", "Working directory");
        assert_property_description_contains(
            &main_schema,
            &[],
            "source-set",
            "Project source sets",
        );
        assert_property_description_contains(
            &main_schema,
            &["InfobaseSchema"],
            "connection",
            "infobase connection string",
        );
        assert_property_description_contains(
            &local_config_schema_json(),
            &[],
            "infobases",
            "Infobases of this checkout by name",
        );
        assert_property_description_contains(
            &main_schema,
            &["SourceSetSchema"],
            "type",
            "Source-set type",
        );
        assert_property_description_contains(
            &main_schema,
            &["ToolsSchema"],
            "client_mcp",
            "onec-client-mcp",
        );
        assert_property_description_contains(
            &main_schema,
            &["ClientMcpToolSchema"],
            "wait_ready_timeout_ms",
            "wait-ready timeout",
        );
        assert_property_description_contains(
            &main_schema,
            &["ToolExtensionSchema"],
            "source",
            "Source-backed extension input",
        );
        assert_property_description_contains(
            &main_schema,
            &["McpHttpSchema"],
            "bind_address",
            "Socket address",
        );
        assert_property_description_contains(
            &main_schema,
            &["McpHttpSchema"],
            "allowed_hosts",
            "Host header values",
        );
        assert_property_description_contains(
            &main_schema,
            &["DesignerAgentSchema"],
            "host-fingerprint",
            "SHA256 fingerprint",
        );
        assert_property_description_contains(
            &main_schema,
            &["InfobaseStandaloneSchema"],
            "host-fingerprint",
            "SHA256 fingerprint",
        );
        assert_property_description_contains(
            &main_schema,
            &["InfobaseSchema"],
            "cluster",
            "two administrator levels",
        );
        assert_property_description_contains(
            &main_schema,
            &["InfobaseClusterSchema"],
            "ras",
            "Administration server",
        );
        assert_property_description_contains(
            &main_schema,
            &["InfobaseClusterAgentSchema"],
            "address",
            "Agent address",
        );
        assert_property_description_contains(
            &main_schema,
            &["TestsSchema"],
            "va",
            "Vanessa Automation",
        );

        let local_schema = local_config_schema_json();
        assert_property_description_contains(
            &local_schema,
            &[],
            "workPath",
            "Machine-local working directory",
        );
        assert_property_description_contains(
            &local_schema,
            &["PartialClientMcpToolSchema"],
            "extension",
            "Machine-local override",
        );
        assert_property_description_contains(
            &local_schema,
            &["PartialClientMcpToolSchema"],
            "wait_ready_timeout_ms",
            "Machine-local wait-ready timeout",
        );
    }

    fn maybe_update_schema_artifacts() {
        if std::env::var_os("UPDATE_CONFIG_SCHEMAS").is_none() {
            return;
        }

        write_schema_file(MAIN_CONFIG_SCHEMA_PATH, &main_config_schema_json());
        write_schema_file(LOCAL_CONFIG_SCHEMA_PATH, &local_config_schema_json());
    }

    fn assert_schema_file(path: &str, generated: &serde_json::Value) {
        let expected = schema_json_pretty(generated);
        let actual = std::fs::read_to_string(path).expect("schema artifact");
        assert_eq!(
            actual, expected,
            "{path} is stale; rerun UPDATE_CONFIG_SCHEMAS=1 cargo test generated_schema_artifacts_are_current"
        );
    }

    fn write_schema_file(path: &str, generated: &serde_json::Value) {
        let path = Path::new(path);
        std::fs::create_dir_all(path.parent().expect("schema dir")).expect("schema dir");
        std::fs::write(path, schema_json_pretty(generated)).expect("write schema artifact");
    }

    #[test]
    fn main_schema_accepts_config_without_base_path_and_loader_defaults_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(&config_path, minimal_project_config_without_base_path()).expect("config");

        assert_schema_valid(
            &main_config_schema_json(),
            &minimal_project_config_without_base_path(),
        );

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");
        assert_eq!(
            config.base_path,
            normalize_windows_verbatim_path(
                &dir.path().canonicalize().expect("canonical config dir")
            )
        );
    }

    #[test]
    fn local_schema_accepts_credentials_only_overlay_and_loader_merges_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(&config_path, minimal_project_config_without_base_path()).expect("config");
        let overlay = "infobase:\n  user: Admin\n  password: secret\n";
        std::fs::write(dir.path().join("v8project.local.yaml"), overlay).expect("overlay");

        assert_schema_valid(&local_config_schema_json(), overlay);

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");
        assert_eq!(config.infobase.user.as_deref(), Some("Admin"));
        assert_eq!(config.infobase.password.as_deref(), Some("secret"));
    }

    /// Секция `cluster` — часть секции базы в обеих схемах: местный слой объявляет её
    /// картой, проектный файл на этот цикл — синонимом `infobase:`; неизвестный ключ
    /// внутри неё отказывают и схема, и загрузчик.
    #[test]
    fn both_schemas_accept_the_cluster_section_and_refuse_a_stranger_inside_it() {
        let overlay = "infobases:\n  origin:\n    connection: 'Srvr=srv:1541;Ref=demo'\n    cluster:\n      ras: srv:1545\n      user: cluster-admin\n      password: cluster-secret\n      agent:\n        address: srv:1540\n        user: agent-admin\n        password: agent-secret\n";
        assert_schema_valid(&local_config_schema_json(), overlay);
        assert_overlay_loader_ok(overlay);
        let project = "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: 'Srvr=srv:1541;Ref=demo'\n  cluster:\n    ras: srv:1545\n    user: cluster-admin\n    password: cluster-secret\n    agent:\n      address: srv:1540\n      user: agent-admin\n      password: agent-secret\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\n";
        assert_schema_valid(&main_config_schema_json(), project);

        let stranger = "infobases:\n  origin:\n    connection: 'Srvr=srv:1541;Ref=demo'\n    cluster:\n      ras: srv:1545\n      port: 1545\n";
        assert_schema_invalid(&local_config_schema_json(), stranger);
        assert_overlay_loader_error(stranger);
        let agent_stranger = "infobases:\n  origin:\n    connection: 'Srvr=srv:1541;Ref=demo'\n    cluster:\n      agent:\n        host: srv\n";
        assert_schema_invalid(&local_config_schema_json(), agent_stranger);
        assert_overlay_loader_error(agent_stranger);
    }

    /// Проектный файл без секции базы: базы объявляет местный слой.
    const PROJECT_WITHOUT_AN_INFOBASE: &str = r"workPath: build
format: DESIGNER
source-set:
  - name: main
    type: CONFIGURATION
    path: .
";

    #[test]
    fn local_schema_and_loader_reject_project_identity_and_unknown_keys() {
        for overlay in [
            "source-set: []\n",
            "format: DESIGNER\n",
            "",
            "unknown: value\n",
            "infobase:\n  name: unexpected\n",
            "tools:\n  client_mcp:\n    extension:\n      source:\n        extra: unexpected\n",
            "tools:\n  client_mcp:\n    extension:\n      source:\n        path: ext\n      artifact:\n        path: ext.cfe\n",
            "tools:\n  client_mcp:\n    extension:\n      source: null\n      artifact: null\n",
        ] {
            assert_schema_invalid(&local_config_schema_json(), overlay);
            assert_overlay_loader_error(overlay);
        }
    }

    #[test]
    fn main_schema_and_loader_reject_invalid_tool_extension_shapes() {
        let both = format!(
            "{}tools:\n  client_mcp:\n    extension:\n      name: client_mcp\n      source:\n        path: ext\n      artifact:\n        path: ext.cfe\n",
            minimal_project_config_without_base_path()
        );
        let neither = format!(
            "{}tools:\n  client_mcp:\n    extension:\n      name: client_mcp\n",
            minimal_project_config_without_base_path()
        );

        for config in [both, neither] {
            assert_schema_invalid(&main_config_schema_json(), &config);
            assert_config_loader_error(&config, "must specify exactly one of source or artifact");
        }
    }

    #[test]
    fn main_schema_and_loader_accept_canonical_mixed_config_keys() {
        let config = format!(
            "{}tools:\n  enterprise:\n    additional-launch-keys:\n      - /TESTMANAGER\n  edt_cli:\n    startup_timeout_ms: 300000\n    command_timeout_ms: 300000\n",
            minimal_project_config_without_base_path()
        );

        assert_schema_valid(&main_config_schema_json(), &config);
        assert_config_loader_ok(&config);
    }

    #[test]
    fn platform_strict_main_schema_allows_path_to_come_from_local_overlay() {
        let strict_without_path = format!(
            "{}tools:\n  platform:\n    strict: true\n",
            minimal_project_config_without_base_path()
        );
        let strict_with_null_path = format!(
            "{}tools:\n  platform:\n    path: null\n    strict: true\n",
            minimal_project_config_without_base_path()
        );
        let non_strict_without_path = format!(
            "{}tools:\n  platform:\n    strict: false\n",
            minimal_project_config_without_base_path()
        );

        assert_schema_valid(&main_config_schema_json(), &strict_without_path);
        assert_schema_valid(&main_config_schema_json(), &strict_with_null_path);
        assert_schema_valid(&main_config_schema_json(), &non_strict_without_path);
    }

    #[test]
    fn local_schema_accepts_strict_platform_override_when_main_config_supplies_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "{}tools:\n  platform:\n    path: platform/bin\n",
                minimal_project_config_without_base_path()
            ),
        )
        .expect("config");
        let overlay = "tools:\n  platform:\n    strict: true\n";
        std::fs::write(dir.path().join("v8project.local.yaml"), overlay).expect("overlay");

        assert_schema_valid(&local_config_schema_json(), overlay);

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load merged config");
        assert!(config.tools.platform.strict);
        assert_eq!(
            config.tools.platform.path.as_deref(),
            Some(
                normalize_windows_verbatim_path(
                    &dir.path().canonicalize().expect("canonical config dir")
                )
                .join("platform/bin")
                .as_path()
            )
        );
    }

    #[test]
    fn local_schema_can_supply_path_for_strict_primary_platform_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        let primary = format!(
            "{}tools:\n  platform:\n    strict: true\n",
            minimal_project_config_without_base_path()
        );
        std::fs::write(&config_path, &primary).expect("config");
        let overlay = "tools:\n  platform:\n    path: platform/bin\n";
        std::fs::write(dir.path().join("v8project.local.yaml"), overlay).expect("overlay");

        assert_schema_valid(&main_config_schema_json(), &primary);
        assert_schema_valid(&local_config_schema_json(), overlay);

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load merged config");
        assert!(config.tools.platform.strict);
        assert_eq!(
            config.tools.platform.path.as_deref(),
            Some(
                normalize_windows_verbatim_path(
                    &dir.path().canonicalize().expect("canonical config dir")
                )
                .join("platform/bin")
                .as_path()
            )
        );
    }

    #[test]
    fn local_schema_and_loader_accept_canonical_mixed_config_keys() {
        let overlay = "tools:\n  enterprise:\n    additional-launch-keys:\n      - /TESTMANAGER\n  edt_cli:\n    startup_timeout_ms: 300000\n    command_timeout_ms: 300000\n";

        assert_schema_valid(&local_config_schema_json(), overlay);
        assert_overlay_loader_ok(overlay);
    }

    #[test]
    fn local_schema_accepts_client_mcp_extension_null_reset() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        std::fs::write(dir.path().join("client-mcp.cfe"), "artifact").expect("artifact");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "{}tools:\n  client_mcp:\n    extension:\n      name: client_mcp\n      artifact:\n        path: client-mcp.cfe\n",
                minimal_project_config_without_base_path()
            ),
        )
        .expect("config");
        let overlay = "tools:\n  client_mcp:\n    extension: null\n";
        std::fs::write(dir.path().join("v8project.local.yaml"), overlay).expect("overlay");

        assert_schema_valid(&local_config_schema_json(), overlay);

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");
        assert!(config.tools.client_mcp.extension.is_none());
    }

    #[test]
    fn local_schema_accepts_client_mcp_extension_branch_switch_reset() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        std::fs::write(dir.path().join("client-mcp.cfe"), "artifact").expect("artifact");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "{}tools:\n  client_mcp:\n    extension:\n      name: client_mcp\n      source:\n        path: client-mcp-source\n",
                minimal_project_config_without_base_path()
            ),
        )
        .expect("config");
        let overlay = "tools:\n  client_mcp:\n    extension:\n      source: null\n      artifact:\n        path: client-mcp.cfe\n";
        std::fs::write(dir.path().join("v8project.local.yaml"), overlay).expect("overlay");

        assert_schema_valid(&local_config_schema_json(), overlay);

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");
        let mut extension = config.tools.client_mcp.extension.expect("extension");
        assert!(extension.source().is_none());
        assert!(extension.artifact_mut().is_some());
    }

    #[test]
    fn schemas_and_loader_reject_removed_alias_keys() {
        for config in [
            format!(
                "{}executionTimeout: 300000\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}execution_timeout_ms: 300000\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  edt-cli: {{}}\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  enterprise:\n    additional_launch_keys: []\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  enterprise:\n    additionalLaunchKeys: []\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  edt_cli:\n    startup-timeout-ms: 300000\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  edt_cli:\n    command-timeout-ms: 300000\n",
                minimal_project_config_without_base_path()
            ),
        ] {
            assert_schema_invalid(&main_config_schema_json(), &config);
            assert_config_loader_error_any(&config);
        }

        for overlay in [
            "tools:\n  edt-cli: {}\n",
            "tools:\n  enterprise:\n    additional_launch_keys: []\n",
            "tools:\n  enterprise:\n    additionalLaunchKeys: []\n",
            "tools:\n  edt_cli:\n    startup-timeout-ms: 300000\n",
            "tools:\n  edt_cli:\n    command-timeout-ms: 300000\n",
        ] {
            assert_schema_invalid(&local_config_schema_json(), overlay);
            assert_overlay_loader_error(overlay);
        }
    }

    #[test]
    fn schemas_and_loader_reject_invalid_runtime_numeric_boundaries() {
        for config in [
            format!(
                "{}mcp:\n  execution:\n    admission_timeout_ms: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}mcp:\n  execution:\n    admission_timeout_ms: 86400001\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}push:\n  partialLoadThreshold: 20\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}build:\n  partialLoadThreshold: 20\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  client_mcp:\n    port: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  client_mcp:\n    wait_ready_timeout_ms: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  client_mcp:\n    wait_ready_timeout_ms: 86400001\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  edt_cli:\n    startup_timeout_ms: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  edt_cli:\n    command_timeout_ms: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}mcp:\n  http:\n    max_sessions: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}mcp:\n  http:\n    idle_ttl_secs: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}mcp:\n  execution:\n    max_concurrent_calls: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}mcp:\n  execution:\n    shutdown_grace_period_secs: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tests:\n  execution_timeout_seconds: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tests:\n  execution_timeout_seconds: 86401\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tests:\n  yaxunit:\n    timeouts:\n      startup_ms: 0\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tests:\n  va:\n    timeouts:\n      run_ms: 0\n",
                minimal_project_config_without_base_path()
            ),
        ] {
            assert_schema_invalid(&main_config_schema_json(), &config);
            assert_config_loader_error_any(&config);
        }

        for overlay in [
            "tools:\n  client_mcp:\n    port: 0\n",
            "tools:\n  client_mcp:\n    wait_ready_timeout_ms: 0\n",
            "tools:\n  client_mcp:\n    wait_ready_timeout_ms: 86400001\n",
            "mcp:\n  http:\n    max_sessions: 0\n",
            "tests:\n  execution_timeout_seconds: 0\n",
            "tests:\n  yaxunit:\n    timeouts:\n      total_ms: 0\n",
        ] {
            assert_schema_invalid(&local_config_schema_json(), overlay);
            assert_overlay_loader_error(overlay);
        }
    }

    #[test]
    fn schemas_and_loader_accept_supported_runtime_sections() {
        let config = format!(
            "{}push: {{}}\ntools:\n  client_mcp:\n    port: 9874\n    wait_ready_timeout_ms: 300000\n  edt_cli:\n    startup_timeout_ms: 300000\n    command_timeout_ms: 300000\nmcp:\n  http:\n    bind_address: '127.0.0.1:3000'\n    path: /mcp\n    stateful_sessions: true\n    max_sessions: 64\n    idle_ttl_secs: 900\n    allowed_hosts:\n      - runner\n  execution:\n    max_concurrent_calls: 1\n    shutdown_grace_period_secs: 30\ntests:\n  execution_timeout_seconds: 300\n  yaxunit:\n    timeouts:\n      startup_ms: 300000\n      run_ms: 300000\n      total_ms: 300000\n  va:\n    fail_fast: false\n    timeouts:\n      startup_ms: 300000\n      run_ms: 300000\n      total_ms: 300000\n",
            minimal_project_config_without_base_path()
        );
        assert_schema_valid(&main_config_schema_json(), &config);
        assert_config_loader_ok(&config);

        let overlay = "workPath: local-work\ninfobase:\n  user: Admin\n  password: secret\ntools:\n  client_mcp:\n    port: 9874\n    wait_ready_timeout_ms: 300000\nmcp:\n  http:\n    max_sessions: 64\n    allowed_hosts:\n      - runner.local\n  execution:\n    max_concurrent_calls: 1\ntests:\n  execution_timeout_seconds: 300\n";
        assert_schema_valid(&local_config_schema_json(), overlay);
        assert_overlay_loader_ok(overlay);
    }

    #[test]
    fn schemas_and_loader_reject_null_for_defaulted_non_optional_fields() {
        for config in [
            minimal_project_config_with_format_null(),
            format!(
                "{}tools: null\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  edt_cli: null\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  enterprise:\n    additional-launch-keys: null\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  edt_cli:\n    startup_timeout_ms: null\n",
                minimal_project_config_without_base_path()
            ),
        ] {
            assert_schema_invalid(&main_config_schema_json(), &config);
            assert_config_loader_error_any(&config);
        }

        for overlay in [
            "tools: null\n",
            "tools:\n  edt_cli: null\n",
            "tools:\n  enterprise:\n    additional-launch-keys: null\n",
            "tools:\n  edt_cli:\n    command_timeout_ms: null\n",
            "tools:\n  edt_cli:\n    interactive-mode: null\n",
        ] {
            assert_schema_invalid(&local_config_schema_json(), overlay);
            assert_overlay_loader_error(overlay);
        }
    }

    #[test]
    fn main_schema_and_loader_reject_unknown_keys() {
        for config in [
            format!(
                "{}toolz: {{}}\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}basePath: /tmp/project\n",
                minimal_project_config_without_base_path()
            ),
            format!(
                "{}tools:\n  platform:\n    typo: value\n",
                minimal_project_config_without_base_path()
            ),
        ] {
            assert_schema_invalid(&main_config_schema_json(), &config);
            assert_config_loader_error_any(&config);
        }
    }

    fn minimal_project_config_without_base_path() -> String {
        "workPath: build\nformat: DESIGNER\ninfobase:\n  connection: 'File=build/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\n".to_owned()
    }

    fn minimal_project_config_with_format_null() -> String {
        "workPath: build\nformat: null\ninfobase:\n  connection: 'File=build/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: .\n".to_owned()
    }

    fn assert_schema_valid(schema: &serde_json::Value, yaml: &str) {
        let instance = yaml_to_json(yaml);
        let validator = jsonschema::validator_for(schema).expect("schema validator");
        if let Err(error) = validator.validate(&instance) {
            panic!("expected schema-valid YAML, got {error}");
        }
    }

    fn assert_schema_invalid(schema: &serde_json::Value, yaml: &str) {
        let instance = yaml_to_json(yaml);
        let validator = jsonschema::validator_for(schema).expect("schema validator");
        assert!(
            validator.validate(&instance).is_err(),
            "expected schema-invalid YAML:\n{yaml}"
        );
    }

    fn yaml_to_json(yaml: &str) -> serde_json::Value {
        let value: serde_yaml::Value = serde_yaml::from_str(yaml).expect("yaml");
        serde_json::to_value(value).expect("json")
    }

    fn assert_overlay_loader_error(overlay: &str) -> ConfigLoadError {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(&config_path, minimal_project_config_without_base_path()).expect("config");
        std::fs::write(dir.path().join("v8project.local.yaml"), overlay).expect("overlay");

        load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("overlay must be rejected")
    }

    fn assert_overlay_loader_ok(overlay: &str) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(&config_path, minimal_project_config_without_base_path()).expect("config");
        std::fs::write(dir.path().join("v8project.local.yaml"), overlay).expect("overlay");

        load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("overlay must be accepted");
    }

    fn assert_config_loader_ok(config: &str) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(&config_path, config).expect("config");

        load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("config must be accepted");
    }

    fn assert_config_loader_error_any(config: &str) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(&config_path, config).expect("config");

        load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("config must be rejected");
    }

    fn assert_config_loader_error(config: &str, expected: &str) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Configuration.xml"), "<Configuration/>").expect("xml");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(&config_path, config).expect("config");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("config must be rejected");
        assert!(
            error.to_string().contains(expected),
            "expected error to contain {expected:?}, got {error}"
        );
    }

    fn assert_no_object_key(value: &serde_json::Value, forbidden: &str) {
        match value {
            serde_json::Value::Object(object) => {
                assert!(
                    !object.contains_key(forbidden),
                    "schema must not contain alias property {forbidden:?}"
                );
                for value in object.values() {
                    assert_no_object_key(value, forbidden);
                }
            }
            serde_json::Value::Array(items) => {
                for value in items {
                    assert_no_object_key(value, forbidden);
                }
            }
            _ => {}
        }
    }

    fn assert_property_description_contains(
        schema: &serde_json::Value,
        def_path: &[&str],
        property: &str,
        expected: &str,
    ) {
        let description = schema_property(schema, def_path, property)
            .and_then(|property| property.get("description"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| {
                panic!(
                    "schema property {}{} lacks description",
                    if def_path.is_empty() {
                        String::new()
                    } else {
                        format!("$defs.{}.", def_path.join("."))
                    },
                    property
                )
            });
        assert!(
            description.contains(expected),
            "schema property {property:?} description {description:?} must contain {expected:?}"
        );
    }

    fn schema_property<'a>(
        schema: &'a serde_json::Value,
        def_path: &[&str],
        property: &str,
    ) -> Option<&'a serde_json::Value> {
        let mut object = schema.as_object()?;
        for def in def_path {
            object = object.get("$defs")?.as_object()?.get(*def)?.as_object()?;
        }
        object.get("properties")?.as_object()?.get(property)
    }
}
