//! A position is meaningful only for a specific source binding and observation epoch.
use serde::{Deserialize, Serialize};

#[derive(schemars::JsonSchema, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Position {
    pub epoch: String,
    pub number: u64,
}

#[derive(schemars::JsonSchema, Debug, Serialize)]
pub(crate) struct Query {
    pub binding: String,
    pub source_set: String,
    pub position: Option<Position>,
}

#[derive(schemars::JsonSchema, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Event {
    pub number: u64,
    pub path: String,
}

#[derive(schemars::JsonSchema, Debug, Deserialize)]
pub(crate) struct Interval {
    pub epoch: String,
    pub from: u64,
    pub to: u64,
    pub complete: bool,
    pub events: Vec<Event>,
}

#[derive(schemars::JsonSchema, Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    Git,
    Scan,
    Metadata,
    History,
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
    pub hashed: usize,
    pub reused: usize,
}
