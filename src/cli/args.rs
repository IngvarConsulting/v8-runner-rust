use clap::{Args, Parser, Subcommand};

#[derive(Subcommand, Debug)]
pub enum QualityCommand {
    /// Export saved results to a new portable directory
    Export {
        #[arg(long)]
        report: std::path::PathBuf,
        #[arg(long)]
        out: std::path::PathBuf,
        #[arg(long)]
        attempt: std::num::NonZeroU32,
        /// Include module text from the reported revision
        #[arg(long)]
        include_sources: bool,
        /// Permit publication of reviewed Allure attachments (site only)
        #[arg(long)]
        include_attachments: bool,
        #[arg(long, value_enum)]
        kind: crate::use_cases::quality::package::Kind,
    },
    /// Verify a transferred directory against the expected CI run
    Verify {
        #[arg(long)]
        package: std::path::PathBuf,
        #[arg(long)]
        run_id: String,
        #[arg(long)]
        revision: String,
        #[arg(long)]
        attempt: std::num::NonZeroU32,
        /// Expected digest returned by export and delivered separately by CI
        #[arg(long)]
        manifest_sha256: Option<String>,
    },
    /// Execute a dependency graph and publish its Quality Gate report
    Run {
        #[arg(long)]
        plan: std::path::PathBuf,
        /// Workspace containing one directory per run
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// Build a portable HTML, JSON and Markdown report without executing checks
    Report {
        /// Run manifest in JSON
        #[arg(long)]
        plan: std::path::PathBuf,
        /// New directory for the report
        #[arg(long)]
        out: std::path::PathBuf,
        /// Bind a native --json-message envelope to RUN/STEP=FILE (repeatable)
        #[arg(long)]
        cli: Vec<String>,
        /// Bind filtered SARIF to RUN/STEP=FILE (repeatable)
        #[arg(long)]
        sarif: Vec<String>,
        /// Also print the summary to stdout
        #[arg(long, conflicts_with = "json_message")]
        markdown: bool,
        /// Maximum UTF-8 size of summary.md
        #[arg(long, default_value_t = 65536)]
        markdown_bytes: usize,
    },
}

#[derive(Parser, Debug)]
#[command(
    name = "v8-runner",
    version,
    about = "Run 1C:Enterprise push, test, pull, convert, and launch workflows"
)]
pub struct Cli {
    /// Path to an existing YAML config file. Defaults to ./v8project.yaml
    #[arg(
        long,
        global = true,
        env = "V8TR_CONFIG",
        help_heading = "Global options"
    )]
    pub config: Option<String>,

    /// Print structured JSON envelopes instead of text output
    #[arg(long, global = true, help_heading = "Global options")]
    pub json_message: bool,

    /// With --json-message, stream progress events to stdout (`-`) as NDJSON before the
    /// envelope, which comes last on one line
    #[arg(
        long,
        global = true,
        value_name = "-",
        value_parser = ["-"],
        help_heading = "Global options"
    )]
    pub events: Option<String>,

    /// Report timed exchange steps and command totals on stderr
    #[arg(short = 'v', long, global = true, help_heading = "Global options")]
    pub verbose: bool,

    /// Log level
    #[arg(long, global = true, default_value = "info",
          value_parser = ["error", "warn", "info", "debug", "trace"],
          help_heading = "Global options")]
    pub log_level: Option<String>,

    /// Disable ANSI colors
    #[arg(long, global = true, help_heading = "Global options")]
    pub no_color: bool,

    /// Override working directory
    #[arg(long, global = true, help_heading = "Global options")]
    pub workdir: Option<String>,

    /// Infobase to work with: a name declared in v8project.local.yaml or a connection string. Defaults to `origin` except for status, which checks every declared infobase
    #[arg(
        long,
        global = true,
        value_name = "NAME|CONNECTION",
        help_heading = "Global options"
    )]
    pub infobase: Option<String>,

    /// Show the plan and locate the tools without dispatching anything: a command without a
    /// preview refuses the key instead of ignoring it
    #[arg(long, global = true, help_heading = "Global options")]
    pub dry_run: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Collect quality checks for CI
    #[command(subcommand)]
    Quality(QualityCommand),
    /// Print application version
    Version,
    /// Create a v8-runner project from an existing infobase
    #[command(name = "clone", alias = "bootstrap")]
    Bootstrap(BootstrapArgs),
    /// Prepare the project: generate configuration and autodetect source-sets
    #[command(name = "init")]
    ConfigInit(ConfigInitArgs),
    /// Previous spelling of `init`; hidden for one release cycle
    #[command(hide = true)]
    Config(ConfigArgs),
    /// Creating the infobase; parsed as `infobase create` and normalised here.
    #[command(skip)]
    Init(InfobaseCreateArgs),
    /// Start and stop the PostgreSQL of an infobase declared with dbms.managed
    Dbms(DbmsArgs),
    /// Start and stop the ibsrv of an infobase declared with standalone.managed
    Standalone(StandaloneArgs),
    /// Start and stop the cluster (ragent and ras) of an infobase declared with cluster.managed
    Cluster(ClusterArgs),
    /// Manage the private Apache of a declared cluster
    Web(WebArgs),
    /// Manage debugging for a file infobase or a managed cluster. For managed ibsrv,
    /// use standalone start --debug and read debug_url from standalone status
    #[command(name = "debug-server")]
    DebugServer(DebugServerArgs),
    /// Download YaXUnit, Vanessa Automation, and client MCP tool assets
    Tools(ToolsArgs),
    /// Update extension security properties or manage installed extensions
    Extensions(ExtensionsArgs),
    /// Send configured source-sets to the infobase
    #[command(name = "push", alias = "build")]
    Build(BuildArgs),
    /// Update the database configuration after `push --no-apply`, `upload --no-apply`
    /// or a failed database update
    Apply(ApplyArgs),
    /// Discard the unapplied changes: roll the main configuration (or an extension) back to
    /// the database configuration; the database configuration stays as it is
    Reset(ResetArgs),
    /// List metadata changes since the version file, or write a comparison report
    Diff(DiffArgs),
    /// Upload a configuration package into the infobase
    #[command(name = "upload", alias = "load")]
    Load(LoadArgs),
    /// Create a CF distribution or a CFU update from an already applied configuration
    Dist(DistArgs),
    /// Run YaXUnit or Vanessa Automation tests on a prepared infobase
    Test(TestArgs),
    /// Pull infobase state back into project files
    #[command(name = "pull", alias = "dump")]
    Dump(DumpArgs),
    /// Take the configuration out of the infobase as a package
    #[command(name = "download")]
    Download(InfobaseConfigurationExportArgs),
    /// Export configuration packages or a full DT snapshot from the configured infobase
    Infobase(InfobaseArgs),
    /// Convert source-sets between EDT, Designer files and .cf/.cfe packages, or a package to Designer files
    Convert(ConvertArgs),
    /// Export release artifacts via Designer batch commands
    #[command(name = "make", visible_alias = "artifacts")]
    Artifacts(ArtifactsArgs),
    /// Check the configuration with Designer or EDT
    #[command(name = "check", alias = "syntax")]
    Syntax(SyntaxArgs),
    /// Launch 1C application
    Launch(LaunchArgs),
    /// Publish the infobase on a web server with webinst, or delete the publication
    Publish(PublishArgs),
    /// List or end sessions and manage a cluster maintenance window
    Sessions(SessionCommands),
    /// List the installed 1C platforms and selected utilities, with or without a project
    Platforms {
        /// Inspect this installation path without loading project settings
        #[arg(long, value_name = "PATH")]
        platform_path: Option<std::path::PathBuf>,
    },
    /// Show local changes, configuration generations and extensions for all infobases
    /// or just the one selected by --infobase
    Status(StatusArgs),
    /// Hold, release, stop or list the live Designer agent that outlives commands
    Agent(AgentArgs),
    /// Inspect or clean 1C platform caches in the current user's profile
    #[command(subcommand)]
    Cache(CacheCommand),
    /// Manage a configuration repository with Designer or list locks without a project
    #[command(subcommand)]
    Repo(RepoCommand),
    /// Remove the replaced tree of a finished publication: the runner starts it itself after
    /// answering
    #[command(name = "remove-backup", hide = true)]
    RemoveBackup(RemoveBackupArgs),
}

#[derive(Args, Debug)]
pub struct SessionCommands {
    #[command(subcommand)]
    pub command: SessionCommand,
}

#[derive(Subcommand, Debug)]
pub enum SessionCommand {
    /// List sessions of the selected infobase
    List,
    /// End an identified session, or all eligible sessions of the selected infobase
    Terminate {
        #[arg(long, required_unless_present = "id", conflicts_with = "id")]
        all: bool,
        #[arg(value_name = "UUID", required_unless_present = "all")]
        id: Option<uuid::Uuid>,
        #[arg(long)]
        message: Option<String>,
    },
    /// Block new sessions of the selected cluster infobase
    Deny {
        #[arg(long)]
        message: Option<String>,
        #[arg(long)]
        code: Option<String>,
        #[arg(long)]
        jobs: bool,
    },
    /// Remove the runner's maintenance lock from the selected cluster infobase
    Allow,
}

#[derive(Args, Debug)]
pub struct RemoveBackupArgs {
    /// The superseded backup directory beside the published target
    #[arg(long, value_name = "DIR")]
    pub path: std::path::PathBuf,
}

#[derive(Subcommand, Debug)]
pub enum CacheCommand {
    /// Preview all 1C caches in the Windows profile without checking bases or sessions
    Clean {
        /// Remove caches across all workspaces, including active bases. Continue after errors
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum RepoCommand {
    /// Connect the selected infobase. A failed attempt may leave a binding.
    Bind {
        #[command(flatten)]
        target: RepoTarget,
        /// Allow replacing a nonempty configuration with the repository version
        #[arg(long)]
        replace: bool,
        /// Allow moving this repository user from another infobase
        #[arg(long)]
        rebind: bool,
    },
    /// Disconnect the selected infobase. Existing locks may remain in the repository.
    Unbind {
        #[command(flatten)]
        target: RepoTarget,
        /// Force disconnection even with local changes or locks
        #[arg(long)]
        force: bool,
    },
    /// Lock only the named objects. Some locks can succeed even on failure.
    Lock(RepoSelection),
    /// Release the named locks without discarding changed objects
    Unlock(RepoSelection),
    /// Commit the named objects with a version comment
    Commit {
        #[command(flatten)]
        selection: RepoSelection,
        /// Nonempty comment for the new repository version
        #[arg(long)]
        comment: String,
    },
    /// List current locks. TCP and HTTP require V8_RUNNER_REPO_PASSWORD.
    Locks {
        /// Repository directory, tcp://host[:port]/repo or http://host/path/storage.1ccr/repo
        address: String,
        /// Repository account for TCP/HTTP. File access uses OS permissions and ignores this value
        #[arg(long)]
        login: String,
        /// Full 1C platform build, e.g. 8.5.4.2028
        #[arg(long)]
        platform_version: String,
        /// Only show locks held by this owner, without changing the login
        #[arg(long)]
        filter_owner: Option<String>,
    },
}

#[derive(Args, Debug)]
pub struct RepoTarget {
    /// Repository directory, tcp://host[:port]/repo or http://host/path/storage.1ccr/repo
    pub address: String,
    /// Repository account. Set V8_RUNNER_REPO_PASSWORD for all three address types
    #[arg(long)]
    pub login: String,
}

#[derive(Args, Debug)]
pub struct RepoSelection {
    #[command(flatten)]
    pub target: RepoTarget,
    /// Full 1C name such as Справочник.Товары. Repeat for each object, children are excluded
    #[arg(long = "object", required = true, value_name = "NAME")]
    pub objects: Vec<String>,
}

#[derive(Args, Debug)]
pub struct AgentArgs {
    #[command(subcommand)]
    pub command: AgentCommand,
}

/// Who holds the live agent: a running process, or a term in seconds.
#[derive(Args, Debug, Clone)]
#[command(next_help_heading = "Command options")]
pub struct AgentHolderArgs {
    /// Process that holds the agent while it runs
    #[arg(
        long,
        value_name = "PID",
        required_unless_present = "ttl",
        conflicts_with = "ttl"
    )]
    pub holder_pid: Option<u32>,

    /// Start time of the holder process (UTC, RFC 3339); a pid given to another process is
    /// refused
    #[arg(long, value_name = "RFC3339", requires = "holder_pid", value_parser = parse_rfc3339)]
    pub holder_started_at: Option<chrono::DateTime<chrono::Utc>>,

    /// Hold the agent for this many seconds; a repeated hold extends the term
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..))]
    pub ttl: Option<u64>,
}

/// Whose mark `agent release` removes: a process, or the holder of `agent hold --ttl`.
#[derive(Args, Debug, Clone)]
#[command(next_help_heading = "Command options")]
pub struct AgentReleaseArgs {
    /// Process whose mark to remove; without it and without --ttl, release only disconnects the
    /// live agent from the infobase
    #[arg(long, value_name = "PID", conflicts_with = "ttl")]
    pub holder_pid: Option<u32>,

    /// Start time of the holder process (UTC, RFC 3339): only its mark is removed
    #[arg(long, value_name = "RFC3339", requires = "holder_pid", value_parser = parse_rfc3339)]
    pub holder_started_at: Option<chrono::DateTime<chrono::Utc>>,

    /// Remove the mark of agent hold --ttl
    #[arg(long)]
    pub ttl: bool,
}

fn parse_rfc3339(value: &str) -> Result<chrono::DateTime<chrono::Utc>, String> {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|at| at.with_timezone(&chrono::Utc))
        .map_err(|error| format!("not an RFC 3339 time: {error}"))
}

#[derive(Args, Debug, Clone, Copy)]
#[command(next_help_heading = "Command options")]
pub struct AgentStopArgs {
    /// Stop every live agent of this OS account, not only the one of this project; needs no
    /// project
    #[arg(long)]
    pub all: bool,
}

#[derive(Args, Debug, Clone, Copy)]
#[command(next_help_heading = "Command options")]
pub struct AgentStatusArgs {
    /// List every live agent of this OS account; needs no project
    #[arg(long)]
    pub all: bool,
}

#[derive(Subcommand, Debug)]
pub enum AgentCommand {
    /// Hold the live agent of this project, starting it if there is none
    Hold(AgentHolderArgs),
    /// Remove the holder's mark from the live agent of this project
    Release(AgentReleaseArgs),
    /// Stop the live agent of this project, or every one with --all
    Stop(AgentStopArgs),
    /// Show the live agent of this project, or every one of the OS account with --all
    Status(AgentStatusArgs),
    /// The keeper of one live agent: the runner starts it itself, with the start request on
    /// stdin
    #[command(hide = true)]
    Keeper(AgentKeeperArgs),
}

#[derive(Args, Debug)]
pub struct AgentKeeperArgs {
    /// Key of the live agent: hexadecimal digits
    #[arg(long, value_name = "HEX")]
    pub key: String,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct StatusArgs {
    /// Request project versions over stdin/stdout and emit a JSONL v2 result
    #[arg(long)]
    pub source_history_stdio: bool,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct PublishArgs {
    /// Delete the publication named in infobase.web instead of creating it
    #[arg(long)]
    pub delete: bool,
    #[arg(skip)]
    pub prepare_debug: Option<String>,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct BootstrapArgs {
    /// Project directory to create. Defaults to the current directory.
    #[arg(long)]
    pub project_dir: Option<String>,

    /// Connection string of the existing infobase the project is cloned from
    #[arg(long = "from", alias = "connection", value_name = "CONNECTION")]
    pub connection: String,

    /// 1C:Enterprise platform version written to project config
    #[arg(long)]
    pub platform_version: String,

    /// Local platform binary, bin directory, or installation root
    #[arg(long)]
    pub platform_path: Option<String>,

    /// Infobase user name stored in v8project.local.yaml
    #[arg(long)]
    pub user: Option<String>,

    /// Infobase password stored in v8project.local.yaml
    #[arg(long)]
    pub password: Option<String>,

    /// Source directory for the dumped main configuration
    #[arg(long, default_value = "src/cf")]
    pub source_dir: String,

    /// Overwrite generated config/local config/source targets
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct WebArgs {
    #[command(subcommand)]
    pub command: WebCommandArgs,
}

#[derive(Subcommand, Debug)]
pub enum WebCommandArgs {
    #[command(flatten)]
    Service(ServiceCommandArgs),
    /// Publish the infobase or prepare its publication for HTTP debugging
    Publish {
        #[command(flatten)]
        publish: PublishArgs,
        /// Prepare or check publication HTTP debugging and return the IDE debugger address
        #[arg(long, value_name = "IDE_URL", conflicts_with = "delete")]
        prepare_debug: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct DbmsArgs {
    #[command(subcommand)]
    pub command: ServiceCommandArgs,
}

#[derive(Subcommand, Debug, Clone, Copy)]
pub enum ServiceCommandArgs {
    /// Start the service of this infobase and wait until it accepts connections
    Start,
    /// Say whether it runs, who started it and where it listens
    Status,
    /// Stop the service this working copy started; the data stays
    Stop,
    /// Stop and start it again
    Restart,
}

#[derive(Args, Debug)]
pub struct StandaloneArgs {
    #[command(subcommand)]
    pub command: StandaloneCommandArgs,
}

#[derive(Subcommand, Debug, Clone, Copy)]
pub enum StandaloneCommandArgs {
    /// Start the service of this infobase and wait until it accepts connections
    Start {
        #[command(flatten)]
        debug: DebugArgs,
    },
    /// Say whether it runs, who started it and where it listens
    Status,
    /// Stop the service this working copy started; the data stays
    Stop,
    /// Stop and start it again
    Restart {
        #[command(flatten)]
        debug: DebugArgs,
    },
}

impl StandaloneCommandArgs {
    pub fn service(self) -> ServiceCommandArgs {
        match self {
            Self::Start { .. } => ServiceCommandArgs::Start,
            Self::Status => ServiceCommandArgs::Status,
            Self::Stop => ServiceCommandArgs::Stop,
            Self::Restart { .. } => ServiceCommandArgs::Restart,
        }
    }
}

#[derive(Args, Debug)]
pub struct ClusterArgs {
    #[command(subcommand)]
    pub command: ClusterCommandArgs,
}

#[derive(Subcommand, Debug, Clone, Copy)]
pub enum ClusterCommandArgs {
    /// Start the cluster of this infobase and wait until rac answers
    Start {
        /// The pinned ports are taken: start a new registry on other ports and register the
        /// infobase in it over its database
        #[arg(long)]
        new_regport: bool,
        #[command(flatten)]
        debug: DebugArgs,
    },
    /// Say whether it runs, who started it and where it listens
    Status,
    /// Stop the cluster this working copy started, with its remnants; the data stays
    Stop,
    /// Stop and start it again
    Restart {
        #[command(flatten)]
        debug: DebugArgs,
    },
}

#[derive(Args, Debug)]
pub struct DebugServerArgs {
    #[command(subcommand)]
    pub command: DebugServerCommandArgs,
}

#[derive(Subcommand, Debug, Clone, Copy)]
pub enum DebugServerCommandArgs {
    /// Prepare a debug endpoint and determine its scope for the selected infobase
    Start {
        /// Live debugger process on this machine; its own leases end with it
        #[arg(long, value_name = "PID", value_parser = clap::value_parser!(u32).range(1..))]
        owner_pid: u32,
    },
    /// Check the debug server behind a lease
    Status {
        /// The token from start's release.session
        #[arg(value_name = "SESSION")]
        session: crate::domain::debug_server::DebugSession,
    },
    /// Release the session or stop its owned debug server when no other lease remains
    Stop {
        /// The token from start's release.session
        #[arg(value_name = "SESSION")]
        session: crate::domain::debug_server::DebugSession,
    },
}

/// Сервер отладки стенда: включить, снять или оставить как закреплено.
#[derive(Args, Debug, Clone, Copy)]
pub struct DebugArgs {
    /// Enable a local 1C debug server for this and later starts until --no-debug.
    /// Windows and Linux support both services. macOS supports standalone file infobases.
    #[arg(long, conflicts_with = "no_debug")]
    pub debug: bool,
    /// Start the server without a debug server
    #[arg(long)]
    pub no_debug: bool,
}

impl DebugArgs {
    pub fn choice(self) -> crate::use_cases::managed_stand::DebugChoice {
        use crate::use_cases::managed_stand::DebugChoice;
        match (self.debug, self.no_debug) {
            (true, _) => DebugChoice::On,
            (_, true) => DebugChoice::Off,
            (false, false) => DebugChoice::AsPinned,
        }
    }
}

impl ClusterCommandArgs {
    pub fn service(self) -> crate::cli::args::ServiceCommandArgs {
        match self {
            Self::Start { .. } => ServiceCommandArgs::Start,
            Self::Status => ServiceCommandArgs::Status,
            Self::Stop => ServiceCommandArgs::Stop,
            Self::Restart { .. } => ServiceCommandArgs::Restart,
        }
    }
}

#[derive(Args, Debug)]
pub struct ToolsArgs {
    #[command(subcommand)]
    pub command: ToolsCommand,
}

#[derive(Subcommand, Debug)]
pub enum ToolsCommand {
    /// Download a supported test or MCP helper tool from its GitHub release (latest by default)
    Download(ToolsDownloadArgs),
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ToolsDownloadArgs {
    #[command(subcommand)]
    pub command: ToolsDownloadCommand,
}

#[derive(Subcommand, Debug)]
pub enum ToolsDownloadCommand {
    /// Restore tools.dependencies into workPath/tools
    Project {
        /// Use only cached releases and pinned local files
        #[arg(long)]
        offline: bool,
        /// Replace only unchanged files installed by this project command
        #[arg(long)]
        update: bool,
    },
    /// Download YAxUnit extension assets or sources
    Yaxunit(ToolsDownloadExtensionArgs),
    /// Download Vanessa Automation Single external processor
    #[command(visible_alias = "vanessa-automation-single")]
    Vanessa(ToolsDownloadToolArgs),
    /// Download onec-client-mcp-devkit extension assets or sources
    #[command(name = "client-mcp", visible_alias = "client_mcp")]
    ClientMcp(ToolsDownloadExtensionArgs),
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ToolsDownloadExtensionArgs {
    /// Download extension sources instead of the release artifact
    #[arg(long)]
    pub sources: bool,

    /// Re-download managed targets created by tools download
    #[arg(long)]
    pub force: bool,

    #[command(flatten)]
    pub pin: ToolsDownloadPinArgs,
}

#[derive(Args, Debug)]
pub struct ToolsDownloadPinArgs {
    /// Download an exact release into the managed cache under --workdir
    #[arg(long)]
    pub cache_only: bool,

    /// Verify a pinned --cache-only entry without any network requests
    #[arg(long)]
    pub offline: bool,

    /// Exact published release tag for --cache-only
    #[arg(long)]
    pub tag: Option<String>,

    /// SHA-256 of the published asset for --cache-only
    #[arg(long)]
    pub sha256: Option<String>,
}

impl ToolsDownloadPinArgs {
    pub fn requested(&self) -> bool {
        self.offline || self.cache_only || self.tag.is_some() || self.sha256.is_some()
    }
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ToolsDownloadToolArgs {
    /// Re-download managed targets created by tools download
    #[arg(long)]
    pub force: bool,

    /// Take the newest release including pre-releases instead of the GitHub latest release
    #[arg(long)]
    pub prerelease: bool,

    #[command(flatten)]
    pub pin: ToolsDownloadPinArgs,
}

#[derive(Args, Debug)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// Create a new config file and add detected sources
    Init(ConfigInitArgs),
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ConfigInitArgs {
    /// Overwrite an existing config file
    #[arg(long)]
    pub force: bool,

    /// Path to the generated YAML config file. Defaults to ./v8project.yaml
    #[arg(long)]
    pub output: Option<String>,

    /// Previous spelling of `--infobase <CONNECTION>`: the base is named by the global key
    #[arg(long, hide = true)]
    pub connection: Option<String>,

    /// Source format to write
    #[arg(long, default_value = "auto", value_parser = ["auto", "designer", "edt"])]
    pub format: String,
}

/// Набор исходников, которым ограничена команда.
///
/// Позиционный аргумент — всегда набор из `v8project.yaml` и никогда не база: базу называет
/// `--infobase`. Значение, которого нет среди наборов, отвергает сценарий команды до
/// запуска платформы. Прежний ключ `--source-set` принимается скрыто.
#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceSetArg {
    /// Source set declared in v8project.yaml (never an infobase)
    #[arg(value_name = "SET")]
    set: Option<String>,

    /// Previous spelling of the positional source set; hidden from help
    #[arg(
        long = "source-set",
        value_name = "SET",
        hide = true,
        conflicts_with = "set"
    )]
    previous_key: Option<String>,
}

impl SourceSetArg {
    /// Набор, названный позиционно или прежним ключом.
    pub fn name(&self) -> Option<&str> {
        self.set.as_deref().or(self.previous_key.as_deref())
    }

    #[cfg(test)]
    pub fn named(name: &str) -> Self {
        Self {
            set: Some(name.to_owned()),
            previous_key: None,
        }
    }
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct BuildArgs {
    /// Request project versions over stdin/stdout and emit a JSONL v2 result
    #[arg(long)]
    pub source_history_stdio: bool,

    /// Clear change cache and send everything anew
    #[arg(long = "full", alias = "full-rebuild")]
    pub full_rebuild: bool,

    /// Overwrite the infobase: load every selected set in full even when the infobase moved
    /// ahead or this working copy has no memory of it; changes made there are lost.
    /// The platform rejects full loads for configurations connected to a configuration repository.
    #[arg(long)]
    pub force: bool,

    /// Load into the main configuration only and leave the database configuration as it is,
    /// so open sessions keep working; apply it later with `apply`
    #[arg(long, conflicts_with_all = ["sessions", "sessions_message"])]
    pub no_apply: bool,

    #[command(flatten)]
    pub source_set: SourceSetArg,

    #[command(flatten)]
    pub sessions: SessionsArgs,
}

/// `--sessions` и `--sessions-message` у `push` и `apply`
/// (`INV.CLI.APPLY-SESSIONS-GOVERNS-FOREIGN-SESSIONS`).
#[derive(Args, Debug, Default)]
pub struct SessionsArgs {
    /// Other sessions of the infobase when the database configuration needs exclusive access:
    /// disable (default) leaves sessions alone. Force prepares the selected infobase
    /// for update and ends eligible sessions. Direct file clients must exit themselves
    #[arg(long, value_enum, value_name = "MODE")]
    pub sessions: Option<SessionsMode>,

    /// Message to the sessions --sessions force ends
    #[arg(long, value_name = "TEXT")]
    pub sessions_message: Option<String>,
}

/// Значение `--sessions`.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionsMode {
    Disable,
    Force,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ApplyArgs {
    /// Source set declared in v8project.yaml (never an infobase); without it every set in
    /// order — the configuration, then the extensions installed in the infobase — and the
    /// client MCP tool extension
    #[arg(value_name = "SET")]
    pub set: Option<String>,

    #[command(flatten)]
    pub sessions: SessionsArgs,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ResetArgs {
    /// Source set declared in v8project.yaml (never an infobase); without it the main
    /// configuration — an extension is reset only by its set
    #[arg(value_name = "SET")]
    pub set: Option<String>,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Compare the working configuration with db, vendor:<name>, or a package file
    #[arg(long, value_name = "TARGET")]
    pub against: Option<String>,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct DistArgs {
    /// Distribution (.cf) or update (.cfu) to create. Apply the configuration to the database first
    #[arg(long, value_name = "FILE")]
    pub output: String,

    /// Previous distribution (.cf). Required for .cfu only, repeat for each supported version
    #[arg(long, value_name = "FILE")]
    pub from: Vec<String>,
}

/// Файл пакета обязателен: позиционно или прежним ключом `--path`, но не обоими сразу.
/// Строка вызова в справке написана рукой: выведенная clap печатала бы скрытый `--path`.
#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
#[group(skip)]
#[command(
    group(clap::ArgGroup::new("package").args(["file", "path"]).required(true)),
    override_usage = "v8-runner upload [OPTIONS] <FILE>"
)]
pub struct LoadArgs {
    /// Built package to upload (.cf/.cfe); a .dt transfer file is `infobase restore`
    #[arg(value_name = "FILE")]
    pub file: Option<String>,

    /// Previous spelling of the positional package file; hidden from help
    #[arg(long, value_name = "FILE", hide = true)]
    pub path: Option<String>,

    /// Load CF or CFE into the working configuration only (load mode).
    /// By default upload also updates the database configuration.
    #[arg(long)]
    pub no_apply: bool,

    /// Upload mode
    #[arg(
        long,
        default_value = "load",
        value_parser = clap::builder::PossibleValuesParser::new([
            clap::builder::PossibleValue::new("load"),
            clap::builder::PossibleValue::new("combine"),
            clap::builder::PossibleValue::new("update"),
            // Прежнее имя режима живёт один цикл выпуска и в справке не печатается.
            clap::builder::PossibleValue::new("merge").hide(true),
        ]),
    )]
    pub mode: String,

    /// Settings file required by --mode combine and --mode update
    #[arg(long)]
    pub settings: Option<String>,

    /// Extension source-set or platform name required for .cfe artifacts
    #[arg(long = "ref", alias = "extension", value_name = "NAME")]
    pub extension: Option<String>,

    /// Vendor configuration name, required to ask whether a configuration is on support
    #[arg(long)]
    pub vendor_name: Option<String>,
}

impl LoadArgs {
    /// Файл пакета: позиционный или названный прежним ключом `--path`. Разбор clap без
    /// одного из них не проходит; `None` бывает только у аргументов, собранных в коде.
    pub fn artifact_path(&self) -> Option<&str> {
        self.file.as_deref().or(self.path.as_deref())
    }
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ExtensionsArgs {
    /// Read or change the extension composition of the infobase.
    ///
    /// Without a subcommand, update security properties of the selected extensions.
    /// Without selectors, update all configured extension source-sets.
    #[command(subcommand)]
    pub command: Option<ExtensionsCommand>,

    /// Extension source-set name to update. Repeat to target multiple extensions.
    #[arg(long = "name")]
    pub names: Vec<String>,

    /// Installed extension's platform name; no matching source-set is required.
    /// Repeat or combine with --name to update only the explicitly selected targets.
    #[arg(long = "installed-name")]
    pub installed_names: Vec<String>,
}

impl ExtensionsArgs {
    /// Parent property options must not be silently ignored by a composition subcommand.
    /// Validate after parsing so global options remain legal around subcommands.
    pub fn validate_property_options(&self) -> Result<(), &'static str> {
        if self.command.is_some() && (!self.names.is_empty() || !self.installed_names.is_empty()) {
            return Err("extensions parent --name and --installed-name cannot be combined with a subcommand; place subcommand options after its name");
        }
        Ok(())
    }
}

#[derive(Subcommand, Debug)]
pub enum ExtensionsCommand {
    /// Report the extensions installed in the infobase
    List,
    /// Report one installed extension by its platform name
    Info(ExtensionNameArgs),
    /// Register a new extension in the infobase
    Create(ExtensionCreateArgs),
    /// Remove an extension from the infobase
    Delete(ExtensionNameArgs),
    /// Change only the supplied properties of an installed extension
    Set(ExtensionSetArgs),
    /// Turn an installed extension on or off without removing it
    Activate(ExtensionActivateArgs),
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ExtensionNameArgs {
    /// Extension name as the platform knows it
    #[arg(long)]
    pub name: String,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ExtensionCreateArgs {
    /// Read Name, NamePrefix and ConfigurationExtensionPurpose from Configuration.xml
    #[arg(long, conflicts_with_all = ["name", "name_prefix", "purpose", "synonym"])]
    pub source_set: Option<String>,

    /// Extension name as the platform will know it
    #[arg(long, required_unless_present = "source_set")]
    pub name: Option<String>,

    /// Name prefix for objects the extension adds
    #[arg(long, required_unless_present = "source_set")]
    pub name_prefix: Option<String>,

    /// Synonym in `NStr()` format
    #[arg(long)]
    pub synonym: Option<String>,

    /// Extension purpose
    #[arg(long, value_parser = ["customization", "add-on", "patch"])]
    pub purpose: Option<String>,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
#[command(group(clap::ArgGroup::new("properties").required(true).multiple(true)
    .args(["active", "safe_mode", "unsafe_action_protection"])))]
pub struct ExtensionSetArgs {
    /// Installed extension name
    #[arg(long)]
    pub name: String,
    #[arg(long, value_parser = ["yes", "no"])]
    pub active: Option<String>,
    #[arg(long, value_parser = ["yes", "no"])]
    pub safe_mode: Option<String>,
    #[arg(long, value_parser = ["yes", "no"])]
    pub unsafe_action_protection: Option<String>,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct ExtensionActivateArgs {
    /// Extension name as the platform knows it
    #[arg(long)]
    pub name: String,

    /// Target activity state
    #[arg(long, value_parser = ["yes", "no"])]
    pub active: String,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct TestArgs {
    /// Export the native JUnit XML to this directory (recommended for CI)
    #[arg(long, global = true, value_name = "PATH")]
    pub junit_dir: Option<std::path::PathBuf>,
    /// Export Allure Results to this directory in the same test run
    #[arg(long, global = true, value_name = "PATH")]
    pub allure_dir: Option<std::path::PathBuf>,

    #[arg(long, global = true)]
    pub full: bool,

    /// Client mode used for enterprise launch during test execution
    #[arg(long = "client-mode", value_parser = ["designer", "thin", "thick", "ordinary"])]
    pub client_mode: Option<String>,

    #[command(flatten)]
    pub launch: TestLaunchOptionsArgs,

    #[command(subcommand)]
    pub runner: TestRunner,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
#[command(next_help_heading = "Command options")]
pub struct TestLaunchOptionsArgs {
    /// Enables `/UsePrivilegedMode`
    #[arg(long = "use-privileged-mode")]
    pub use_privileged_mode: bool,
    /// Additional raw launch arguments appended after typed launch keys
    #[arg(long = "raw-key")]
    pub raw_keys: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum TestRunner {
    /// Run YaXUnit tests (with --junit-dir or --allure-dir the default scope is all)
    Yaxunit(TestYaxunitArgs),
    /// Run Vanessa Automation feature scenarios
    Va(TestVaArgs),
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct TestYaxunitArgs {
    /// Limit YaXUnit to the selected extension on the prepared infobase
    #[arg(long, global = true, value_name = "SET")]
    pub source_set: Option<String>,

    /// Use the URL returned by debug-server start for the same selected infobase
    #[arg(long, global = true, value_name = "URL")]
    pub debug: Option<String>,

    /// Keep the native JUnit XML in its run directory after success
    #[arg(long, global = true)]
    pub retain_junit: bool,

    #[command(subcommand)]
    pub scope: Option<TestScope>,
}

#[derive(Args, Debug, Default)]
#[command(next_help_heading = "Vanessa Automation options")]
pub struct TestVaArgs {
    /// Feature name from the selected Vanessa profile to run. Repeat to run multiple features.
    #[arg(long = "feature")]
    pub features_to_run: Vec<String>,

    /// Tag expression to include. Repeat to pass multiple include tags.
    #[arg(long = "filter-tag")]
    pub filter_tags: Vec<String>,

    /// Tag expression to exclude. Repeat to pass multiple exclude tags.
    #[arg(long = "ignore-tag")]
    pub ignore_tags: Vec<String>,

    /// Scenario name filter. Repeat to pass multiple scenario filters.
    #[arg(long = "scenario-filter")]
    pub scenario_filter: Vec<String>,
}

impl TestVaArgs {
    pub fn has_profile_overrides(&self) -> bool {
        !self.features_to_run.is_empty()
            || !self.filter_tags.is_empty()
            || !self.ignore_tags.is_empty()
            || !self.scenario_filter.is_empty()
    }
}

#[derive(Subcommand, Debug)]
pub enum TestScope {
    /// Run all tests
    All,
    /// Run tests for a specific module
    Module {
        /// Module name
        name: String,
    },
    /// Run one procedure across its registered contexts
    Procedure {
        /// Native module name
        module: String,
        /// Native procedure name
        name: String,
    },
    /// Rerun the supplied cases from an earlier report
    Rerun {
        /// Native test identity from the report. Repeat for each case
        #[arg(
            long = "test",
            required = true,
            value_name = "MODULE.PROCEDURE[.CONTEXT]"
        )]
        tests: Vec<String>,
    },
}

#[derive(Args, Debug)]
#[command(
    next_help_heading = "Command options",
    after_help = "Without keys: incremental dump - changed objects are written over the source tree; in a Designer-format project nothing else in it is touched.\nWith --object: partial dump of the named objects only.\nWith --force: full dump that replaces the source tree with the infobase state.\nEDT-format project: every dump replaces the whole project directory, with or without keys.\nSave local changes before pulling. Files written by the dump may overwrite local edits. A directory replacement also removes extra files. The runner does not check version control.\nAn unchanged generation answers up_to_date unless removals remain unresolved.\nWith --all: every configuration and extension set in turn, each as `pull <SET>` (with --force, each one replaced); the infobase is asked which extensions it has, and each one without a set is declared in v8project.yaml as src/ext/<Name> once it has been pulled there (relative to basePath); the project with the new sets is validated before the first dump. A new set requires an empty or absent directory unless --force is given. --dry-run reads nothing from the infobase: it previews the configuration set, names the extension sets that would be pulled if installed and the src/ext/<Name> template."
)]
pub struct DumpArgs {
    /// Confirm the staged DESIGNER tree via JSONL v2 before replacing the source directory.
    #[arg(long, requires = "discard_uncommitted", conflicts_with_all = ["publication_stdio", "snapshot_only", "all", "objects", "mode"])]
    pub source_history_stdio: bool,

    /// Let a caller authorize the executor and publish a full dump through versioned JSONL stdin/stdout.
    #[arg(long, value_name = "STAGE-DIRECTORY", requires = "discard_uncommitted", conflicts_with_all = ["json_message", "all", "objects", "mode"])]
    pub publication_stdio: Option<std::path::PathBuf>,

    /// Export an unpublished snapshot of a named file or direct cluster infobase.
    #[arg(long, requires = "discard_uncommitted", conflicts_with_all = ["all", "objects", "mode"])]
    pub snapshot_only: bool,

    /// Prepare a baseline of a staged working configuration for a named file infobase.
    #[arg(long, requires_all = ["snapshot_only", "publication_stdio"])]
    pub prepare_merge_baseline: bool,

    /// Use the sources' platform format when a snapshot or baseline command has no pinned version.
    #[arg(long)]
    pub snapshot_platform_from_sources: bool,

    /// Recheck the working-configuration generation for a staged baseline without accepting it.
    #[arg(long, value_name = "UUID", requires = "set", conflicts_with_all = ["accept_merge_baseline", "snapshot_only", "discard_uncommitted", "all", "objects", "mode"])]
    pub check_merge_baseline: Option<uuid::Uuid>,

    /// Remember the staged baseline after a working merge, subject to its generation check.
    #[arg(long, value_name = "UUID", requires = "set", conflicts_with_all = ["snapshot_only", "discard_uncommitted", "all", "objects", "mode"])]
    pub accept_merge_baseline: Option<uuid::Uuid>,

    /// Previous mode key; hidden from help for one release cycle. `incremental` and
    /// `partial` mean the same as no key; `full` is refused in favour of `--force`.
    #[arg(long, hide = true, value_enum)]
    pub mode: Option<PreviousDumpMode>,

    #[command(flatten)]
    pub source_set: SourceSetArg,

    /// Extension name
    #[arg(long)]
    pub extension: Option<String>,

    /// Every configuration and extension set, and a new set src/ext/<Name> declared in
    /// v8project.yaml for each extension of the infobase that has none
    #[arg(long, conflicts_with_all = ["set", "previous_key", "extension", "objects"])]
    pub all: bool,

    /// Partial dump of these objects only; cannot be combined with --force. Use canonical TYPE:NAME selectors; legacy TYPE.NAME selectors are accepted for compatibility.
    #[arg(long = "object")]
    pub objects: Vec<String>,

    /// Replace the whole source tree with the infobase state, removing local edits and extra files
    #[arg(long = "force", alias = "discard-uncommitted")]
    pub discard_uncommitted: bool,
}

/// Значения прежнего ключа `pull --mode`; живут один цикл выпуска и в справке не печатаются.
#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviousDumpMode {
    #[value(hide = true)]
    Full,
    #[value(hide = true)]
    Incremental,
    #[value(hide = true)]
    Partial,
}

impl PreviousDumpMode {
    /// Значение так, как его написали в командной строке.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Incremental => "incremental",
            Self::Partial => "partial",
        }
    }
}

#[derive(Args, Debug)]
pub struct InfobaseArgs {
    #[command(subcommand)]
    pub command: InfobaseCommand,
}

#[derive(Subcommand, Debug)]
pub enum InfobaseCommand {
    /// Verify a real login and report the version of the 1C client
    Check,
    /// Create the infobase and the EDT workspace declared by the project
    Create(InfobaseCreateArgs),
    /// Previous spelling of `download`; hidden for one release cycle
    #[command(hide = true)]
    Configuration(InfobaseConfigurationArgs),
    /// Export the complete infobase to a DT transfer file (not a backup)
    Dump(InfobaseDumpArgs),
    /// Load the complete infobase from a DT transfer file, discarding current data
    Restore(InfobaseRestoreArgs),
}

#[derive(Args, Debug, Clone, Default)]
#[command(
    next_help_heading = "Command options",
    after_help = "Without a source option: create an infobase from this project. With --empty or --input <FILE>: create a new file infobase without project sources. With --from <INFOBASE>: a copy of another infobase declared in v8project.local.yaml, with its data and configuration — the source is snapshotted to a DT image under workPath (it must be free: the runner ends no sessions), and the new infobase is made from that image; the first push after it loads every set in full. A source or a target on a standalone server is refused with a recipe. An existing infobase is refused; --recreate replaces it: a file infobase loses only its top-level 1Cv8* entries, a runner-managed stand over its own PostgreSQL loses its database and its registration; a busy infobase is refused before anything is removed, and a failed creation puts the old infobase back."
)]
pub struct InfobaseCreateArgs {
    /// Create an empty file infobase without importing project sources
    #[arg(long, conflicts_with_all = ["input", "from", "recreate"])]
    pub empty: bool,
    /// Create a file infobase from an applied CF package or a complete DT image
    #[arg(long, value_name = "FILE", conflicts_with_all = ["from", "recreate"])]
    pub input: Option<std::path::PathBuf>,
    /// Declared infobase to copy, with its data and configuration
    #[arg(long, value_name = "INFOBASE")]
    pub from: Option<String>,
    /// Replace the existing infobase of this working copy: remove it, then create it anew
    #[arg(long)]
    pub recreate: bool,
    /// Prepare the selected sources and their dependencies in a new named file infobase
    #[arg(long, value_name = "SET", conflicts_with_all = ["empty", "input", "from", "recreate"])]
    pub source_set: Option<String>,
    /// Disable safe mode for a named extension in the new infobase; repeat for multiple extensions
    #[arg(long = "trust-extension", value_name = "NAME", requires = "source_set")]
    pub trust_extensions: Vec<String>,
}

impl InfobaseCreateArgs {
    pub(crate) fn seeds_a_new_file_base(&self) -> bool {
        self.empty || self.input.is_some()
    }
}

#[derive(Args, Debug)]
pub struct InfobaseConfigurationArgs {
    #[command(subcommand)]
    pub command: InfobaseConfigurationCommand,
}

#[derive(Subcommand, Debug)]
pub enum InfobaseConfigurationCommand {
    /// Export the selected configuration state to a package file
    Export(InfobaseConfigurationExportArgs),
}

#[derive(Args, Debug)]
#[command(
    next_help_heading = "Command options",
    after_help = "Without <SET> and --extension: every configuration and extension set in turn, into the directory --output names (relative to basePath) as <SET>.cf and <SET>.cfe; the infobase is asked which extensions it has, and an extension set it lacks is skipped and named in data.not_installed. A file path without <SET> is refused: name the set, `download <SET> --output <FILE>`. A directory whose packages would land on a source-set directory or workPath, set names that differ only in case and a Windows device name are refused before the platform starts. The walk stops at the first failed set. --dry-run reads nothing from the infobase. A project without configuration or extension sets takes the main configuration into the --output file."
)]
pub struct InfobaseConfigurationExportArgs {
    /// Source set whose configuration is taken: the main configuration or an extension
    #[arg(value_name = "SET", conflicts_with = "extension")]
    pub set: Option<String>,

    /// Configuration state to export: `db` takes the database configuration; without the
    /// key the working state (not database) is taken
    #[arg(
        long,
        value_parser = clap::builder::PossibleValuesParser::new([
            clap::builder::PossibleValue::new("db"),
            // Прежние значения живут один цикл выпуска и в справке не печатаются.
            clap::builder::PossibleValue::new("working").hide(true),
            clap::builder::PossibleValue::new("database").hide(true),
        ]),
    )]
    pub state: Option<String>,

    /// Extension name as the platform knows it; omit to export the main configuration
    #[arg(long)]
    pub extension: Option<String>,

    /// Final CF/CFE output path; without <SET> and --extension, the directory for every package
    #[arg(long)]
    pub output: String,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct InfobaseDumpArgs {
    /// Final DT output path; a DT transfer image is not a database backup
    #[arg(long)]
    pub output: String,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct InfobaseRestoreArgs {
    /// Source DT transfer file
    #[arg(long)]
    pub input: String,

    /// Create a file infobase only if absent. Cluster and standalone targets require --replace
    #[arg(long, conflicts_with = "replace")]
    pub create: bool,

    /// Replace the target data. A file infobase must exist. Required for cluster and standalone targets
    #[arg(long, conflicts_with = "create")]
    pub replace: bool,
}

/// Разбор `--to`: значения и справка — из перечня запроса, иное значение — ошибка разбора.
fn convert_to_parser(
) -> impl clap::builder::TypedValueParser<Value = crate::use_cases::request::ConvertTo> {
    use crate::use_cases::request::ConvertTo;
    use clap::builder::TypedValueParser as _;
    clap::builder::PossibleValuesParser::new(ConvertTo::ALL.map(ConvertTo::as_str)).map(|value| {
        ConvertTo::ALL
            .into_iter()
            .find(|to| to.as_str() == value)
            .expect("the parser accepts only listed values")
    })
}

#[derive(Args, Debug)]
#[command(
    next_help_heading = "Command options",
    after_help = "<SET|FILE>: a .cf/.cfe names a package. A .epf/.erf names an external file unless the argument matches a declared set (./Report.erf always names the file). External files go to XML via batch Designer in a throwaway infobase and require a new --output directory; without it every set is converted. --to picks the target: xml (Designer files), edt (EDT project) or package (.cf/.cfe). Without --to a set goes to the format the project is not in, and a package file goes to xml. Sets in Designer format go to edt or package, sets in EDT format go to xml or package (through xml), a package file goes to xml. A package direction needs no infobase: ibcmd works in the runner's own infobase under workPath, and the answer names the executor in data.provider; without ibcmd the command is refused with kind environment. --to package takes the configuration and extension sets: one named external set is refused, and without <SET> external sets are left out."
)]
pub struct ConvertArgs {
    /// Declared source set, .cf/.cfe package or .epf/.erf external file
    #[arg(value_name = "SET|FILE")]
    pub input: Option<String>,

    /// Previous spelling of the positional source set; hidden from help
    #[arg(
        long = "source-set",
        value_name = "SET",
        hide = true,
        conflicts_with = "input"
    )]
    pub previous_source_set: Option<String>,

    /// Target format: xml, edt or package
    #[arg(long, value_name = "FORMAT", value_parser = convert_to_parser())]
    pub to: Option<crate::use_cases::request::ConvertTo>,

    /// Target root for converted source-set layout, defaults to workPath/convert/out; for a
    /// package file, the directory of its XML files
    #[arg(long)]
    pub output: Option<String>,

    /// Allow replacing files in an explicit output directory
    #[arg(long = "force", alias = "discard-uncommitted")]
    pub discard_uncommitted: bool,
}

#[derive(Args, Debug)]
#[command(
    next_help_heading = "Command options",
    after_help = "Without <SET> and --extension: every source-set in turn — configuration, extensions, external data processors, external reports — into the directory --output names, as <SET>.cf, <SET>.cfe and the directory <SET> for external files. A file path without <SET> is refused: name the set, `make <SET> --output <FILE>`. A directory whose packages would land on a source-set directory or workPath (equal, inside or around it), set names that differ only in case and a Windows device name are refused before the platform starts. The walk stops at the first failed set."
)]
pub struct ArtifactsArgs {
    /// Final output path (.cf/.cfe file or publish directory for external artifacts); without
    /// <SET> and --extension, the directory for every package
    #[arg(long)]
    pub output: String,

    #[command(flatten)]
    pub source_set: SourceSetArg,

    /// Extension name in the infobase for cfe export
    #[arg(long)]
    pub extension: Option<String>,

    /// Recreate the build infobase and load the full sources
    #[arg(long)]
    pub full: bool,
}

#[derive(Args, Debug)]
#[command(
    after_help = "Ветку выбирает format проекта: DESIGNER — /CheckConfig, EDT — проверка проекта.\nБез единого ключа режима выполняется профиль по умолчанию: --thin-client --server\n--unreference-procedures --handlers-existence --empty-handlers --extended-modules-check."
)]
pub struct SyntaxArgs {
    /// Режимы `/CheckConfig`. Без единого ключа выполняется профиль по умолчанию.
    #[command(flatten)]
    pub modes: DesignerConfigSyntaxArgs,
    /// EDT project names
    #[arg(long = "project", help_heading = "Command options")]
    pub projects: Vec<String>,
    /// Прежние имена: приняты один цикл, в справке их нет.
    #[command(subcommand)]
    pub target: Option<SyntaxTarget>,
}

impl SyntaxArgs {
    /// Ключи самой команды рядом с прежним именем не исполняются, поэтому отвергаются.
    pub fn keys_next_to_a_previous_name(&self) -> Option<&'static str> {
        (self.target.is_some()
            && (self.modes != DesignerConfigSyntaxArgs::default() || !self.projects.is_empty()))
        .then_some("check keys cannot be combined with a subcommand; place the keys after its name")
    }
}

#[derive(Subcommand, Debug)]
pub enum SyntaxTarget {
    /// Check configuration via Designer CheckConfig
    #[command(hide = true)]
    DesignerConfig(DesignerConfigSyntaxArgs),
    /// Check modules via Designer CheckConfig module modes
    #[command(hide = true)]
    DesignerModules(DesignerModulesSyntaxArgs),
    /// Check via EDT validate
    #[command(hide = true)]
    Edt {
        /// EDT project names
        #[arg(long = "project")]
        projects: Vec<String>,
    },
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command options")]
pub struct LaunchArgs {
    /// Launch mode. `web` opens infobase.web.url or the managed standalone web client
    #[arg(value_name = "MODE", value_parser = ["designer", "thin", "thick", "ordinary", "mcp", "web"])]
    pub target: String,

    /// Optional client-side MCP scenario to start with the MCP server
    #[arg(value_name = "MCP_SCENARIO", value_parser = ["va"])]
    pub mcp_scenario: Option<String>,

    /// 1C client mode for `launch mcp`
    #[arg(long = "mode", value_parser = ["thin", "thick", "ordinary"])]
    pub mcp_mode: Option<String>,

    #[command(flatten)]
    pub launch: DirectLaunchOptionsArgs,

    /// Attach the client to this 1C debug server as it starts: `/DEBUG -http -attach
    /// /DEBUGGERURL <URL>`; the address `debug-server start` answered. Not for designer or web
    #[arg(long = "debug", value_name = "URL")]
    pub debug: Option<String>,

    /// Open the prepared web publication with HTTP debug auto-attachment (`launch web` only)
    #[arg(long, value_name = "DEBUGGER_URL", conflicts_with = "debug")]
    pub web_debug: Option<String>,

    /// Which address opens the base: `web` for infobase.web.url, `connection` for
    /// infobase.connection. Thin client only; the default is infobase.connection, or
    /// infobase.web.url when no connection string is declared
    #[arg(long = "via", value_parser = ["web", "connection"])]
    pub via: Option<String>,

    /// JSON config path for onec-client-mcp-devkit `/C runMcp=<FILE>`
    #[arg(long = "mcp-config")]
    pub mcp_config: Option<String>,

    /// Port override for onec-client-mcp-devkit `/C ...;mcpPort=<PORT>`
    #[arg(long = "mcp-port")]
    pub mcp_port: Option<u16>,

    /// Wait until the client MCP HTTP endpoint is initialized and tools/list succeeds
    #[arg(long = "wait-ready")]
    pub wait_ready: bool,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
#[command(next_help_heading = "Command options")]
pub struct LaunchOptionsArgs {
    /// Value for `/C`
    #[arg(long = "c")]
    pub c: Option<String>,
    /// Value for `/Execute`
    #[arg(long)]
    pub execute: Option<String>,
    /// Enables `/UsePrivilegedMode`
    #[arg(long = "use-privileged-mode")]
    pub use_privileged_mode: bool,
    /// User-provided `/Out` path allowed only for direct launch
    #[arg(long)]
    pub output: Option<String>,
    /// Additional raw launch arguments appended after typed launch keys
    #[arg(long = "raw-key")]
    pub raw_keys: Vec<String>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
#[command(next_help_heading = "Command options")]
pub struct DirectLaunchOptionsArgs {
    #[command(flatten)]
    pub common: LaunchOptionsArgs,
    /// Let 1C handle interactive login without the credentials saved in the project profile
    #[arg(long)]
    pub interactive_login: bool,
    /// Capture client stderr to this path while waiting for a thin client to exit
    #[arg(long = "stderr-output")]
    pub stderr_output: Option<String>,
    /// Wait for a thin launch with --execute <file.epf> or --c=<value> to exit
    #[arg(long = "wait-for-exit")]
    pub wait_for_exit: bool,
    /// Maximum wait time in milliseconds for --wait-for-exit
    #[arg(long = "wait-timeout-ms")]
    pub wait_timeout_ms: Option<u64>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
#[command(next_help_heading = "Command options")]
pub struct DesignerConfigSyntaxArgs {
    #[arg(long)]
    pub config_log_integrity: bool,
    #[arg(long)]
    pub incorrect_references: bool,
    #[arg(long)]
    pub thin_client: bool,
    #[arg(long)]
    pub web_client: bool,
    #[arg(long)]
    pub mobile_client: bool,
    #[arg(long)]
    pub server: bool,
    #[arg(long)]
    pub external_connection: bool,
    #[arg(long)]
    pub external_connection_server: bool,
    #[arg(long)]
    pub mobile_app_client: bool,
    #[arg(long)]
    pub mobile_app_server: bool,
    #[arg(long)]
    pub thick_client_managed_application: bool,
    #[arg(long)]
    pub thick_client_server_managed_application: bool,
    #[arg(long)]
    pub thick_client_ordinary_application: bool,
    #[arg(long)]
    pub thick_client_server_ordinary_application: bool,
    #[arg(long)]
    pub mobile_client_digi_sign: bool,
    #[arg(long)]
    pub distributive_modules: bool,
    #[arg(long)]
    pub unreference_procedures: bool,
    #[arg(long)]
    pub handlers_existence: bool,
    #[arg(long)]
    pub empty_handlers: bool,
    #[arg(long)]
    pub extended_modules_check: bool,
    #[arg(long, requires = "extended_modules_check")]
    pub check_use_synchronous_calls: bool,
    #[arg(long, requires = "extended_modules_check")]
    pub check_use_modality: bool,
    #[arg(long)]
    pub unsupported_functional: bool,
    #[arg(long, conflicts_with = "all_extensions")]
    pub extension: Option<String>,
    #[arg(long)]
    pub all_extensions: bool,
}

#[derive(Args, Debug, Clone)]
#[command(next_help_heading = "Command options")]
pub struct DesignerModulesSyntaxArgs {
    #[arg(long)]
    pub thin_client: bool,
    #[arg(long)]
    pub web_client: bool,
    #[arg(long)]
    pub server: bool,
    #[arg(long)]
    pub external_connection: bool,
    #[arg(long)]
    pub thick_client_ordinary_application: bool,
    #[arg(long)]
    pub mobile_app_client: bool,
    #[arg(long)]
    pub mobile_app_server: bool,
    #[arg(long)]
    pub mobile_client: bool,
    #[arg(long)]
    pub extended_modules_check: bool,
    #[arg(long, conflicts_with = "all_extensions")]
    pub extension: Option<String>,
    #[arg(long)]
    pub all_extensions: bool,
}

#[cfg(test)]
mod tests {
    use super::{
        ArtifactsArgs, Cli, Command, DirectLaunchOptionsArgs, ExtensionsArgs, InfobaseArgs,
        InfobaseCommand, InfobaseCreateArgs, LaunchArgs, LoadArgs, SyntaxTarget, TestArgs,
        TestLaunchOptionsArgs, TestRunner, TestScope,
    };
    use clap::Parser;

    #[test]
    fn push_and_launch_reject_removed_options() {
        for args in [
            ["push", "main", "--prepare-launch"],
            ["push", "main", "--require-scope-stdin"],
            ["launch", "thin", "--after-push=unused"],
        ] {
            let error = Cli::try_parse_from(std::iter::once("v8-runner").chain(args)).unwrap_err();
            assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
        }
    }

    #[test]
    fn syntax_config_extension_conflicts_with_all_extensions() {
        let result = Cli::try_parse_from([
            "v8-runner",
            "syntax",
            "designer-config",
            "--extension",
            "Ext",
            "--all-extensions",
        ]);

        assert!(result.is_err());
    }

    #[test]
    fn syntax_config_sync_calls_require_extended_modules_check() {
        let result = Cli::try_parse_from([
            "v8-runner",
            "syntax",
            "designer-config",
            "--check-use-synchronous-calls",
        ]);

        assert!(result.is_err());
    }

    /// Имя `init` перешло к подготовке проекта, а создание базы живёт под
    /// `infobase create`: это единственное имя словаря без синонима.
    #[test]
    fn init_prepares_the_project_and_the_infobase_is_created_by_its_own_command() {
        let cli = Cli::try_parse_from(["v8-runner", "init"]).expect("parse");
        assert!(matches!(cli.command, Command::ConfigInit(_)));

        let cli = Cli::try_parse_from(["v8-runner", "infobase", "create"]).expect("parse");
        assert!(matches!(
            cli.command,
            Command::Infobase(InfobaseArgs {
                command: InfobaseCommand::Create(InfobaseCreateArgs {
                    from: None,
                    recreate: false,
                    ..
                }),
            })
        ));

        let cli = Cli::try_parse_from(["v8-runner", "infobase", "create", "--from", "upstream"])
            .expect("parse");
        assert!(matches!(
            cli.command,
            Command::Infobase(InfobaseArgs {
                command: InfobaseCommand::Create(InfobaseCreateArgs {
                    from: Some(ref name),
                    ..
                }),
            }) if name == "upstream"
        ));
    }

    /// Прежние имена принимаются и в справке не печатаются.
    #[test]
    fn a_previous_command_name_is_accepted_as_a_hidden_synonym() {
        for (previous, expected) in [
            ("build", "push"),
            ("dump", "pull"),
            ("load", "upload"),
            ("syntax", "check"),
            ("bootstrap", "clone"),
        ] {
            let cli = Cli::try_parse_from(["v8-runner", previous, "--help"]);
            // `--help` прерывает разбор, но имя уже разрешено: ошибка печатает новое имя.
            let rendered = cli.expect_err("help exits with an error kind").to_string();
            assert!(rendered.contains(expected), "{previous}: {rendered}");
            assert!(
                !rendered.contains(&format!("v8-runner {previous}")),
                "{rendered}"
            );
        }
    }

    #[test]
    fn clone_defaults_to_src_cf() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "clone",
            "--from",
            "File=source-ib",
            "--platform-version",
            "8.3.27",
        ])
        .expect("parse clone");

        let Command::Bootstrap(args) = cli.command else {
            panic!("expected clone");
        };
        assert_eq!(args.source_dir, "src/cf");
    }

    #[test]
    fn parses_version_command() {
        let cli = Cli::try_parse_from(["v8-runner", "version"]).expect("parse");
        assert!(matches!(cli.command, Command::Version));
    }

    #[test]
    fn parses_extensions_command_with_names() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "extensions",
            "--name",
            "client_mcp",
            "--name",
            "tests",
        ])
        .expect("parse");

        match cli.command {
            Command::Extensions(ExtensionsArgs {
                names,
                command,
                installed_names,
            }) => {
                assert!(command.is_none());
                assert_eq!(names, vec!["client_mcp", "tests"]);
                assert!(installed_names.is_empty());
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_explicit_extension_targets_and_preview() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "extensions",
            "--installed-name",
            "YAXUNIT",
            "--name",
            "tests",
            "--installed-name",
            "Другое",
            "--dry-run",
        ])
        .expect("parse");
        let preview = cli.dry_run;
        let Command::Extensions(args) = cli.command else {
            panic!("unexpected command");
        };
        assert_eq!(args.names, ["tests"]);
        assert_eq!(args.installed_names, ["YAXUNIT", "Другое"]);
        assert!(preview);
        assert!(args.command.is_none());
    }

    #[test]
    fn extension_parent_options_cannot_be_ignored_by_subcommands() {
        for arguments in [
            vec!["--name", "tests", "list"],
            vec!["--installed-name", "YAXUNIT", "list"],
            vec!["--installed-name", "YAXUNIT", "delete", "--name", "Other"],
        ] {
            let cli = Cli::try_parse_from(["v8-runner", "extensions"].into_iter().chain(arguments))
                .expect("parse before semantic validation");
            let Command::Extensions(args) = cli.command else {
                panic!("unexpected command");
            };
            assert!(args.validate_property_options().is_err());
        }
        // Ключ превью стал глобальным: перед подкомандой он значит то же, что после неё.
        let cli = Cli::try_parse_from([
            "v8-runner",
            "extensions",
            "--dry-run",
            "delete",
            "--name",
            "Other",
        ])
        .expect("parse");
        assert!(cli.dry_run);
        let Command::Extensions(args) = cli.command else {
            panic!("unexpected command");
        };
        assert!(args.validate_property_options().is_ok());
        // Global transport/config options still work before and after a subcommand.
        let cli = Cli::try_parse_from([
            "v8-runner",
            "extensions",
            "--json-message",
            "list",
            "--config",
            "v8project.yaml",
            "--dry-run",
        ])
        .expect("global options with subcommand");
        let Command::Extensions(args) = cli.command else {
            panic!("unexpected command");
        };
        assert!(args.validate_property_options().is_ok());
    }

    #[test]
    fn parses_load_command_with_default_mode() {
        let cli = Cli::try_parse_from(["v8-runner", "load", "--path", "dist/main.cf"])
            .expect("parse load");

        match cli.command {
            Command::Load(
                ref args @ LoadArgs {
                    ref mode,
                    ref settings,
                    ref extension,
                    ref vendor_name,
                    ..
                },
            ) => {
                assert_eq!(args.artifact_path(), Some("dist/main.cf"));
                assert_eq!(mode, "load");
                assert!(settings.is_none());
                assert!(extension.is_none());
                assert!(vendor_name.is_none());
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_load_command_with_merge_mode() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "load",
            "--path",
            "dist/ext.cfe",
            "--mode",
            "merge",
            "--settings",
            "merge.xml",
            "--extension",
            "SalesAddon",
        ])
        .expect("parse load merge");

        match cli.command {
            Command::Load(
                ref args @ LoadArgs {
                    ref mode,
                    ref settings,
                    ref extension,
                    ..
                },
            ) => {
                assert_eq!(args.artifact_path(), Some("dist/ext.cfe"));
                assert_eq!(mode, "merge");
                assert_eq!(settings.as_deref(), Some("merge.xml"));
                assert_eq!(extension.as_deref(), Some("SalesAddon"));
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_test_yaxunit_module_command() {
        let cli = Cli::try_parse_from(["v8-runner", "test", "yaxunit", "module", "Foo"])
            .expect("parse test yaxunit");

        match cli.command {
            Command::Test(args) => {
                assert!(!args.full);
                assert_eq!(args.launch.raw_keys, Vec::<String>::new());
                match args.runner {
                    TestRunner::Yaxunit(yaxunit) => {
                        assert!(
                            matches!(yaxunit.scope, Some(TestScope::Module { name }) if name == "Foo")
                        );
                    }
                    _ => panic!("unexpected test runner"),
                }
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_scoped_yaxunit_with_prepared_debug_server_and_exact_rerun_cases() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "--infobase",
            "origin",
            "--json-message",
            "test",
            "yaxunit",
            "--source-set",
            "Tests",
            "--debug",
            "http://127.0.0.1:12961",
            "rerun",
            "--retain-junit",
            "--test",
            "Проверка.Ошибка.Сервер",
            "--test",
            "Проверка.Другой",
        ])
        .expect("parse scoped rerun");
        let Command::Test(TestArgs {
            runner: TestRunner::Yaxunit(args),
            ..
        }) = cli.command
        else {
            panic!("expected YAxUnit");
        };
        assert_eq!(cli.infobase.as_deref(), Some("origin"));
        assert_eq!(args.source_set.as_deref(), Some("Tests"));
        assert!(args.retain_junit);
        assert_eq!(args.debug.as_deref(), Some("http://127.0.0.1:12961"));
        assert!(matches!(
            args.scope,
            Some(TestScope::Rerun { tests }) if tests == ["Проверка.Ошибка.Сервер", "Проверка.Другой"]
        ));
    }

    #[test]
    fn parses_test_va_command() {
        let cli = Cli::try_parse_from(["v8-runner", "test", "va"]).expect("parse test va");

        match cli.command {
            Command::Test(args) => {
                assert!(matches!(args.runner, TestRunner::Va(_)));
                assert_eq!(args.launch, TestLaunchOptionsArgs::default());
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_test_va_filter_options() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "test",
            "va",
            "--feature",
            "login",
            "--filter-tag",
            "@smoke",
            "--ignore-tag",
            "@draft",
            "--scenario-filter",
            "Проверка логина",
        ])
        .expect("parse test va filters");

        match cli.command {
            Command::Test(args) => match args.runner {
                TestRunner::Va(va) => {
                    assert_eq!(va.features_to_run, ["login"]);
                    assert_eq!(va.filter_tags, ["@smoke"]);
                    assert_eq!(va.ignore_tags, ["@draft"]);
                    assert_eq!(va.scenario_filter, ["Проверка логина"]);
                }
                _ => panic!("unexpected test runner"),
            },
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_test_command_with_launch_options() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "test",
            "--use-privileged-mode",
            "--raw-key",
            "/WA-",
            "yaxunit",
            "all",
        ])
        .expect("parse test");

        match cli.command {
            Command::Test(args) => {
                assert_eq!(
                    args.launch,
                    TestLaunchOptionsArgs {
                        use_privileged_mode: true,
                        raw_keys: vec!["/WA-".to_owned()],
                    }
                );
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_launch_command_with_typed_and_raw_keys() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "launch",
            "ordinary",
            "--c",
            "DoWork",
            "--execute",
            "tool.epf",
            "--use-privileged-mode",
            "--output",
            "launch.log",
            "--raw-key",
            "/WA-",
            "--raw-key",
            "/DisplayAllFunctions",
        ])
        .expect("parse launch");

        match cli.command {
            Command::Launch(LaunchArgs {
                target,
                launch,
                mcp_scenario,
                mcp_mode,
                mcp_config,
                mcp_port,
                wait_ready,
                via: _,
                debug: _,
                web_debug: _,
            }) => {
                assert_eq!(target, "ordinary");
                assert_eq!(launch.common.c.as_deref(), Some("DoWork"));
                assert_eq!(launch.common.execute.as_deref(), Some("tool.epf"));
                assert!(launch.common.use_privileged_mode);
                assert_eq!(launch.common.output.as_deref(), Some("launch.log"));
                assert_eq!(launch.common.raw_keys, vec!["/WA-", "/DisplayAllFunctions"]);
                assert_eq!(mcp_scenario, None);
                assert_eq!(mcp_mode, None);
                assert_eq!(mcp_config, None);
                assert_eq!(mcp_port, None);
                assert!(!wait_ready);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_global_json_message_flag() {
        let cli = Cli::try_parse_from(["v8-runner", "--json-message", "build"]).expect("parse");
        assert!(cli.json_message);
    }

    #[test]
    fn parses_config_init_output_override() {
        let cli = Cli::try_parse_from(["v8-runner", "config", "init", "--output", "custom.yaml"])
            .expect("parse config init");

        match cli.command {
            Command::Config(config) => match config.command {
                super::ConfigCommand::Init(args) => {
                    assert_eq!(args.output.as_deref(), Some("custom.yaml"));
                }
            },
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_launch_command_with_positional_mode() {
        let cli = Cli::try_parse_from(["v8-runner", "launch", "designer"]).expect("parse launch");

        match cli.command {
            Command::Launch(LaunchArgs {
                target,
                launch,
                mcp_scenario,
                mcp_mode,
                mcp_config,
                mcp_port,
                wait_ready,
                via: _,
                debug: _,
                web_debug: _,
            }) => {
                assert_eq!(target, "designer");
                assert_eq!(launch, DirectLaunchOptionsArgs::default());
                assert_eq!(mcp_scenario, None);
                assert_eq!(mcp_mode, None);
                assert_eq!(mcp_config, None);
                assert_eq!(mcp_port, None);
                assert!(!wait_ready);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_launch_dry_run_flag() {
        let cli = Cli::try_parse_from(["v8-runner", "launch", "thin", "--dry-run"])
            .expect("parse launch preview");

        let preview = cli.dry_run;
        match cli.command {
            Command::Launch(args) => {
                assert_eq!(args.target, "thin");
                assert!(preview);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_launch_mcp_command_with_mcp_options() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "launch",
            "mcp",
            "va",
            "--mode",
            "ordinary",
            "--mcp-config",
            "mcp-conf.json",
            "--mcp-port",
            "9876",
            "--wait-ready",
        ])
        .expect("parse launch");

        match cli.command {
            Command::Launch(LaunchArgs {
                target,
                launch,
                mcp_scenario,
                mcp_mode,
                mcp_config,
                mcp_port,
                wait_ready,
                via: _,
                debug: _,
                web_debug: _,
            }) => {
                assert_eq!(target, "mcp");
                assert_eq!(launch, DirectLaunchOptionsArgs::default());
                assert_eq!(mcp_scenario.as_deref(), Some("va"));
                assert_eq!(mcp_mode.as_deref(), Some("ordinary"));
                assert_eq!(mcp_config.as_deref(), Some("mcp-conf.json"));
                assert_eq!(mcp_port, Some(9876));
                assert!(wait_ready);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn syntax_modules_all_extensions_conflicts_with_extension() {
        let result = Cli::try_parse_from([
            "v8-runner",
            "syntax",
            "designer-modules",
            "--server",
            "--extension",
            "Ext",
            "--all-extensions",
        ]);

        assert!(result.is_err());
    }

    #[test]
    fn syntax_config_accepts_zero_mode_flags() {
        let cli = Cli::try_parse_from(["v8-runner", "syntax", "designer-config"])
            .expect("parse syntax config");

        match cli.command {
            Command::Syntax(args) => match args.target.expect("hidden synonym") {
                SyntaxTarget::DesignerConfig(config) => {
                    assert!(!config.server);
                    assert!(!config.all_extensions);
                }
                _ => panic!("unexpected syntax target"),
            },
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_make_cf_command() {
        let cli = Cli::try_parse_from(["v8-runner", "make", "--output", "dist/main.cf"])
            .expect("parse make");

        match cli.command {
            Command::Artifacts(ArtifactsArgs {
                output,
                source_set,
                extension,
                full: _,
            }) => {
                assert_eq!(output, "dist/main.cf");
                assert!(source_set.name().is_none());
                assert!(extension.is_none());
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_convert_without_source_set() {
        let cli = Cli::try_parse_from(["v8-runner", "convert"]).expect("parse convert");

        match cli.command {
            Command::Convert(args) => {
                assert!(!args.discard_uncommitted);
                assert!(args.input.is_none());
                assert!(args.previous_source_set.is_none());
                assert!(args.to.is_none());
                assert!(args.output.is_none());
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_convert_with_source_set() {
        let cli = Cli::try_parse_from(["v8-runner", "convert", "--source-set", "ext-sales"])
            .expect("parse convert");

        match cli.command {
            Command::Convert(args) => {
                assert!(!args.discard_uncommitted);
                assert!(args.input.is_none());
                assert_eq!(args.previous_source_set.as_deref(), Some("ext-sales"));
                assert!(args.output.is_none());
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_convert_with_output_root() {
        let cli = Cli::try_parse_from(["v8-runner", "convert", "--output", "tests/fixtures/edt"])
            .expect("parse convert");

        match cli.command {
            Command::Convert(args) => {
                assert!(!args.discard_uncommitted);
                assert!(args.input.is_none());
                assert_eq!(args.output.as_deref(), Some("tests/fixtures/edt"));
            }
            _ => panic!("unexpected command"),
        }
    }

    /// `--to` принимает ровно три значения; иное — отказ разбора.
    #[test]
    fn convert_to_takes_xml_edt_or_package() {
        for value in ["xml", "edt", "package"] {
            let cli = Cli::try_parse_from(["v8-runner", "convert", "main.cf", "--to", value])
                .expect("parse convert --to");
            match cli.command {
                Command::Convert(args) => {
                    assert_eq!(args.input.as_deref(), Some("main.cf"));
                    assert_eq!(args.to.map(|to| to.as_str()), Some(value));
                }
                _ => panic!("unexpected command"),
            }
        }
        Cli::try_parse_from(["v8-runner", "convert", "--to", "cf"])
            .expect_err("cf is not a target format");
    }

    #[test]
    fn parses_make_cfe_command_with_extension_and_source_set() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "make",
            "--output",
            "dist/ext.cfe",
            "--source-set",
            "ext-sales",
            "--extension",
            "SalesAddon",
        ])
        .expect("parse make");

        match cli.command {
            Command::Artifacts(ArtifactsArgs {
                output,
                source_set,
                extension,
                full: _,
            }) => {
                assert_eq!(output, "dist/ext.cfe");
                assert_eq!(source_set.name(), Some("ext-sales"));
                assert_eq!(extension.as_deref(), Some("SalesAddon"));
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_artifacts_alias_command() {
        let cli = Cli::try_parse_from(["v8-runner", "artifacts", "--output", "dist/main.cf"])
            .expect("parse artifacts alias");

        assert!(matches!(cli.command, Command::Artifacts(_)));
    }

    #[test]
    fn parses_infobase_configuration_export_contract() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "infobase",
            "configuration",
            "export",
            "--state",
            "database",
            "--extension",
            "SalesAddon",
            "--output",
            "dist/sales.cfe",
        ])
        .expect("parse configuration export");

        match cli.command {
            Command::Infobase(args) => match args.command {
                super::InfobaseCommand::Configuration(configuration) => {
                    match configuration.command {
                        super::InfobaseConfigurationCommand::Export(export) => {
                            assert_eq!(export.state.as_deref(), Some("database"));
                            assert_eq!(export.extension.as_deref(), Some("SalesAddon"));
                            assert_eq!(export.output, "dist/sales.cfe");
                        }
                    }
                }
                _ => panic!("unexpected infobase command"),
            },
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_infobase_dump_contract() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "infobase",
            "dump",
            "--output",
            "dist/snapshot.dt",
        ])
        .expect("parse infobase dump");

        match cli.command {
            Command::Infobase(args) => match args.command {
                super::InfobaseCommand::Dump(dump) => {
                    assert_eq!(dump.output, "dist/snapshot.dt");
                }
                _ => panic!("unexpected infobase command"),
            },
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn parses_infobase_restore_contract() {
        let cli = Cli::try_parse_from([
            "v8-runner",
            "infobase",
            "restore",
            "--input",
            "dist/snapshot.dt",
            "--replace",
            "--dry-run",
        ])
        .expect("parse infobase restore");

        let preview = cli.dry_run;
        match cli.command {
            Command::Infobase(args) => match args.command {
                super::InfobaseCommand::Restore(restore) => {
                    assert_eq!(restore.input, "dist/snapshot.dt");
                    assert!(!restore.create);
                    assert!(restore.replace);
                    assert!(preview);
                }
                _ => panic!("unexpected infobase command"),
            },
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn infobase_restore_rejects_both_target_modes_at_once() {
        let result = Cli::try_parse_from([
            "v8-runner",
            "infobase",
            "restore",
            "--input",
            "dist/snapshot.dt",
            "--create",
            "--replace",
        ]);

        assert!(result.is_err());
    }

    #[test]
    fn infobase_restore_requires_an_input() {
        let result = Cli::try_parse_from(["v8-runner", "infobase", "restore", "--replace"]);

        assert!(result.is_err());
    }

    #[test]
    fn infobase_configuration_export_rejects_unknown_state() {
        let result = Cli::try_parse_from([
            "v8-runner",
            "infobase",
            "configuration",
            "export",
            "--state",
            "current",
            "--output",
            "dist/main.cf",
        ]);

        assert!(result.is_err());
    }

    /// Скрытые служебные подкоманды (путь, имя): сторож живого агента (#577) и фоновое удаление
    /// прежнего дерева (#616).
    const INTERNAL_COMMANDS: &[(&[&str], &str)] = &[(&["agent"], "keeper"), (&[], "remove-backup")];

    /// Скрытое имя дерева разбора: где живёт, что скрыто и чьё оно, если это псевдоним.
    type Hidden = (Vec<String>, crate::cli::synonyms::Previous, Option<String>);

    fn collect_hidden(command: &'static clap::Command, path: &[String], hidden: &mut Vec<Hidden>) {
        use crate::cli::synonyms::Previous;
        for argument in command.get_arguments() {
            let Some(long) = argument.get_long() else {
                assert!(
                    !argument.is_hide_set(),
                    "{path:?}: a hidden positional argument"
                );
                continue;
            };
            if argument.is_hide_set() {
                hidden.push((path.to_vec(), Previous::Key(long), None));
                continue;
            }
            let visible = argument.get_visible_aliases().unwrap_or_default();
            for alias in argument.get_all_aliases().unwrap_or_default() {
                if !visible.contains(&alias) {
                    hidden.push((
                        path.to_vec(),
                        Previous::Key(alias),
                        Some(format!("--{long}")),
                    ));
                }
            }
            for value in argument.get_possible_values() {
                if value.is_hide_set() {
                    hidden.push((
                        path.to_vec(),
                        Previous::Value {
                            key: long,
                            // Значения разборщик отдаёт собственными: имя живёт
                            // столько же, сколько дерево, только после утечки.
                            value: Box::leak(value.get_name().to_owned().into_boxed_str()),
                        },
                        None,
                    ));
                }
            }
        }
        for subcommand in command.get_subcommands() {
            let name = subcommand.get_name();
            // Служебные подкоманды раннер зовёт сам: это не прежние имена, и перечня
            // синонимов они не касаются.
            if INTERNAL_COMMANDS
                .iter()
                .any(|(at, internal)| *at == path && *internal == name)
            {
                continue;
            }
            if subcommand.is_hide_set() {
                hidden.push((path.to_vec(), Previous::Command(name), None));
                continue;
            }
            let visible = subcommand.get_visible_aliases().collect::<Vec<_>>();
            for alias in subcommand.get_all_aliases() {
                if !visible.contains(&alias) {
                    hidden.push((
                        path.to_vec(),
                        Previous::Command(alias),
                        Some(name.to_owned()),
                    ));
                }
            }
            let mut inner = path.to_vec();
            inner.push(name.to_owned());
            collect_hidden(subcommand, &inner, hidden);
        }
    }

    /// Перечень прежних имён и скрытое в разборе совпадают в обе стороны: скрытое имя без
    /// строки перечня проскочило бы мимо стража справки, строка без скрытого имени — пустое
    /// обещание. Скрытый псевдоним отвечает той записью словаря, которую называет перечень.
    #[test]
    fn the_synonym_table_names_every_hidden_name_of_the_parser() {
        use crate::cli::synonyms::SYNONYMS;
        use clap::CommandFactory;
        use std::collections::BTreeSet;

        // Имена перечня — `'static`, и дерево разбора живёт столько же.
        let parser: &'static clap::Command = Box::leak(Box::new(Cli::command()));
        let mut hidden = Vec::new();
        collect_hidden(parser, &[], &mut hidden);

        let in_parser = hidden
            .iter()
            .map(|(path, previous, _)| (path.clone(), *previous))
            .collect::<BTreeSet<_>>();
        let in_table = SYNONYMS
            .iter()
            .map(|synonym| {
                (
                    synonym
                        .command
                        .iter()
                        .map(|name| (*name).to_owned())
                        .collect::<Vec<_>>(),
                    synonym.previous,
                )
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(in_table.len(), SYNONYMS.len(), "a synonym is listed twice");
        assert_eq!(
            in_parser.difference(&in_table).collect::<Vec<_>>(),
            Vec::<&(Vec<String>, crate::cli::synonyms::Previous)>::new(),
            "hidden in the parser but missing from src/cli/synonyms.rs"
        );
        assert_eq!(
            in_table.difference(&in_parser).collect::<Vec<_>>(),
            Vec::<&(Vec<String>, crate::cli::synonyms::Previous)>::new(),
            "listed in src/cli/synonyms.rs but not hidden in the parser"
        );

        for (path, previous, owner) in &hidden {
            let synonym = SYNONYMS
                .iter()
                .find(|synonym| synonym.command == path.as_slice() && synonym.previous == *previous)
                .expect("matched above");
            match owner {
                Some(owner) => assert_eq!(
                    synonym.current, owner,
                    "{path:?} {previous:?} is an alias of {owner}"
                ),
                None => assert!(!synonym.current.is_empty(), "{path:?} {previous:?}"),
            }
        }
    }
}
