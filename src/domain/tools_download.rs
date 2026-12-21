use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExtensionInstallMode {
    Sources,
    Artifacts,
}

/// Какой выпуск инструмента брать.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolReleaseChannel {
    /// Выпуск, который GitHub отдаёт как `releases/latest`; pre-release туда не попадает.
    Latest,
    /// Наибольшая версия среди всех опубликованных выпусков, pre-release тоже.
    NewestIncludingPrerelease,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDownloadTarget {
    Yaxunit,
    VanessaAutomationSingle,
    ClientMcp,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ToolsDownloadResult {
    pub ok: bool,
    pub tool: String,
    pub mode: String,
    pub destinations: Vec<ToolDownloadDestination>,
    pub config_path: PathBuf,
    pub local_config_path: PathBuf,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct ToolDownloadDestination {
    pub tool: String,
    pub tag: String,
    pub source: String,
    pub path: PathBuf,
    pub config: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct PinnedToolsDownloadResult {
    pub mode: PinnedDownloadMode,
    pub tool: PinnedTool,
    pub tag: String,
    pub asset: PinnedToolAsset,
    pub artifact: PinnedToolArtifact,
    pub reused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DownloadReason {
    ReleaseNotFound,
    AssetNotFound,
    DownloadUnavailable,
    ChecksumMismatch,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PinnedDownloadMode {
    CacheOnly,
}

#[derive(Debug, Clone, Copy, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PinnedTool {
    Vanessa,
    Yaxunit,
    #[serde(rename = "client-mcp")]
    ClientMcp,
}

impl PinnedTool {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Vanessa => "vanessa",
            Self::Yaxunit => "yaxunit",
            Self::ClientMcp => "client-mcp",
        }
    }
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct PinnedToolAsset {
    pub id: u64,
    pub name: String,
    pub sha256: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct PinnedToolArtifact {
    pub path: PathBuf,
    pub sha256: String,
}
