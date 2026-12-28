use super::{mask_report, test_runs_root};
use crate::config::model::AppConfig;
use crate::domain::artifact::{ArtifactKind, ArtifactRef, ArtifactSet, ARTIFACT_ROLE_RUN_DIR};
use crate::domain::execution::ExecutionOutcome;
use crate::domain::runner::{ExternalEpfWaitOptions, LaunchOptions};
use crate::domain::test::{
    test_execution_error, test_execution_status, TestCase, TestErrorKind, TestOutputMode,
    TestReport, TestRunResult, TestStatus, TestSuite, TestSummary, TestTarget,
};
use crate::platform::{designer::DesignerDsl, locator::UtilityType, utilities::PlatformUtilities};
use crate::use_cases::{
    context::{ExecutionContext, InterruptionSafetyClass},
    launch_app,
    request::{EnterpriseLaunchTarget, LaunchRequest, LaunchTargetRequest},
    result::{UseCaseError, UseCaseErrorKind, UseCaseFailure, UseCaseResult},
};
use serde::Deserialize;
use serde_json::json;
use std::{fs, path::Path, time::Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    #[serde(rename = "Ошибка", default)]
    findings: Vec<Finding>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Finding {
    #[serde(rename = "ПодсистемаБСП")]
    subsystem: String,
    #[serde(rename = "ОбъектМетаданных")]
    object: String,
    #[serde(rename = "Проверка")]
    rule: String,
    #[serde(rename = "ТекстОшибки")]
    message: String,
}

fn parse(xml: &str) -> Result<TestReport, String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut root = false;
    let mut depth = 0usize;
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(ref e) if depth == 0 => {
                if root || e.name().as_ref() != "ПроверкаВнедрения".as_bytes() {
                    return Err("expected one ПроверкаВнедрения root".into());
                }
                root = true;
                depth = 1;
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Eof if root && depth == 0 => break,
            Event::Eof => return Err("incomplete BSP XML".into()),
            Event::Text(t) if depth == 0 && !t.as_ref().iter().all(u8::is_ascii_whitespace) => {
                return Err("unexpected text outside BSP report".into())
            }
            _ => {}
        }
    }
    let report: Report = quick_xml::de::from_str(xml).map_err(|e| e.to_string())?;
    let failed = report.findings.len() as u32;
    let mut cases = Vec::new();
    for f in report.findings {
        if f.rule.trim().is_empty() && f.message.trim().is_empty() {
            return Err("empty BSP finding".into());
        }
        cases.push(TestCase {
            name: f.rule,
            class_name: Some(f.object),
            context: Some(f.subsystem),
            tags: vec![],
            status: TestStatus::Failed,
            duration_ms: 0,
            failure_message: Some(f.message),
            stack_trace: None,
            problems: vec![],
        });
    }
    Ok(TestReport {
        summary: TestSummary {
            total: failed,
            failed,
            passed: 0,
            skipped: 0,
            errors: 0,
        },
        suites: vec![TestSuite {
            name: "BSP".into(),
            package: None,
            class_name: None,
            context: None,
            tags: vec![],
            cases,
            duration_ms: 0,
            problems: vec![],
        }],
        extracted_errors: vec![],
    })
}

fn sarif(report: &TestReport) -> serde_json::Value {
    let results = report
        .suites
        .iter()
        .flat_map(|suite| &suite.cases)
        .map(|case| {
            let message = case
                .failure_message
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&case.name);
            json!({
                "level": "error",
                "message": {"text": message},
                "properties": {
                    "subsystem": case.context,
                    "object": case.class_name,
                    "check": case.name
                }
            })
        })
        .collect::<Vec<_>>();
    json!({
        "version": "2.1.0",
        "runs": [{"tool": {"driver": {"name": "ПроверкаВнедренияБСП"}}, "results": results}]
    })
}

fn compile(context: &ExecutionContext, config: &AppConfig, dir: &Path) -> Result<(), String> {
    let files = [
        (
            "BspCheck.xml",
            include_bytes!("../bsp/BspCheck.xml").as_slice(),
        ),
        (
            "BspCheck/Forms/Форма.xml",
            include_bytes!("../bsp/Form.xml").as_slice(),
        ),
        (
            "BspCheck/Forms/Форма/Ext/Form.xml",
            include_bytes!("../bsp/Layout.xml").as_slice(),
        ),
        (
            "BspCheck/Forms/Форма/Ext/Form/Module.bsl",
            include_bytes!("../bsp/Module.bsl").as_slice(),
        ),
    ];
    fs::create_dir_all(dir.join("BspCheck/Forms/Форма/Ext/Form")).map_err(|e| e.to_string())?;
    for (name, data) in files {
        fs::write(dir.join(name), data).map_err(|e| e.to_string())?;
    }
    let mut utilities = PlatformUtilities::from_config(config);
    let binary = utilities
        .locate(UtilityType::V8)
        .map_err(|e| e.to_string())?
        .path;
    let dsl = DesignerDsl::new(
        binary,
        config.v8_connection(),
        utilities.runner_for(UtilityType::V8),
        Some(dir.join("designer.log")),
        context.process_policy(InterruptionSafetyClass::GracefulThenKill, None),
    );
    let output = dsl
        .load_external_data_processor_or_report_from_files(
            &dir.join("BspCheck.xml"),
            &dir.join("check.epf"),
        )
        .map_err(|e| e.to_string())?;
    if output.process.interruption.is_some()
        || output.process.outcome().is_err()
        || !dir.join("check.epf").is_file()
    {
        return Err("cannot compile BSP helper, see designer.log".into());
    }
    Ok(())
}

type Failure = (TestErrorKind, UseCaseError);
fn setup(message: impl ToString) -> Failure {
    (
        TestErrorKind::TestSetupFailed,
        UseCaseError::new(UseCaseErrorKind::Runtime, message.to_string()),
    )
}

fn run(
    context: &ExecutionContext,
    config: &AppConfig,
    dir: &Path,
    report: &Path,
    sources: &Path,
    destination: &Path,
) -> Result<TestReport, Failure> {
    let invalid = |msg| {
        (
            TestErrorKind::TestSetupFailed,
            UseCaseError::new(UseCaseErrorKind::Validation, msg),
        )
    };
    if config.target_kind() != crate::domain::capability::TargetKind::File
        || config.v8_connection().file_path().is_none()
    {
        return Err(invalid("test bsp requires a file infobase"));
    }
    if !config.tools.enterprise.additional_launch_keys.is_empty() {
        return Err(invalid(
            "test bsp does not support tools.enterprise.additional-launch-keys",
        ));
    }
    if !report.is_file()
        || !report
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("erf"))
    {
        return Err(invalid("expected an existing BSP .erf report"));
    }
    if !sources.join("Configuration.xml").is_file() {
        return Err(invalid("expected Configuration.xml in --sources"));
    }
    if destination.try_exists().map_err(setup)? {
        return Err(invalid("--sarif must name a new file"));
    }
    super::coordinator::validate_prepared_infobase(config)
        .map_err(|error| (TestErrorKind::InfobaseUnavailable, error.into()))?;
    fs::create_dir_all(dir).map_err(setup)?;
    super::set_dir_permissions(dir).map_err(setup)?;
    compile(context, config, dir).map_err(setup)?;
    let output = dir.join("result.xml");
    let settings = json!({
        "report": std::path::absolute(report).map_err(setup)?,
        "sources": std::path::absolute(sources).map_err(setup)?,
        "output": output,
        "completed": dir.join("completed")
    });
    super::write_json_file(&dir.join("run.json"), &settings).map_err(setup)?;
    let path = |s: &str| dir.join(s).display().to_string();
    let request = LaunchRequest {
        target: LaunchTargetRequest::Enterprise(EnterpriseLaunchTarget::ThinClient),
        interactive_login: false,
        client_mcp: None,
        via: None,
        dry_run: false,
        launch: LaunchOptions {
            c: Some(path("run.json")),
            execute: Some(path("check.epf")),
            out: Some(path("client.log")),
            external_epf_wait: Some(ExternalEpfWaitOptions {
                timeout_ms: config.tests.execution_timeout_seconds.saturating_mul(1000),
                stderr_output: path("stderr.log"),
            }),
            ..Default::default()
        },
    };
    let launched = launch_app::execute(context, config, &request).map_err(|failure| {
        let timeout = failure
            .payload
            .as_ref()
            .and_then(|p| p.external_epf_wait.as_ref())
            .is_some_and(|w| w.wait.timed_out);
        (
            if timeout {
                TestErrorKind::EnterpriseTimedOut
            } else {
                TestErrorKind::EnterpriseSpawnFailed
            },
            failure.error,
        )
    })?;
    if !launched
        .external_epf_wait
        .is_some_and(|w| crate::platform::enterprise::client_succeeded(&w.wait))
    {
        return Err((
            TestErrorKind::EnterpriseExitedNonZero,
            setup("BSP client failed").1,
        ));
    }
    if !dir.join("completed").is_file() {
        return Err(setup(
            "BSP check did not complete, verify the ERF and see client.log",
        ));
    }
    let xml = fs::read_to_string(output)
        .map_err(|e| setup(format!("BSP result.xml unavailable: {e}, see client.log")))?;
    let mut report = parse(xml.trim_start_matches('\u{feff}'))
        .map_err(|e| setup(format!("invalid BSP XML: {e}")))?;
    mask_report(&mut report, config);
    let bytes = serde_json::to_vec(&sarif(&report)).map_err(setup)?;
    super::export::write_new(&std::path::absolute(destination).map_err(setup)?, &bytes)
        .map_err(setup)?;
    Ok(report)
}

pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    report: &Path,
    sources: &Path,
    destination: &Path,
) -> UseCaseResult<TestRunResult> {
    let started = Instant::now();
    let dir = test_runs_root(config, "bsp").join(uuid::Uuid::new_v4().to_string());
    let mut outcome = ExecutionOutcome::default();
    let failure = match run(context, config, &dir, report, sources, destination) {
        Ok(report) => {
            let failed = report.summary.failed;
            outcome = outcome
                .with_metrics(report.summary.clone().into())
                .with_payload(report);
            (failed > 0).then(|| {
                (
                    TestErrorKind::TestFailures,
                    UseCaseError::new(UseCaseErrorKind::Runtime, format!("{failed} BSP findings")),
                )
            })
        }
        Err(failure) => Some(failure),
    };
    if dir.is_dir() {
        let mut artifacts = ArtifactSet::with_root(&dir);
        artifacts.push(
            ArtifactRef::new(ArtifactKind::RunDirectory, &dir).with_role(ARTIFACT_ROLE_RUN_DIR),
        );
        if dir.join("result.xml").is_file() {
            artifacts.push(
                ArtifactRef::new(ArtifactKind::Report, dir.join("result.xml")).with_role("bsp_xml"),
            );
        }
        if outcome.payload.is_some() {
            artifacts.push(ArtifactRef::new(ArtifactKind::Report, destination).with_role("sarif"));
        }
        outcome.artifacts = Some(artifacts);
    }
    if let Some((kind, error)) = &failure {
        outcome.status = test_execution_status(Some(kind.clone()), false);
        outcome
            .errors
            .push(test_execution_error(kind.clone(), error.message()));
    }
    let result = TestRunResult::from_outcome(
        outcome,
        TestTarget::All,
        TestOutputMode::Full,
        vec![],
        vec![],
        started.elapsed().as_millis() as u64,
    );
    match failure {
        Some((_, error)) => Err(UseCaseFailure::with_payload(error, result)),
        None => Ok(result),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_bsp_check_has_no_sarif_results() {
        let report = parse("<ПроверкаВнедрения/>").unwrap();
        assert_eq!(report.summary.failed, 0);
        assert_eq!(sarif(&report)["runs"][0]["results"], json!([]));
    }

    #[test]
    fn bsp_preserves_fields_and_does_not_invent_locations() {
        let report=parse("<ПроверкаВнедрения><Ошибка><ПодсистемаБСП>А</ПодсистемаБСП><ОбъектМетаданных>Б</ОбъектМетаданных><Проверка>В</Проверка><ТекстОшибки>Г &amp; Д</ТекстОшибки></Ошибка></ПроверкаВнедрения>").unwrap();
        assert_eq!(report.summary.failed, 1);
        let output = sarif(&report);
        assert_eq!(output["version"], "2.1.0");
        let finding = &output["runs"][0]["results"][0];
        assert_eq!(finding["message"]["text"], "Г & Д");
        assert_eq!(
            finding["properties"],
            json!({"subsystem":"А","object":"Б","check":"В"})
        );
        assert!(finding.get("locations").is_none());
    }

    #[test]
    fn malformed_bsp_reports_are_never_clean() {
        for xml in [
            "",
            "<other/>",
            "<ПроверкаВнедрения>",
            "<ПроверкаВнедрения/><other/>",
            "<ПроверкаВнедрения><Ошибка/></ПроверкаВнедрения>",
            "<ПроверкаВнедрения><Other/></ПроверкаВнедрения>",
        ] {
            assert!(parse(xml).is_err(), "{xml}");
        }
    }
}
