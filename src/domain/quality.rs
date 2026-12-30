//! One row per planned step. Analyzer totals are projections, never extra steps.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub(crate) struct Summary {
    pub(crate) run_id: String,
    pub(crate) decision: String,
    pub(crate) duration_ms: u64,
    pub(crate) statuses: std::collections::BTreeMap<String, usize>,
    pub(crate) tests: u64,
    pub(crate) findings: u64,
    pub(crate) unavailable: usize,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub run_id: String,
    pub revision: Option<String>,
    pub profile: String,
    pub started_at: chrono::DateTime<chrono::FixedOffset>,
    pub duration_ms: u64,
    pub steps: Vec<Step>,
    #[serde(default)]
    #[serde(serialize_with = "serialize_results")]
    pub results: Vec<Outcome>,
    #[serde(default)]
    pub modules: Vec<Module>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allure: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Module {
    pub revision: String,
    pub object: String,
    pub source_set: String,
    #[serde(with = "source_text")]
    pub text: std::sync::Arc<str>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    pub id: String,
    pub name: String,
    pub group: String,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_command: Option<String>,
    pub analyzer: Option<String>,
    pub source_set: Option<String>,
    #[serde(default)]
    pub limits: BTreeMap<String, u64>,
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Completed,
    Failed,
    Skipped,
    Blocked,
    Cancelled,
    Unfinished,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
            Self::Unfinished => "unfinished",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Finding {
    pub object: String,
    pub rule: String,
    pub message: String,
    pub severity: String,
    pub line: Option<u64>,
    pub column: Option<u64>,
    pub excluded: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    pub name: String,
    pub status: String,
}

// Portable subset of launch diagnostics. Never persist arbitrary launch data.
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EpfWaitStatus {
    Rejected,
    ConfirmationRequired,
    TimedOut,
    Cancelled,
    WaitFailed,
    Exited,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) enum EpfEvent {
    #[serde(rename = "access_denied")]
    AccessDenied,
    #[serde(rename = "invalid_format")]
    InvalidFormat,
    #[serde(rename = "_$Access$_.AccessDenied")]
    JournalAccessDenied,
    #[serde(rename = "_$Session$_.ExternalDataProcessorConnectError")]
    ConnectError,
    #[serde(rename = "security_warning")]
    SecurityWarning,
    #[serde(rename = "wait_failed")]
    WaitFailed,
}

impl EpfWaitStatus {
    pub(crate) fn allows(self, event: EpfEvent) -> bool {
        matches!(
            (self, event),
            (
                Self::Rejected,
                EpfEvent::AccessDenied
                    | EpfEvent::InvalidFormat
                    | EpfEvent::JournalAccessDenied
                    | EpfEvent::ConnectError
            ) | (Self::ConfirmationRequired, EpfEvent::SecurityWarning)
                | (Self::WaitFailed, EpfEvent::WaitFailed)
        )
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EpfDiagnostic {
    pub event: EpfEvent,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EpfWait {
    pub wait_status: EpfWaitStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<EpfDiagnostic>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outcome {
    #[serde(skip_serializing)]
    pub run_id: String,
    #[serde(skip_serializing)]
    pub step_id: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub test_failed: bool,
    pub duration_ms: u64,
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_epf_wait: Option<EpfWait>,
    pub dependency: Option<String>,
    #[serde(default)]
    pub metrics: BTreeMap<String, u64>,
    pub findings: Option<Vec<Finding>>,
    #[serde(default)]
    pub cases: Vec<Case>,
    #[serde(skip)]
    pub allure_batch: Option<Registration>,
    #[serde(default)]
    pub attachments: Vec<String>,
}

impl Outcome {
    pub fn missing(run: &str, step: &str, reason: &str) -> Self {
        Self {
            run_id: run.into(),
            step_id: step.into(),
            status: Status::Unfinished,
            command: None,
            test_failed: false,
            duration_ms: 0,
            reason: Some(reason.into()),
            external_epf_wait: None,
            dependency: None,
            metrics: BTreeMap::new(),
            findings: None,
            cases: vec![],
            allure_batch: None,
            attachments: vec![],
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Row {
    #[serde(flatten)]
    pub step: Step,
    #[serde(flatten)]
    pub result: Outcome,
    pub quality: &'static str,
    pub violations: Vec<String>,
    pub visible_findings: Vec<usize>,
}

#[derive(Serialize)]
pub(crate) struct Report {
    pub schema_version: u8,
    #[serde(flatten)]
    pub summary: Summary,
    pub profile: String,
    pub revision: Option<String>,
    pub started_at: chrono::DateTime<chrono::FixedOffset>,
    pub steps: Vec<Row>,
    pub modules: Vec<Module>,
    pub analyzers: Vec<Analyzer>,
    pub allure: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Analyzer {
    pub name: String,
    pub source_set: String,
    pub group: String,
    pub duration_ms: u64,
    pub findings: Option<u64>,
    pub steps: Vec<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) enum Registration {
    Ready {
        directory: String,
        files: BTreeMap<String, String>,
    },
    Incomplete,
}

// Report rows flatten the step and result. Saved results also carry their own binding.
fn serialize_results<S: serde::Serializer>(
    rows: &[Outcome],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Bound<'a> {
        run_id: &'a str,
        step_id: &'a str,
        #[serde(flatten)]
        result: &'a Outcome,
    }
    serializer.collect_seq(rows.iter().map(|r| Bound {
        run_id: &r.run_id,
        step_id: &r.step_id,
        result: r,
    }))
}

impl Report {
    pub(crate) fn format_version(&self) -> u8 {
        if self
            .steps
            .iter()
            .any(|row| row.result.external_epf_wait.is_some())
        {
            return 3;
        }
        // Version 1 wrote a misleading final SARIF even for partial analyzer groups.
        let partial = self.analyzers.iter().any(|a| {
            a.findings.is_none()
                && a.steps
                    .last()
                    .is_some_and(|i| self.steps[*i].result.findings.is_some())
        });
        if partial
            || self.steps.iter().any(|row| {
                let r = &row.result;
                row.step.expected_command.is_some()
                    || r.command.is_some()
                    || r.test_failed
                    || (r.status != Status::Completed && r.findings.is_some())
                    || r.metrics.get("test_failure").is_some_and(|n| *n > 1)
            })
        {
            2
        } else {
            1
        }
    }
}

impl Summary {
    pub(crate) fn exit_code(&self) -> i32 {
        match self.decision.as_str() {
            "pass" => 0,
            "fail" => 1,
            _ => 4,
        }
    }
}

// Keep a single copy of module text in the saved plan and rendered report.
mod source_text {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(text: &str, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(text)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<std::sync::Arc<str>, D::Error> {
        String::deserialize(d).map(Into::into)
    }
}
