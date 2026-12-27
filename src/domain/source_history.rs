//! A position is meaningful only for a specific source binding and observation epoch.
use serde::{Deserialize, Serialize};

#[derive(schemars::JsonSchema, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Position {
    #[schemars(length(min = 1, max = 256))]
    pub epoch: String,
    pub number: u64,
}

#[derive(schemars::JsonSchema, Debug, Serialize)]
pub(crate) struct Query {
    pub binding: String,
    pub source_set: String,
    pub root: String,
    #[schemars(regex(pattern = "^(Push|ProjectRootPush|Build)$"))]
    pub scope: String,
    pub position: Option<Position>,
}

#[derive(Debug)]
pub(crate) enum HistoryReply {
    Project(Project),
    Watch {
        base: Option<Position>,
        position: Position,
        paths: Vec<String>,
    },
}

#[derive(schemars::JsonSchema, Debug)]
pub(crate) struct Project {
    pub base: Option<Position>,
    pub position: Position,
    pub entries: Vec<(String, Option<String>)>,
}

#[derive(schemars::JsonSchema, Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Project,
    Scan,
    Metadata,
    Unavailable,
}

#[derive(schemars::JsonSchema, Debug, Clone, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Analysis {
    pub binding: String,
    pub source_set: String,
    pub mode: Mode,
    pub checked: Option<Position>,
    pub stored: Option<Position>,
    pub hashed: u64,
    pub reused: u64,
}
