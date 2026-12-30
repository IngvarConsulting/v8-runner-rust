use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::domain::artifact::{
    ArtifactKind, ArtifactRef, ArtifactSet, ARTIFACT_ROLE_ALLURE, ARTIFACT_ROLE_CONFIG,
    ARTIFACT_ROLE_PLATFORM_LOG, ARTIFACT_ROLE_REPORT, ARTIFACT_ROLE_RUNNER_LOG,
    ARTIFACT_ROLE_RUN_DIR, ARTIFACT_ROLE_SENTINEL,
};
use crate::domain::execution::{
    ExecutionError, ExecutionMetrics, ExecutionOutcome, ExecutionStatus, StepResult,
};

// Допустимые значения JSON-профиля и оси таблицы настроек Vanessa.
pub(crate) const SMOKE_KINDS: &[&str] = &[
    "Справочники",
    "Документы",
    "ЖурналыДокументов",
    "Отчеты",
    "Обработки",
    "ПланыСчетов",
    "ПланыВидовХарактеристик",
    "ПланыВидовРасчета",
    "РегистрыСведений",
    "РегистрыНакопления",
    "РегистрыБухгалтерии",
    "РегистрыРасчета",
];
pub(crate) const SMOKE_ACTIONS: &[&str] = &[
    "ФормаСписка",
    "ФормаОбъекта",
    "Запись",
    "Копирование",
    "ВводНаОсновании",
    "Печать",
];

pub const TEST_ERROR_CODE_INFOBASE_UNAVAILABLE: &str = "infobase_unavailable";
pub const TEST_ERROR_CODE_TEST_SETUP_FAILED: &str = "test_setup_failed";
pub const TEST_ERROR_CODE_ENTERPRISE_SPAWN_FAILED: &str = "enterprise_spawn_failed";
pub const TEST_ERROR_CODE_ENTERPRISE_STARTUP_CHECK_FAILED: &str = "enterprise_startup_check_failed";
pub const TEST_ERROR_CODE_ENTERPRISE_EXITED_EARLY: &str = "enterprise_exited_early";
pub const TEST_ERROR_CODE_ENTERPRISE_END_UNCONFIRMED: &str = "enterprise_end_unconfirmed";
pub const TEST_ERROR_CODE_ENTERPRISE_STDOUT_LOG_IO: &str = "enterprise_stdout_log_io";
pub const TEST_ERROR_CODE_ENTERPRISE_STDERR_LOG_IO: &str = "enterprise_stderr_log_io";
pub const TEST_ERROR_CODE_ENTERPRISE_TIMED_OUT: &str = "enterprise_timed_out";
pub const TEST_ERROR_CODE_ENTERPRISE_EXITED_NON_ZERO: &str = "enterprise_exited_non_zero";
pub const TEST_ERROR_CODE_TEST_FAILURES: &str = "test_failures";
pub const TEST_ERROR_CODE_JUNIT_NOT_PRODUCED: &str = "junit_not_produced";
pub const TEST_ERROR_CODE_JUNIT_EMPTY: &str = "junit_empty";
pub const TEST_ERROR_CODE_JUNIT_MALFORMED: &str = "junit_malformed";
pub const TEST_ERROR_CODE_NO_TESTS_SELECTED: &str = "no_tests_selected";
pub const TEST_RUNNER_ID: &str = "yaxunit";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestTarget {
    All,
    Module { name: String },
    Procedure { module: String, name: String },
    Rerun { tests: Vec<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestOutputMode {
    Compact,
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TestErrorKind {
    InfobaseUnavailable,
    TestSetupFailed,
    EnterpriseSpawnFailed,
    EnterpriseStartupCheckFailed,
    EnterpriseExitedEarly,
    /// Прогон снимали по отмене или пределу, но конец процесса не подтвердился.
    EnterpriseEndUnconfirmed,
    EnterpriseStdoutLogIo,
    EnterpriseStderrLogIo,
    EnterpriseTimedOut,
    EnterpriseExitedNonZero,
    TestFailures,
    JunitNotProduced,
    JunitEmpty,
    JunitMalformed,
    NoTestsSelected,
}

impl TestErrorKind {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InfobaseUnavailable => TEST_ERROR_CODE_INFOBASE_UNAVAILABLE,
            Self::TestSetupFailed => TEST_ERROR_CODE_TEST_SETUP_FAILED,
            Self::EnterpriseSpawnFailed => TEST_ERROR_CODE_ENTERPRISE_SPAWN_FAILED,
            Self::EnterpriseStartupCheckFailed => TEST_ERROR_CODE_ENTERPRISE_STARTUP_CHECK_FAILED,
            Self::EnterpriseExitedEarly => TEST_ERROR_CODE_ENTERPRISE_EXITED_EARLY,
            Self::EnterpriseEndUnconfirmed => TEST_ERROR_CODE_ENTERPRISE_END_UNCONFIRMED,
            Self::EnterpriseStdoutLogIo => TEST_ERROR_CODE_ENTERPRISE_STDOUT_LOG_IO,
            Self::EnterpriseStderrLogIo => TEST_ERROR_CODE_ENTERPRISE_STDERR_LOG_IO,
            Self::EnterpriseTimedOut => TEST_ERROR_CODE_ENTERPRISE_TIMED_OUT,
            Self::EnterpriseExitedNonZero => TEST_ERROR_CODE_ENTERPRISE_EXITED_NON_ZERO,
            Self::TestFailures => TEST_ERROR_CODE_TEST_FAILURES,
            Self::JunitNotProduced => TEST_ERROR_CODE_JUNIT_NOT_PRODUCED,
            Self::JunitEmpty => TEST_ERROR_CODE_JUNIT_EMPTY,
            Self::JunitMalformed => TEST_ERROR_CODE_JUNIT_MALFORMED,
            Self::NoTestsSelected => TEST_ERROR_CODE_NO_TESTS_SELECTED,
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            TEST_ERROR_CODE_INFOBASE_UNAVAILABLE => Self::InfobaseUnavailable,
            TEST_ERROR_CODE_TEST_SETUP_FAILED => Self::TestSetupFailed,
            TEST_ERROR_CODE_ENTERPRISE_SPAWN_FAILED => Self::EnterpriseSpawnFailed,
            TEST_ERROR_CODE_ENTERPRISE_STARTUP_CHECK_FAILED => Self::EnterpriseStartupCheckFailed,
            TEST_ERROR_CODE_ENTERPRISE_EXITED_EARLY => Self::EnterpriseExitedEarly,
            TEST_ERROR_CODE_ENTERPRISE_END_UNCONFIRMED => Self::EnterpriseEndUnconfirmed,
            TEST_ERROR_CODE_ENTERPRISE_STDOUT_LOG_IO => Self::EnterpriseStdoutLogIo,
            TEST_ERROR_CODE_ENTERPRISE_STDERR_LOG_IO => Self::EnterpriseStderrLogIo,
            TEST_ERROR_CODE_ENTERPRISE_TIMED_OUT => Self::EnterpriseTimedOut,
            TEST_ERROR_CODE_ENTERPRISE_EXITED_NON_ZERO => Self::EnterpriseExitedNonZero,
            TEST_ERROR_CODE_TEST_FAILURES => Self::TestFailures,
            TEST_ERROR_CODE_JUNIT_NOT_PRODUCED => Self::JunitNotProduced,
            TEST_ERROR_CODE_JUNIT_EMPTY => Self::JunitEmpty,
            TEST_ERROR_CODE_JUNIT_MALFORMED => Self::JunitMalformed,
            TEST_ERROR_CODE_NO_TESTS_SELECTED => Self::NoTestsSelected,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct RetainedPaths {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PathBuf")]
    pub run_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PathBuf")]
    pub config_json: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PathBuf")]
    pub junit_xml: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PathBuf")]
    pub allure_results: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PathBuf")]
    pub yaxunit_log: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PathBuf")]
    pub platform_log: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PathBuf")]
    pub sentinel: Option<PathBuf>,
}

impl RetainedPaths {
    pub fn into_artifact_set(self) -> ArtifactSet {
        let mut set = self
            .run_dir
            .as_ref()
            .map(ArtifactSet::with_root)
            .unwrap_or_default();
        for (path, role, kind) in [
            (
                self.run_dir,
                ARTIFACT_ROLE_RUN_DIR,
                ArtifactKind::RunDirectory,
            ),
            (self.config_json, ARTIFACT_ROLE_CONFIG, ArtifactKind::Config),
            (self.junit_xml, ARTIFACT_ROLE_REPORT, ArtifactKind::Report),
            (
                self.allure_results,
                ARTIFACT_ROLE_ALLURE,
                ArtifactKind::Report,
            ),
            (
                self.yaxunit_log,
                ARTIFACT_ROLE_RUNNER_LOG,
                ArtifactKind::RunnerLog,
            ),
            (
                self.platform_log,
                ARTIFACT_ROLE_PLATFORM_LOG,
                ArtifactKind::PlatformLog,
            ),
            (
                self.sentinel,
                ARTIFACT_ROLE_SENTINEL,
                ArtifactKind::Sentinel,
            ),
        ] {
            if let Some(path) = path {
                set.push(ArtifactRef::new(kind, path).with_role(role));
            }
        }
        set
    }

    pub fn from_artifact_set(set: &ArtifactSet) -> Option<Self> {
        let path = |role| set.get_by_role(role).map(std::path::Path::to_path_buf);
        let paths = Self {
            run_dir: path(ARTIFACT_ROLE_RUN_DIR),
            config_json: path(ARTIFACT_ROLE_CONFIG),
            junit_xml: path(ARTIFACT_ROLE_REPORT),
            allure_results: path(ARTIFACT_ROLE_ALLURE),
            yaxunit_log: path(ARTIFACT_ROLE_RUNNER_LOG),
            platform_log: path(ARTIFACT_ROLE_PLATFORM_LOG),
            sentinel: path(ARTIFACT_ROLE_SENTINEL),
        };
        (paths.run_dir.is_some() || paths.junit_xml.is_some() || paths.allure_results.is_some())
            .then_some(paths)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct TestRunResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_run: Option<Box<FirstRunResult>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<VaFileResult>,
    pub target: TestTarget,
    pub mode: TestOutputMode,
    #[serde(skip)]
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub steps: Vec<StepResult>,
    #[serde(skip)]
    pub duration_ms: u64,
    pub execution: ExecutionOutcome<TestReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FirstRunStatus {
    Initialized,
    AlreadyInitialized,
    InitializationFailed,
    Timeout,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct FirstRunResult {
    pub status: FirstRunStatus,
    pub initialization_window_closed: bool,
    pub ui_ready: bool,
    pub handler: Option<String>,
    pub message: Option<String>,
    pub confirmation_source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct VaFileResult {
    pub file: String,
    pub status: String,
}

impl TestRunResult {
    pub fn from_outcome(
        mut outcome: ExecutionOutcome<TestReport>,
        target: TestTarget,
        mode: TestOutputMode,
        warnings: Vec<String>,
        steps: Vec<StepResult>,
        duration_ms: u64,
    ) -> Self {
        let metrics = outcome.metrics.clone();
        if let (Some(report), Some(metrics)) = (outcome.payload.as_mut(), metrics.as_ref()) {
            report.summary = TestSummary::from(metrics.clone());
        }

        Self {
            target,
            mode,
            warnings,
            steps,
            duration_ms,
            first_run: None,
            files: vec![],
            execution: outcome,
        }
    }

    #[cfg(test)]
    pub fn to_outcome(&self) -> ExecutionOutcome<TestReport> {
        self.execution.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct TestReport {
    pub summary: TestSummary,
    pub suites: Vec<TestSuite>,
    pub extracted_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct TestSummary {
    pub total: u32,
    pub passed: u32,
    pub failed: u32,
    pub skipped: u32,
    pub errors: u32,
}

impl From<TestSummary> for ExecutionMetrics {
    fn from(value: TestSummary) -> Self {
        Self {
            total: value.total,
            passed: value.passed,
            failed: value.failed,
            skipped: value.skipped,
            errors: value.errors,
            extra: Default::default(),
        }
    }
}

impl From<&TestSummary> for ExecutionMetrics {
    fn from(value: &TestSummary) -> Self {
        value.clone().into()
    }
}

impl From<ExecutionMetrics> for TestSummary {
    fn from(value: ExecutionMetrics) -> Self {
        Self {
            total: value.total,
            passed: value.passed,
            failed: value.failed,
            skipped: value.skipped,
            errors: value.errors,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct TestSuite {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub cases: Vec<TestCase>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<TestProblem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct TestCase {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub status: TestStatus,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack_trace: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<TestProblem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct TestProblem {
    pub status: TestStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack_trace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[derive(Default)]
pub enum TestStatus {
    #[default]
    Passed,
    Failed,
    Skipped,
    Error,
}

pub fn test_execution_error(kind: TestErrorKind, message: impl Into<String>) -> ExecutionError {
    ExecutionError::new(kind.code(), message)
}

pub fn test_execution_status(kind: Option<TestErrorKind>, ok: bool) -> ExecutionStatus {
    if ok {
        return ExecutionStatus::Succeeded;
    }

    match kind {
        Some(TestErrorKind::EnterpriseTimedOut) => ExecutionStatus::TimedOut,
        Some(
            TestErrorKind::JunitMalformed
            | TestErrorKind::JunitEmpty
            | TestErrorKind::JunitNotProduced,
        ) => ExecutionStatus::InvalidOutput,
        Some(
            TestErrorKind::InfobaseUnavailable
            | TestErrorKind::TestSetupFailed
            | TestErrorKind::EnterpriseSpawnFailed
            | TestErrorKind::EnterpriseStartupCheckFailed
            | TestErrorKind::EnterpriseExitedEarly
            | TestErrorKind::EnterpriseEndUnconfirmed
            | TestErrorKind::EnterpriseStdoutLogIo
            | TestErrorKind::EnterpriseStderrLogIo
            | TestErrorKind::EnterpriseExitedNonZero
            | TestErrorKind::TestFailures
            | TestErrorKind::NoTestsSelected,
        )
        | None => ExecutionStatus::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        test_execution_error, RetainedPaths, TestErrorKind, TestOutputMode, TestReport,
        TestRunResult, TestSummary, TestTarget,
    };
    use crate::domain::execution::{ExecutionMetrics, ExecutionOutcome, ExecutionStatus};
    use std::path::PathBuf;

    #[test]
    fn retained_paths_roundtrip_to_artifact_set() {
        let retained = RetainedPaths {
            allure_results: None,
            run_dir: Some(PathBuf::from("/tmp/run")),
            config_json: Some(PathBuf::from("/tmp/config.json")),
            junit_xml: Some(PathBuf::from("/tmp/report.xml")),
            yaxunit_log: Some(PathBuf::from("/tmp/yaxunit.log")),
            platform_log: Some(PathBuf::from("/tmp/platform.log")),
            sentinel: Some(PathBuf::from("/tmp/sentinel")),
        };

        let set = retained.clone().into_artifact_set();

        assert_eq!(RetainedPaths::from_artifact_set(&set), Some(retained));
    }

    #[test]
    fn test_error_kind_codes_roundtrip_for_setup_and_process_failures() {
        let kinds = [
            TestErrorKind::InfobaseUnavailable,
            TestErrorKind::TestSetupFailed,
            TestErrorKind::EnterpriseSpawnFailed,
            TestErrorKind::EnterpriseStartupCheckFailed,
            TestErrorKind::EnterpriseExitedEarly,
            TestErrorKind::EnterpriseEndUnconfirmed,
            TestErrorKind::EnterpriseStdoutLogIo,
            TestErrorKind::EnterpriseStderrLogIo,
            TestErrorKind::EnterpriseTimedOut,
        ];

        for kind in kinds {
            let code = kind.clone().code();
            assert_eq!(TestErrorKind::from_code(code), Some(kind));
        }
    }

    #[test]
    fn test_error_status_maps_new_process_failures_explicitly() {
        for kind in [
            TestErrorKind::InfobaseUnavailable,
            TestErrorKind::TestSetupFailed,
            TestErrorKind::EnterpriseSpawnFailed,
            TestErrorKind::EnterpriseStartupCheckFailed,
            TestErrorKind::EnterpriseExitedEarly,
            TestErrorKind::EnterpriseEndUnconfirmed,
            TestErrorKind::EnterpriseStdoutLogIo,
            TestErrorKind::EnterpriseStderrLogIo,
        ] {
            assert_eq!(
                super::test_execution_status(Some(kind), false),
                ExecutionStatus::Failed
            );
        }
    }

    #[test]
    fn test_run_result_derives_read_model_from_outcome() {
        let retained = RetainedPaths {
            allure_results: None,
            run_dir: Some(PathBuf::from("/tmp/run")),
            config_json: Some(PathBuf::from("/tmp/config.json")),
            junit_xml: Some(PathBuf::from("/tmp/report.xml")),
            yaxunit_log: Some(PathBuf::from("/tmp/yaxunit.log")),
            platform_log: Some(PathBuf::from("/tmp/platform.log")),
            sentinel: Some(PathBuf::from("/tmp/sentinel")),
        };
        let outcome = ExecutionOutcome::new(ExecutionStatus::Failed)
            .with_diagnostics(vec!["diag".to_owned()])
            .with_errors(vec![test_execution_error(
                TestErrorKind::TestFailures,
                "tests failed",
            )])
            .with_artifacts(retained.clone().into_artifact_set())
            .with_metrics(ExecutionMetrics {
                total: 3,
                passed: 2,
                failed: 1,
                skipped: 0,
                errors: 0,
                extra: Default::default(),
            })
            .with_payload(TestReport {
                summary: TestSummary {
                    total: 0,
                    passed: 0,
                    failed: 0,
                    skipped: 0,
                    errors: 0,
                },
                suites: vec![],
                extracted_errors: vec![],
            });

        let result = TestRunResult::from_outcome(
            outcome.clone(),
            TestTarget::All,
            TestOutputMode::Compact,
            vec!["warn".to_owned()],
            vec![],
            42,
        );

        assert!(!result.execution.is_ok());
        assert_eq!(
            result
                .execution
                .errors
                .first()
                .and_then(|error| TestErrorKind::from_code(&error.code)),
            Some(TestErrorKind::TestFailures)
        );
        assert_eq!(result.execution.diagnostics, vec!["diag"]);
        assert_eq!(
            result
                .execution
                .artifacts
                .as_ref()
                .and_then(RetainedPaths::from_artifact_set),
            Some(retained)
        );
        assert_eq!(
            result
                .execution
                .payload
                .as_ref()
                .expect("report")
                .summary
                .total,
            3
        );
        let mut expected = outcome;
        if let Some(report) = expected.payload.as_mut() {
            report.summary.total = 3;
            report.summary.passed = 2;
            report.summary.failed = 1;
        }
        assert_eq!(result.to_outcome(), expected);
    }

    #[test]
    fn serde_shape_keeps_canonical_execution_only() {
        let result = TestRunResult::from_outcome(
            ExecutionOutcome::new(ExecutionStatus::Succeeded).with_payload(TestReport {
                summary: TestSummary {
                    total: 1,
                    passed: 1,
                    failed: 0,
                    skipped: 0,
                    errors: 0,
                },
                suites: vec![],
                extracted_errors: vec![],
            }),
            TestTarget::All,
            TestOutputMode::Full,
            vec!["warn".to_owned()],
            vec![],
            10,
        );

        let value = serde_json::to_value(result).expect("json");
        assert!(value.get("ok").is_none());
        assert!(value.get("report").is_none());
        assert!(value.get("error_kind").is_none());
        assert!(value.get("diagnostics").is_none());
        assert!(value.get("retained_paths").is_none());
        assert!(value.get("warnings").is_none());
        assert!(value.get("steps").is_none());
        assert!(value.get("duration_ms").is_none());
        assert!(value.get("execution").is_some());
        assert!(value.get("outcome").is_none());
    }
}
