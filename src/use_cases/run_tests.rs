use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::Instant;

use regex::Regex;
use serde::Serialize;
use uuid::Uuid;

use crate::config::model::AppConfig;
use crate::domain::artifact::ArtifactSet;
use crate::domain::execution::{
    ExecutionMetrics, ExecutionOutcome, ExecutionStatus, ExecutionStepKind, StepResult,
};
use crate::domain::runner::LaunchClientModeRequest;
use crate::domain::test::{
    test_execution_error, test_execution_status, TestErrorKind, TestOutputMode, TestReport,
    TestRunResult, TestStatus, TestTarget,
};
use crate::parsers::junit;
use crate::parsers::vanessa_log;
use crate::parsers::yaxunit_log;
use crate::support::error::AppError;
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::request::TestRequest as TestArgs;
use crate::use_cases::result::{UseCaseFailure, UseCaseResult};
use crate::use_cases::vanessa::{self, VanessaTestArtifacts};
use tracing::debug;

const STACK_TRACE_LIMIT: usize = 500;

mod coordinator;
mod export;
mod helpers;
mod session;
mod va_privacy;
mod va_temp;
pub(super) use va_privacy::Privacy;

use self::helpers::{
    build_enterprise_dsl, build_platform_launch, collect_diagnostics, degraded_step,
    enterprise_failure, failed_step, interrupted_test_failure, make_test_result,
    prepare_runner_artifacts, prepared_run_summary, succeeded_step, validate_runner_profile_id,
    validate_target, with_retained_artifacts,
};

pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &TestArgs,
) -> UseCaseResult<TestRunResult> {
    debug!(
        command = context.command().as_str(),
        "executing test use case"
    );
    run_tests(context, config, args)
}

#[derive(Debug, Serialize)]
struct YaXUnitConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<YaXUnitFilter>,
    #[serde(rename = "reportFormat")]
    report_format: &'static str,
    #[serde(rename = "reportPath")]
    report_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reports: Option<serde_json::Value>,
    #[serde(rename = "closeAfterTests")]
    close_after_tests: bool,
    #[serde(rename = "showReport")]
    show_report: bool,
    logging: YaXUnitLogging,
}

#[derive(Debug, Default, Serialize)]
struct YaXUnitFilter {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    extensions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    modules: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tests: Vec<String>,
}

#[derive(Debug, Serialize)]
struct YaXUnitLogging {
    file: String,
    console: bool,
    level: &'static str,
}

use crate::support::path::{filesystem_object_identity, open_file_identity, single_link};

#[derive(Debug)]
struct RunArtifacts {
    privacy: Privacy,
    sensitive_report: bool,
    run_dir: PathBuf,
    canonical_run_dir: PathBuf,
    run_handle: fs::File,
    parsed_report: Option<fs::File>,
    config_json: PathBuf,
    junit_xml: PathBuf,
    junit_dir: PathBuf,
    runner_log: PathBuf,
    platform_log: PathBuf,
    sentinel: PathBuf,
}

enum PreparedRun {
    YaXUnit,
    Vanessa {
        epf_path: PathBuf,
        params_path: PathBuf,
    },
}

type TestExecutionFailure = UseCaseFailure<TestRunResult>;

fn run_tests(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &TestArgs,
) -> UseCaseResult<TestRunResult> {
    let mut state = session::Session::default();
    let mut result = coordinator::run_tests(context, config, args, &mut state);
    if let Some(payload) = match &mut result {
        Ok(value) => Some(value),
        Err(error) => error.payload.as_mut(),
    } {
        payload.first_run = state.first_run.map(Box::new);
        payload.files = state.files;
    }
    result
}

fn build_yaxunit_config(
    target: &TestTarget,
    artifacts: &RunArtifacts,
    extension: Option<&str>,
) -> YaXUnitConfig {
    let mut filter = YaXUnitFilter {
        extensions: extension.into_iter().map(str::to_owned).collect(),
        ..YaXUnitFilter::default()
    };
    match target {
        TestTarget::All => {}
        TestTarget::Module { name } => filter.modules.push(name.clone()),
        TestTarget::Procedure { module, name } => filter.tests.push(format!("{module}.{name}")),
        TestTarget::Rerun { tests } => filter.tests.clone_from(tests),
    }
    YaXUnitConfig {
        filter: (extension.is_some() || !matches!(target, TestTarget::All)).then_some(filter),
        reports: None,
        report_format: "jUnit",
        report_path: artifacts.junit_xml.display().to_string(),
        close_after_tests: true,
        show_report: false,
        logging: YaXUnitLogging {
            file: artifacts.runner_log.display().to_string(),
            console: false,
            level: "info",
        },
    }
}

fn test_runs_root(config: &AppConfig, runner_id: &str) -> PathBuf {
    config.work_path.join("temp").join(runner_id).join("runs")
}

#[cfg(test)]
fn create_run_artifacts(config: &AppConfig, runner_id: &str) -> std::io::Result<RunArtifacts> {
    create_artifacts(config, runner_id, false)
}

fn create_artifacts(
    config: &AppConfig,
    runner_id: &str,
    private: bool,
) -> std::io::Result<RunArtifacts> {
    crate::support::local_dir::prepare_work_dir(&config.work_path)?;
    let run_id = format!(
        "{}-{}-{}",
        chrono::Utc::now().timestamp_millis(),
        std::process::id(),
        Uuid::new_v4().simple()
    );
    let run_dir = test_runs_root(config, runner_id).join(&run_id);
    debug!(path = %run_dir.display(), "creating test artifact directory");
    if private {
        // Apply the DACL at creation, before the first credential-bearing file exists.
        fs::create_dir_all(test_runs_root(config, runner_id))?;
        crate::support::temp::create_private_dir(&run_dir)?;
    } else {
        fs::create_dir_all(&run_dir)?;
        set_dir_permissions(&run_dir)?;
    }

    let sentinel = run_dir.join("run.inprogress");
    fs::write(&sentinel, &run_id)?;
    set_file_permissions(&sentinel)?;

    let artifacts = RunArtifacts {
        run_dir: run_dir.clone(),
        canonical_run_dir: run_dir.canonicalize()?,
        run_handle: open_run_directory(&run_dir)?,
        privacy: Privacy::default(),
        sensitive_report: false,
        parsed_report: None,
        config_json: run_dir.join("config.json"),
        junit_xml: run_dir.join("report.xml"),
        junit_dir: run_dir.join("junit"),
        runner_log: run_dir.join("runner.log"),
        platform_log: run_dir.join("enterprise.out.log"),
        sentinel,
    };
    Ok(artifacts)
}

fn write_json_file(path: &Path, payload: &impl Serialize) -> std::io::Result<()> {
    fs::write(path, serde_json::to_vec_pretty(payload)?)?;
    set_file_permissions(path)
}

fn prepare_vanessa_run(
    config: &AppConfig,
    args: &TestArgs,
    artifacts: &mut RunArtifacts,
) -> Result<PreparedRun, AppError> {
    let profile_name = args.execution.profile.id.as_str();
    let launch = vanessa::prepare_test_launch(
        config,
        profile_name,
        &mut artifacts.privacy,
        VanessaTestArtifacts {
            run_dir: &artifacts.run_dir,
            junit_dir: &artifacts.junit_dir,
            allure: args.allure_dir.is_some(),
            runner_log: &artifacts.runner_log,
        },
    )?;
    artifacts.config_json = launch.params_path.clone();

    Ok(PreparedRun::Vanessa {
        epf_path: launch.epf_path,
        params_path: launch.params_path,
    })
}

fn materialize_vanessa_runner_log(artifacts: &RunArtifacts) -> Result<(), String> {
    check_run_dir(artifacts).map_err(|error| error.to_string())?;
    if artifacts
        .runner_log
        .metadata()
        .is_ok_and(|metadata| metadata.len() > 0)
    {
        return Ok(());
    }
    fs::copy(&artifacts.platform_log, &artifacts.runner_log).map_err(|error| {
        format!("failed to materialize Vanessa runner log from enterprise output: {error}")
    })?;
    set_file_permissions(&artifacts.runner_log)
        .map_err(|error| format!("failed to chmod Vanessa runner log: {error}"))
}

fn parse_runner_log(
    prepared_run: &PreparedRun,
    runner_log_path: &Path,
    report: &mut TestReport,
    warnings: &mut Vec<String>,
    steps: &mut Vec<StepResult>,
) {
    let parse_log_started = Instant::now();
    match prepared_run {
        PreparedRun::YaXUnit => match yaxunit_log::normalize_file(runner_log_path) {
            Ok(parsed) => {
                if let Some(errors) = parsed.payload {
                    report.extracted_errors = errors;
                }
                warnings.extend(parsed.warnings);
                steps.push(
                    succeeded_step(
                        "parse_log",
                        ExecutionStepKind::ParseOutput,
                        parse_log_started.elapsed().as_millis() as u64,
                        format!(
                            "extracted {} YaXUnit error block(s)",
                            report.extracted_errors.len()
                        ),
                    )
                    .with_target(runner_log_path.display().to_string()),
                );
            }
            Err(error) => {
                warnings.push(format!("failed to read YaXUnit log: {error}"));
                steps.push(
                    degraded_step(
                        "parse_log",
                        ExecutionStepKind::ParseOutput,
                        parse_log_started.elapsed().as_millis() as u64,
                        format!("failed to read YaXUnit log: {error}"),
                    )
                    .with_target(runner_log_path.display().to_string()),
                );
            }
        },
        PreparedRun::Vanessa { .. } => match vanessa_log::normalize_file(runner_log_path) {
            Ok(parsed) => {
                if let Some(errors) = parsed.payload {
                    report.extracted_errors = errors;
                }
                warnings.extend(parsed.warnings);
                steps.push(
                    succeeded_step(
                        "parse_log",
                        ExecutionStepKind::ParseOutput,
                        parse_log_started.elapsed().as_millis() as u64,
                        format!(
                            "extracted {} Vanessa Automation log line(s)",
                            report.extracted_errors.len()
                        ),
                    )
                    .with_target(runner_log_path.display().to_string()),
                );
            }
            Err(error) => {
                warnings.push(format!("failed to read Vanessa Automation log: {error}"));
                steps.push(
                    degraded_step(
                        "parse_log",
                        ExecutionStepKind::ParseOutput,
                        parse_log_started.elapsed().as_millis() as u64,
                        format!("failed to read Vanessa Automation log: {error}"),
                    )
                    .with_target(runner_log_path.display().to_string()),
                );
            }
        },
    }
}

fn resolve_vanessa_junit_path(artifacts: &mut RunArtifacts) -> std::io::Result<()> {
    let run_dir = &artifacts.canonical_run_dir;
    if let Some(report) = checked_junit_path(artifacts)? {
        artifacts.junit_xml = report;
        if !artifacts.junit_xml.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Vanessa Automation JUnit report is not a file",
            ));
        }
        return Ok(());
    }

    let mut report = None;
    for entry in walkdir::WalkDir::new(&artifacts.junit_dir).follow_links(true) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error)
                if error.depth() == 0
                    && error
                        .io_error()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        let canonical = require_path_in_run(entry.path(), run_dir)?;
        let is_xml = entry
            .path()
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"));
        if !entry.file_type().is_file() || !is_xml {
            continue;
        }
        if report.is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "multiple JUnit XML reports were produced by Vanessa Automation",
            ));
        }
        report = Some(canonical);
    }
    if let Some(path) = report {
        artifacts.junit_xml = path;
    }
    Ok(())
}

fn checked_junit_path(artifacts: &RunArtifacts) -> std::io::Result<Option<PathBuf>> {
    use std::io::ErrorKind;
    check_run_dir(artifacts)?;
    match fs::symlink_metadata(&artifacts.junit_xml) {
        Ok(_) => require_path_in_run(&artifacts.junit_xml, &artifacts.canonical_run_dir).map(Some),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

// Keep the directory alive even if its name is removed. Otherwise a new run
// can immediately reuse the same inode. Do not deny sharing with the runner.
fn open_run_directory(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.read(true).open(path)
}

fn check_run_dir(artifacts: &RunArtifacts) -> std::io::Result<()> {
    let original = open_file_identity(&artifacts.run_handle)?;
    if !original.reliable()
        || filesystem_object_identity(&artifacts.run_dir)? != original
        || artifacts.run_dir.canonicalize()? != artifacts.canonical_run_dir
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "test run directory has changed",
        ));
    }
    Ok(())
}

fn require_path_in_run(path: &Path, canonical_run_dir: &Path) -> std::io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    if canonical.starts_with(canonical_run_dir) {
        return Ok(canonical);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "JUnit path is outside the current test run",
    ))
}

fn open_junit(artifacts: &RunArtifacts) -> std::io::Result<Option<(PathBuf, fs::File)>> {
    let Some(path) = checked_junit_path(artifacts)? else {
        return Ok(None);
    };
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "cannot confirm JUnit report ownership",
        )
    };
    if !path.is_file() {
        return Err(invalid());
    }
    let expected = filesystem_object_identity(&path)?;
    let file = fs::File::open(&path)?;
    let actual = open_file_identity(&file)?;
    if !actual.reliable()
        || actual != expected
        || !single_link(&file)?
        || artifacts
            .parsed_report
            .as_ref()
            .map(open_file_identity)
            .transpose()?
            .is_some_and(|parsed| parsed != actual)
        || checked_junit_path(artifacts)?.as_ref() != Some(&path)
        || filesystem_object_identity(&path)? != actual
    {
        return Err(invalid());
    }
    Ok(Some((path, file)))
}

fn parse_junit_report(
    artifacts: &mut RunArtifacts,
    snapshot: Option<&mut Vec<u8>>,
) -> crate::parsers::NormalizedParse<TestReport> {
    let (path, file) = match open_junit(artifacts) {
        Ok(Some(report)) => report,
        Ok(None) => {
            return crate::parsers::NormalizedParse::default().with_errors(vec![
                test_execution_error(
                    TestErrorKind::JunitNotProduced,
                    "JUnit report was not produced",
                ),
            ])
        }
        Err(error) => {
            return crate::parsers::NormalizedParse::default().with_errors(vec![
                test_execution_error(TestErrorKind::JunitMalformed, error.to_string()),
            ])
        }
    };
    artifacts.junit_xml = path;
    let file = artifacts.parsed_report.insert(file);
    if file.metadata().is_ok_and(|meta| meta.len() == 0) {
        return crate::parsers::NormalizedParse::default().with_errors(vec![test_execution_error(
            TestErrorKind::JunitEmpty,
            "JUnit report is empty",
        )]);
    }
    // Keep exactly the bytes consumed by the parser only when copying native XML.
    let mut normalized = if let Some(bytes) = snapshot {
        use std::io::Read;
        if let Err(error) = file.read_to_end(bytes) {
            return crate::parsers::NormalizedParse::default().with_errors(vec![
                test_execution_error(TestErrorKind::JunitMalformed, error.to_string()),
            ]);
        }
        junit::parse_normalized(bytes.as_slice())
    } else {
        junit::parse_normalized(BufReader::new(file))
    };
    if normalized.errors.is_empty() {
        return normalized;
    }
    normalized.errors = normalized
        .errors
        .into_iter()
        .map(|error| match error.code.as_str() {
            "junit_empty" => test_execution_error(TestErrorKind::JunitEmpty, error.message)
                .with_details(error.details),
            "junit_malformed" => test_execution_error(TestErrorKind::JunitMalformed, error.message)
                .with_details(error.details),
            _ => error,
        })
        .collect();
    normalized
}

fn mask_report(report: &mut TestReport, config: &AppConfig) {
    use crate::platform::secrets::{mask_known_secrets, mask_text};

    let connection = config.v8_connection();
    let secrets: Vec<_> = connection
        .password
        .as_deref()
        .filter(|value| !value.is_empty())
        .into_iter()
        .collect();
    let mask_identifier = |value: &mut String| *value = mask_known_secrets(value, &secrets);
    let mask = |value: &mut String| *value = mask_text(value, &secrets);
    let mask_problem = |problem: &mut crate::domain::test::TestProblem| {
        problem.message.iter_mut().for_each(mask);
        problem.kind.iter_mut().for_each(mask);
        problem.stack_trace.iter_mut().for_each(mask);
    };
    for suite in &mut report.suites {
        mask_identifier(&mut suite.name);
        suite.package.iter_mut().for_each(mask_identifier);
        suite.class_name.iter_mut().for_each(mask_identifier);
        suite.context.iter_mut().for_each(mask_identifier);
        suite.tags.iter_mut().for_each(mask);
        suite.problems.iter_mut().for_each(mask_problem);
        for case in &mut suite.cases {
            mask_identifier(&mut case.name);
            case.class_name.iter_mut().for_each(mask_identifier);
            case.context.iter_mut().for_each(mask);
            case.tags.iter_mut().for_each(mask);
            case.failure_message.iter_mut().for_each(mask);
            case.stack_trace.iter_mut().for_each(mask);
            case.problems.iter_mut().for_each(mask_problem);
        }
    }
    report.extracted_errors.iter_mut().for_each(mask);
}

fn compact_report(report: &TestReport) -> TestReport {
    let mut compact = report.clone();
    compact.suites = compact
        .suites
        .into_iter()
        .map(|mut suite| {
            for problem in &mut suite.problems {
                if let Some(trace) = &mut problem.stack_trace {
                    *trace = truncate_stack_trace(trace);
                }
            }
            suite.cases = suite
                .cases
                .into_iter()
                .filter(|case| case.status != TestStatus::Passed)
                .map(|mut case| {
                    case.problems.clear();
                    if let Some(trace) = &case.stack_trace {
                        case.stack_trace = Some(truncate_stack_trace(trace));
                    }
                    case
                })
                .collect();
            suite
        })
        .filter(|suite| !suite.cases.is_empty() || !suite.problems.is_empty())
        .collect();
    compact
}

fn truncate_stack_trace(trace: &str) -> String {
    if trace.chars().count() <= STACK_TRACE_LIMIT {
        return trace.to_owned();
    }
    let truncated: String = trace.chars().take(STACK_TRACE_LIMIT).collect();
    format!("{truncated}... (truncated, use --full to see complete trace)")
}

fn retain_run_artifacts(artifacts: &RunArtifacts) -> ArtifactSet {
    if check_run_dir(artifacts).is_err() {
        return ArtifactSet::default();
    }
    // A client may have left a partial report before timeout or cancellation.
    let junit_xml = artifacts
        .parsed_report
        .as_ref()
        .filter(|_| !artifacts.sensitive_report)
        .and_then(|_| {
            let (path, _) = open_junit(artifacts).ok()??;
            let relative = path.strip_prefix(&artifacts.canonical_run_dir).ok()?;
            Some(artifacts.run_dir.join(relative))
        });
    if check_run_dir(artifacts).is_err() {
        return ArtifactSet::default();
    }
    crate::domain::test::RetainedPaths {
        allure_results: None,
        run_dir: Some(artifacts.run_dir.clone()),
        config_json: (!artifacts.privacy.protected && artifacts.config_json.exists())
            .then(|| artifacts.config_json.clone()),
        junit_xml,
        yaxunit_log: Some(artifacts.runner_log.clone()),
        platform_log: Some(artifacts.platform_log.clone()),
        sentinel: Some(artifacts.sentinel.clone()),
    }
    .into_artifact_set()
}

fn cleanup_run_dir(artifacts: &RunArtifacts) {
    if check_run_dir(artifacts).is_err() {
        return;
    }
    let _ = fs::remove_file(&artifacts.sentinel);
    let _ = fs::remove_dir_all(&artifacts.run_dir);
}

fn sanitize_text(text: &str, config: &AppConfig) -> String {
    limit_excerpt(&sanitize_text_full(text, config))
}

/// Чистит чужую прозу — вывод инструмента, а не argv раннера.
///
/// Словарь флагов и известные значения секретов приходят от единственного владельца
/// маскирования (`platform::secrets`): свой набор флагов здесь отставал — знал `/P` и
/// `/N` и не знал `/WSP`, `/UC`, `/AccessToken` и ещё шесть ключей. Главное же не
/// словарь: пароль из конфигурации передаётся литералом, поэтому прячется всюду, где
/// встретится, включая склеенные с незнакомым ключом формы, которых никакой словарь
/// не покрывает.
///
/// Порядок важен: маскирование идёт до редактирования путей. Иначе `redact_unix_paths`
/// успевал превратить «/WSP secret» в «<path> secret» — стереть флаг и оставить значение.
fn sanitize_text_full(text: &str, config: &AppConfig) -> String {
    let connection = config.v8_connection();
    let mut known_secrets: Vec<&str> = Vec::new();
    if let Some(password) = connection.password.as_deref() {
        if !password.is_empty() {
            known_secrets.push(password);
        }
    }
    let mut value = crate::platform::secrets::mask_text(text, &known_secrets);
    if let Some(work_path) = config.work_path.to_str() {
        value = value.replace(work_path, "<workPath>");
    }
    value = redact_unix_paths(&value, &config.work_path);
    value = redact_quoted_windows_paths(&value);
    value = redact_windows_paths(&value);
    value
}

fn redact_unix_paths(text: &str, work_path: &Path) -> String {
    let work_path = work_path.to_string_lossy();
    Regex::new(r#"(/[^\s;,:"']+)"#)
        .expect("regex")
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let candidate = captures
                .get(1)
                .map(|value| value.as_str())
                .unwrap_or_default();
            if candidate.starts_with("/tmp/ib") {
                candidate.to_owned()
            } else if candidate.starts_with(work_path.as_ref()) {
                candidate.replacen(work_path.as_ref(), "<workPath>", 1)
            } else {
                "<path>".to_owned()
            }
        })
        .into_owned()
}

fn redact_windows_paths(text: &str) -> String {
    Regex::new(r#"([A-Za-z]:(?:\\[^\\\r\n";,]+)+)"#)
        .expect("regex")
        .replace_all(text, "<path>")
        .into_owned()
}

fn redact_quoted_windows_paths(text: &str) -> String {
    Regex::new(r#""[A-Za-z]:(?:\\[^"\r\n]+)+""#)
        .expect("regex")
        .replace_all(text, "<path>")
        .into_owned()
}

fn limit_excerpt(text: &str) -> String {
    let limit = 1_000;
    if text.chars().count() <= limit {
        text.to_owned()
    } else {
        format!(
            "{}... (truncated)",
            text.chars().take(limit).collect::<String>()
        )
    }
}

fn set_dir_permissions(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(path, permissions)?;
    }
    // На Windows прав доступа в этом смысле нет: блок выше пуст, и параметр остаётся
    // неиспользованным — это не упущение, а форма самой функции.
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn set_file_permissions(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(0o600);
        fs::set_permissions(path, permissions)?;
    }
    // На Windows прав доступа в этом смысле нет: блок выше пуст, и параметр остаётся
    // неиспользованным — это не упущение, а форма самой функции.
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        build_yaxunit_config, compact_report, create_run_artifacts, materialize_vanessa_runner_log,
        open_run_directory, parse_junit_report, resolve_vanessa_junit_path, retain_run_artifacts,
        run_tests, sanitize_text, sanitize_text_full, truncate_stack_trace, RunArtifacts,
    };
    use crate::config::model::{
        AppConfig, PlatformToolConfig, SourceFormat, SourceSetConfig, SourceSetPurpose,
        TestsConfig, ToolsConfig, VanessaProfileConfig,
    };
    use crate::domain::execution::{ExecutionStatus, ExecutionTimeouts};
    use crate::domain::runner::{
        ExecutionPolicy, LaunchClientModeRequest, LaunchOptions, RunnerKind, RunnerProfile,
        ScenarioExecutionRequest,
    };
    use crate::domain::test::{
        TestCase, TestErrorKind, TestReport, TestStatus, TestSuite, TestSummary, TestTarget,
    };
    use crate::use_cases::context::{CommandName, ExecutionContext};
    use crate::use_cases::request::{TestRequest, TestScopeRequest};
    use std::path::PathBuf;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    fn config(work_path: &std::path::Path) -> AppConfig {
        let base = work_path.join("base");
        std::fs::create_dir_all(base.join("main")).expect("base");
        AppConfig {
            local_path: base.join(".local"),
            base_path: base.clone(),
            work_path: work_path.to_path_buf(),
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
                path: PathBuf::from("main"),
            }],
            tools: ToolsConfig {
                platform: PlatformToolConfig::default(),
                ..ToolsConfig::default()
            },
            tests: TestsConfig::default(),
        }
    }

    #[test]
    fn creates_distinct_run_dirs() {
        let dir = tempdir().expect("tempdir");
        let config = config(dir.path());
        let first = create_run_artifacts(&config, "yaxunit").expect("first");
        let second = create_run_artifacts(&config, "yaxunit").expect("second");
        assert_ne!(first.run_dir, second.run_dir);
    }

    #[cfg(windows)]
    #[test]
    fn va_manager_isolates_batches_and_ignores_unrelated_temp_xml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        let mut a = create_run_artifacts(&cfg, "smoke").unwrap();
        let mut payload = serde_json::json!({"TemporaryFilesDirectory":"external", "каталогвременныхфайлов":"other"});
        a.privacy
            .isolate(&a.run_dir, payload.as_object_mut().unwrap())
            .unwrap();
        let temp = a.privacy.temp_path().unwrap().to_owned();
        assert_eq!(payload, serde_json::json!({"КаталогВременныхФайлов":temp}));
        let foreign = a.run_dir.join("outside.bat");
        let batch = temp.join("command.BAT");
        let xml = temp.join("unrelated.xml");
        for f in [&foreign, &batch, &xml] {
            std::fs::write(f, [0xff, 0xfe]).unwrap();
        }
        super::va_privacy::finish(&mut a).unwrap();
        assert!(foreign.exists() && xml.exists() && !batch.exists());
        assert!(!a.sensitive_report);
    }

    #[cfg(windows)]
    #[test]
    fn va_manager_cleans_other_files_when_parameters_are_locked() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cfg = config(dir.path());
        let mut a = create_run_artifacts(&cfg, "smoke").unwrap();
        let path = a.run_dir.join("va-params.json");
        a.privacy
            .protect(&a.run_dir, &serde_json::Value::Null, &cfg)
            .unwrap();
        a.privacy.remember("fixture-private");
        std::fs::write(&path, "fixture-private").unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        std::fs::write(&a.runner_log, "ERROR fixture-private").unwrap();
        assert!(super::va_privacy::finish(&mut a).is_err());
        assert!(!a.runner_log.exists());
        drop(lock);
        drop(a);
        assert!(!path.exists());
    }

    #[test]
    fn va_private_allure_checks_decoded_json_and_attachments() {
        let dir = tempdir().unwrap();
        let cfg = config(dir.path());
        for (name, data) in [
            (
                "a-result.json",
                br#"{"steps":[{"name":"fixture\u002dsecret"}]}"#.to_vec(),
            ),
            (
                "b-container.json",
                br#"{"name":"with password \"other\""}"#.to_vec(),
            ),
            (
                "duplicate-result.json",
                br#"{"name":"fixture\u002dsecret","name":"ok"}"#.to_vec(),
            ),
            ("bad-result.json", b"{".to_vec()),
            (
                "f-attachment.json",
                "\u{feff}{\"name\":\"fixture\\u002dsecret\"}"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
            ("c-attachment.txt", b"log: fixture-secret".to_vec()),
            ("d-attachment.bin", b"\xff\0fixture-secret\0".to_vec()),
            (
                "e-attachment.txt",
                "\u{feff}fixture-secret"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
        ] {
            let mut a = super::create_artifacts(&cfg, "private", true).unwrap();
            a.privacy
                .protect(&a.run_dir, &serde_json::json!({}), &cfg)
                .unwrap();
            a.privacy.remember("fixture-secret");
            let native = a.run_dir.join("allure");
            std::fs::create_dir(&native).unwrap();
            std::fs::write(native.join(name), data).unwrap();
            std::fs::write(native.join("safe.txt"), "ok").unwrap();
            std::fs::write(&a.junit_xml, "<testsuites/>").unwrap();
            super::va_privacy::finish(&mut a).unwrap();
            assert!(a.sensitive_report, "{name}");
            super::va_privacy::discard_sensitive(&mut a).unwrap();
            assert!(!native.exists());
            assert!(a.junit_xml.exists());
        }
    }

    #[test]
    fn va_private_allure_keeps_safe_files_until_abort_and_refuses_links() {
        let dir = tempdir().unwrap();
        let cfg = config(dir.path());
        let mut a = super::create_artifacts(&cfg, "private", true).unwrap();
        a.privacy
            .protect(&a.run_dir, &serde_json::json!({}), &cfg)
            .unwrap();
        let native = a.run_dir.join("allure");
        std::fs::create_dir(&native).unwrap();
        let result = native.join("ok-result.json");
        std::fs::write(&result, r#"{"name":"ok"}"#).unwrap();
        super::va_privacy::finish(&mut a).unwrap();
        assert!(!a.sensitive_report && result.is_file());
        super::va_privacy::discard_sensitive(&mut a).unwrap();
        assert!(!native.exists());
        let other = dir.path().join("unrelated");
        std::fs::write(&other, "keep").unwrap();
        std::fs::create_dir(&native).unwrap();
        std::fs::hard_link(&other, native.join("attachment")).unwrap();
        super::va_privacy::finish(&mut a).unwrap();
        assert!(a.sensitive_report);
        super::va_privacy::discard_sensitive(&mut a).unwrap();
        assert_eq!(std::fs::read_to_string(other).unwrap(), "keep");
    }

    #[test]
    fn va_manager_removes_sensitive_artifacts_and_preserves_safe_logs() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let mut a = create_run_artifacts(&config, "smoke").unwrap();
        let path = a.run_dir.join("va-params.json");
        let payload =
            serde_json::json!({"КлиентыТестирования":[{"ДопПараметры":"/P\"fixture-secret\""}]});
        a.privacy.protect(&a.run_dir, &payload, &config).unwrap();
        std::fs::write(&path, "fixture-secret").unwrap();
        std::fs::write(&a.runner_log, "с паролем 'other'").unwrap();
        std::fs::write(&a.platform_log, "safe").unwrap();
        std::fs::write(&a.junit_xml, "<test>fixture-secret</test>").unwrap();
        super::va_privacy::finish(&mut a).unwrap();
        assert!(!path.exists() && !a.runner_log.exists());
        assert!(a.platform_log.exists() && a.sensitive_report);
        super::va_privacy::discard_sensitive(&mut a).unwrap();
        assert!(!a.junit_xml.exists());
    }

    #[cfg(windows)]
    #[test]
    fn va_manager_protects_run_before_writing_parameters() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::{
            GetFileSecurityW, GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION,
            SE_DACL_PROTECTED,
        };
        let dir = tempfile::tempdir().unwrap();
        let a = super::create_artifacts(&config(dir.path()), "smoke", true).unwrap();
        let path: Vec<_> = a.run_dir.as_os_str().encode_wide().chain([0]).collect();
        let mut buffer = [0u64; 1024];
        let sd = buffer.as_mut_ptr().cast();
        let (mut size, mut flags, mut revision) = (0, 0, 0);
        // SAFETY: the path is NUL-terminated and the aligned descriptor buffer remains live.
        unsafe {
            assert_ne!(
                GetFileSecurityW(
                    path.as_ptr(),
                    DACL_SECURITY_INFORMATION,
                    sd,
                    std::mem::size_of_val(&buffer) as u32,
                    &mut size
                ),
                0
            );
            assert_ne!(
                GetSecurityDescriptorControl(sd, &mut flags, &mut revision),
                0
            );
        }
        assert_ne!(flags & SE_DACL_PROTECTED, 0);
        assert!(!a.run_dir.join("va-params.json").exists());
    }

    #[test]
    fn va_session_rejects_credentials_before_creating_run_files() {
        let dir = tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.infobase.user = Some("test".into());
        cfg.infobase.password = Some("secret-marker".into());
        cfg.tests.va.profiles.insert(
            "ordered".into(),
            VanessaProfileConfig {
                session: Some(serde_json::from_str(r#"{"port":49522}"#).unwrap()),
                ..Default::default()
            },
        );
        let mut args = selection_request();
        args.execution.profile.kind = RunnerKind::Vanessa;
        args.execution.profile.id = "ordered".into();
        let context = ExecutionContext::cli(CommandName::Test);
        let failure = super::run_tests(&context, &cfg, &args).expect_err("credentials");
        let message = failure.error.to_string();
        assert!(
            message.contains("without embedded credentials"),
            "{message}"
        );
        assert!(!message.contains("secret-marker"));
        assert!(!super::test_runs_root(&cfg, "ordered").exists());
    }

    #[test]
    fn va_manager_rejects_incomplete_credentials_without_echoing_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.infobase.connection = "Srvr=localhost:2741;Ref=Test".into();
        cfg.infobase.password = Some("marker".into());
        for user in [None, Some(" ".into()), Some("".into())] {
            cfg.infobase.user = user;
            let error = super::vanessa::manager::add_client(&cfg, &mut serde_json::Map::new())
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("password") && error.contains("user") && !error.contains("marker")
            );
        }
    }

    #[test]
    fn va_manager_builds_client_from_selected_server() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        cfg.infobase.connection = "Srvr=localhost:2741;Ref=Test".into();
        cfg.infobase.user = Some("Иван Петров".into());
        cfg.infobase.password = Some("x%y".into());
        let mut obj = serde_json::Map::new();
        super::vanessa::manager::add_client(&cfg, &mut obj).unwrap();
        let row = &obj["КлиентыТестирования"][0];
        assert_eq!(
            row["ПутьКИнфобазе"],
            "Srvr=\"localhost:2741\";Ref=\"Test\";"
        );
        assert_eq!(row["ДопПараметры"], "/N\"Иван Петров\" /P\"x%%y\"");
        assert_eq!(row["АктивизироватьСтроку"], true);
    }

    #[cfg(windows)]
    #[test]
    fn va_manager_requires_a_distinct_prepared_database() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        let file = |name: &str| {
            crate::config::model::InfobaseConfig::file(format!(
                "File={}",
                dir.path().join(name).display()
            ))
        };
        cfg.infobase = file("client");
        cfg.tests.va.profiles.insert(
            "smoke".into(),
            VanessaProfileConfig {
                manager_infobase: Some("mgr".into()),
                ..Default::default()
            },
        );
        let resolve = |c: &AppConfig| {
            super::vanessa::manager::resolve(c, "smoke", &LaunchOptions::default(), true)
        };
        assert!(resolve(&cfg).is_err());
        cfg.infobases.insert("mgr".into(), file("manager"));
        assert!(resolve(&cfg).is_err());
        for n in ["client", "manager"] {
            std::fs::create_dir(dir.path().join(n)).unwrap();
        }
        let m = dir.path().join("manager/1Cv8.1CD");
        let c = dir.path().join("client/1Cv8.1CD");
        std::fs::write(&m, []).unwrap();
        std::fs::hard_link(&m, &c).unwrap();
        assert!(resolve(&cfg).is_err());
        std::fs::remove_file(&c).unwrap();
        std::fs::write(&c, []).unwrap();
        assert_eq!(
            resolve(&cfg).unwrap().unwrap().infobase.connection,
            file("manager").connection
        );
        cfg.infobase.connection = "Srvr=localhost;Ref=Test;Usr=Other".into();
        assert!(resolve(&cfg).is_err());
        cfg.tests.va.profiles.clear();
        assert!(resolve(&cfg).unwrap().is_none());
    }

    #[test]
    fn module_config_serializes_filter() {
        let dir = tempdir().expect("tempdir");
        let artifacts = create_artifacts(dir.path());
        let payload = build_yaxunit_config(
            &TestTarget::Module {
                name: "Foo Бар".to_owned(),
            },
            &artifacts,
            None,
        );
        let json = serde_json::to_value(payload).expect("json");
        assert_eq!(json["filter"]["modules"][0], "Foo Бар");
    }

    #[test]
    fn scoped_yaxunit_config_preserves_the_extension_and_exact_native_filters() {
        let dir = tempdir().expect("tempdir");
        let artifacts = create_artifacts(dir.path());
        let cases = [
            (
                TestTarget::All,
                serde_json::json!({"extensions": ["TestsExact"]}),
            ),
            (
                TestTarget::Module {
                    name: "Модуль".into(),
                },
                serde_json::json!({"extensions": ["TestsExact"], "modules": ["Модуль"]}),
            ),
            (
                TestTarget::Procedure {
                    module: "Модуль".into(),
                    name: "Метод".into(),
                },
                serde_json::json!({"extensions": ["TestsExact"], "tests": ["Модуль.Метод"]}),
            ),
            (
                TestTarget::Rerun {
                    tests: vec!["Модуль.Метод.Сервер".into(), "Другой.Тест".into()],
                },
                serde_json::json!({"extensions": ["TestsExact"], "tests": ["Модуль.Метод.Сервер", "Другой.Тест"]}),
            ),
        ];
        for (target, expected) in cases {
            let config = build_yaxunit_config(&target, &artifacts, Some("TestsExact"));
            let json = serde_json::to_value(config).expect("configuration JSON");
            assert_eq!(json["filter"], expected);
        }
    }

    #[test]
    fn scoped_yaxunit_launch_uses_its_native_command_payload_and_the_same_debug_server() {
        use super::helpers::{
            build_platform_launch, validate_prepared_debug, validate_scoped_launch_keys,
        };
        use super::PreparedRun;
        use crate::domain::launch::DebuggerUrl;

        let dir = tempdir().expect("tempdir");
        let artifacts = create_artifacts(dir.path());
        let mut config = config(dir.path());
        let requested = LaunchOptions {
            debugger_url: DebuggerUrl::parse("http://127.0.0.1:12961"),
            ..LaunchOptions::default()
        };
        validate_prepared_debug(&config, &requested, LaunchClientModeRequest::Thin)
            .expect("thin client accepts prepared debugger");
        let launch = build_platform_launch(&requested, &PreparedRun::YaXUnit, &artifacts);
        assert_eq!(launch.debugger_url, requested.debugger_url);
        assert!(launch
            .c
            .as_deref()
            .is_some_and(|c| c.starts_with("RunUnitTests=")));
        assert!(
            validate_prepared_debug(&config, &requested, LaunchClientModeRequest::Designer)
                .is_err()
        );
        config.tools.enterprise.additional_launch_keys = vec![
            "/DEBUGGERURL".to_owned(),
            "http://127.0.0.1:10100".to_owned(),
        ];
        assert!(
            validate_prepared_debug(&config, &requested, LaunchClientModeRequest::Thin).is_err()
        );
        config.tools.enterprise.additional_launch_keys =
            vec!["/IBConnectionString=File=/tmp/unselected".to_owned()];
        assert!(validate_scoped_launch_keys(&config, &requested).is_err());
    }

    #[test]
    fn scoped_yaxunit_rejects_ambiguous_or_conflicting_profile_addresses() {
        use super::helpers::validate_scoped_launch_keys;

        let dir = tempdir().expect("tempdir");
        let mut config = config(dir.path());
        let launch = LaunchOptions::default();
        for connection in ["File=chosen;Locale=ru;", r#"/F "chosen base" /N qa /WA-"#] {
            config.infobase.connection = connection.into();
            assert!(
                validate_scoped_launch_keys(&config, &launch).is_ok(),
                "{connection}"
            );
        }
        for connection in [
            "File=chosen;File=other;",
            "File=chosen;WS=https://example.test/unselected;",
            "Srvr=localhost;Ref=chosen;",
            "File=chosen;Srvr=localhost;Ref=other;",
            "/F chosen /F other",
            "/F chosen /C AlternativeStartupParameter",
            "/F chosen /DEBUGGERURL=http://127.0.0.1:10100",
        ] {
            config.infobase.connection = connection.into();
            assert!(
                validate_scoped_launch_keys(&config, &launch).is_err(),
                "{connection}"
            );
        }
    }

    #[test]
    fn sanitizer_masks_passwords() {
        let dir = tempdir().expect("tempdir");
        let config = config(dir.path());
        let sanitized = sanitize_text(
            "cmd /N \"Domain User\" /P \"very secret\" File=/tmp/ib password=\"hidden value\" pwd=\"another secret\" /home/user/project C:\\Secrets\\ib \"C:\\Program Files\\1cv8\\conf\" http://user:pass@example",
            &config,
        );
        assert!(!sanitized.contains("very secret"));
        assert!(!sanitized.contains("hidden value"));
        assert!(!sanitized.contains("another secret"));
        assert!(!sanitized.contains("Domain User"));
        assert!(!sanitized.contains("pass@example"));
        assert!(!sanitized.contains("/home/user/project"));
        assert!(!sanitized.contains("C:\\Secrets\\ib"));
        assert!(!sanitized.contains("C:\\Program Files\\1cv8\\conf"));
        assert!(sanitized.contains("<path>"));
    }

    /// Словарь флагов теперь общий с владельцем маскирования, а известный пароль едет
    /// литералом — поэтому прячется и там, где приклеен к ключу, которого в словаре нет.
    ///
    /// Раньше собственный набор здесь знал только /P и /N, а `redact_unix_paths` успевал
    /// превратить «/WSP secret» в «<path> secret»: стереть флаг и оставить значение.
    #[test]
    fn sanitizer_masks_flags_the_owner_knows_and_the_password_it_was_told() {
        let dir = tempdir().expect("tempdir");
        let mut config = config(dir.path());
        config.infobase.password = Some("s3cret-pass".to_owned());

        let sanitized = sanitize_text(
            "cmd /WSP webpass /UC unlockcode /AccessToken tok123 /Ps3cret-pass tail",
            &config,
        );

        assert!(!sanitized.contains("webpass"), "{sanitized}");
        assert!(!sanitized.contains("unlockcode"), "{sanitized}");
        assert!(!sanitized.contains("tok123"), "{sanitized}");
        assert!(
            !sanitized.contains("s3cret-pass"),
            "a known password must be hidden even glued to a flag: {sanitized}"
        );
    }

    #[test]
    fn diagnostics_are_truncated_but_full_sanitizer_is_not() {
        let dir = tempdir().expect("tempdir");
        let config = config(dir.path());
        let input = format!("prefix {} suffix", "x".repeat(1_500));

        let excerpt = sanitize_text(&input, &config);
        let full = sanitize_text_full(&input, &config);

        assert!(excerpt.contains("(truncated)"));
        assert!(!full.contains("(truncated)"));
        assert!(full.len() > excerpt.len());
    }

    #[test]
    fn compact_report_hides_passed_cases() {
        let report = sample_report();
        let compact = compact_report(&report);
        assert_eq!(compact.suites[0].cases.len(), 1);
        assert_eq!(compact.suites[0].cases[0].status, TestStatus::Failed);
    }

    #[test]
    fn stack_trace_is_truncated() {
        let trace = "a".repeat(700);
        let truncated = truncate_stack_trace(&trace);
        assert!(truncated.contains("truncated"));
        assert!(truncated.len() < trace.len());
    }

    #[test]
    fn materialize_vanessa_runner_log_copies_raw_bytes() {
        let dir = tempdir().expect("tempdir");
        let artifacts = create_artifacts(dir.path());
        std::fs::create_dir_all(&artifacts.run_dir).expect("run dir");
        let payload = [0xff, 0xfe, 0x00, b'J', b'u', b'n'];
        std::fs::write(&artifacts.platform_log, payload).expect("write platform log");

        materialize_vanessa_runner_log(&artifacts).expect("materialize log");

        let copied = std::fs::read(&artifacts.runner_log).expect("read runner log");
        assert_eq!(copied, payload);
    }

    #[test]
    fn materialize_vanessa_runner_log_falls_back_when_runner_log_is_empty() {
        let dir = tempdir().expect("tempdir");
        let artifacts = create_artifacts(dir.path());
        std::fs::create_dir_all(&artifacts.run_dir).expect("run dir");
        std::fs::write(&artifacts.platform_log, b"enterprise /Out").expect("write platform log");
        std::fs::write(&artifacts.runner_log, b"").expect("write empty runner log");

        materialize_vanessa_runner_log(&artifacts).expect("materialize log");

        let copied = std::fs::read(&artifacts.runner_log).expect("read runner log");
        assert_eq!(copied, b"enterprise /Out");
    }

    #[test]
    fn materialize_vanessa_runner_log_returns_warning_on_missing_source() {
        let dir = tempdir().expect("tempdir");
        let artifacts = create_artifacts(dir.path());
        std::fs::create_dir_all(&artifacts.run_dir).expect("run dir");

        let warning = materialize_vanessa_runner_log(&artifacts).expect_err("warning");
        assert!(warning.contains("failed to materialize Vanessa runner log"));
    }

    #[test]
    fn vanessa_refuses_an_ambiguous_junit_fallback() {
        let dir = tempdir().expect("tempdir");
        let mut artifacts = create_artifacts(dir.path());
        let nested = artifacts.junit_dir.join("nested");
        std::fs::create_dir_all(&nested).expect("JUnit directory");
        std::fs::write(
            artifacts.junit_dir.join("passed.xml"),
            r#"<testsuite name="passed"><testcase name="pass"/></testsuite>"#,
        )
        .expect("passing report");
        std::fs::write(
            nested.join("failed.XML"),
            r#"<testsuite name="failed"><testcase name="fail"><failure/></testcase></testsuite>"#,
        )
        .expect("failing report");

        let expected_path = artifacts.junit_xml.clone();
        let error = resolve_vanessa_junit_path(&mut artifacts).expect_err("ambiguous report");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(artifacts.junit_xml, expected_path);

        #[cfg(unix)]
        {
            let nested_report = nested.join("failed.XML");
            let original = artifacts.run_dir.join("failed-original.xml");
            std::fs::rename(&nested_report, &original).expect("move the failing report");
            std::os::unix::fs::symlink(original, nested_report).expect("link the failing report");
            assert_eq!(
                resolve_vanessa_junit_path(&mut artifacts)
                    .expect_err("a linked report also makes the selection ambiguous")
                    .kind(),
                std::io::ErrorKind::InvalidData
            );
        }

        let retained = retain_run_artifacts(&artifacts);
        let retained_paths = crate::domain::test::RetainedPaths::from_artifact_set(&retained)
            .expect("retained paths");
        assert!(retained_paths
            .run_dir
            .as_ref()
            .unwrap()
            .join("junit/passed.xml")
            .is_file());
        assert!(retained_paths
            .run_dir
            .as_ref()
            .unwrap()
            .join("junit/nested/failed.XML")
            .is_file());

        std::fs::write(
            &expected_path,
            r#"<testsuite name="canonical"><testcase name="pass"/></testsuite>"#,
        )
        .expect("canonical report");
        resolve_vanessa_junit_path(&mut artifacts).expect("prefer canonical report");
        assert_eq!(artifacts.junit_xml, expected_path.canonicalize().unwrap());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn vanessa_refuses_a_junit_directory_outside_its_run() {
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let other_run = dir.path().join("other-run");
        std::fs::create_dir(&other_run).unwrap();
        std::fs::write(other_run.join("report.xml"), "<testsuite/>").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other_run, &artifacts.junit_dir).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;

            let status = std::process::Command::new("cmd.exe")
                .args(["/d", "/c"])
                .raw_arg(format!(
                    r#"mklink /J "{}" "{}""#,
                    artifacts.junit_dir.display(),
                    other_run.display()
                ))
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        }

        assert_eq!(
            resolve_vanessa_junit_path(&mut artifacts)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[cfg(unix)]
    #[test]
    fn vanessa_does_not_retain_a_link_to_another_runs_report() {
        use crate::domain::artifact::ARTIFACT_ROLE_REPORT;

        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let foreign = dir.path().join("foreign.xml");
        std::fs::write(&foreign, "<testsuite/>").unwrap();
        std::os::unix::fs::symlink(foreign, &artifacts.junit_xml).unwrap();

        assert!(resolve_vanessa_junit_path(&mut artifacts).is_err());
        let retained = retain_run_artifacts(&artifacts);
        assert!(retained.get_by_role(ARTIFACT_ROLE_REPORT).is_none());
        let paths = crate::domain::test::RetainedPaths::from_artifact_set(&retained).unwrap();
        let json = serde_json::to_value(paths).unwrap();
        assert!(json.get("junit_xml").is_none());
        assert!(json.get("yaxunit_log").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn vanessa_rejects_a_replaced_run_directory() {
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let other_run = dir.path().join("other-run");
        std::fs::create_dir(&other_run).unwrap();
        std::fs::write(other_run.join("report.xml"), "<testsuite/>").unwrap();
        std::fs::write(other_run.join("platform.log"), "another run").unwrap();
        std::fs::remove_dir(&artifacts.run_dir).unwrap();
        std::os::unix::fs::symlink(&other_run, &artifacts.run_dir).unwrap();

        assert!(resolve_vanessa_junit_path(&mut artifacts).is_err());
        assert!(materialize_vanessa_runner_log(&artifacts).is_err());
        assert!(retain_run_artifacts(&artifacts).items.is_empty());
        assert!(!other_run.join("yax.log").exists());
    }

    #[test]
    fn junit_rejects_a_different_run_at_the_original_path() {
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        std::fs::rename(&artifacts.run_dir, dir.path().join("original")).unwrap();
        let previous = dir.path().join("previous");
        std::fs::create_dir(&previous).unwrap();
        std::fs::write(previous.join("report.xml"), "<testsuite/>").unwrap();
        std::fs::rename(previous, &artifacts.run_dir).unwrap();
        std::fs::write(&artifacts.sentinel, "another run").unwrap();

        assert!(resolve_vanessa_junit_path(&mut artifacts).is_err());
        let parsed = parse_junit_report(&mut artifacts, None);
        assert!(parsed.payload.is_none());
        assert_eq!(parsed.errors[0].code, TestErrorKind::JunitMalformed.code());
        assert!(retain_run_artifacts(&artifacts).items.is_empty());
        super::cleanup_run_dir(&artifacts);
        assert!(artifacts.sentinel.is_file());
        assert!(artifacts.junit_xml.is_file());
    }

    #[test]
    fn private_allure_rechecks_exact_bytes_before_exporting_either_report() {
        for replace_json in [true, false] {
            let dir = tempdir().unwrap();
            let cfg = config(dir.path());
            let mut a = super::create_artifacts(&cfg, "private", true).unwrap();
            a.privacy
                .protect(&a.run_dir, &serde_json::json!({}), &cfg)
                .unwrap();
            a.privacy.remember("fixture-secret");
            let native = a.run_dir.join("allure");
            std::fs::create_dir(&native).unwrap();
            let input = native.join("a-result.json");
            let mut item = serde_json::json!({"name":"pass","uuid":"id","status":"passed",
                "attachments":[{"source":"safe.txt"},{"source":"log.txt"}]});
            std::fs::write(&input, item.to_string()).unwrap();
            std::fs::write(native.join("safe.txt"), "safe").unwrap();
            std::fs::write(native.join("log.txt"), "safe").unwrap();
            let xml = br#"<testsuite name="s"><testcase name="pass"/></testsuite>"#;
            std::fs::write(&a.junit_xml, xml).unwrap();
            super::va_privacy::finish(&mut a).unwrap();
            assert!(!a.sensitive_report);
            let report = parse_junit_report(&mut a, None).payload.unwrap();
            if replace_json {
                item["description"] = serde_json::json!("fixture-secret");
                std::fs::write(input, item.to_string()).unwrap();
            } else {
                std::fs::write(native.join("log.txt"), "fixture-secret").unwrap();
            }
            let mut args = selection_request();
            args.junit_dir = Some(dir.path().join("xml"));
            args.allure_dir = Some(dir.path().join("out"));
            let mut exported = super::ArtifactSet::default();
            let err = super::export::publish(
                &args,
                &a,
                &report,
                Some(xml),
                None,
                &mut exported,
                &mut Vec::new(),
            )
            .unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(exported.items.is_empty());
            for name in ["out", "xml"] {
                assert_eq!(std::fs::read_dir(dir.path().join(name)).unwrap().count(), 0);
            }
        }
    }

    #[test]
    fn export_requires_the_original_report_even_for_allure_only() {
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let xml = br#"<testsuite name="suite"><testcase name="pass"/></testsuite>"#;
        std::fs::write(&artifacts.junit_xml, xml).unwrap();
        let unfinished = retain_run_artifacts(&artifacts);
        assert!(unfinished
            .get_by_role(crate::domain::artifact::ARTIFACT_ROLE_REPORT)
            .is_none());
        assert!(unfinished.root_dir.is_some());
        let mut bytes = Vec::new();
        let report = parse_junit_report(&mut artifacts, Some(&mut bytes))
            .payload
            .unwrap();
        let mut args = selection_request();
        args.junit_dir = Some(dir.path().join("xml"));
        let mut files = super::ArtifactSet::default();
        std::fs::write(&artifacts.junit_xml, "changed after parsing").unwrap();
        super::export::publish(
            &args,
            &artifacts,
            &report,
            Some(&bytes),
            None,
            &mut files,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(std::fs::read(&files.items[0].path).unwrap(), xml);

        std::fs::rename(&artifacts.junit_xml, dir.path().join("old.xml")).unwrap();
        std::fs::write(&artifacts.junit_xml, xml).unwrap();
        args.allure_dir = Some(dir.path().join("allure"));
        for snapshot in [Some(bytes.as_slice()), None] {
            let mut files = super::ArtifactSet::default();
            assert!(super::export::publish(
                &args,
                &artifacts,
                &report,
                snapshot,
                None,
                &mut files,
                &mut Vec::new()
            )
            .is_err());
            assert!(files.items.is_empty());
            assert!(!args.allure_dir.as_ref().unwrap().exists());
            args.junit_dir = None;
        }
    }

    #[test]
    fn allure_suite_problems_are_fixtures_not_extra_cases() {
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let xml = r#"<testsuites>
          <testsuite name="mixed" context="server"><error message="setup"/><failure message="suite"/>
            <testcase name="ok"><properties><property name="tag" value="smoke"/></properties></testcase>
            <testcase name="failed"><failure message="assertion">stack</failure></testcase>
            <testcase name="error"><error message="unexpected"/></testcase>
          </testsuite>
          <testsuite name="empty"><error message="setup"/></testsuite>
        </testsuites>"#;
        std::fs::write(&artifacts.junit_xml, xml).unwrap();
        let report = parse_junit_report(&mut artifacts, None).payload.unwrap();
        let mut args = selection_request();
        let out = dir.path().join("allure");
        args.allure_dir = Some(out.clone());
        super::export::publish(
            &args,
            &artifacts,
            &report,
            None,
            None,
            &mut Default::default(),
            &mut Vec::new(),
        )
        .unwrap();
        let mut statuses = Vec::new();
        let mut counts = Vec::new();
        for file in std::fs::read_dir(out).unwrap() {
            let item: serde_json::Value =
                serde_json::from_slice(&std::fs::read(file.unwrap().path()).unwrap()).unwrap();
            if let Some(children) = item["children"].as_array() {
                counts.push((children.len(), item["befores"].as_array().unwrap().len()));
            } else {
                statuses.push(item["status"].as_str().unwrap().to_owned());
                if item["name"] == "ok" {
                    assert!(item["labels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|tag| tag["value"] == "smoke"));
                }
                if item["name"] == "failed" {
                    assert_eq!(item["statusDetails"]["trace"], "stack");
                }
            }
        }
        statuses.sort();
        counts.sort();
        assert_eq!(statuses, ["broken", "failed", "passed"]);
        assert_eq!(counts, [(0, 1), (3, 2)]);
    }

    #[test]
    fn junit_rechecks_the_parsed_report_before_retention() {
        use crate::domain::artifact::ARTIFACT_ROLE_REPORT;
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let report = r#"<testsuite name="suite"><testcase name="pass"/></testsuite>"#;
        std::fs::write(&artifacts.junit_xml, report).unwrap();
        assert!(parse_junit_report(&mut artifacts, None).payload.is_some());
        assert!(retain_run_artifacts(&artifacts)
            .get_by_role(ARTIFACT_ROLE_REPORT)
            .is_some());
        std::fs::rename(&artifacts.junit_xml, dir.path().join("parsed.xml")).unwrap();
        std::fs::write(&artifacts.junit_xml, report).unwrap();
        assert!(retain_run_artifacts(&artifacts)
            .get_by_role(ARTIFACT_ROLE_REPORT)
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn junit_does_not_accept_recreated_entries_after_unlink() {
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let report = r#"<testsuite name="suite"><testcase name="pass"/></testsuite>"#;
        std::fs::write(&artifacts.junit_xml, report).unwrap();
        assert!(parse_junit_report(&mut artifacts, None).payload.is_some());
        std::fs::remove_file(&artifacts.junit_xml).unwrap();
        std::fs::write(&artifacts.junit_xml, report).unwrap();
        assert!(super::open_junit(&artifacts).is_err());
        std::fs::remove_dir_all(&artifacts.run_dir).unwrap();
        std::fs::create_dir(&artifacts.run_dir).unwrap();
        assert!(super::check_run_dir(&artifacts).is_err());
    }

    #[test]
    fn junit_does_not_read_or_publish_a_hard_link_to_another_report() {
        let dir = tempdir().unwrap();
        let mut artifacts = create_artifacts(dir.path());
        let previous = dir.path().join("previous.xml");
        std::fs::write(&previous, "<testsuite/>").unwrap();
        std::fs::hard_link(previous, &artifacts.junit_xml).unwrap();
        let parsed = parse_junit_report(&mut artifacts, None);
        assert_eq!(parsed.errors[0].code, TestErrorKind::JunitMalformed.code());
        let paths = crate::domain::test::RetainedPaths::from_artifact_set(&retain_run_artifacts(
            &artifacts,
        ))
        .unwrap();
        assert!(paths.junit_xml.is_none());
    }

    #[test]
    fn vanessa_junit_parse_failure_retains_materialized_runner_log() {
        let dir = tempdir().expect("tempdir");
        let mut artifacts = create_artifacts(dir.path());
        std::fs::create_dir_all(&artifacts.run_dir).expect("run dir");
        std::fs::write(&artifacts.platform_log, b"enterprise /Out").expect("platform log");

        materialize_vanessa_runner_log(&artifacts).expect("materialize log");
        let junit_parse = parse_junit_report(&mut artifacts, None);
        assert!(junit_parse.payload.is_none());
        assert_eq!(
            junit_parse.errors[0].code,
            TestErrorKind::JunitNotProduced.code()
        );

        let retained = retain_run_artifacts(&artifacts);
        let retained_paths = crate::domain::test::RetainedPaths::from_artifact_set(&retained)
            .expect("retained paths");
        assert!(retained_paths.junit_xml.is_none());
        assert!(retained_paths.yaxunit_log.as_ref().unwrap().exists());
        assert_eq!(retained_paths.yaxunit_log, Some(artifacts.runner_log));
    }

    #[test]
    fn unsafe_vanessa_profile_name_is_rejected() {
        let dir = tempdir().expect("tempdir");
        let mut config = config(dir.path());
        let epf = dir.path().join("runner.epf");
        let params = dir.path().join("params.json");
        let feature = dir.path().join("features");
        std::fs::write(&epf, "epf").expect("epf");
        std::fs::write(&params, "{}").expect("params");
        std::fs::create_dir_all(&feature).expect("feature dir");

        config.tools.va.epf_path = Some(epf);
        config.tests.va.params_path = Some(params);
        config.tests.va.profile = Some("bad/name".to_owned());
        config.tests.va.profiles.insert(
            "bad/name".to_owned(),
            VanessaProfileConfig {
                feature_path: Some(feature),
                ..VanessaProfileConfig::default()
            },
        );

        let args = crate::use_cases::request::TestRequest {
            junit_dir: None,
            allure_dir: None,
            full: false,
            source_set: None,
            scope: crate::use_cases::request::TestScopeRequest::All,
            execution: crate::domain::runner::ScenarioExecutionRequest {
                profile: RunnerProfile {
                    id: "bad/name".to_owned(),
                    kind: RunnerKind::Vanessa,
                    output_formats: vec![],
                    backend_hint: Some("enterprise".to_owned()),
                },
                client_mode: Some(LaunchClientModeRequest::Thin),
                timeouts: ExecutionTimeouts::default(),
                policy: ExecutionPolicy::default(),
                launch: LaunchOptions::default(),
            },
        };

        let context = ExecutionContext::cli(CommandName::Test);
        let result = super::run_tests(&context, &config, &args);
        assert!(result.is_err());
        let error = result.expect_err("error");
        assert!(error.error.to_string().contains("unsafe path characters"));
    }

    #[test]
    fn run_tests_reports_cancelled_execution_before_first_safe_point() {
        let dir = tempdir().expect("tempdir");
        let config = config(dir.path());
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let context = ExecutionContext::cli(CommandName::Test).with_cancellation(cancellation);
        let args = selection_request();
        let failure = run_tests(&context, &config, &args).expect_err("cancelled");
        assert_eq!(
            failure.error.kind(),
            crate::use_cases::result::UseCaseErrorKind::Cancelled(
                crate::support::error::CancelledAt::Boundary
            )
        );
        let payload = failure.payload.expect("payload");

        assert_eq!(payload.execution.status, ExecutionStatus::Cancelled);
        assert_eq!(payload.execution.interruptions.len(), 1);
        assert_eq!(
            payload.execution.interruptions[0].phase,
            Some(crate::domain::execution::ExecutionInterruptionPhase::CommandBoundary)
        );
        crate::use_cases::interruption::assert_stopped_at_a_safe_point(&payload.execution);
    }

    fn selection_request() -> TestRequest {
        TestRequest {
            junit_dir: None,
            allure_dir: None,
            full: false,
            source_set: None,
            scope: TestScopeRequest::All,
            execution: ScenarioExecutionRequest {
                profile: RunnerProfile {
                    id: "yaxunit".to_owned(),
                    kind: RunnerKind::YaXUnit,
                    output_formats: vec![],
                    backend_hint: Some("enterprise".to_owned()),
                },
                client_mode: Some(LaunchClientModeRequest::Thin),
                timeouts: ExecutionTimeouts::default(),
                policy: ExecutionPolicy::default(),
                launch: LaunchOptions::default(),
            },
        }
    }

    #[test]
    fn test_stops_at_provider_selection() {
        let args = selection_request();
        let dir = tempdir().expect("tempdir");
        let mut config = config(dir.path());
        config.source_sets.clear();
        std::fs::write(dir.path().join("1Cv8.1CD"), []).expect("prepared base");
        config.infobase =
            crate::config::model::InfobaseConfig::file(format!("File={}", dir.path().display()));
        let mut context = ExecutionContext::cli(CommandName::Test);
        context.cancel_at_selection = true;
        let failure = run_tests(&context, &config, &args).expect_err("cancelled");
        assert_eq!(
            failure.error.kind(),
            crate::use_cases::result::UseCaseErrorKind::Cancelled(
                crate::support::error::CancelledAt::Boundary
            )
        );
        let payload = failure.payload.expect("payload");
        use crate::domain::execution::ExecutionStepStatus::Succeeded;
        let steps: Vec<_> = payload
            .steps
            .iter()
            .map(|step| (step.name.as_str(), step.status))
            .collect();
        assert_eq!(steps.last(), Some(&("prepare_runner", Succeeded)));
        crate::use_cases::interruption::assert_stopped_at_a_safe_point(&payload.execution);
        assert!(payload.execution.errors[0]
            .message
            .contains("during provider selection"));
    }

    fn create_artifacts(root: &std::path::Path) -> RunArtifacts {
        let run_dir = root.join("run");
        std::fs::create_dir_all(&run_dir).unwrap();
        RunArtifacts {
            canonical_run_dir: run_dir.canonicalize().unwrap(),
            run_handle: open_run_directory(&run_dir).unwrap(),
            privacy: Default::default(),
            sensitive_report: false,
            parsed_report: None,
            run_dir,
            config_json: root.join("run/config.json"),
            junit_xml: root.join("run/report.xml"),
            junit_dir: root.join("run/junit"),
            runner_log: root.join("run/yax.log"),
            platform_log: root.join("run/platform.log"),
            sentinel: root.join("run/run.inprogress"),
        }
    }

    pub(super) fn sample_report() -> TestReport {
        TestReport {
            summary: TestSummary {
                total: 2,
                passed: 1,
                failed: 1,
                skipped: 0,
                errors: 0,
            },
            suites: vec![TestSuite {
                name: "suite".to_owned(),
                package: None,
                class_name: None,
                context: None,
                tags: Vec::new(),
                problems: Vec::new(),
                duration_ms: 10,
                cases: vec![
                    TestCase {
                        name: "ok".to_owned(),
                        class_name: None,
                        context: None,
                        tags: Vec::new(),
                        status: TestStatus::Passed,
                        duration_ms: 1,
                        failure_message: None,
                        stack_trace: None,
                        problems: Vec::new(),
                    },
                    TestCase {
                        name: "bad".to_owned(),
                        class_name: None,
                        context: None,
                        tags: Vec::new(),
                        status: TestStatus::Failed,
                        duration_ms: 2,
                        failure_message: Some("boom".to_owned()),
                        stack_trace: Some("trace".to_owned()),
                        problems: Vec::new(),
                    },
                ],
            }],
            extracted_errors: vec![],
        }
    }
}
