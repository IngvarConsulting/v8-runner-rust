use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Issue {
    Module(ModuleIssue),
    Object(ObjectIssue),
    Edt(EdtIssue),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct ModuleIssue {
    pub occurrences: Vec<Occurrence>,
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub message: String,
    pub severity: IssueSeverity,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct ObjectIssue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subsystem: Option<String>,
    pub occurrences: Vec<Occurrence>,
    pub object: String,
    pub message: String,
    pub severity: IssueSeverity,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct EdtIssue {
    pub occurrences: Vec<Occurrence>,
    pub source_set: Option<String>,
    pub project: Option<String>,
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub message: String,
    pub severity: IssueSeverity,
    pub check: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, schemars::JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IssueSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct Occurrence {
    #[schemars(required, extend("type" = ["string", "null"]))]
    pub context: Option<String>,
    pub count: usize,
}

impl Issue {
    pub fn occurrences(&self) -> &[Occurrence] {
        match self {
            Self::Module(issue) => &issue.occurrences,
            Self::Object(issue) => &issue.occurrences,
            Self::Edt(issue) => &issue.occurrences,
        }
    }
}
