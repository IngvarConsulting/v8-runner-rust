use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::Path;
use thiserror::Error;

use crate::config::model::{
    names_an_ipv6_host, AppConfig, InfobaseConfig, SourceFormat, SourceSetConfig, SourceSetPurpose,
    ToolExtensionConfig, ToolExtensionInput, ToolExtensionSourceConfig, VanessaProfileConfig,
};
use crate::domain::capability::{Operation, TargetKind};
use crate::platform::connection::V8Connection;
use crate::platform::locator::PlatformVersionSetting;
use crate::support::authority::{host_and_port_of_authority, host_of_authority};
use crate::support::edt_project::{self, EdtProjectKind};
use crate::support::path::is_safe_path_segment;
use crate::support::source_descriptor::{self, SourceDescriptorPurpose, SourceSetRootScanError};

#[derive(Debug, Error)]
pub enum ConfigValidationError {
    #[error("{0}")]
    InvalidYamlRoot(String),

    #[error("project base path does not exist or is not a directory: {0}")]
    BasePathInvalid(String),

    #[error("workPath could not be created: {0}")]
    WorkPathInvalid(String),

    #[error("source-set must contain at least one supported entry")]
    NoSupportedSourceSet,

    #[error("--snapshot-only requires a named infobase; an ad hoc connection is unsupported")]
    SnapshotPullAdHoc,

    #[error("--snapshot-only requires a named file or cluster infobase; '{name}' has target kind '{kind}'")]
    SnapshotPullTarget { name: String, kind: &'static str },

    #[error("--snapshot-only requires one unambiguous {kind} address without extra native switches for '{name}'; for a file target, set user and password as infobase fields")]
    SnapshotPullAddress { name: String, kind: &'static str },

    #[error("a merge baseline requires a named file infobase; '{name}' has target kind '{kind}'")]
    MergeBaselineTarget { name: String, kind: &'static str },

    #[error("--snapshot-only requires DESIGNER format")]
    SnapshotPullFormat,

    #[error("EXTENSION source-set requires at least one CONFIGURATION source-set")]
    ExtensionRequiresConfiguration,

    #[error("source-set entry '{name}' path does not exist: {path}")]
    SourceSetPathInvalid { name: String, path: String },

    #[error("source-set '{name}' has invalid layout: {details}")]
    SourceSetLayoutInvalid { name: String, details: String },

    #[error("source-set name must be unique, duplicate: {0}")]
    DuplicateSourceSetName(String),

    #[error("{0}")]
    InvalidSourceSetDependencies(String),

    #[error("source-set name contains unsafe path or filename characters: {0}")]
    InvalidSourceSetName(String),

    #[error("tools.client_mcp.extension.name must not duplicate project source-set name: {0}")]
    ToolExtensionNameDuplicatesSourceSet(String),

    #[error("tests.va.profile name contains unsafe path or filename characters: {0}")]
    InvalidVanessaProfileName(String),

    #[error("source-set name is reserved for internal work directories: {0}")]
    ReservedSourceSetName(String),

    #[error("source-set resolved path must be unique, duplicate: {0}")]
    DuplicateSourceSetPath(String),

    #[error("infobase.connection is empty")]
    EmptyConnection,

    #[error(
        "infobase.standalone names a standalone server: infobase.connection is its direct gate `Srvr=<host[:port]>;Ref=<name>` or empty; a standalone server has no file address"
    )]
    StandaloneConnectionIsNotADirectGate,

    #[error(
        "infobase.connection contains the control character U+{code:04X}: a connection string is one line of printable characters"
    )]
    ConnectionHasControlCharacter { code: u32 },

    #[error(
        "infobase.connection is neither a file address `File=…` nor a server address `Srvr=<host[:port]>;Ref=<name>` (or `/S server\\ref`): the target kind is declared, not guessed"
    )]
    ConnectionShapeUnsupported,

    #[error("infobase.dbms is not allowed for a standalone server: the server opens its database itself")]
    DbmsNotAllowedForStandalone,

    #[error("infobase.dbms.{field} is not allowed next to infobase.dbms.managed: the runner chooses it itself")]
    ManagedDbmsWithAccessField { field: &'static str },

    #[error("infobase.dbms.managed stands only next to infobase.cluster.managed or infobase.standalone.managed: the runner cannot answer for the order of a server it did not start")]
    ManagedDbmsNeedsManagedServer,

    #[error("infobase.connection is not declared next to infobase.cluster.managed: the runner knows the address of its own cluster")]
    ManagedClusterWithConnection,

    #[error("infobase.standalone.managed names one storage: either db-path or the section infobase.dbms")]
    ManagedStandaloneStorage,

    #[error("the {what} of this infobase is not running: run `{start}`")]
    ManagedServerNotRunning {
        what: &'static str,
        start: &'static str,
    },

    #[error("the PostgreSQL of this infobase is not running under its cluster: run `dbms start`")]
    ManagedDbmsNotRunning,

    #[error(
        "the infobase is not created in the cluster of this infobase yet: run `infobase create`"
    )]
    ManagedBaseNotCreated,

    #[error("infobase.cluster.managed is not declared for this infobase: the cluster commands start only a cluster the runner owns")]
    ClusterNotManaged,

    #[error("the standalone server of this infobase is running: an infobase is not created under its server; run `standalone stop` first")]
    ManagedServerIsRunning,

    #[cfg(target_os = "macos")]
    #[error("cannot confirm that ibsrv pid {0} serves the configured file and name; check standalone.managed or run `standalone stop` before changing the target")]
    ManagedTargetMismatch(u32),

    #[error("infobase.standalone.managed is not declared for this infobase: the standalone commands start only a server the runner owns")]
    StandaloneNotManaged,

    #[error("infobase.dbms.managed is not declared for this infobase: the dbms commands start only a PostgreSQL the runner owns")]
    DbmsNotManaged,

    #[error("infobase.standalone.gate: {0}")]
    StandaloneGateInvalid(String),

    #[error(
        "infobase.standalone names a standalone server with no way to it: declare infobase.connection as its direct gate `Srvr=<host>:<port>;Ref=<name>` for the Designer, infobase.standalone.gate for the agent, or both"
    )]
    StandaloneDeclaresNoWay,

    #[error("{key} must be an SSH key fingerprint like `SHA256:<base64>`: {value}")]
    InvalidHostFingerprint { key: &'static str, value: String },

    #[error(
        "files travel between the runner and a standalone server through its SSH gate only by a declared channel: set infobase.standalone.exchange to `sftp` (through the gate) or to `{{ dir: … }}` — the gate user's directory (`<users-data>/<user>` of ibsrv) as the runner sees it; or declare infobase.connection as the direct gate, and the Designer keeps the files on the runner's side"
    )]
    StandaloneExchangeMissing,

    #[error(
        "workPath stays on the runner's side: '{work_path}' overlaps the target-side directory infobase.standalone.exchange.dir '{dir}'"
    )]
    WorkPathOverlapsTargetSideDir { work_path: String, dir: String },

    #[error(
        "localPath '{local_path}' holds the project directory '{project}': the personal state of the checkout lies beside its sources, not around them"
    )]
    LocalPathHoldsTheProject { local_path: String, project: String },

    #[error(
        "localPath '{local_path}' holds the root of source-set '{source_set}': the personal state of the checkout is never a source"
    )]
    LocalPathHoldsASourceSet {
        local_path: String,
        source_set: String,
    },

    #[error(
        "localPath '{local_path}' overlaps workPath '{work_path}': workPath is rebuilt and may be deleted, the personal state of the checkout must outlive it"
    )]
    LocalPathOverlapsWorkPath {
        local_path: String,
        work_path: String,
    },

    #[error(
        "localPath stays on the runner's side: '{local_path}' overlaps the target-side directory infobase.standalone.exchange.dir '{dir}'"
    )]
    LocalPathOverlapsTargetSideDir { local_path: String, dir: String },

    #[error(
        "tools.designer_agent.{keys} do not apply to a standalone server: it is reached through its gates and is never started by the runner"
    )]
    DesignerAgentDoesNotApplyToStandalone { keys: String },

    #[error("legacy top-level key 'connection' is not supported; use infobase.connection")]
    LegacyTopLevelConnection,

    #[error("legacy top-level key 'credentials' is not supported; use infobase.user/password")]
    LegacyTopLevelCredentials,

    #[error("legacy key 'mcp.client' is not supported; use tools.client_mcp")]
    LegacyMcpClientConfig,

    #[error("legacy key 'tests.va.epf_path' is not supported; use tools.va.epf_path")]
    LegacyVanessaEpfPath,

    #[error(
        "top-level key 'execution_timeout_seconds' is not supported; use tests.execution_timeout_seconds for test runs"
    )]
    LegacyTopLevelExecutionTimeoutSeconds,

    #[error("infobase.dbms is not allowed for file-based infobase.connection")]
    DbmsNotAllowedForFileConnection,

    #[error(
        "infobase.cluster is not allowed for a file infobase: a file base has no cluster and no administration server"
    )]
    ClusterNotAllowedForFileConnection,

    #[error(
        "infobase.cluster does not apply to a standalone server: ibsrv is one process instead of a cluster, and ras does not manage it"
    )]
    ClusterNotAllowedForStandalone,

    #[error(
        "{key} must be a host with an optional port 1–65535 — `host` or `host:port`, the host a name or IPv4: '{value}'"
    )]
    ClusterAddressInvalid { key: &'static str, value: String },

    #[error(
        "{key} '{value}' is an IPv6 address: rac and ras accept only a name or IPv4 — `host` or `host:port`"
    )]
    ClusterAddressIsIpv6 { key: &'static str, value: String },

    #[error(
        "infobase.connection 'ws=…' is a web-client address, not an administrative channel: put it into infobase.web.url and declare the target with File=… or Srvr=…;Ref=…"
    )]
    WebConnectionIsNotAnAdministrativeChannel,

    #[error("infobase.web.managed requires a local file infobase or infobase.cluster.managed")]
    ManagedWebNeedsFileOrCluster,

    #[error(
        "infobase.web.managed computes server, dir, conf and url and does not support os-auth"
    )]
    ManagedWebConflictingOptions,

    #[error("infobase.web.wsdir must be a single ASCII segment of letters, digits, underscores, or hyphens")]
    ManagedWebAliasInvalid,

    #[error("infobase.web.{field} is required to publish on {server}")]
    WebPublicationFieldMissing {
        field: &'static str,
        server: &'static str,
    },

    #[error("infobase.web.os-auth is supported only for iis, not for {server}")]
    WebOsAuthRequiresIis { server: &'static str },

    #[error("infobase.web.dir does not exist or is not a directory: {0}")]
    WebPublicationDirMissing(String),

    #[error(
        "top-level key 'builder' is not supported: the executor is chosen per operation; name one with providers.<operation> (for example providers.push: ibcmd) or remove the key to use the defaults"
    )]
    BuilderKeyRemoved,

    #[error(
        "providers.{operation} is not allowed: this operation has exactly one executor{scope} and nothing to choose from"
    )]
    ProviderKeyWithoutChoice {
        operation: &'static str,
        scope: ProviderScope,
    },

    #[error(
        "providers.{operation}: '{provider}' does not implement this operation{scope}; implemented: {implemented}"
    )]
    ProviderDoesNotImplement {
        operation: &'static str,
        provider: &'static str,
        scope: ProviderScope,
        implemented: String,
    },

    #[error("providers.{operation}: {}, or remove the key", .way.undeclared(*.provider))]
    ProviderWithoutAWay {
        operation: &'static str,
        provider: crate::domain::capability::Provider,
        way: crate::config::model::StandaloneWay,
    },

    #[error(
        "providers.{operation}: '{provider}' is no longer accepted: {reason}; remove the key to use the default chain ({implemented}), or run `{way_out}`"
    )]
    ProviderRemoved {
        operation: &'static str,
        provider: &'static str,
        reason: &'static str,
        implemented: String,
        way_out: &'static str,
    },

    #[error(
        "tools.designer_agent.attach names an agent started outside the runner; launch keys {keys} do not apply to it — drop either attach or the launch keys"
    )]
    DesignerAgentAttachConflictsWithLaunchKeys { keys: String },

    #[error("tools.designer_agent.attach: {0}")]
    DesignerAgentAttachInvalid(String),

    #[error(
        "tools.designer_agent.{keys} describe an agent started outside the runner and need attach next to them; the managed agent works under workPath"
    )]
    DesignerAgentAttachedKeysWithoutAttach { keys: String },

    #[error("tools.designer_agent.startup_timeout_ms must be greater than 0")]
    InvalidDesignerAgentStartupTimeoutMs,

    #[error(
        "tools.designer_agent.live-max must be at least 1; to keep no live agent set live: false"
    )]
    InvalidDesignerAgentLiveMax,

    #[error("format EDT requires at least one source-set with a valid EDT project path")]
    EdtNoProjects,

    #[error(
        "external EDT source-set '{name}' must contain at least one child project with .project"
    )]
    ExternalEdtSourceSetHasNoProjects { name: String },

    #[error(
        "EDT source-set '{source_set}' path overlaps generated work target for '{generated_for}': source={source_path}, target={generated_path}"
    )]
    EdtSourceSetPathOverlapsGeneratedTarget {
        source_set: String,
        source_path: String,
        generated_for: String,
        generated_path: String,
    },

    #[error(
        "tools.platform.version: sources chooses the platform release by the sources format of the main Configuration set, {0}: set tools.platform.version to a mask"
    )]
    PlatformVersionSourcesNotApplicable(SourcesNotApplicable),

    #[error(
        "{section}.partialLoadThreshold is not supported: there is no partial-load threshold any more — delete the line; a full load on demand is `push <SET> --full`"
    )]
    PartialLoadThresholdKeyRemoved { section: &'static str },

    #[error("mcp.execution.admission_timeout_ms must be between 1 and 86400000 milliseconds")]
    InvalidMcpAdmissionTimeout,

    #[error(
        "top-level key 'execution_timeout' is not supported: a command has no deadline, it runs until it reaches a terminal outcome. Bound a step instead — tools.edt_cli.command_timeout_ms, tests.execution_timeout_seconds, tools.client_mcp.wait_ready_timeout_ms — or bound how long an MCP call waits for a free slot with mcp.execution.admission_timeout_ms"
    )]
    ExecutionTimeoutKeyRemoved,

    #[error("tests.execution_timeout_seconds must be between 1 and 86400 seconds")]
    InvalidTestExecutionTimeout,

    #[error("tests.yaxunit.timeouts.{0} must be greater than or equal to 1")]
    InvalidYaxunitTimeout(&'static str),

    #[error("tools.va.epf_path is required when Vanessa Automation is configured")]
    MissingVanessaEpfPath,

    #[error("tests.va.params_path is required when Vanessa Automation is configured")]
    MissingVanessaParamsPath,

    #[error("tests.va.profile is required when Vanessa Automation is configured")]
    MissingVanessaProfile,

    #[error("tests.va.profile references unknown profile '{0}'")]
    UnknownVanessaProfile(String),

    #[error("tools.va.epf_path does not exist: {0}")]
    VanessaEpfPathInvalid(String),

    #[error("tests.va.params_path does not exist: {0}")]
    VanessaParamsPathInvalid(String),

    #[error("tests.va.profiles.{profile}.feature_path is required")]
    MissingVanessaFeaturePath { profile: String },

    #[error("tests.va.profiles.{profile}.feature_path does not exist: {path}")]
    VanessaFeaturePathInvalid { profile: String, path: String },

    #[error("tests.va.timeouts.{0} must be greater than or equal to 1")]
    InvalidVanessaTimeout(&'static str),

    #[error("mcp.http.bind_address must be a valid socket address: {0}")]
    InvalidMcpBindAddress(String),

    #[error("mcp.http.path must be a non-empty absolute path starting with '/': {0}")]
    InvalidMcpHttpPath(String),

    #[error("mcp.http.max_sessions must be greater than or equal to 1")]
    InvalidMcpMaxSessions,

    #[error("mcp.http.idle_ttl_secs must be greater than or equal to 1")]
    InvalidMcpIdleTtlSecs,

    #[error("mcp.http.allowed_hosts entry must be a host, optionally with a port: {0}")]
    InvalidMcpAllowedHost(String),

    #[error("mcp.execution.max_concurrent_calls must be greater than or equal to 1")]
    InvalidMcpMaxConcurrentCalls,

    #[error("mcp.execution.shutdown_grace_period_secs must be greater than or equal to 1")]
    InvalidMcpShutdownGracePeriodSecs,

    #[error("tools.client_mcp.port must be greater than or equal to 1")]
    InvalidMcpClientPort,

    #[error("tools.client_mcp.wait_ready_timeout_ms must be between 1 and 86400000 milliseconds")]
    InvalidMcpClientWaitReadyTimeout,

    #[error("tools.client_mcp.extension.name must be a safe non-empty extension name: {0}")]
    InvalidToolExtensionName(String),

    #[error("tools.client_mcp.extension.source.path does not exist or is not a directory: {0}")]
    ToolExtensionSourcePathInvalid(String),

    #[error("tools.client_mcp.extension.source has invalid layout: {0}")]
    ToolExtensionSourceLayoutInvalid(String),

    #[error("tools.client_mcp.extension.artifact.path must point to an existing .cfe file: {0}")]
    ToolExtensionArtifactPathInvalid(String),

    #[error("tools.client_mcp.extension.artifact is loaded by the Designer only; providers.push names another executor")]
    ToolExtensionArtifactRequiresDesigner,

    #[error("tools.edt_cli.startup_timeout_ms must be greater than or equal to 1")]
    InvalidEdtCliStartupTimeoutMs,

    #[error("tools.edt_cli.command_timeout_ms must be greater than or equal to 1")]
    InvalidEdtCliCommandTimeoutMs,

    #[error(
        "`infobases` is declared only in v8project.local.yaml: which infobase a checkout is attached to is known to this machine, not to the project; the project file may still carry `infobase:` as a one-cycle synonym for `infobases.origin`"
    )]
    InfobasesBelongToTheLocalLayer,

    #[error(
        "`working-copy` is declared only in v8project.local.yaml: which working copy a generated projection acts as is known to this machine, not to the project"
    )]
    WorkingCopyBelongsToTheLocalLayer,

    #[error("declare the infobase debugger in v8project.local.yaml under infobases.<name>.debug")]
    InfobaseDebugBelongsToTheLocalLayer,

    #[error(
        "{file} declares both `infobase` and `infobases`: `infobase` is the one-cycle synonym for `infobases.origin`, keep one of them"
    )]
    InfobaseKeysMixed { file: String },

    #[error(
        "{file} names both `push:` and `build:`: `build:` is a one-cycle synonym for `push:`, keep one"
    )]
    PushSectionKeysMixed { file: String },

    #[error(
        "{file} names the executor of one command twice: `providers.{previous}` is a one-cycle synonym for `providers.{canonical}`, keep one"
    )]
    ProviderKeysMixed {
        file: String,
        canonical: &'static str,
        previous: &'static str,
    },

    #[error(
        "infobases.{name}: an infobase name is a plain identifier matching {pattern} — it names a directory under workPath"
    )]
    InfobaseNameInvalid { name: String, pattern: &'static str },

    #[error(
        "infobase '{name}' is not declared in v8project.local.yaml (declared: {declared}); a standalone server is declared by its `standalone` section, not by a connection string"
    )]
    InfobaseNotDeclared { name: String, declared: String },

    #[error(
        "no infobase is selected: `origin` is not declared in v8project.local.yaml (declared: {declared}); pass --infobase <name|connection string> or declare infobases.origin.connection there (a new project starts with `init`). Ways out for a working copy without an infobase of its own: {ways}",
        ways = crate::domain::next_step::ways_to_an_own_infobase("<infobase>")
    )]
    OriginNotDeclared { declared: String },

    /// `found` называет ключ, но не значение: значение и есть секрет.
    #[error(
        "--infobase connection string must not carry credentials or any other key the output masks, and it carries {found}: an ad hoc base carries none — declare it in the local layer under infobases.<name> of v8project.local.yaml, where user and password belong, and pass its name"
    )]
    AdHocConnectionCarriesCredentials { found: String },

    #[error("infobases.{name}: {source}")]
    InfobaseSectionInvalid {
        name: String,
        #[source]
        source: Box<ConfigValidationError>,
    },
}

/// Где исполнитель не реализует операцию или где у неё один исполнитель: на базе этого вида
/// или, у операции, которой база проекта не нужна (`make`, `convert`), вообще.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderScope {
    Target(&'static str),
    AnyTarget,
}

impl std::fmt::Display for ProviderScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Target(target) => write!(f, " on a {target} infobase"),
            Self::AnyTarget => Ok(()),
        }
    }
}

impl ConfigValidationError {
    /// Шаг выхода из отказа: у снятого исполнителя — команда, которая делает то, ради чего
    /// его назначали.
    pub fn next(&self) -> Option<crate::domain::next_step::NextStep> {
        match self {
            Self::ProviderRemoved { way_out, .. } => {
                Some(crate::domain::next_step::NextStep::command(*way_out))
            }
            Self::ManagedServerNotRunning { start, .. } => {
                Some(crate::domain::next_step::NextStep::command(*start))
            }
            Self::ManagedDbmsNotRunning => {
                Some(crate::domain::next_step::NextStep::command("dbms start"))
            }
            Self::ManagedBaseNotCreated => Some(crate::domain::next_step::NextStep::command(
                "infobase create",
            )),
            Self::ManagedServerIsRunning => Some(crate::domain::next_step::NextStep::command(
                "standalone stop",
            )),
            _ => None,
        }
    }
}

/// Сервер, который поднимает раннер.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedServer {
    Cluster,
    Standalone,
}

impl ManagedServer {
    /// Объявленный у базы сервер раннера, если он есть.
    fn of(infobase: &crate::config::model::InfobaseConfig) -> Option<Self> {
        if infobase
            .cluster
            .as_ref()
            .is_some_and(|cluster| cluster.managed.is_some())
        {
            Some(Self::Cluster)
        } else if infobase
            .standalone
            .as_ref()
            .is_some_and(|standalone| standalone.managed.is_some())
        {
            Some(Self::Standalone)
        } else {
            None
        }
    }

    /// Отказ рабочей команды, чей сервер раннера не поднят: называет команду, которая его поднимает.
    pub fn not_running(self) -> ConfigValidationError {
        match self {
            Self::Cluster => ConfigValidationError::ManagedServerNotRunning {
                what: "cluster",
                start: "cluster start",
            },
            Self::Standalone => ConfigValidationError::ManagedServerNotRunning {
                what: "standalone server",
                start: "standalone start",
            },
        }
    }
}

/// Объявления управляемого стенда, общие для всех команд. Проверка реквизитов идёт раньше проверки
/// соседа: отказ называет ключ, который надо убрать.
fn validate_managed_declarations(
    infobase: &crate::config::model::InfobaseConfig,
) -> Result<(), ConfigValidationError> {
    if let Some(dbms) = infobase.dbms.as_ref().filter(|dbms| dbms.managed.is_some()) {
        let declared = [
            ("kind", dbms.kind.is_some()),
            ("server", dbms.server.is_some()),
            ("user", dbms.user.is_some()),
            ("password", dbms.password.is_some()),
        ];
        if let Some((field, _)) = declared.into_iter().find(|(_, present)| *present) {
            return Err(ConfigValidationError::ManagedDbmsWithAccessField { field });
        }
        if ManagedServer::of(infobase).is_none() {
            return Err(ConfigValidationError::ManagedDbmsNeedsManagedServer);
        }
    }
    let cluster_managed = infobase
        .cluster
        .as_ref()
        .is_some_and(|cluster| cluster.managed.is_some());
    if let Some(web) = infobase.web.as_ref().filter(|web| web.managed) {
        let file = infobase.standalone.is_none()
            && V8Connection::from_connection_string(&infobase.connection)
                .file_path()
                .is_some();
        if !cluster_managed && !file {
            return Err(ConfigValidationError::ManagedWebNeedsFileOrCluster);
        }
        if web.server.is_some()
            || web.dir.is_some()
            || web.conf.is_some()
            || web.url.is_some()
            || web.os_auth
        {
            return Err(ConfigValidationError::ManagedWebConflictingOptions);
        }
        if !web.wsdir.as_deref().is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        }) {
            return Err(ConfigValidationError::ManagedWebAliasInvalid);
        }
    }
    if cluster_managed && !infobase.connection_projected && !infobase.connection.trim().is_empty() {
        return Err(ConfigValidationError::ManagedClusterWithConnection);
    }
    if let Some(managed) = infobase
        .standalone
        .as_ref()
        .and_then(|standalone| standalone.managed.as_ref())
    {
        if managed.db_path.is_some() == infobase.dbms.is_some() {
            return Err(ConfigValidationError::ManagedStandaloneStorage);
        }
    }
    Ok(())
}

/// Проверка для команд `dbms`: база объявляет `dbms.managed`. Проект и наборы им не нужны.
pub fn validate_managed_dbms(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_planned_work_path(config)?;
    validate_managed_declarations(&config.infobase)?;
    if config
        .infobase
        .dbms
        .as_ref()
        .is_none_or(|dbms| dbms.managed.is_none())
    {
        return Err(ConfigValidationError::DbmsNotManaged);
    }
    Ok(())
}

/// Проверка для команд `cluster`: база объявляет `cluster.managed`.
pub fn validate_managed_cluster(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_planned_work_path(config)?;
    validate_managed_declarations(&config.infobase)?;
    validate_platform_version(config)?;
    if ManagedServer::of(&config.infobase) != Some(ManagedServer::Cluster) {
        return Err(ConfigValidationError::ClusterNotManaged);
    }
    Ok(())
}

/// Проверка для `web`: сохраняет правила кластера, файловая база объявляет свой Apache.
pub fn validate_managed_web(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if ManagedServer::of(&config.infobase) == Some(ManagedServer::Cluster) {
        return validate_managed_cluster(config);
    }
    validate_base_path(&config.base_path)?;
    validate_planned_work_path(config)?;
    validate_infobase_form(&config.infobase)?;
    validate_platform_version(config)?;
    if !config.infobase.web.as_ref().is_some_and(|web| web.managed)
        || config.target_kind() != crate::domain::capability::TargetKind::File
    {
        return Err(ConfigValidationError::ManagedWebNeedsFileOrCluster);
    }
    Ok(())
}

/// Проверка для команд `standalone`: база объявляет `standalone.managed`.
pub fn validate_managed_standalone(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_planned_work_path(config)?;
    validate_managed_declarations(&config.infobase)?;
    validate_platform_version(config)?;
    if ManagedServer::of(&config.infobase) != Some(ManagedServer::Standalone) {
        return Err(ConfigValidationError::StandaloneNotManaged);
    }
    Ok(())
}

/// Validate high-level application configuration consistency and filesystem references.
pub fn validate(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_work_path(&config.work_path)?;
    validate_project_checks(config)
}

/// Полная проверка проекта без создания рабочего каталога: превью и применение делят
/// смысловые проверки, и только применение готовит `workPath`.
pub fn validate_read_only(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_planned_work_path(config)?;
    validate_project_checks(config)
}

/// Called after infobase selection and before provider or source-set validation.
pub(crate) fn admit_snapshot_pull(
    config: &AppConfig,
    merge_baseline: bool,
) -> Result<(), ConfigValidationError> {
    let name = config
        .infobase_name
        .as_deref()
        .ok_or(ConfigValidationError::SnapshotPullAdHoc)?;
    let kind = config.target_kind();
    if merge_baseline && kind != TargetKind::File {
        return Err(ConfigValidationError::MergeBaselineTarget {
            name: name.to_owned(),
            kind: kind.as_str(),
        });
    }
    if !matches!(kind, TargetKind::File | TargetKind::Cluster) {
        return Err(ConfigValidationError::SnapshotPullTarget {
            name: name.to_owned(),
            kind: kind.as_str(),
        });
    }
    if !config
        .v8_connection()
        .admits_snapshot_address(kind == TargetKind::File)
    {
        return Err(ConfigValidationError::SnapshotPullAddress {
            name: name.to_owned(),
            kind: kind.as_str(),
        });
    }
    if config.format != SourceFormat::Designer {
        return Err(ConfigValidationError::SnapshotPullFormat);
    }
    Ok(())
}

/// Та же проверка проекта для каталога, которого ещё нет на диске: его пишет сама команда.
/// От [`validate_read_only`] отличается одним — существования каталога проекта не требует,
/// потому что проверяемые настройки в него ещё не записаны.
pub fn validate_planned(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_planned_work_path(config)?;
    validate_project_checks(config)
}

/// Проект, каким он станет, когда команда допишет в него наборы `declared`, — теми же
/// смысловыми проверками, что загруженный проект.
///
/// Каталога объявляемого набора может ещё не быть: его создаст выгрузка. Поэтому у этих
/// наборов не требуются ни существование каталога, ни его раскладка; имя, путь, его
/// совпадение с путями других наборов и с рабочими каталогами, расширение-инструмент и всё
/// прочее проверяются как у объявленных.
pub fn validate_with_declared_source_sets(
    config: &AppConfig,
    declared: &[SourceSetConfig],
) -> Result<(), ConfigValidationError> {
    let mut planned = config.clone();
    planned.source_sets.extend_from_slice(declared);
    validate_project_checks_with(&planned, Pending(declared))
}

/// Наборы, которые команда объявляет и ещё не выгрузила.
#[derive(Clone, Copy)]
struct Pending<'a>(&'a [SourceSetConfig]);

impl Pending<'_> {
    const NONE: Pending<'static> = Pending(&[]);

    fn contains(self, source_set: &SourceSetConfig) -> bool {
        self.0.iter().any(|pending| pending.name == source_set.name)
    }
}

/// Рабочий каталог глазами того, кто его не создаёт.
///
/// Живёт отдельной функцией, а не строками внутри одного из режимов: режимов без создания
/// каталога уже два, и повторённый перечень проверок разошёлся бы молча.
fn validate_planned_work_path(config: &AppConfig) -> Result<(), ConfigValidationError> {
    // Resolve without creating directories, even for Designer sources (which do
    // not enter the EDT overlap checks). Inspect the resolved candidate so a
    // missing component followed by `..` cannot hide an existing non-directory.
    let work_path = crate::support::path::nearest_existing_canonical_path(&config.work_path)
        .map_err(|error| {
            ConfigValidationError::WorkPathInvalid(format!(
                "cannot resolve '{}': {error}",
                config.work_path.display()
            ))
        })?;
    match std::fs::metadata(&work_path) {
        Ok(metadata) if !metadata.is_dir() => {
            return Err(ConfigValidationError::WorkPathInvalid(format!(
                "'{}' is not a directory",
                work_path.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(ConfigValidationError::WorkPathInvalid(format!(
                "cannot inspect '{}': {error}",
                work_path.display()
            )));
        }
    }
    Ok(())
}

fn validate_project_checks(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_project_checks_with(config, Pending::NONE)
}

fn validate_project_checks_with(
    config: &AppConfig,
    pending: Pending<'_>,
) -> Result<(), ConfigValidationError> {
    validate_providers(config, &Operation::ALL)?;
    validate_source_sets(config, pending)?;
    validate_connection_contract(config)?;
    validate_web_publication(config)?;
    validate_platform_version(config)?;
    validate_mcp_admission_timeout(config)?;
    validate_test_config(config)?;
    validate_mcp_config(config)?;
    validate_client_mcp_tool_extension(config)?;
    validate_edt_cli_config(config)?;
    validate_designer_agent_config(config)?;
    Ok(())
}

/// Validate only the configuration parts required to bootstrap downloaded tools.
///
/// This mode keeps the selected infobase available for choosing an extension installer.
pub fn validate_tools_download_bootstrap(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_work_path(&config.work_path)?;
    validate_providers(config, &Operation::ALL)?;
    validate_connection_contract(config)?;
    validate_tools_download_settings(config)
}

/// Vanessa needs neither a running infobase nor a provider to publish its EPF.
pub fn validate_vanessa_download(
    config: &AppConfig,
    selected: Option<&InfobaseConfig>,
) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_work_path(&config.work_path)?;
    validate_connection_forms(config, selected)?;
    validate_tools_download_settings(config)
}

fn validate_tools_download_settings(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_platform_version(config)?;
    validate_mcp_admission_timeout(config)?;
    validate_mcp_config(config)?;
    validate_edt_cli_config(config)?;
    Ok(())
}

/// Validate only the configuration required to run tests against a prepared infobase.
///
/// Source trees and build tooling are intentionally excluded because `test --no-build`
/// is a consumer of an immutable infobase and must remain independent of build inputs.
pub fn validate_prepared_test(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_work_path(&config.work_path)?;
    validate_connection_contract(config)?;
    validate_platform_version(config)?;
    validate_mcp_admission_timeout(config)?;
    validate_test_config(config)?;
    Ok(())
}

/// Launch consumes an existing infobase and client settings, never project sources.
/// Validate the workspace path without creating it; execution owns its lifecycle.
pub fn validate_launch(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_infobase_runtime(config)?;
    validate_mcp_admission_timeout(config)?;
    validate_client_mcp_launch_config(config)
}

pub(crate) fn validate_infobase_runtime(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    validate_planned_work_path(config)?;
    validate_connection_contract(config)?;
    validate_platform_version(config)
}

/// Публикация использует базу, платформу и параметры веб-сервера, без исходников.
pub(crate) fn validate_publish(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_infobase_runtime(config)?;
    validate_providers(config, &[Operation::Publish])?;
    validate_web_publication(config)
}

/// Validate configuration for operations that read only the configured infobase.
///
/// Source trees, build settings, test runners, EDT and client MCP tooling are not inputs to
/// CF/CFE/DT export and must not block an infobase-only workspace. Of `providers.*` only the
/// key of `operation`, the one the command performs, is checked: a key of another operation
/// (say, `push` or `infobase.dump` for `download`) is not an input here either, even when the
/// selected infobase leaves that operation no choice.
pub fn validate_infobase_export(
    config: &AppConfig,
    operation: Operation,
) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    // Export provider selection is intentionally side-effect free. workPath is
    // created only when the selected command acquires its workspace lock.
    validate_providers(config, &[operation])?;
    validate_connection_contract(config)?;
    validate_platform_version(config)?;
    validate_mcp_admission_timeout(config)?;
    Ok(())
}

/// `make` и `convert`: работа с исходниками во временной базе раннера. База проекта им не
/// вход, поэтому ни адрес базы, ни что-то, что от него зависит, здесь не проверяется; из
/// `providers.*` читается только ключ `operation`. Превью рабочего каталога не создаёт.
pub fn validate_without_infobase(
    config: &AppConfig,
    operation: Operation,
    preview: bool,
) -> Result<(), ConfigValidationError> {
    validate_base_path(&config.base_path)?;
    if preview {
        validate_planned_work_path(config)?;
    } else {
        validate_work_path(&config.work_path)?;
    }
    validate_providers(config, &[operation])?;
    validate_source_sets(config, Pending::NONE)?;
    validate_platform_version(config)?;
    validate_edt_cli_config(config)?;
    Ok(())
}

fn validate_base_path(path: &Path) -> Result<(), ConfigValidationError> {
    if !path.exists() || !path.is_dir() {
        return Err(ConfigValidationError::BasePathInvalid(
            path.display().to_string(),
        ));
    }
    Ok(())
}

/// Проверка заводит `workPath`, если его нет, — как первый писатель, со своим `.gitignore`
/// (`INV.USE-CASES.THE-WORK-PATH-IGNORES-ITSELF`).
fn validate_work_path(path: &Path) -> Result<(), ConfigValidationError> {
    if !path.exists() {
        crate::support::local_dir::prepare_work_dir(path).map_err(|e| {
            ConfigValidationError::WorkPathInvalid(format!("{}: {e}", path.display()))
        })?;
    }
    Ok(())
}

fn validate_source_sets(
    config: &AppConfig,
    pending: Pending<'_>,
) -> Result<(), ConfigValidationError> {
    if config.format == SourceFormat::Edt && config.source_sets.is_empty() {
        return Err(ConfigValidationError::EdtNoProjects);
    }

    let has_supported = !config.source_sets.is_empty();
    if !has_supported {
        return Err(ConfigValidationError::NoSupportedSourceSet);
    }

    let has_config = config
        .source_sets
        .iter()
        .any(|s| s.purpose == SourceSetPurpose::Configuration);

    let has_extension = config
        .source_sets
        .iter()
        .any(|s| s.purpose == SourceSetPurpose::Extension);

    if has_extension && !has_config {
        return Err(ConfigValidationError::ExtensionRequiresConfiguration);
    }

    let mut names = HashSet::<String>::new();
    let mut resolved_paths = HashSet::<String>::new();
    let mut edt_source_paths = Vec::new();
    for ss in &config.source_sets {
        validate_source_set_name(&ss.name)?;
        if config.format == SourceFormat::Edt && is_reserved_workdir_name(&ss.name) {
            return Err(ConfigValidationError::ReservedSourceSetName(
                ss.name.clone(),
            ));
        }

        if !names.insert(ss.name.clone()) {
            return Err(ConfigValidationError::DuplicateSourceSetName(
                ss.name.clone(),
            ));
        }

        let full_path = ss.root_in(&config.base_path);

        // Каталог объявляемого набора создаст его выгрузка: ни существования, ни раскладки
        // у него пока не спросить.
        let pending = pending.contains(ss);
        let path_must_exist =
            !pending && (config.format == SourceFormat::Edt || ss.purpose.is_external());
        if path_must_exist && !full_path.exists() {
            return Err(ConfigValidationError::SourceSetPathInvalid {
                name: ss.name.clone(),
                path: full_path.display().to_string(),
            });
        }
        if path_must_exist && !full_path.is_dir() {
            return Err(source_set_layout_error(
                &ss.name,
                format!("path must be a directory: {}", full_path.display()),
            ));
        }

        if !pending {
            validate_source_set_layout(config.format, ss, &full_path)?;
        }

        // Каталога может ещё не быть: канонический путь ближайшего существующего предка с
        // хвостом, так `src/ext/X` и `./src/../src/ext/X` — один каталог и до выгрузки.
        let normalized = crate::support::path::nearest_existing_canonical_path(&full_path)
            .unwrap_or(full_path.clone());
        let normalized_key = normalized.display().to_string();
        if !resolved_paths.insert(normalized_key.clone()) {
            return Err(ConfigValidationError::DuplicateSourceSetPath(
                normalized_key,
            ));
        }

        if config.format == SourceFormat::Edt {
            edt_source_paths.push((ss.name.clone(), normalized));
        }
    }

    if config.format == SourceFormat::Edt {
        validate_edt_runtime_paths(config, &edt_source_paths)?;
    }

    super::source_dependencies::dependency_order(config.source_sets.iter().collect(), None)
        .map_err(ConfigValidationError::InvalidSourceSetDependencies)?;
    Ok(())
}

fn validate_source_set_layout(
    format: SourceFormat,
    source_set: &SourceSetConfig,
    full_path: &Path,
) -> Result<(), ConfigValidationError> {
    match format {
        SourceFormat::Designer if source_set.purpose.is_external() => {
            validate_designer_external_source_set_layout(source_set, full_path)
        }
        SourceFormat::Edt if source_set.purpose.is_external() => {
            validate_edt_external_source_set_layout(source_set, full_path)
        }
        SourceFormat::Edt => validate_ordinary_edt_source_set_layout(source_set, full_path),
        SourceFormat::Designer => Ok(()),
    }
}

fn validate_ordinary_edt_source_set_layout(
    source_set: &SourceSetConfig,
    path: &Path,
) -> Result<(), ConfigValidationError> {
    let Some(project) = read_edt_project_descriptor(path, &source_set.name)? else {
        return Err(source_set_layout_error(
            &source_set.name,
            format!("EDT source-set must contain '.project': {}", path.display()),
        ));
    };

    let kind = project.kind();
    let detected = if let Some(mapped) = kind.and_then(map_native_edt_kind) {
        mapped
    } else if kind == Some(EdtProjectKind::ExternalObjects) {
        return Err(source_set_layout_error(
            &source_set.name,
            format!(
                "EDT project nature resolves to external objects but source-set declares {}: {}",
                source_set.purpose.as_str(),
                path.display()
            ),
        ));
    } else {
        return Err(source_set_layout_error(
            &source_set.name,
            format!(
                "EDT source-set must declare exactly one ordinary EDT nature ({} or {}): {}",
                edt_project::V8_CONFIGURATION_NATURE,
                edt_project::V8_EXTENSION_NATURE,
                path.display()
            ),
        ));
    };
    if detected != source_set.purpose {
        return Err(source_set_layout_error(
            &source_set.name,
            format!(
                "EDT project nature resolves to {} but source-set declares {}: {}",
                detected.as_str(),
                source_set.purpose.as_str(),
                path.display()
            ),
        ));
    }
    let Some(manifest) = read_edt_project_manifest(path, &source_set.name)? else {
        return Err(source_set_layout_error(
            &source_set.name,
            format!(
                "EDT source-set must contain 'DT-INF/PROJECT.PMF': {}",
                path.display()
            ),
        ));
    };
    if !manifest
        .runtime_version
        .as_deref()
        .is_some_and(edt_project::is_valid_runtime_version)
    {
        return Err(source_set_layout_error(
            &source_set.name,
            format!(
                "EDT source-set must declare Runtime-Version in 'DT-INF/PROJECT.PMF' using 'x.y.z': {}",
                path.display()
            ),
        ));
    }
    if !has_native_ordinary_edt_root_marker(path) {
        return Err(source_set_layout_error(
            &source_set.name,
            format!(
                "EDT source-set must contain 'src/Configuration/Configuration.mdo': {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn validate_edt_external_source_set_layout(
    source_set: &SourceSetConfig,
    path: &Path,
) -> Result<(), ConfigValidationError> {
    let entries = source_descriptor::scan_edt_external_root(path).map_err(|error| {
        source_set_layout_error(&source_set.name, root_scan_error_message(error))
    })?;

    if entries.is_empty() {
        return Err(ConfigValidationError::ExternalEdtSourceSetHasNoProjects {
            name: source_set.name.clone(),
        });
    }

    for entry in entries {
        let child = entry.path;
        let detected = entry.purpose.map(map_source_descriptor_purpose);
        match detected {
            Some(detected) if detected == source_set.purpose => {}
            Some(detected) => {
                return Err(source_set_layout_error(
                    &source_set.name,
                    format!(
                        "EDT external child project '{}' resolves to {} but source-set declares {}",
                        child.display(),
                        detected.as_str(),
                        source_set.purpose.as_str()
                    ),
                ));
            }
            None => {
                return Err(source_set_layout_error(
                    &source_set.name,
                    format!(
                        "EDT external child project '{}' must contain descriptors for {}",
                        child.display(),
                        source_set.purpose.as_str()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn validate_designer_external_source_set_layout(
    source_set: &SourceSetConfig,
    path: &Path,
) -> Result<(), ConfigValidationError> {
    let entries = source_descriptor::scan_designer_external_root(path).map_err(|error| {
        source_set_layout_error(&source_set.name, root_scan_error_message(error))
    })?;

    if entries.is_empty() {
        return Err(source_set_layout_error(
            &source_set.name,
            format!(
                "Designer external source-set must contain top-level XML descriptors for {}: {}",
                source_set.purpose.as_str(),
                path.display()
            ),
        ));
    }

    for entry in entries {
        let descriptor = entry.path;
        let detected = entry
            .purpose
            .map(map_source_descriptor_purpose)
            .ok_or_else(|| {
                source_set_layout_error(
                    &source_set.name,
                    format!(
                        "top-level XML descriptor '{}' is not a supported external descriptor",
                        descriptor.display()
                    ),
                )
            })?;
        if detected != source_set.purpose {
            return Err(source_set_layout_error(
                &source_set.name,
                format!(
                    "top-level XML descriptor '{}' resolves to {} but source-set declares {}",
                    descriptor.display(),
                    detected.as_str(),
                    source_set.purpose.as_str()
                ),
            ));
        }
    }
    Ok(())
}

fn map_native_edt_kind(kind: EdtProjectKind) -> Option<SourceSetPurpose> {
    match kind {
        EdtProjectKind::Configuration => Some(SourceSetPurpose::Configuration),
        EdtProjectKind::Extension => Some(SourceSetPurpose::Extension),
        EdtProjectKind::ExternalObjects => None,
    }
}

fn read_edt_project_descriptor(
    project_dir: &Path,
    source_set_name: &str,
) -> Result<Option<edt_project::EdtProjectDescriptor>, ConfigValidationError> {
    edt_project::read_project_descriptor_from_dir(project_dir)
        .map_err(|error| source_set_layout_error(source_set_name, error))
}

fn read_edt_project_manifest(
    project_dir: &Path,
    source_set_name: &str,
) -> Result<Option<edt_project::EdtProjectManifest>, ConfigValidationError> {
    edt_project::read_project_manifest_from_dir(project_dir)
        .map_err(|error| source_set_layout_error(source_set_name, error))
}

fn has_native_ordinary_edt_root_marker(project_dir: &Path) -> bool {
    edt_project::ordinary_root_marker_path(project_dir).is_file()
}

fn map_source_descriptor_purpose(purpose: SourceDescriptorPurpose) -> SourceSetPurpose {
    match purpose {
        SourceDescriptorPurpose::Configuration => SourceSetPurpose::Configuration,
        SourceDescriptorPurpose::Extension => SourceSetPurpose::Extension,
        SourceDescriptorPurpose::ExternalDataProcessors => SourceSetPurpose::ExternalDataProcessors,
        SourceDescriptorPurpose::ExternalReports => SourceSetPurpose::ExternalReports,
    }
}

fn root_scan_error_message(error: SourceSetRootScanError) -> String {
    match error {
        SourceSetRootScanError::Runtime(message) | SourceSetRootScanError::Validation(message) => {
            message
        }
    }
}

fn source_set_layout_error(name: &str, details: impl Into<String>) -> ConfigValidationError {
    ConfigValidationError::SourceSetLayoutInvalid {
        name: name.to_owned(),
        details: details.into(),
    }
}

fn validate_source_set_name(name: &str) -> Result<(), ConfigValidationError> {
    if !is_safe_path_segment(name) {
        return Err(ConfigValidationError::InvalidSourceSetName(name.to_owned()));
    }

    Ok(())
}

/// Форма каждой объявленной секции и среда выбранной.
///
/// Форму — что база объявлена один раз, адрес есть и он административный — держат все
/// секции карты: опечатка в `prod` не должна ждать, пока кто-то выберет `prod`. Среда —
/// каталоги этой машины — проверяется только у выбранной базы: чужой каталог обмена не
/// мешает работать с `origin`. Ошибка невыбранной секции называет её имя; выбранная
/// отвечает так же, как отвечала единственная.
fn validate_connection_contract(config: &AppConfig) -> Result<(), ConfigValidationError> {
    validate_connection_forms(config, Some(&config.infobase))?;
    match ManagedServer::of(&config.infobase) {
        // Адрес работающего сервера подставил загрузчик; строки нет — сервера нет.
        Some(server) if config.infobase.connection.trim().is_empty() => {
            return Err(server.not_running());
        }
        _ => {}
    }
    validate_selected_infobase_environment(config)
}

fn validate_connection_forms(
    config: &AppConfig,
    selected: Option<&InfobaseConfig>,
) -> Result<(), ConfigValidationError> {
    for (name, infobase) in &config.infobases {
        if config.infobase_name.as_deref() == Some(name) {
            continue;
        }
        validate_infobase_form(infobase).map_err(|source| {
            ConfigValidationError::InfobaseSectionInvalid {
                name: name.clone(),
                source: Box::new(source),
            }
        })?;
    }
    if let Some(infobase) = selected {
        validate_infobase_form(infobase)?;
    }
    Ok(())
}

/// Вид цели отвечает на три вопроса по порядку: есть секция `standalone` — автономный
/// сервер; иначе в строке есть `File=` — файловая база; иначе — кластер, и третий ответ
/// получает только строка серверной формы, которую платформа примет
/// (`DEC.2026-09-21.TARGET-KIND-IS-ANSWERED-BY-THREE-QUESTIONS`).
fn validate_infobase_form(infobase: &InfobaseConfig) -> Result<(), ConfigValidationError> {
    // Значение в отказ не идёт: в строке бывают реквизиты, а управляющий символ назван кодом.
    if let Some(character) = crate::platform::connection::control_character(&infobase.connection) {
        return Err(ConfigValidationError::ConnectionHasControlCharacter {
            code: u32::from(character),
        });
    }
    validate_managed_declarations(infobase)?;
    // Строки у такой цели нет: её адрес знает раннер. Рядом с обычной базой она никому не мешает.
    if ManagedServer::of(infobase).is_some() {
        return Ok(());
    }
    let connection = infobase.connection.trim();
    // Вид цели объявляется, а не угадывается: за `ws=` может стоять файловая база,
    // кластер или автономный сервер, и чем базу администрировать, из адреса не следует.
    if connection.to_ascii_lowercase().starts_with("ws=") {
        return Err(ConfigValidationError::WebConnectionIsNotAnAdministrativeChannel);
    }
    if let Some(standalone) = infobase.standalone.as_ref() {
        return validate_standalone_target_form(infobase, standalone);
    }
    if connection.is_empty() {
        return Err(ConfigValidationError::EmptyConnection);
    }

    let parsed = V8Connection::from_connection_string(connection);
    if !parsed.has_supported_shape() {
        return Err(ConfigValidationError::ConnectionShapeUnsupported);
    }
    if parsed.file_path().is_some() {
        if infobase.dbms.is_some() {
            return Err(ConfigValidationError::DbmsNotAllowedForFileConnection);
        }
        if infobase.cluster.is_some() {
            return Err(ConfigValidationError::ClusterNotAllowedForFileConnection);
        }
        return Ok(());
    }
    // Адрес, который раннер выводит из `Srvr=` без `cluster.ras`, здесь не проверяется:
    // его выводит и отвергает IPv6 `InfobaseConfig::cluster_administration`, а вызовет её
    // операция, которой адрес нужен (#212, #213) — решение владельца от 06.10.2026.
    if let Some(cluster) = infobase.cluster.as_ref() {
        validate_cluster_section(cluster)?;
    }

    Ok(())
}

/// Секция `cluster` держит то, что есть только у кластера
/// (`DEC.2026-09-21.THE-CLUSTER-SECTION-HOLDS-RAS-AND-TWO-ADMIN-LEVELS`): адреса —
/// `host[:port]` с именем или IPv4, как их примут `rac` и `ras`
/// (`INV.CONFIG.A-CLUSTER-ADDRESS-IS-A-NAME-OR-IPV4`); учётные данные здесь не
/// проверяются — какого уровня не хватает, скажет операция, которой он нужен.
fn validate_cluster_section(
    cluster: &crate::config::model::InfobaseClusterConfig,
) -> Result<(), ConfigValidationError> {
    validate_cluster_address("infobase.cluster.ras", cluster.ras.as_deref())?;
    validate_cluster_address(
        "infobase.cluster.agent.address",
        cluster
            .agent
            .as_ref()
            .and_then(|agent| agent.address.as_deref()),
    )
}

fn validate_cluster_address(
    key: &'static str,
    value: Option<&str>,
) -> Result<(), ConfigValidationError> {
    let Some(value) = value else {
        return Ok(());
    };
    // Общий разборщик адресов IPv6 принимает — шлюзу автономного сервера и агенту
    // Конфигуратора он нужен. `rac` же скобки не разбирает, а `ras` слушает только IPv4,
    // поэтому отказ здесь, а не в разборщике.
    if names_an_ipv6_host(value) {
        return Err(ConfigValidationError::ClusterAddressIsIpv6 {
            key,
            value: value.to_owned(),
        });
    }
    // Проверяется ровно та запись, что уйдёт утилите: пробелы по краям — не адрес.
    if host_and_port_of_authority(value).is_none() {
        return Err(ConfigValidationError::ClusterAddressInvalid {
            key,
            value: value.to_owned(),
        });
    }
    Ok(())
}

/// `localPath` держит личное состояние копии: он не держит ни проекта, ни набора исходников,
/// не пересекается с пересобираемым `workPath` и лежит на стороне раннера
/// (`INV.CONFIG.LOCAL-PATH-HOLDS-THE-PERSONAL-STATE`). Проверка только сравнивает пути и
/// ничего не создаёт, превью тоже.
pub(crate) fn validate_local_path(
    config: &AppConfig,
    config_dir: &Path,
) -> Result<(), ConfigValidationError> {
    use crate::support::path::compared_path;
    let local = compared_path(&config.local_path);
    let shown = || config.local_path.display().to_string();
    if compared_path(config_dir).starts_with(&local) {
        return Err(ConfigValidationError::LocalPathHoldsTheProject {
            local_path: shown(),
            project: config_dir.display().to_string(),
        });
    }
    if let Some(set) = config
        .source_sets
        .iter()
        .find(|set| compared_path(&set.root_in(&config.base_path)).starts_with(&local))
    {
        return Err(ConfigValidationError::LocalPathHoldsASourceSet {
            local_path: shown(),
            source_set: set.name.clone(),
        });
    }
    if paths_overlap(&local, &compared_path(&config.work_path)) {
        return Err(ConfigValidationError::LocalPathOverlapsWorkPath {
            local_path: shown(),
            work_path: config.work_path.display().to_string(),
        });
    }
    if let Some(dir) = std::iter::once(&config.infobase)
        .chain(config.infobases.values())
        .filter_map(|infobase| infobase.standalone.as_ref())
        .filter_map(|standalone| standalone.exchange_dir())
        .find(|dir| paths_overlap(&local, &compared_path(dir)))
    {
        return Err(ConfigValidationError::LocalPathOverlapsTargetSideDir {
            local_path: shown(),
            dir: dir.display().to_string(),
        });
    }
    Ok(())
}

/// Каталог обмена автономного сервера лежит на той стороне; `workPath` — на этой.
fn validate_selected_infobase_environment(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if let Some(dir) = config
        .infobase
        .standalone
        .as_ref()
        .and_then(|standalone| standalone.exchange_dir())
    {
        if paths_overlap(&config.work_path, dir) {
            return Err(ConfigValidationError::WorkPathOverlapsTargetSideDir {
                work_path: config.work_path.display().to_string(),
                dir: dir.display().to_string(),
            });
        }
    }
    Ok(())
}

/// Проверяется только форма: разбирается ли запись как отпечаток ключа. Тот ли это
/// ключ — вопрос к серверу, и его задаёт сессия.
fn validate_host_fingerprint(
    key: &'static str,
    value: Option<&str>,
) -> Result<(), ConfigValidationError> {
    let Some(value) = value else {
        return Ok(());
    };
    crate::platform::agent::HostKeyExpectation::declared(value)
        .map(|_| ())
        .map_err(|_| ConfigValidationError::InvalidHostFingerprint {
            key,
            value: value.to_owned(),
        })
}

/// Автономный сервер: секция первична, строка рядом с ней — адрес прямого шлюза
/// (серверной формы) или пусто, файлового адреса у сервера нет. Путь к серверу объявлен
/// хотя бы один: строка прямого шлюза для Конфигуратора или SSH-шлюз для агента. Канал
/// обмена нужен SSH-шлюзу, когда строки нет: Конфигуратор по прямому шлюзу держит файлы у
/// раннера, а агенту без канала исполнять нечего.
fn validate_standalone_target_form(
    infobase: &crate::config::model::InfobaseConfig,
    standalone: &crate::config::model::StandaloneConfig,
) -> Result<(), ConfigValidationError> {
    let connection = infobase.connection.trim();
    if connection.is_empty() && standalone.gate.is_none() {
        return Err(ConfigValidationError::StandaloneDeclaresNoWay);
    }
    if !connection.is_empty() {
        let parsed = V8Connection::from_connection_string(connection);
        if parsed.file_path().is_some() || !parsed.has_supported_shape() {
            return Err(ConfigValidationError::StandaloneConnectionIsNotADirectGate);
        }
    }
    if infobase.dbms.is_some() {
        return Err(ConfigValidationError::DbmsNotAllowedForStandalone);
    }
    if infobase.cluster.is_some() {
        return Err(ConfigValidationError::ClusterNotAllowedForStandalone);
    }
    if standalone.gate.is_some() {
        standalone
            .gate_endpoint()
            .map_err(ConfigValidationError::StandaloneGateInvalid)?;
    }
    validate_host_fingerprint(
        "infobase.standalone.host-fingerprint",
        standalone.host_fingerprint.as_deref(),
    )?;
    if standalone.gate.is_some() && connection.is_empty() && standalone.exchange.is_none() {
        return Err(ConfigValidationError::StandaloneExchangeMissing);
    }
    Ok(())
}

fn validate_edt_runtime_paths(
    config: &AppConfig,
    edt_source_paths: &[(String, std::path::PathBuf)],
) -> Result<(), ConfigValidationError> {
    let canonical_work_path = crate::support::path::nearest_existing_canonical_path(
        &config.work_path,
    )
    .map_err(|error| {
        ConfigValidationError::WorkPathInvalid(format!(
            "cannot resolve '{}': {error}",
            config.work_path.display()
        ))
    })?;

    // Снимок Конфигуратора набора лежит под памятью выбранной базы или, без неё, в
    // `workPath/designer/<набор>` — оба пути называет `designer_copy_dir`. База на этапе
    // проверки может быть ещё не выбрана, а база, выбранная позже, положит снимок под своим
    // ключом, поэтому исходники не пересекаются со всем корнем памяти `workPath/infobases`.
    let overlap =
        |source_set: &str, source_path: &Path, generated_for: &str, generated_path: &Path| {
            paths_overlap(source_path, generated_path).then(|| {
                ConfigValidationError::EdtSourceSetPathOverlapsGeneratedTarget {
                    source_set: source_set.to_owned(),
                    source_path: source_path.display().to_string(),
                    generated_for: generated_for.to_owned(),
                    generated_path: generated_path.display().to_string(),
                }
            })
        };
    let memory_root = crate::domain::source_set::infobases_dir(&canonical_work_path);
    for (source_set, source_path) in edt_source_paths {
        if let Some(error) = overlap(source_set, source_path, "workPath/infobases", &memory_root) {
            return Err(error);
        }
    }
    for (generated_for, _) in edt_source_paths {
        let generated_path =
            crate::domain::source_set::designer_copy_dir(&canonical_work_path, None, generated_for);
        for (source_set, source_path) in edt_source_paths {
            if let Some(error) = overlap(source_set, source_path, generated_for, &generated_path) {
                return Err(error);
            }
        }
    }

    Ok(())
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

fn is_reserved_workdir_name(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "hash-storages" | "logs" | "temp" | "edt-workspace" | "designer"
    )
}

/// Предусловия `webinst` называются до запуска: у Apache 2.0 и 2.2 нет пути к конфигу
/// по умолчанию, `-osauth` знает только IIS, а каталог публикации утилита не создаёт.
fn validate_web_publication(config: &AppConfig) -> Result<(), ConfigValidationError> {
    let Some(web) = config.infobase.web.as_ref() else {
        return Ok(());
    };
    let Some(server) = web.server else {
        return Ok(());
    };
    let server_name = server.as_str();
    if web
        .wsdir
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .is_empty()
    {
        return Err(ConfigValidationError::WebPublicationFieldMissing {
            field: "wsdir",
            server: server_name,
        });
    }
    let Some(dir) = web.dir.as_ref() else {
        return Err(ConfigValidationError::WebPublicationFieldMissing {
            field: "dir",
            server: server_name,
        });
    };
    if !dir.is_dir() {
        return Err(ConfigValidationError::WebPublicationDirMissing(
            dir.display().to_string(),
        ));
    }
    if server.requires_conf() && web.conf.is_none() {
        return Err(ConfigValidationError::WebPublicationFieldMissing {
            field: "conf",
            server: server_name,
        });
    }
    if web.os_auth && server != crate::config::model::WebServerKind::Iis {
        return Err(ConfigValidationError::WebOsAuthRequiresIis {
            server: server_name,
        });
    }
    Ok(())
}

/// Переопределение провайдера принимается только там, где есть развилка, и только
/// для исполнителя, который операцию реализует. Ключ для операции с одним исполнителем —
/// ошибка, а не подтверждение очевидного.
///
/// Ключи `providers.*` названных операций против матрицы цели выбранной базы. Ключи
/// других операций команда не читает и здесь не проверяет.
pub(crate) fn validate_providers(
    config: &AppConfig,
    operations: &[Operation],
) -> Result<(), ConfigValidationError> {
    use crate::domain::capability::{
        capabilities, capability_of, has_a_choice, needs_no_target, removed_provider,
    };

    let target = config.target_kind();
    let checked = config
        .providers
        .iter()
        .filter(|(operation, _)| operations.contains(operation));
    for (operation, provider) in checked {
        let scope = if needs_no_target(*operation) {
            ProviderScope::AnyTarget
        } else {
            ProviderScope::Target(target.as_str())
        };
        if !has_a_choice(*operation, target) {
            return Err(ConfigValidationError::ProviderKeyWithoutChoice {
                operation: operation.as_str(),
                scope,
            });
        }
        if capability_of(*operation, target, *provider).is_none() {
            let implemented = capabilities(*operation, target)
                .iter()
                .map(|capability| capability.provider.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            if let Some(removed) = removed_provider(*operation, *provider) {
                return Err(ConfigValidationError::ProviderRemoved {
                    operation: operation.as_str(),
                    provider: provider.as_str(),
                    reason: removed.reason,
                    implemented,
                    way_out: removed.way_out,
                });
            }
            return Err(ConfigValidationError::ProviderDoesNotImplement {
                operation: operation.as_str(),
                provider: provider.as_str(),
                scope,
                implemented,
            });
        }
        if let Some(way) = config.missing_way(*operation, *provider) {
            return Err(ConfigValidationError::ProviderWithoutAWay {
                operation: operation.as_str(),
                provider: *provider,
                way,
            });
        }
    }
    Ok(())
}

/// Почему `tools.platform.version: sources` к проекту не применим.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourcesNotApplicable {
    /// Формат проекта EDT: у его исходников нет версии формата выпуска.
    EdtFormat,
    /// Основного набора нет: формат читать не из чего.
    NoMainSet,
}

impl std::fmt::Display for SourcesNotApplicable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::EdtFormat => {
                "and the project format is EDT: its sources carry no format version of a release"
            }
            Self::NoMainSet => "and the project declares no main Configuration set",
        })
    }
}

/// `tools.platform.version: sources` применим только к проекту Конфигуратора с основным
/// набором. Само значение разобрано при загрузке; проверка идёт во всех путях проверки
/// настроек, где команда может искать платформу
/// (`INV.PLATFORM.A-MISSING-RELEASE-OF-THE-SOURCES-FORMAT-IS-REFUSED`).
fn validate_platform_version(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if config.tools.platform.version != Some(PlatformVersionSetting::Sources) {
        return Ok(());
    }
    if config.format == SourceFormat::Edt {
        return Err(ConfigValidationError::PlatformVersionSourcesNotApplicable(
            SourcesNotApplicable::EdtFormat,
        ));
    }
    if !config
        .source_sets
        .iter()
        .any(|set| set.purpose == SourceSetPurpose::Configuration)
    {
        return Err(ConfigValidationError::PlatformVersionSourcesNotApplicable(
            SourcesNotApplicable::NoMainSet,
        ));
    }
    Ok(())
}

fn validate_mcp_admission_timeout(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if !(1..=86_400_000).contains(&config.mcp.execution.admission_timeout_ms) {
        return Err(ConfigValidationError::InvalidMcpAdmissionTimeout);
    }

    Ok(())
}

fn validate_test_config(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if !(1..=86_400).contains(&config.tests.execution_timeout_seconds) {
        return Err(ConfigValidationError::InvalidTestExecutionTimeout);
    }

    validate_timeout_block(
        &config.tests.yaxunit.timeouts,
        ConfigValidationError::InvalidYaxunitTimeout,
    )?;
    validate_timeout_block(
        &config.tests.va.timeouts,
        ConfigValidationError::InvalidVanessaTimeout,
    )?;

    let va = &config.tests.va;
    if !va.is_configured() {
        return Ok(());
    }

    validate_vanessa_launch_config(config)
}

/// Inputs consumed by both a Vanessa test and a client MCP Vanessa launch.
/// Unrelated test engines and their execution timeouts are not launch inputs.
pub(crate) fn validate_vanessa_launch_config(
    config: &AppConfig,
) -> Result<(), ConfigValidationError> {
    let va = &config.tests.va;
    let epf_path = config
        .tools
        .va
        .epf_path
        .as_ref()
        .ok_or(ConfigValidationError::MissingVanessaEpfPath)?;
    if !epf_path.exists() {
        return Err(ConfigValidationError::VanessaEpfPathInvalid(
            epf_path.display().to_string(),
        ));
    }

    let params_path = va
        .params_path
        .as_ref()
        .ok_or(ConfigValidationError::MissingVanessaParamsPath)?;
    if !params_path.exists() {
        return Err(ConfigValidationError::VanessaParamsPathInvalid(
            params_path.display().to_string(),
        ));
    }

    let profile_name = va
        .profile
        .as_deref()
        .ok_or(ConfigValidationError::MissingVanessaProfile)?;
    validate_vanessa_profile_name(profile_name)?;
    let profile = va
        .profiles
        .get(profile_name)
        .ok_or_else(|| ConfigValidationError::UnknownVanessaProfile(profile_name.to_owned()))?;
    for key in va.profiles.keys() {
        validate_vanessa_profile_name(key)?;
    }
    validate_vanessa_profile(profile_name, profile)?;

    Ok(())
}

fn validate_vanessa_profile(
    profile_name: &str,
    profile: &VanessaProfileConfig,
) -> Result<(), ConfigValidationError> {
    let feature_path = profile.feature_path.as_ref().ok_or_else(|| {
        ConfigValidationError::MissingVanessaFeaturePath {
            profile: profile_name.to_owned(),
        }
    })?;

    if !feature_path.exists() {
        return Err(ConfigValidationError::VanessaFeaturePathInvalid {
            profile: profile_name.to_owned(),
            path: feature_path.display().to_string(),
        });
    }

    Ok(())
}

fn validate_vanessa_profile_name(profile_name: &str) -> Result<(), ConfigValidationError> {
    if !is_safe_path_segment(profile_name) {
        return Err(ConfigValidationError::InvalidVanessaProfileName(
            profile_name.to_owned(),
        ));
    }

    Ok(())
}

fn validate_timeout_block(
    timeouts: &crate::domain::execution::ExecutionTimeouts,
    error_factory: fn(&'static str) -> ConfigValidationError,
) -> Result<(), ConfigValidationError> {
    for (name, value) in [
        ("startup_ms", timeouts.startup_ms),
        ("run_ms", timeouts.run_ms),
        ("total_ms", timeouts.total_ms),
    ] {
        if matches!(value, Some(0)) {
            return Err(error_factory(name));
        }
    }

    Ok(())
}

fn validate_mcp_config(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if config.mcp.http.bind_address.parse::<SocketAddr>().is_err() {
        return Err(ConfigValidationError::InvalidMcpBindAddress(
            config.mcp.http.bind_address.clone(),
        ));
    }

    if config.mcp.http.path.trim().is_empty() || !config.mcp.http.path.starts_with('/') {
        return Err(ConfigValidationError::InvalidMcpHttpPath(
            config.mcp.http.path.clone(),
        ));
    }

    if config.mcp.http.max_sessions == 0 {
        return Err(ConfigValidationError::InvalidMcpMaxSessions);
    }

    if config.mcp.http.idle_ttl_secs == 0 {
        return Err(ConfigValidationError::InvalidMcpIdleTtlSecs);
    }

    // Проверяется только форма: разбирается ли запись как хост. Годится ли этот
    // хост по существу — вопрос политики, и его задаёт сам слушатель.
    for allowed in &config.mcp.http.allowed_hosts {
        if host_of_authority(allowed).is_none() {
            return Err(ConfigValidationError::InvalidMcpAllowedHost(
                allowed.clone(),
            ));
        }
    }

    if config.mcp.execution.max_concurrent_calls == 0 {
        return Err(ConfigValidationError::InvalidMcpMaxConcurrentCalls);
    }

    if config.mcp.execution.shutdown_grace_period_secs == 0 {
        return Err(ConfigValidationError::InvalidMcpShutdownGracePeriodSecs);
    }

    validate_client_mcp_launch_config(config)
}

fn validate_client_mcp_launch_config(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if config.tools.client_mcp.port == Some(0) {
        return Err(ConfigValidationError::InvalidMcpClientPort);
    }

    if config
        .tools
        .client_mcp
        .wait_ready_timeout_ms
        .is_some_and(|timeout| !(1..=86_400_000).contains(&timeout))
    {
        return Err(ConfigValidationError::InvalidMcpClientWaitReadyTimeout);
    }

    Ok(())
}

fn validate_edt_cli_config(config: &AppConfig) -> Result<(), ConfigValidationError> {
    if config.tools.edt_cli.startup_timeout_ms == 0 {
        return Err(ConfigValidationError::InvalidEdtCliStartupTimeoutMs);
    }

    if config.tools.edt_cli.command_timeout_ms == 0 {
        return Err(ConfigValidationError::InvalidEdtCliCommandTimeoutMs);
    }

    Ok(())
}

/// Режим агента объявлен ключами, и ключи двух режимов не смешиваются: к чужому
/// процессу раннер не добавляет флагов запуска, значит и в конфиге им рядом не место.
fn validate_designer_agent_config(config: &AppConfig) -> Result<(), ConfigValidationError> {
    let agent = &config.tools.designer_agent;
    if config.infobase.standalone.is_some() {
        let mut keys = Vec::new();
        if agent.attach.is_some() {
            keys.push("attach");
        }
        keys.extend(agent.attached_keys_present());
        keys.extend(agent.managed_keys_present());
        if !keys.is_empty() {
            return Err(
                ConfigValidationError::DesignerAgentDoesNotApplyToStandalone {
                    keys: keys.join(", "),
                },
            );
        }
    }
    if agent.startup_timeout_ms == 0 {
        return Err(ConfigValidationError::InvalidDesignerAgentStartupTimeoutMs);
    }
    if agent.live_max == Some(0) {
        return Err(ConfigValidationError::InvalidDesignerAgentLiveMax);
    }
    validate_host_fingerprint(
        "tools.designer_agent.host-fingerprint",
        agent.host_fingerprint.as_deref(),
    )?;
    if agent.attach.is_some() {
        let keys = agent.managed_keys_present();
        if !keys.is_empty() {
            return Err(
                ConfigValidationError::DesignerAgentAttachConflictsWithLaunchKeys {
                    keys: keys.join(", "),
                },
            );
        }
    } else {
        let keys = agent.attached_keys_present();
        if !keys.is_empty() {
            return Err(
                ConfigValidationError::DesignerAgentAttachedKeysWithoutAttach {
                    keys: keys.join(", "),
                },
            );
        }
    }
    agent
        .mode()
        .map(|_| ())
        .map_err(ConfigValidationError::DesignerAgentAttachInvalid)
}

fn validate_client_mcp_tool_extension(config: &AppConfig) -> Result<(), ConfigValidationError> {
    let Some(extension) = config.tools.client_mcp.extension.as_ref() else {
        return Ok(());
    };

    validate_tool_extension_name(&extension.name)?;
    if config
        .source_sets
        .iter()
        .any(|source_set| source_set.name == extension.name)
    {
        return Err(ConfigValidationError::ToolExtensionNameDuplicatesSourceSet(
            extension.name.clone(),
        ));
    }
    match &extension.input {
        ToolExtensionInput::Source(source) => {
            validate_tool_extension_source(config, extension, source)
        }
        ToolExtensionInput::Artifact(artifact) => {
            if config.selected_provider(crate::domain::capability::Operation::Build)
                != crate::domain::capability::Provider::Designer
            {
                return Err(ConfigValidationError::ToolExtensionArtifactRequiresDesigner);
            }
            let has_cfe_extension = artifact
                .path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case("cfe"));
            if !has_cfe_extension || !artifact.path.is_file() {
                return Err(ConfigValidationError::ToolExtensionArtifactPathInvalid(
                    artifact.path.display().to_string(),
                ));
            }
            Ok(())
        }
    }
}

fn validate_tool_extension_name(name: &str) -> Result<(), ConfigValidationError> {
    if !is_safe_path_segment(name) {
        return Err(ConfigValidationError::InvalidToolExtensionName(
            name.to_owned(),
        ));
    }
    Ok(())
}

fn validate_tool_extension_source(
    config: &AppConfig,
    extension: &ToolExtensionConfig,
    source: &ToolExtensionSourceConfig,
) -> Result<(), ConfigValidationError> {
    if !source.path.is_dir() {
        return Err(ConfigValidationError::ToolExtensionSourcePathInvalid(
            source.path.display().to_string(),
        ));
    }

    match source.format.unwrap_or(config.format) {
        SourceFormat::Designer => {
            let marker = source.path.join("Configuration.xml");
            if !marker.is_file() {
                return Err(ConfigValidationError::ToolExtensionSourceLayoutInvalid(
                    format!(
                        "Designer extension source must contain 'Configuration.xml': {}",
                        source.path.display()
                    ),
                ));
            }
            let descriptor = std::fs::read_to_string(&marker).map_err(|error| {
                ConfigValidationError::ToolExtensionSourceLayoutInvalid(format!(
                    "failed to read '{}': {error}",
                    marker.display()
                ))
            })?;
            match source_descriptor::classify_source_descriptor(&descriptor) {
                Ok(Some(SourceDescriptorPurpose::Extension)) => Ok(()),
                Ok(other) => Err(ConfigValidationError::ToolExtensionSourceLayoutInvalid(
                    format!(
                        "Designer extension source descriptor must describe an extension, got {other:?}: {}",
                        marker.display()
                    ),
                )),
                Err(error) => Err(ConfigValidationError::ToolExtensionSourceLayoutInvalid(
                    format!("failed to parse '{}': {error:?}", marker.display()),
                )),
            }
        }
        SourceFormat::Edt => {
            validate_tool_extension_edt_runtime_path(config, extension, source)?;
            let source_set = SourceSetConfig {
                depends_on: Vec::new(),
                name: extension.name.clone(),
                purpose: SourceSetPurpose::Extension,
                path: source.path.clone(),
            };
            validate_ordinary_edt_source_set_layout(&source_set, &source.path).map_err(|error| {
                ConfigValidationError::ToolExtensionSourceLayoutInvalid(error.to_string())
            })
        }
    }
}

fn validate_tool_extension_edt_runtime_path(
    config: &AppConfig,
    extension: &ToolExtensionConfig,
    source: &ToolExtensionSourceConfig,
) -> Result<(), ConfigValidationError> {
    let source_path = std::fs::canonicalize(&source.path).unwrap_or_else(|_| source.path.clone());
    let work_path = crate::support::path::nearest_existing_canonical_path(&config.work_path)
        .map_err(|error| {
            ConfigValidationError::WorkPathInvalid(format!(
                "cannot resolve '{}': {error}",
                config.work_path.display()
            ))
        })?;
    let generated_path =
        crate::support::temp::tool_extension_export_dir(&work_path, &extension.name);
    if paths_overlap(&source_path, &generated_path) {
        return Err(ConfigValidationError::ToolExtensionSourceLayoutInvalid(
            format!(
                "EDT tool extension source overlaps generated export target: source={}, target={}",
                source_path.display(),
                generated_path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        validate, validate_launch, ConfigValidationError, ProviderScope, SourcesNotApplicable,
    };
    use crate::config::model::{
        AppConfig, PlatformToolConfig, SourceFormat, SourceSetConfig, SourceSetPurpose,
        TestsConfig, ToolExtensionArtifactConfig, ToolExtensionConfig, ToolExtensionInput,
        ToolExtensionSourceConfig, ToolsConfig, VanessaProfileConfig,
    };
    use crate::platform::locator::PlatformVersionSetting;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    fn relative_path(base: &Path, path: &Path) -> PathBuf {
        path.strip_prefix(base)
            .expect("relative path")
            .to_path_buf()
    }

    fn single_source_set_config(
        base: &Path,
        work: &Path,
        format: SourceFormat,
        providers: std::collections::BTreeMap<
            crate::domain::capability::Operation,
            crate::domain::capability::Provider,
        >,
        purpose: SourceSetPurpose,
        name: &str,
        path: &Path,
    ) -> AppConfig {
        AppConfig {
            local_path: base.join(".local"),
            base_path: base.to_path_buf(),
            work_path: work.to_path_buf(),
            format,
            providers,
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: name.to_owned(),
                purpose,
                path: relative_path(base, path),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        }
    }

    fn write_edt_project(project_dir: &Path, descriptor_xml: Option<&str>) {
        std::fs::create_dir_all(project_dir).expect("project dir");
        std::fs::write(
            project_dir.join(".project"),
            "<projectDescription><name>Project</name></projectDescription>",
        )
        .expect(".project");
        if let Some(descriptor_xml) = descriptor_xml {
            let metadata_dir = project_dir.join("metadata");
            std::fs::create_dir_all(&metadata_dir).expect("metadata dir");
            std::fs::write(metadata_dir.join("Configuration.xml"), descriptor_xml)
                .expect("descriptor xml");
        }
    }

    fn write_native_edt_project(
        project_dir: &Path,
        name: &str,
        nature: &str,
        base_project: Option<&str>,
    ) {
        std::fs::create_dir_all(project_dir.join("DT-INF")).expect("dt-inf dir");
        std::fs::create_dir_all(project_dir.join("src").join("Configuration"))
            .expect("configuration dir");
        let base_line = base_project
            .map(|value| format!("Base-Project: {value}\n"))
            .unwrap_or_default();
        std::fs::write(
            project_dir.join(".project"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>{name}</name>\n  <natures>\n    <nature>{nature}</nature>\n  </natures>\n</projectDescription>\n"
            ),
        )
        .expect(".project");
        std::fs::write(
            project_dir.join("DT-INF").join("PROJECT.PMF"),
            format!("{base_line}Manifest-Version: 1.0\nRuntime-Version: 8.3.27\n"),
        )
        .expect("pmf");
        std::fs::write(
            project_dir
                .join("src")
                .join("Configuration")
                .join("Configuration.mdo"),
            "<Configuration />",
        )
        .expect("configuration.mdo");
        std::fs::write(
            project_dir
                .join("src")
                .join("Configuration")
                .join("Module.bsl"),
            "Procedure Test()\nEndProcedure\n",
        )
        .expect("module");
    }

    fn write_native_edt_external_project(project_dir: &Path, name: &str, descriptor_xml: &str) {
        std::fs::create_dir_all(project_dir.join("DT-INF")).expect("dt-inf dir");
        std::fs::create_dir_all(project_dir.join("src")).expect("src dir");
        std::fs::write(
            project_dir.join(".project"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n  <name>{name}</name>\n  <natures>\n    <nature>{}</nature>\n  </natures>\n</projectDescription>\n",
                crate::support::edt_project::V8_EXTERNAL_OBJECTS_NATURE
            ),
        )
        .expect(".project");
        std::fs::write(
            project_dir.join("DT-INF").join("PROJECT.PMF"),
            "Base-Project: BaseProject\nManifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("pmf");
        std::fs::write(project_dir.join("src").join("root.xml"), descriptor_xml)
            .expect("descriptor");
    }

    #[test]
    fn accepts_platform_version_prefix_without_build() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: None,
                    strict: false,
                    version: PlatformVersionSetting::parse("8.3.25"),
                },
                ..ToolsConfig::default()
            },
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("expected valid version prefix");
    }

    #[test]
    fn accepts_platform_version_minor_prefix() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: None,
                    strict: false,
                    version: PlatformVersionSetting::parse("8.3"),
                },
                ..ToolsConfig::default()
            },
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("expected valid minor version prefix");
    }

    /// `tools.platform.version: sources` принят у проекта Конфигуратора с основным набором и
    /// отвергнут до команды у формата EDT и у проекта без основного набора.
    #[test]
    fn the_sources_platform_version_needs_a_designer_main_set() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: "src".into(),
            }],
            tools: ToolsConfig {
                platform: PlatformToolConfig {
                    path: None,
                    strict: false,
                    version: Some(PlatformVersionSetting::Sources),
                },
                ..ToolsConfig::default()
            },
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        validate(&config).expect("sources is accepted");

        config.format = SourceFormat::Edt;
        let error = validate_launch(&config).expect_err("EDT has no release by format");
        assert!(
            matches!(
                error,
                ConfigValidationError::PlatformVersionSourcesNotApplicable(
                    SourcesNotApplicable::EdtFormat
                )
            ),
            "{error}"
        );

        config.format = SourceFormat::Designer;
        config.source_sets[0].purpose = SourceSetPurpose::Extension;
        let error = validate_launch(&config).expect_err("no main set");
        assert!(
            matches!(
                error,
                ConfigValidationError::PlatformVersionSourcesNotApplicable(
                    SourcesNotApplicable::NoMainSet
                )
            ),
            "{error}"
        );

        config.tools.platform.version = PlatformVersionSetting::parse("8.3.27");
        validate_launch(&config).expect("a mask needs no main set");
    }

    #[test]
    fn rejects_source_set_name_with_parent_traversal() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                name: "../outside".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected invalid source-set name");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidSourceSetName(name) if name == "../outside"
        ));
    }

    #[test]
    fn rejects_source_set_name_with_path_separator() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                name: "bad/name".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected invalid source-set name");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidSourceSetName(name) if name == "bad/name"
        ));
    }

    #[test]
    fn accepts_safe_source_set_name() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                name: "main-config_01".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("safe source-set name should pass");
    }

    #[test]
    fn rejects_zero_test_execution_timeout() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        config.tests.execution_timeout_seconds = 0;

        let err = validate(&config).expect_err("expected invalid timeout");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidTestExecutionTimeout
        ));
    }

    #[test]
    fn rejects_zero_mcp_admission_timeout() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        config.mcp.execution.admission_timeout_ms = 0;

        let err = validate(&config).expect_err("expected invalid execution timeout");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidMcpAdmissionTimeout
        ));
    }

    #[test]
    fn designer_external_source_set_accepts_matching_top_level_xml_descriptors() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("external");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::write(
            source_dir.join("Alpha.xml"),
            "<ExternalDataProcessor><Properties><Name>Alpha</Name></Properties></ExternalDataProcessor>",
        )
        .expect("descriptor");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Designer,
            Default::default(),
            SourceSetPurpose::ExternalDataProcessors,
            "external",
            &source_dir,
        );

        validate(&config).expect("expected valid external-only designer config");
    }

    #[test]
    fn designer_external_source_set_rejects_mismatched_top_level_xml_descriptors() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("external");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::write(
            source_dir.join("Alpha.xml"),
            "<ExternalReport><Properties><Name>Alpha</Name></Properties></ExternalReport>",
        )
        .expect("descriptor");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Designer,
            Default::default(),
            SourceSetPurpose::ExternalDataProcessors,
            "external",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected invalid designer external layout");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "external" && details.contains("EXTERNAL_REPORTS")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn designer_external_source_set_ignores_symlinked_top_level_descriptors() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("external");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::write(
            source_dir.join("Alpha.xml"),
            "<ExternalDataProcessor><Properties><Name>Alpha</Name></Properties></ExternalDataProcessor>",
        )
        .expect("descriptor");

        let outside_dir = base.path().join("outside");
        std::fs::create_dir_all(&outside_dir).expect("outside dir");
        let outside_descriptor = outside_dir.join("Beta.xml");
        std::fs::write(
            &outside_descriptor,
            "<ExternalReport><Properties><Name>Beta</Name></Properties></ExternalReport>",
        )
        .expect("outside descriptor");
        std::os::unix::fs::symlink(&outside_descriptor, source_dir.join("Beta.xml"))
            .expect("symlink");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Designer,
            Default::default(),
            SourceSetPurpose::ExternalDataProcessors,
            "external",
            &source_dir,
        );

        validate(&config).expect("symlinked top-level descriptors should be ignored");
    }

    #[test]
    fn edt_format_rejects_non_external_source_set_without_project_marker() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected missing EDT marker");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "main" && details.contains(".project")
        ));
    }

    fn extension(name: &str, path: &str) -> SourceSetConfig {
        SourceSetConfig {
            depends_on: Vec::new(),
            name: name.to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: path.into(),
        }
    }

    /// Объявляемый набор проверяется тем же валидатором, что объявленный, а каталога у него
    /// может ещё не быть: EDT-проект с ним валиден, пока имя и путь ничему не мешают.
    #[test]
    fn a_declared_set_without_its_directory_yet_passes_the_project_checks() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );
        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        super::validate_with_declared_source_sets(&config, &[extension("Sales", "src/ext/Sales")])
            .expect("a set to be pulled needs no directory yet");
        assert!(!base.path().join("src/ext/Sales").exists());
    }

    /// Объявление, которое сломало бы следующий запуск, видно до выгрузки: имя, занятое
    /// расширением-инструментом, имя, которое EDT держит за собой, и каталог другого
    /// набора, записанный иначе, но тот же — пусть его ещё и нет на диске.
    #[test]
    fn a_declared_set_that_would_break_the_project_is_refused() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );
        let mut config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );
        let reserved = super::validate_with_declared_source_sets(
            &config,
            &[extension("Logs", "src/ext/Logs")],
        )
        .expect_err("reserved EDT name");
        assert!(
            matches!(reserved, ConfigValidationError::ReservedSourceSetName(ref name) if name == "Logs"),
            "{reserved}"
        );

        config.format = SourceFormat::Designer;
        config
            .source_sets
            .push(extension("Sales", "./src/../src/ext/Sales"));
        let same_directory = super::validate_with_declared_source_sets(
            &config,
            &[extension("Other", "src/ext/Sales")],
        )
        .expect_err("one directory under two spellings");
        assert!(
            matches!(
                same_directory,
                ConfigValidationError::DuplicateSourceSetPath(_)
            ),
            "{same_directory}"
        );

        config.source_sets.pop();
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig {
                path: base.path().join("client-mcp.cfe"),
            }),
        });
        let tool = super::validate_with_declared_source_sets(
            &config,
            &[extension("client_mcp", "src/ext/client_mcp")],
        )
        .expect_err("the tool extension name");
        assert!(
            matches!(
                tool,
                ConfigValidationError::ToolExtensionNameDuplicatesSourceSet(_)
            ),
            "{tool}"
        );
    }

    #[test]
    fn edt_format_accepts_native_configuration_project_layout() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        validate(&config).expect("native EDT configuration project should be valid");
    }

    #[test]
    fn edt_format_rejects_native_configuration_project_without_manifest() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );
        std::fs::remove_file(source_dir.join("DT-INF").join("PROJECT.PMF")).expect("remove pmf");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected missing PMF validation error");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "main" && details.contains("PROJECT.PMF")
        ));
    }

    #[test]
    fn edt_format_rejects_native_extension_project_when_purpose_mismatches_nature() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "ExtensionProject",
            crate::support::edt_project::V8_EXTENSION_NATURE,
            Some("BaseProject"),
        );

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected mismatched nature validation error");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "main" && details.contains("EXTENSION")
        ));
    }

    #[test]
    fn edt_format_accepts_native_extension_project_without_base_project() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let config_dir = base.path().join("edt-main");
        let extension_dir = base.path().join("edt-ext");
        write_native_edt_project(
            &config_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );
        write_native_edt_project(
            &extension_dir,
            "ExtensionProject",
            crate::support::edt_project::V8_EXTENSION_NATURE,
            None,
        );

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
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
                    path: config_dir
                        .strip_prefix(base.path())
                        .expect("relative")
                        .to_path_buf(),
                },
                SourceSetConfig {
                    depends_on: Vec::new(),
                    name: "ext".to_owned(),
                    purpose: SourceSetPurpose::Extension,
                    path: extension_dir
                        .strip_prefix(base.path())
                        .expect("relative")
                        .to_path_buf(),
                },
            ],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("missing Base-Project should not invalidate EDT extension");
    }

    #[test]
    fn edt_format_rejects_non_external_source_set_without_supported_nature() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_edt_project(&source_dir, Some("<Configuration />"));

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected invalid EDT project layout");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "main" && details.contains("V8ConfigurationNature")
        ));
    }

    #[test]
    fn edt_format_ignores_malformed_non_descriptor_xml_for_ordinary_project_validation() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );
        std::fs::create_dir_all(source_dir.join("misc")).expect("misc dir");
        std::fs::write(source_dir.join("misc").join("broken.xml"), "<broken").expect("broken xml");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        validate(&config).expect("malformed non-descriptor XML should be ignored");
    }

    #[cfg(unix)]
    #[test]
    fn edt_format_ignores_symlinked_dirs_outside_project_root() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );

        let outside_dir = base.path().join("outside");
        std::fs::create_dir_all(outside_dir.join("foreign")).expect("outside dir");
        std::fs::write(
            outside_dir.join("foreign").join("Configuration.xml"),
            "<Configuration><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>",
        )
        .expect("outside descriptor");
        std::os::unix::fs::symlink(&outside_dir, source_dir.join("leak")).expect("symlink");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );

        validate(&config).expect("symlinked directories outside project root should be ignored");
    }

    #[test]
    fn edt_external_source_set_rejects_child_project_with_mismatched_kind() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("external");
        let child_project = source_dir.join("report-project");
        write_native_edt_external_project(
            &child_project,
            "ReportProject",
            "<ExternalReport><Properties><Name>Alpha</Name></Properties></ExternalReport>",
        );

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::ExternalDataProcessors,
            "external",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected invalid EDT external layout");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "external" && details.contains("EXTERNAL_REPORTS")
        ));
    }

    #[test]
    fn edt_external_source_set_rejects_child_project_without_base_project() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("external");
        let child_project = source_dir.join("processor-project");
        write_native_edt_external_project(
            &child_project,
            "ProcessorProject",
            "<ExternalDataProcessor><Properties><Name>Alpha</Name></Properties></ExternalDataProcessor>",
        );
        std::fs::write(
            child_project.join("DT-INF").join("PROJECT.PMF"),
            "Manifest-Version: 1.0\nRuntime-Version: 8.3.27\n",
        )
        .expect("rewrite pmf");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::ExternalDataProcessors,
            "external",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected missing Base-Project validation error");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "external" && details.contains("must contain descriptors")
        ));
    }

    #[test]
    fn edt_external_source_set_rejects_child_project_without_canonical_root_descriptor() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("external");
        let child_project = source_dir.join("processor-project");
        write_native_edt_external_project(
            &child_project,
            "ProcessorProject",
            "<ExternalDataProcessor><Properties><Name>Alpha</Name></Properties></ExternalDataProcessor>",
        );
        std::fs::create_dir_all(child_project.join("src").join("nested")).expect("nested dir");
        std::fs::rename(
            child_project.join("src").join("root.xml"),
            child_project.join("src").join("nested").join("alpha.xml"),
        )
        .expect("move root descriptor");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::ExternalDataProcessors,
            "external",
            &source_dir,
        );

        let err = validate(&config).expect_err("expected missing canonical root descriptor");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetLayoutInvalid { name, details }
                if name == "external" && details.contains("must contain descriptors")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn edt_external_source_set_ignores_symlinked_child_projects() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("external");
        let valid_child = source_dir.join("processor-project");
        write_native_edt_external_project(
            &valid_child,
            "ProcessorProject",
            "<ExternalDataProcessor><Properties><Name>Alpha</Name></Properties></ExternalDataProcessor>",
        );

        let outside_project = base.path().join("outside-report");
        write_native_edt_external_project(
            &outside_project,
            "OutsideReport",
            "<ExternalReport><Properties><Name>Beta</Name></Properties></ExternalReport>",
        );
        std::os::unix::fs::symlink(&outside_project, source_dir.join("leak")).expect("symlink");

        let config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::ExternalDataProcessors,
            "external",
            &source_dir,
        );

        validate(&config).expect("symlinked child projects should be ignored");
    }

    #[test]
    fn allows_edt_with_ibcmd_builder_for_file_connection() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
            providers: crate::domain::capability::ibcmd_for_every_choice(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("EDT+IBCMD with file connection should be valid");
    }

    #[test]
    fn designer_format_allows_missing_source_set_path() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let missing = base.path().join("missing-src");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: missing
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("designer config should allow missing dump target path");
    }

    #[test]
    fn ibcmd_allows_raw_f_connection() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Designer,
            providers: crate::domain::capability::ibcmd_for_every_choice(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("/F /tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("raw /F connection should be accepted for IBCMD");
    }

    #[test]
    fn edt_format_rejects_missing_source_set_path() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let missing = base.path().join("missing-project");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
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
                path: missing
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected missing edt source-set path");

        assert!(matches!(
            err,
            ConfigValidationError::SourceSetPathInvalid { name, .. } if name == "main"
        ));
    }

    #[test]
    fn rejects_edt_without_source_sets() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected missing edt source sets");
        assert!(matches!(err, ConfigValidationError::EdtNoProjects));
    }

    #[test]
    fn rejects_edt_source_set_path_overlapping_generated_work_target() {
        // Снимок Конфигуратора набора EDT лежит под памятью базы: исходники внутри
        // `workPath/infobases/<база>/designer/<набор>` пересекаются с ним.
        let shared = tempdir().expect("shared");
        let source_dir = shared.path().join("infobases/main/designer/main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );

        let config = AppConfig {
            local_path: shared.path().join(".local"),
            base_path: shared.path().to_path_buf(),
            work_path: shared.path().to_path_buf(),
            format: SourceFormat::Edt,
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
                path: std::path::PathBuf::from("infobases/main/designer/main"),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected EDT overlap validation error");
        assert!(
            matches!(
                err,
                ConfigValidationError::EdtSourceSetPathOverlapsGeneratedTarget {
                    ref source_set,
                    ref generated_for,
                    ref generated_path,
                    ..
                } if source_set == "main"
                    && generated_for == "workPath/infobases"
                    && std::path::Path::new(generated_path).ends_with("infobases")
            ),
            "{err:?}"
        );
    }

    #[test]
    fn rejects_reserved_source_set_name() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "hash-storages".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected reserved source-set name");
        assert!(matches!(
            err,
            ConfigValidationError::ReservedSourceSetName(name) if name == "hash-storages"
        ));
    }

    /// `infobase.dbms` — доступ к СУБД, а не к базе: серверное подключение без неё
    /// проходит валидацию. Секцию спрашивает тот, кто идёт в СУБД сам: создание серверной
    /// базы и `ibcmd`.
    #[test]
    fn a_server_connection_without_dbms_is_valid_for_every_provider() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("edt-main");
        write_native_edt_project(
            &source_dir,
            "BaseProject",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
            providers: crate::domain::capability::ibcmd_for_every_choice_on(
                crate::domain::capability::TargetKind::Cluster,
            ),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig {
                managed_memory: None,
                connection_projected: false,
                connection: "Srvr=localhost;Ref=ib".to_owned(),
                user: None,
                password: None,
                dbms: None,
                web: None,
                debug: None,
                standalone: None,
                cluster: None,
            },
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        validate(&config).expect("a server connection needs no DBMS contract to be valid");
    }

    /// Ключ переопределения принимается только там, где есть развилка, и только для
    /// исполнителя, который операцию реализует.
    #[test]
    fn provider_overrides_are_checked_against_the_matrix() {
        use crate::domain::capability::{Operation, Provider};

        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        std::fs::create_dir_all(base.path().join("src")).expect("src");
        std::fs::write(
            base.path().join("src/Configuration.xml"),
            "<MetaDataObject/>",
        )
        .expect("marker");
        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: PathBuf::from("src"),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        config.providers = [(Operation::Build, Provider::Ibcmd)].into();
        validate(&config).expect("build has a choice and ibcmd implements it");

        config.providers = [(Operation::Load, Provider::Designer)].into();
        let error = validate(&config).expect_err("load has one executor");
        assert!(matches!(
            error,
            ConfigValidationError::ProviderKeyWithoutChoice {
                operation: "upload",
                ..
            }
        ));

        config.providers = [(Operation::Build, Provider::Webinst)].into();
        let error = validate(&config).expect_err("webinst does not build");
        assert!(matches!(
            error,
            ConfigValidationError::ProviderDoesNotImplement {
                provider: "webinst",
                ..
            }
        ));
    }

    /// `providers.make` принимает только исполнителей сборки во временной базе: снятый агент
    /// отказывает с выходом `download`, `ibcmd-rs` до замера #413 — как исполнитель без строки,
    /// и ни тот ни другой отказ не говорит о виде базы — `make` её не выбирает. Отказывает и
    /// сборка без базы проекта: `make` проверяет только свой ключ.
    #[test]
    fn make_accepts_only_the_executors_of_its_throwaway_base() {
        use crate::domain::capability::{Operation, Provider};

        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        std::fs::create_dir_all(base.path().join("src")).expect("src");
        std::fs::write(
            base.path().join("src/Configuration.xml"),
            "<MetaDataObject/>",
        )
        .expect("marker");
        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            // `make` базу не выбирает: загрузчик кладёт пустую секцию.
            infobase: serde_yaml::from_str("{}").expect("empty infobase"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: PathBuf::from("src"),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        super::validate_without_infobase(&config, Operation::Make, true)
            .expect("make needs no infobase");
        for provider in [Provider::Ibcmd, Provider::Designer] {
            config.providers = [(Operation::Make, provider)].into();
            super::validate_without_infobase(&config, Operation::Make, true)
                .expect("a make executor");
        }

        config.providers = [(Operation::Make, Provider::Agent)].into();
        let error = super::validate_without_infobase(&config, Operation::Make, true)
            .expect_err("the agent is removed");
        assert!(
            matches!(
                error,
                ConfigValidationError::ProviderRemoved {
                    operation: "make",
                    provider: "agent",
                    ..
                }
            ),
            "{error}"
        );
        assert_eq!(
            error.next(),
            Some(crate::domain::next_step::NextStep::command("download"))
        );

        config.providers = [(Operation::Make, Provider::IbcmdRs)].into();
        let error = super::validate_without_infobase(&config, Operation::Make, true)
            .expect_err("ibcmd-rs is not measured");
        assert!(
            matches!(
                error,
                ConfigValidationError::ProviderDoesNotImplement {
                    provider: "ibcmd-rs",
                    ..
                }
            ),
            "{error}"
        );
        assert!(!error.to_string().contains("infobase"), "{error}");
        assert_eq!(error.next(), None);
    }

    /// У `convert` строка из одного `ibcmd`, пока `ibcmd-rs` не замерен (#413): ключ
    /// `providers.convert` выбирать не из чего, и отказ о виде базы не говорит — `convert` её
    /// не выбирает. Ключ другой операции `convert` не читает.
    #[test]
    fn convert_has_no_executor_choice_until_ibcmd_rs_is_measured() {
        use crate::domain::capability::{Operation, Provider};

        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        std::fs::create_dir_all(base.path().join("src")).expect("src");
        std::fs::write(
            base.path().join("src/Configuration.xml"),
            "<MetaDataObject/>",
        )
        .expect("marker");
        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: serde_yaml::from_str("{}").expect("empty infobase"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: PathBuf::from("src"),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        config.providers = [(Operation::Make, Provider::Designer)].into();
        super::validate_without_infobase(&config, Operation::Convert, true)
            .expect("convert reads only its own key");

        for provider in [Provider::Ibcmd, Provider::IbcmdRs] {
            config.providers = [(Operation::Convert, provider)].into();
            let error = super::validate_without_infobase(&config, Operation::Convert, true)
                .expect_err("convert has one executor");
            assert!(
                matches!(
                    error,
                    ConfigValidationError::ProviderKeyWithoutChoice {
                        operation: "convert",
                        scope: ProviderScope::AnyTarget,
                    }
                ),
                "{error}"
            );
            assert!(!error.to_string().contains("infobase"), "{error}");
        }
    }

    fn infobase(yaml: &str) -> crate::config::model::InfobaseConfig {
        serde_yaml::from_str(yaml).expect("infobase section")
    }

    /// Всякая цель, которую принимает проверка формы, помнится: адрес памяти у неё есть.
    /// Страж против «нераспознанного адреса»: форма, которую проверка пропустила бы без
    /// адреса памяти, оставила бы базу без памяти навсегда, и отказ `untracked_base` повторялся бы.
    #[test]
    fn every_accepted_target_has_a_memory_address() {
        let base = std::path::Path::new("/srv/project");
        let mut accepted = 0;
        for yaml in [
            "connection: 'File=/srv/ib'",
            "connection: 'File=ib'",
            "connection: 'File=\"C:\\bases\\ib\"'",
            "connection: '/F /srv/ib'",
            "connection: 'Srvr=srv:1541;Ref=demo'",
            "connection: 'Srvr=\"srv\";Ref=\"demo\"'",
            "connection: '/S srv\\demo'",
            "connection: '/S srv'",
            "connection: 'Srvr=srv'",
            "connection: 'Ref=demo'",
            "connection: 'ws=http://srv/demo'",
            "connection: 'Usr=admin'",
            "connection: ''",
            "standalone:\n  gate: srv:1543\n  exchange: sftp\n",
            "standalone:\n  gate: 'srv'\n  exchange: sftp\n",
            "connection: 'Srvr=srv;Ref=demo'\nstandalone:\n  gate: srv:1543\n  exchange: sftp\n",
            "connection: 'Srvr=srv:1541;Ref=demo'\nstandalone: {}\n",
            "connection: '/S srv:1541\\demo'\nstandalone: {}\n",
            "standalone: {}\n",
        ] {
            let section = infobase(yaml);
            if super::validate_infobase_form(&section).is_ok() {
                accepted += 1;
                assert!(
                    section.memory_address(base).is_some(),
                    "an accepted target has no memory address: {yaml}"
                );
            }
        }
        assert!(accepted >= 6, "the sample lost its accepted targets");
    }

    /// Секция `cluster` держит то, что есть только у кластера: у файловой базы и у
    /// автономного сервера она отклоняется
    /// (`INV.CONFIG.A-CLUSTER-SECTION-IS-REJECTED-OUTSIDE-A-CLUSTER-BASE`).
    #[test]
    fn the_cluster_section_is_rejected_for_a_file_base_and_a_standalone_server() {
        let file = infobase("connection: 'File=/srv/ib'\ncluster:\n  ras: srv:1545\n");
        assert!(matches!(
            super::validate_infobase_form(&file),
            Err(ConfigValidationError::ClusterNotAllowedForFileConnection)
        ));

        let standalone = infobase(
            "standalone:\n  gate: srv:1543\n  exchange: sftp\ncluster:\n  user: cluster-admin\n",
        );
        assert!(matches!(
            super::validate_infobase_form(&standalone),
            Err(ConfigValidationError::ClusterNotAllowedForStandalone)
        ));

        let cluster = infobase(
            "connection: 'Srvr=srv:1541;Ref=demo'\ncluster:\n  ras: srv:1545\n  user: cluster-admin\n  password: cluster-secret\n  agent:\n    address: srv:1540\n    user: agent-admin\n    password: agent-secret\n",
        );
        super::validate_infobase_form(&cluster)
            .expect("a cluster base carries its cluster section");
    }

    /// Адреса секции — `host[:port]`, как их примут `rac` и `ras`: хост — имя или IPv4,
    /// порт не обязателен и не равен нулю, пробелы по краям — не адрес; отказ называет ключ.
    #[test]
    fn a_cluster_address_is_a_host_with_an_optional_port() {
        for address in ["srv", "srv:1545", "10.0.0.5:1540"] {
            let section = infobase(&format!(
                "connection: 'Srvr=srv:1541;Ref=demo'\ncluster:\n  ras: '{address}'\n  agent:\n    address: '{address}'\n"
            ));
            assert!(super::validate_infobase_form(&section).is_ok(), "{address}");
        }
        // `tcp://srv:1545` и `srv::1545` — опечатки, а не IPv6: отказ о форме, не о протоколе.
        for address in [
            "",
            ":1545",
            "srv:0",
            "srv:x",
            " srv:1545",
            "srv:1545 ",
            "tcp://srv:1545",
            "srv::1545",
        ] {
            let section = infobase(&format!(
                "connection: 'Srvr=srv:1541;Ref=demo'\ncluster:\n  ras: '{address}'\n"
            ));
            let error = super::validate_infobase_form(&section).expect_err(address);
            assert!(
                matches!(
                    &error,
                    ConfigValidationError::ClusterAddressInvalid {
                        key: "infobase.cluster.ras",
                        ..
                    }
                ),
                "{address}: {error}"
            );

            let section = infobase(&format!(
                "connection: 'Srvr=srv:1541;Ref=demo'\ncluster:\n  agent:\n    address: '{address}'\n"
            ));
            let error = super::validate_infobase_form(&section).expect_err(address);
            assert!(
                matches!(
                    &error,
                    ConfigValidationError::ClusterAddressInvalid {
                        key: "infobase.cluster.agent.address",
                        ..
                    }
                ),
                "{address}: {error}"
            );
        }
    }

    /// IPv6 — в скобках или без — `rac` не разбирает, а `ras` не слушает: отказ называет
    /// ключ и причину (`INV.CONFIG.A-CLUSTER-ADDRESS-IS-A-NAME-OR-IPV4`).
    #[test]
    fn an_ipv6_cluster_address_is_refused_naming_the_key_and_the_reason() {
        for address in [
            "[::1]:1545",
            "[::1]",
            "::1",
            "fe80::1",
            "[0:0:0:0:0:0:0:1]:1545",
            "[::ffff:10.0.0.5]:1545",
        ] {
            for (key, cluster) in [
                ("infobase.cluster.ras", format!("  ras: '{address}'\n")),
                (
                    "infobase.cluster.agent.address",
                    format!("  ras: srv:1545\n  agent:\n    address: '{address}'\n"),
                ),
            ] {
                let section = infobase(&format!(
                    "connection: 'Srvr=srv:1541;Ref=demo'\ncluster:\n{cluster}"
                ));
                let error = super::validate_infobase_form(&section).expect_err(address);
                assert!(
                    matches!(
                        &error,
                        ConfigValidationError::ClusterAddressIsIpv6 { key: named, .. }
                            if *named == key
                    ),
                    "{key} = {address}: {error}"
                );
                let message = error.to_string();
                assert!(message.contains(key), "{message}");
                assert!(
                    message.contains("rac and ras accept only a name or IPv4"),
                    "{message}"
                );
            }
        }
    }

    /// Автономной цели достаточно любого из двух путей: строки прямого шлюза или
    /// SSH-шлюза. Канал обмена обязателен только SSH-шлюзу без строки: Конфигуратору по
    /// прямому шлюзу он не нужен. Секция без обоих путей — отказ, называющий оба ключа.
    #[test]
    fn a_standalone_target_takes_either_way_and_refuses_neither() {
        for yaml in [
            "connection: 'Srvr=srv:1541;Ref=demo'\nstandalone: {}\n",
            "standalone:\n  gate: srv:1543\n  exchange: sftp\n",
            "connection: 'Srvr=srv:1541;Ref=demo'\nstandalone:\n  gate: srv:1543\n",
            "connection: 'Srvr=srv:1541;Ref=demo'\nstandalone:\n  gate: srv:1543\n  exchange: sftp\n",
        ] {
            assert!(
                super::validate_infobase_form(&infobase(yaml)).is_ok(),
                "{yaml}"
            );
        }
        for yaml in [
            "standalone: {}\n",
            "connection: ''\nstandalone:\n  exchange: sftp\n",
        ] {
            let error = super::validate_infobase_form(&infobase(yaml)).expect_err(yaml);
            assert!(
                matches!(error, ConfigValidationError::StandaloneDeclaresNoWay),
                "{yaml}: {error}"
            );
            let message = error.to_string();
            assert!(
                message.contains("infobase.connection")
                    && message.contains("infobase.standalone.gate"),
                "{message}"
            );
        }
        assert!(matches!(
            super::validate_infobase_form(&infobase("standalone:\n  gate: srv:1543\n")),
            Err(ConfigValidationError::StandaloneExchangeMissing)
        ));
    }

    /// Три вопроса по порядку: секция первична, строка рядом с ней — серверный адрес.
    #[test]
    fn a_direct_gate_address_next_to_the_standalone_section_passes_the_form_check() {
        for connection in [
            "Srvr=srv:1541;Ref=demo",
            "Srvr=\"srv\";Ref=\"demo\";",
            "/S srv\\demo",
            "",
        ] {
            let section = infobase(&format!(
                "connection: '{connection}'\nstandalone:\n  gate: srv:1543\n  exchange: sftp\n"
            ));
            assert!(
                super::validate_infobase_form(&section).is_ok(),
                "{connection}"
            );
        }
    }

    #[test]
    fn a_file_or_shapeless_address_next_to_the_standalone_section_is_refused_by_the_form_check() {
        for connection in [
            "File=/srv/ib",
            "File = /srv/ib",
            "not a connection",
            "/S srv",
        ] {
            let section = infobase(&format!(
                "connection: '{connection}'\nstandalone:\n  gate: srv:1543\n  exchange: sftp\n"
            ));
            assert!(
                matches!(
                    super::validate_infobase_form(&section),
                    Err(ConfigValidationError::StandaloneConnectionIsNotADirectGate)
                ),
                "{connection}"
            );
        }
    }

    #[test]
    fn a_web_address_is_refused_as_an_administrative_channel_for_every_target_kind() {
        for yaml in [
            "connection: 'ws=http://srv/demo'\n",
            "connection: 'ws=http://srv/demo'\nstandalone:\n  gate: srv:1543\n  exchange: sftp\n",
        ] {
            assert!(matches!(
                super::validate_infobase_form(&infobase(yaml)),
                Err(ConfigValidationError::WebConnectionIsNotAnAdministrativeChannel)
            ));
        }
    }

    /// Управляющий символ в строке соединения — отказ до запуска платформы, и у файловой, и у
    /// серверной формы, и на краю строки, который разбор отрезал бы; отказ называет ключ и
    /// код символа, но не значение (#638).
    #[test]
    fn a_connection_with_a_control_character_is_refused_without_its_value() {
        for (connection, code) in [
            ("File=/srv/secret-ib\nUsr=admin", 0x0A),
            ("File=/srv/secret-ib\0", 0x00),
            ("File=/srv/secret-ib\r", 0x0D),
            ("Srvr=srv;Ref=secret-ib\u{1b}", 0x1B),
        ] {
            let section = crate::config::model::InfobaseConfig::file(connection.to_owned());
            let error = super::validate_infobase_form(&section).expect_err(connection);
            assert!(
                matches!(
                    error,
                    ConfigValidationError::ConnectionHasControlCharacter { code: found } if found == code
                ),
                "{connection:?}: {error}"
            );
            let message = error.to_string();
            assert!(message.contains("infobase.connection"), "{message}");
            assert!(message.contains(&format!("U+{code:04X}")), "{message}");
            assert!(!message.contains("secret-ib"), "{message}");
        }
        assert!(crate::platform::connection::control_character("File=/srv/ib").is_none());
    }

    /// Третий ответ — кластер — получает только строка серверной формы; канонические
    /// формы платформы (завершающая `;`, кавычки) проходят.
    #[test]
    fn the_cluster_answer_needs_a_server_shaped_connection() {
        for connection in [
            "Srvr=srv;Ref=demo;",
            "Srvr=\"srv:1541\";Ref=\"demo\";",
            "/S srv\\demo",
        ] {
            assert!(
                super::validate_infobase_form(&infobase(&format!("connection: '{connection}'\n")))
                    .is_ok(),
                "{connection}"
            );
        }
        for connection in ["not a connection", "Srvr=srv", "Srvr=srv;Ref=", "/S srv"] {
            assert!(
                matches!(
                    super::validate_infobase_form(&infobase(&format!(
                        "connection: '{connection}'\n"
                    ))),
                    Err(ConfigValidationError::ConnectionShapeUnsupported)
                ),
                "{connection}"
            );
        }
    }

    fn managed_infobase(
        yaml_dbms: crate::config::model::InfobaseDbmsConfig,
    ) -> crate::config::model::InfobaseConfig {
        let mut infobase = crate::config::model::InfobaseConfig::file(String::new());
        infobase.cluster = Some(crate::config::model::InfobaseClusterConfig {
            managed: Some(crate::config::model::ManagedServerConfig::default()),
            ..Default::default()
        });
        infobase.dbms = Some(yaml_dbms);
        infobase
    }

    fn managed_dbms() -> crate::config::model::InfobaseDbmsConfig {
        crate::config::model::InfobaseDbmsConfig {
            managed: Some(crate::config::model::ManagedDbmsConfig::default()),
            ..Default::default()
        }
    }

    #[test]
    fn a_managed_dbms_refuses_every_access_field_by_its_name() {
        for (field, dbms) in [
            (
                "kind",
                crate::config::model::InfobaseDbmsConfig {
                    kind: Some("PostgreSQL".into()),
                    ..managed_dbms()
                },
            ),
            (
                "server",
                crate::config::model::InfobaseDbmsConfig {
                    server: Some("h".into()),
                    ..managed_dbms()
                },
            ),
            (
                "user",
                crate::config::model::InfobaseDbmsConfig {
                    user: Some("u".into()),
                    ..managed_dbms()
                },
            ),
            (
                "password",
                crate::config::model::InfobaseDbmsConfig {
                    password: Some("p".into()),
                    ..managed_dbms()
                },
            ),
        ] {
            let error = super::validate_managed_declarations(&managed_infobase(dbms)).unwrap_err();
            assert!(
                matches!(error, ConfigValidationError::ManagedDbmsWithAccessField { field: f } if f == field),
                "{error}"
            );
        }
    }

    #[test]
    fn a_managed_dbms_needs_a_managed_server_beside_it() {
        let mut infobase = crate::config::model::InfobaseConfig::file(String::new());
        infobase.connection = "Srvr=srv;Ref=demo".to_owned();
        infobase.dbms = Some(managed_dbms());
        assert!(matches!(
            super::validate_managed_declarations(&infobase),
            Err(ConfigValidationError::ManagedDbmsNeedsManagedServer)
        ));
        assert!(super::validate_managed_declarations(&managed_infobase(managed_dbms())).is_ok());
    }

    #[test]
    fn a_managed_cluster_declares_no_connection() {
        let mut infobase = managed_infobase(managed_dbms());
        infobase.connection = "Srvr=srv;Ref=demo".to_owned();
        assert!(matches!(
            super::validate_managed_declarations(&infobase),
            Err(ConfigValidationError::ManagedClusterWithConnection)
        ));
    }

    #[test]
    fn a_projected_connection_of_the_managed_cluster_is_not_a_declared_one() {
        let mut infobase = managed_infobase(managed_dbms());
        infobase.connection = "Srvr=127.0.0.1:24001;Ref=demo".to_owned();
        infobase.connection_projected = true;
        assert!(super::validate_managed_declarations(&infobase).is_ok());
    }

    #[test]
    fn a_managed_standalone_names_exactly_one_storage() {
        let standalone = |db_path: Option<&str>, dbms| {
            let mut infobase = crate::config::model::InfobaseConfig::file(String::new());
            infobase.standalone = Some(crate::config::model::StandaloneConfig {
                managed: Some(crate::config::model::ManagedServerConfig {
                    name: Some("demo".to_owned()),
                    db_path: db_path.map(std::path::PathBuf::from),
                }),
                gate: None,
                host_fingerprint: None,
                exchange: None,
            });
            infobase.dbms = dbms;
            super::validate_managed_declarations(&infobase)
        };
        assert!(standalone(Some("ib"), None).is_ok());
        assert!(standalone(None, Some(managed_dbms())).is_ok());
        for refused in [
            standalone(None, None),
            standalone(Some("ib"), Some(managed_dbms())),
        ] {
            assert!(matches!(
                refused,
                Err(ConfigValidationError::ManagedStandaloneStorage)
            ));
        }
    }

    #[test]
    fn a_managed_server_is_a_valid_neighbour_of_the_selected_base() {
        assert!(super::validate_infobase_form(&managed_infobase(managed_dbms())).is_ok());
    }

    #[test]
    fn file_connection_rejects_dbms_contract() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Designer,
            providers: crate::domain::capability::ibcmd_for_every_choice(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::server(
                "File=/tmp/ib",
                crate::config::model::InfobaseDbmsConfig::new("PostgreSQL", "localhost", "ib"),
            ),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("file connection must reject dbms contract");
        assert!(matches!(
            err,
            ConfigValidationError::DbmsNotAllowedForFileConnection
        ));
    }

    #[test]
    fn rejects_reserved_source_set_name_case_insensitively_for_edt() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: None,
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "Logs".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected reserved source-set name");
        assert!(matches!(
            err,
            ConfigValidationError::ReservedSourceSetName(name) if name == "Logs"
        ));
    }

    #[test]
    fn edt_ibcmd_still_validates_source_set_paths() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");

        let config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
            format: SourceFormat::Edt,
            providers: crate::domain::capability::ibcmd_for_every_choice(),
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
                path: std::path::PathBuf::from("missing-path"),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        let err = validate(&config).expect_err("expected source-set path error");
        assert!(matches!(
            err,
            ConfigValidationError::SourceSetPathInvalid { .. }
        ));
    }

    #[test]
    fn rejects_invalid_mcp_bind_address() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        config.mcp.http.bind_address = "localhost".to_owned();

        let err = validate(&config).expect_err("expected invalid MCP bind address");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidMcpBindAddress(value) if value == "localhost"
        ));
    }

    #[test]
    fn rejects_an_allowed_host_that_is_not_a_host() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = |allowed: &str| AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: crate::config::model::McpConfig {
                http: crate::config::model::McpHttpConfig {
                    allowed_hosts: vec![allowed.to_owned()],
                    ..Default::default()
                },
                ..Default::default()
            },
            tests: TestsConfig::default(),
        };

        for allowed in ["", "runner/../evil", "evil.com@runner", "http://runner"] {
            let err = validate(&config(allowed)).expect_err("expected an invalid allowed host");
            assert!(
                matches!(err, ConfigValidationError::InvalidMcpAllowedHost(ref value) if value == allowed),
                "{allowed:?} is rejected, got {err:?}"
            );
        }

        for allowed in ["runner", "runner.local:3000", "10.0.0.5", "[::1]"] {
            validate(&config(allowed))
                .unwrap_or_else(|error| panic!("{allowed:?} is accepted: {error}"));
        }
    }

    #[test]
    fn rejects_a_host_fingerprint_that_is_not_one() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let config = |fingerprint: &str| AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig {
                designer_agent: crate::config::model::DesignerAgentConfig {
                    attach: Some("127.0.0.1:1543".to_owned()),
                    base_dir: Some(std::path::PathBuf::from("/tmp/agent")),
                    host_fingerprint: Some(fingerprint.to_owned()),
                    ..Default::default()
                },
                ..Default::default()
            },
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        for fingerprint in ["", "SHA1:abc", "deadbeef", "SHA256", "ssh-ed25519 AAAA"] {
            let err = validate(&config(fingerprint)).expect_err("expected an invalid fingerprint");
            assert!(
                matches!(
                    err,
                    ConfigValidationError::InvalidHostFingerprint { key, ref value }
                        if key == "tools.designer_agent.host-fingerprint" && value == fingerprint
                ),
                "{fingerprint:?} is rejected, got {err:?}"
            );
        }

        validate(&config(
            "SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU",
        ))
        .expect("a well-formed fingerprint is accepted");
    }

    #[test]
    fn rejects_invalid_mcp_http_limits() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        config.mcp.http.path = "mcp".to_owned();
        let err = validate(&config).expect_err("expected invalid MCP path");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidMcpHttpPath(value) if value == "mcp"
        ));

        config.mcp.http.path = "/mcp".to_owned();
        config.mcp.http.max_sessions = 0;
        let err = validate(&config).expect_err("expected invalid MCP max sessions");
        assert!(matches!(err, ConfigValidationError::InvalidMcpMaxSessions));

        config.mcp.http.max_sessions = 64;
        config.mcp.execution.max_concurrent_calls = 0;
        let err = validate(&config).expect_err("expected invalid MCP concurrency");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidMcpMaxConcurrentCalls
        ));

        config.mcp.execution.max_concurrent_calls = 1;
        config.tools.client_mcp.port = Some(0);
        let err = validate(&config).expect_err("expected invalid MCP client port");
        assert!(matches!(err, ConfigValidationError::InvalidMcpClientPort));

        config.tools.client_mcp.port = Some(1);
        config.tools.client_mcp.wait_ready_timeout_ms = Some(0);
        let err = validate(&config).expect_err("expected invalid MCP readiness timeout");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidMcpClientWaitReadyTimeout
        ));
    }

    #[test]
    fn validates_client_mcp_extension_source_and_artifact_contract() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let tool_source = base.path().join("tools").join("client-mcp");
        let artifact = base.path().join("tools").join("client-mcp.cfe");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::create_dir_all(&tool_source).expect("tool source dir");
        std::fs::write(
            tool_source.join("Configuration.xml"),
            "<Configuration><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>",
        )
        .expect("tool source marker");
        std::fs::write(&artifact, "cfe").expect("artifact");

        let mut config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Designer,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: None,
            }),
        });
        validate(&config).expect("designer source extension should be valid");

        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig {
                path: artifact.clone(),
            }),
        });
        validate(&config).expect("cfe artifact extension should be valid");
    }

    #[test]
    fn rejects_invalid_client_mcp_extension_inputs() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let tool_source = base.path().join("tools").join("client-mcp");
        let artifact = base.path().join("tools").join("client-mcp.cf");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::create_dir_all(&tool_source).expect("tool source dir");
        std::fs::write(
            tool_source.join("Configuration.xml"),
            "<Configuration><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>",
        )
        .expect("tool source marker");
        std::fs::write(&artifact, "cf").expect("artifact");

        let mut config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Designer,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "bad/name".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source.clone(),
                format: None,
            }),
        });
        let err = validate(&config).expect_err("unsafe name should fail");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidToolExtensionName(name) if name == "bad/name"
        ));
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig { path: artifact }),
        });
        let err = validate(&config).expect_err("non-cfe artifact should fail");
        assert!(matches!(
            err,
            ConfigValidationError::ToolExtensionArtifactPathInvalid(_)
        ));
    }

    #[test]
    fn rejects_client_mcp_designer_source_without_extension_descriptor() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let tool_source = base.path().join("tools").join("client-mcp");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::create_dir_all(&tool_source).expect("tool source dir");
        std::fs::write(tool_source.join("Configuration.xml"), "<Configuration />")
            .expect("tool source marker");

        let mut config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Designer,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source,
                format: Some(SourceFormat::Designer),
            }),
        });

        let err = validate(&config).expect_err("configuration descriptor should fail");
        assert!(matches!(
            err,
            ConfigValidationError::ToolExtensionSourceLayoutInvalid(details)
                if details.contains("must describe an extension")
        ));
    }

    #[test]
    fn rejects_client_mcp_edt_source_overlapping_generated_export_target() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let tool_source = work.path().join("tool-extensions").join("client_mcp");
        write_native_edt_project(
            &source_dir,
            "main",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );
        write_native_edt_project(
            &tool_source,
            "client_mcp",
            crate::support::edt_project::V8_EXTENSION_NATURE,
            Some("main"),
        );

        let mut config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Edt,
            crate::domain::capability::ibcmd_for_every_choice(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source,
                format: Some(SourceFormat::Edt),
            }),
        });

        let err = validate(&config).expect_err("overlapping export target should fail");
        assert!(matches!(
            err,
            ConfigValidationError::ToolExtensionSourceLayoutInvalid(details)
                if details.contains("overlaps generated export target")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn preview_rejects_tool_source_overlap_through_missing_workspace_symlink() {
        let base = tempdir().expect("base");
        let source_dir = base.path().join("src");
        let tool_source = base.path().join("tool-source");
        write_native_edt_project(
            &source_dir,
            "main",
            crate::support::edt_project::V8_CONFIGURATION_NATURE,
            None,
        );
        write_native_edt_project(
            &tool_source,
            "client_mcp",
            crate::support::edt_project::V8_EXTENSION_NATURE,
            Some("main"),
        );
        let alias = base.path().join("tool-alias");
        std::os::unix::fs::symlink(&tool_source, &alias).expect("alias");
        let work = alias.join("new-work");
        let mut config = single_source_set_config(
            base.path(),
            &work,
            SourceFormat::Edt,
            Default::default(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Source(ToolExtensionSourceConfig {
                path: tool_source,
                format: Some(SourceFormat::Edt),
            }),
        });

        let error = super::validate_read_only(&config).expect_err("preview overlap");
        assert!(
            matches!(error, ConfigValidationError::ToolExtensionSourceLayoutInvalid(details)
            if details.contains("overlaps generated export target"))
        );
        assert!(
            !work.exists(),
            "preview must not create the aliased workspace"
        );
        let error = validate(&config).expect_err("apply overlap");
        assert!(
            matches!(error, ConfigValidationError::ToolExtensionSourceLayoutInvalid(details)
            if details.contains("overlaps generated export target"))
        );
    }

    #[test]
    fn rejects_client_mcp_cfe_artifact_with_ibcmd_builder() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let artifact = base.path().join("client-mcp.cfe");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::write(&artifact, "cfe").expect("artifact");

        let mut config = single_source_set_config(
            base.path(),
            work.path(),
            SourceFormat::Designer,
            crate::domain::capability::ibcmd_for_every_choice(),
            SourceSetPurpose::Configuration,
            "main",
            &source_dir,
        );
        config.tools.client_mcp.extension = Some(ToolExtensionConfig {
            name: "client_mcp".to_owned(),
            input: ToolExtensionInput::Artifact(ToolExtensionArtifactConfig { path: artifact }),
        });

        let err = validate(&config).expect_err("ibcmd artifact should fail");
        assert!(matches!(
            err,
            ConfigValidationError::ToolExtensionArtifactRequiresDesigner
        ));
    }

    #[test]
    fn rejects_zero_edt_cli_timeouts() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        std::fs::create_dir_all(&source_dir).expect("source dir");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };

        config.tools.edt_cli.startup_timeout_ms = 0;
        let err = validate(&config).expect_err("expected invalid EDT startup timeout");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidEdtCliStartupTimeoutMs
        ));

        config.tools.edt_cli.startup_timeout_ms = 300_000;
        config.tools.edt_cli.command_timeout_ms = 0;
        let err = validate(&config).expect_err("expected invalid EDT command timeout");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidEdtCliCommandTimeoutMs
        ));
    }

    #[test]
    fn rejects_configured_vanessa_without_known_profile() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let epf = base.path().join("runner.epf");
        let params = base.path().join("params.json");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::write(&epf, "epf").expect("epf");
        std::fs::write(&params, "{}").expect("params");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        config.tools.va.epf_path = Some(epf);
        config.tests.va.params_path = Some(params);
        config.tests.va.profile = Some("smoke".to_owned());

        let err = validate(&config).expect_err("expected invalid profile");
        assert!(matches!(
            err,
            ConfigValidationError::UnknownVanessaProfile(name) if name == "smoke"
        ));
    }

    #[test]
    fn rejects_unsafe_vanessa_profile_name() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let epf = base.path().join("runner.epf");
        let params = base.path().join("params.json");
        let feature = base.path().join("features");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::create_dir_all(&feature).expect("feature dir");
        std::fs::write(&epf, "epf").expect("epf");
        std::fs::write(&params, "{}").expect("params");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        config.tools.va.epf_path = Some(epf);
        config.tests.va.params_path = Some(params);
        config.tests.va.profile = Some("bad/name".to_owned());
        config.tests.va.profiles.insert(
            "bad/name".to_owned(),
            VanessaProfileConfig {
                feature_path: Some(feature),
                ..Default::default()
            },
        );

        let err = validate(&config).expect_err("expected invalid profile name");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidVanessaProfileName(name) if name == "bad/name"
        ));
    }

    #[test]
    fn rejects_zero_vanessa_timeout() {
        let base = tempdir().expect("base");
        let work = tempdir().expect("work");
        let source_dir = base.path().join("src");
        let features = base.path().join("features");
        let epf = base.path().join("runner.epf");
        let params = base.path().join("params.json");
        std::fs::create_dir_all(&source_dir).expect("source dir");
        std::fs::create_dir_all(&features).expect("features dir");
        std::fs::write(&epf, "epf").expect("epf");
        std::fs::write(&params, "{}").expect("params");

        let mut config = AppConfig {
            local_path: base.path().join(".local"),
            base_path: base.path().to_path_buf(),
            work_path: work.path().to_path_buf(),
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
                path: source_dir
                    .strip_prefix(base.path())
                    .expect("relative")
                    .to_path_buf(),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        };
        config.tools.va.epf_path = Some(epf);
        config.tests.va.params_path = Some(params);
        config.tests.va.profile = Some("smoke".to_owned());
        config.tests.va.timeouts.total_ms = Some(0);
        config.tests.va.profiles.insert(
            "smoke".to_owned(),
            VanessaProfileConfig {
                feature_path: Some(features),
                ..Default::default()
            },
        );

        let err = validate(&config).expect_err("expected invalid timeout");
        assert!(matches!(
            err,
            ConfigValidationError::InvalidVanessaTimeout("total_ms")
        ));
    }
}
