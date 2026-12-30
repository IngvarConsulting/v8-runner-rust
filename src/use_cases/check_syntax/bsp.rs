use crate::config::model::{AppConfig, SourceFormat, SourceSetPurpose};
use crate::domain::issue::{Issue, IssueSeverity, ObjectIssue, Occurrence};
use crate::domain::runner::{ExternalEpfWaitOptions, LaunchOptions};
use crate::domain::syntax::{BspArtifacts, CheckName, SyntaxCheckResult, SyntaxCheckStatus};
use crate::platform::{designer::DesignerDsl, locator::UtilityType, utilities::PlatformUtilities};
use crate::use_cases::{
    context::{ExecutionContext, InterruptionSafetyClass},
    launch_app,
    request::{EnterpriseLaunchTarget, LaunchRequest, LaunchTargetRequest},
    result::{UseCaseError, UseCaseErrorKind, UseCaseFailure, UseCaseResult},
};
use crate::use_cases::{request::BspRequest, run_tests, source_inventory::SourceSetInventory};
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

fn parse(xml: &str) -> Result<Vec<Finding>, String> {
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

    if report
        .findings
        .iter()
        .any(|f| f.rule.trim().is_empty() && f.message.trim().is_empty())
    {
        return Err("empty BSP finding".into());
    }
    Ok(report.findings)
}

impl Finding {
    fn into_issue(self) -> Issue {
        Issue::Object(ObjectIssue {
            object: self.object,
            check: Some(self.rule),
            subsystem: Some(self.subsystem),
            message: self.message,
            severity: IssueSeverity::Error,
            occurrences: vec![Occurrence {
                context: None,
                count: 1,
            }],
        })
    }

    fn sarif(&self) -> serde_json::Value {
        let message = if self.message.trim().is_empty() {
            &self.rule
        } else {
            &self.message
        };
        let mut result = json!({
            "level":"error",
            "message":{"text":message},
            "properties":{"subsystem":self.subsystem,"object":self.object,"check":self.rule}
        });
        if !self.rule.trim().is_empty() {
            result["ruleId"] = json!(self.rule);
        }
        if !self.object.trim().is_empty() {
            result["locations"] =
                json!([{"logicalLocations":[{"fullyQualifiedName":self.object}]}]);
        }
        result
    }
}

fn sarif(findings: &[Finding], source_set: Option<&str>) -> serde_json::Value {
    let mut run = json!({
        "tool":{"driver":{"name":"ПроверкаВнедренияБСП"}},
        "results":findings.iter().map(Finding::sarif).collect::<Vec<_>>()
    });
    if let Some(set) = source_set {
        run["properties"] = json!({"v8SourceSet":set});
    }
    json!({"version":"2.1.0","runs":[run]})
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

fn setup(error: impl ToString) -> UseCaseError {
    UseCaseError::new(UseCaseErrorKind::Runtime, error.to_string())
}

fn run(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BspRequest,
    dir: &Path,
) -> Result<Vec<Issue>, UseCaseError> {
    let invalid = |msg| UseCaseError::new(UseCaseErrorKind::Validation, msg);
    let report = &args.report;
    let destination = &args.sarif;
    let sources = match (&args.source_set, &args.sources) {
        (Some(name), None) => {
            let set = SourceSetInventory::new(config).named(name)?;
            if config.format != SourceFormat::Designer
                || set.purpose != SourceSetPurpose::Configuration
            {
                return Err(invalid(
                    "check bsp requires a Designer configuration source set",
                ));
            }
            set.root_in(&config.base_path)
        }
        (None, Some(path)) => path.clone(),
        _ => return Err(invalid("choose --source-set or --sources")),
    };
    if config.target_kind() != crate::domain::capability::TargetKind::File
        || config.v8_connection().file_path().is_none()
    {
        return Err(invalid("check bsp requires a file infobase"));
    }
    if !config.tools.enterprise.additional_launch_keys.is_empty() {
        return Err(invalid(
            "check bsp does not support tools.enterprise.additional-launch-keys",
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

    run_tests::validate_prepared_infobase(config)?;
    fs::create_dir_all(dir).map_err(setup)?;
    run_tests::set_dir_permissions(dir).map_err(setup)?;
    compile(context, config, dir).map_err(setup)?;
    let output = dir.join("result.xml");
    let settings = json!({
        "report": std::path::absolute(report).map_err(setup)?,
        "sources": std::path::absolute(sources).map_err(setup)?,
        "output": output,
        "completed": dir.join("completed")
    });
    run_tests::write_json_file(&dir.join("run.json"), &settings).map_err(setup)?;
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

    let launched =
        launch_app::execute(context, config, &request).map_err(|failure| failure.error)?;
    if !launched
        .external_epf_wait
        .is_some_and(|w| crate::platform::enterprise::client_succeeded(&w.wait))
    {
        return Err(setup("BSP client failed"));
    }
    if !dir.join("completed").is_file() {
        return Err(setup(
            "BSP check did not complete, verify the ERF and see client.log",
        ));
    }
    let xml = fs::read_to_string(output)
        .map_err(|e| setup(format!("BSP result.xml unavailable: {e}")))?;
    let mut findings = parse(xml.trim_start_matches('\u{feff}'))
        .map_err(|e| setup(format!("invalid BSP XML: {e}")))?;
    let connection = config.v8_connection();
    let secrets: Vec<_> = connection
        .password
        .as_deref()
        .filter(|s| !s.is_empty())
        .into_iter()
        .collect();
    for f in &mut findings {
        for name in [&mut f.rule, &mut f.object, &mut f.subsystem] {
            *name = crate::platform::secrets::mask_known_secrets(name, &secrets);
        }
        f.message = crate::platform::secrets::mask_text(&f.message, &secrets);
    }
    let bytes = serde_json::to_vec(&sarif(&findings, args.source_set.as_deref())).map_err(setup)?;
    run_tests::write_new(&std::path::absolute(destination).map_err(setup)?, &bytes)
        .map_err(setup)?;
    Ok(findings.into_iter().map(Finding::into_issue).collect())
}

pub(super) fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    args: &BspRequest,
    started: Instant,
) -> UseCaseResult<SyntaxCheckResult> {
    let dir = run_tests::test_runs_root(config, "bsp").join(uuid::Uuid::new_v4().to_string());
    let log = dir.join("client.log");
    if let Some(failure) = super::interrupted_syntax_failure(context, CheckName::Bsp, started, None)
    {
        return Err(failure);
    }
    let outcome = run(context, config, args, &dir);
    let mut result = super::planned_result(CheckName::Bsp, started);
    result.platform_log_path = log.is_file().then_some(log);
    match outcome {
        Ok(issues) => {
            result.status = if issues.is_empty() {
                SyntaxCheckStatus::Clean
            } else {
                SyntaxCheckStatus::IssuesFound
            };
            result.exit_code = 0;
            result.summary = super::summarize_issues(&issues);
            result.issues = issues;
            result.bsp = Some(BspArtifacts {
                source_set: args.source_set.clone(),
                xml: dir.join("result.xml"),
                sarif: args.sarif.clone(),
            });
            Ok(result)
        }
        Err(error) => {
            result.status = SyntaxCheckStatus::ToolFailed;
            result.message = Some(error.message().to_owned());
            if result.platform_log_path.is_none() && dir.join("designer.log").is_file() {
                result.platform_log_path = Some(dir.join("designer.log"));
            }
            Err(UseCaseFailure::with_payload(error, result))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_bsp_check_has_no_sarif_results() {
        let report = parse("<ПроверкаВнедрения/>").unwrap();
        assert_eq!(report.len(), 0);
        assert_eq!(
            sarif(&report, Some("main"))["runs"][0]["results"],
            json!([])
        );
    }

    #[test]
    fn bsp_preserves_fields_and_does_not_invent_locations() {
        let report=parse("<ПроверкаВнедрения><Ошибка><ПодсистемаБСП>А</ПодсистемаБСП><ОбъектМетаданных>Б</ОбъектМетаданных><Проверка>В</Проверка><ТекстОшибки>Г &amp; Д</ТекстОшибки></Ошибка></ПроверкаВнедрения>").unwrap();
        assert_eq!(report.len(), 1);
        let output = sarif(&report, Some("main"));
        assert_eq!(output["version"], "2.1.0");
        let finding = &output["runs"][0]["results"][0];
        assert_eq!(finding["message"]["text"], "Г & Д");
        assert_eq!(
            finding["properties"],
            json!({"subsystem":"А","object":"Б","check":"В"})
        );
        assert_eq!(
            finding["locations"][0]["logicalLocations"][0]["fullyQualifiedName"],
            "Б"
        );
        assert!(finding["locations"][0].get("physicalLocation").is_none());
        assert_eq!(finding["ruleId"], "В");
        assert_eq!(output["runs"][0]["properties"]["v8SourceSet"], "main");
        assert!(sarif(&report, None)["runs"][0].get("properties").is_none());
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
