use std::io::BufRead;

use quick_xml::encoding::Decoder;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use thiserror::Error;

use crate::domain::execution::{ExecutionError, ExecutionMetrics};
use crate::domain::test::{TestCase, TestProblem, TestReport, TestStatus, TestSuite, TestSummary};
use crate::parsers::NormalizedParse;

#[derive(Debug, Error)]
pub enum JunitError {
    #[error("junit file is empty")]
    Empty,
    #[error("failed to parse junit xml: {0}")]
    Malformed(String),
}

enum Element {
    Suites,
    Suite(TestSuite),
    Case(TestCase),
    Properties,
    Other,
}

pub fn parse<R: BufRead>(reader: R) -> Result<TestReport, JunitError> {
    let mut xml = Reader::from_reader(reader);
    // Treat self-closing suites, cases and problems exactly like explicit pairs.
    xml.config_mut().expand_empty_elements = true;

    let mut buf = Vec::new();
    let mut suites = Vec::new();
    let mut elements = Vec::new();
    let mut root_seen = false;
    let mut preamble_seen = false;

    loop {
        match xml.read_event_into(&mut buf).map_err(malformed)? {
            Event::Start(event) => {
                let at_root = elements.is_empty();
                if at_root {
                    if root_seen || !matches!(event.name().as_ref(), b"testsuites" | b"testsuite") {
                        return Err(malformed("expected a single testsuites or testsuite root"));
                    }
                    root_seen = true;
                }
                if let Some(status) = problem_status(event.name().as_ref()) {
                    match elements.last_mut() {
                        Some(Element::Case(case)) => {
                            apply_problem(case, read_problem(&mut xml, &event, status)?);
                            buf.clear();
                            continue;
                        }
                        Some(Element::Suite(suite)) if status != TestStatus::Skipped => {
                            suite.problems.push(read_problem(&mut xml, &event, status)?);
                            buf.clear();
                            continue;
                        }
                        _ => {}
                    }
                }
                let mut attributes = read_attributes(&event, xml.decoder())?;
                if event.name().as_ref() == b"property" && attributes.name.as_deref() == Some("tag")
                {
                    let tags = match elements.as_mut_slice() {
                        [.., Element::Suite(suite), Element::Properties] => Some(&mut suite.tags),
                        [.., Element::Case(case), Element::Properties] => Some(&mut case.tags),
                        _ => None,
                    };
                    if let Some((tags, value)) = tags.zip(attributes.value.take()) {
                        tags.push(value);
                    }
                }
                let element = match (event.name().as_ref(), elements.last()) {
                    (b"properties", Some(Element::Suite(_) | Element::Case(_))) => {
                        Element::Properties
                    }
                    (b"testsuites", None) => Element::Suites,
                    (b"testsuite", None | Some(Element::Suites | Element::Suite(_))) => {
                        Element::Suite(TestSuite {
                            name: attributes.name.unwrap_or_default(),
                            package: attributes.package,
                            class_name: attributes.class_name,
                            context: attributes.context,
                            tags: Vec::new(),
                            duration_ms: seconds_attr_to_ms(attributes.time.as_deref()),
                            cases: Vec::new(),
                            problems: Vec::new(),
                        })
                    }
                    (b"testcase", Some(Element::Suite(_))) => Element::Case(TestCase {
                        name: attributes.name.unwrap_or_default(),
                        class_name: attributes.class_name,
                        context: attributes.context,
                        tags: Vec::new(),
                        status: TestStatus::Passed,
                        duration_ms: seconds_attr_to_ms(attributes.time.as_deref()),
                        failure_message: None,
                        stack_trace: None,
                        problems: Vec::new(),
                    }),
                    _ => Element::Other,
                };
                elements.push(element);
            }
            Event::End(_) => match elements.pop() {
                Some(Element::Suite(suite)) => suites.push(suite),
                Some(Element::Case(case)) => {
                    if let Some(Element::Suite(suite)) = elements.last_mut() {
                        suite.cases.push(case);
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                let text = text.unescape().map_err(malformed)?;
                if elements.is_empty() && !text.trim().is_empty() {
                    return Err(malformed("unexpected text outside the JUnit root"));
                }
            }
            Event::CData(text) => {
                if elements.is_empty() {
                    return Err(malformed("unexpected CDATA outside the JUnit root"));
                }
                xml.decoder().decode(text.as_ref()).map_err(malformed)?;
            }
            Event::Decl(_) if root_seen || preamble_seen => {
                return Err(malformed(
                    "unexpected XML declaration in the JUnit document",
                ));
            }
            Event::Decl(_) | Event::Comment(_) | Event::PI(_) => preamble_seen = true,
            Event::DocType(_) => {
                return Err(malformed(
                    "JUnit document type declarations are not supported",
                ))
            }
            Event::Eof => break,
            Event::Empty(_) => return Err(malformed("unexpanded self-closing JUnit element")),
        }
        buf.clear();
    }
    if !elements.is_empty() || (!root_seen && preamble_seen) {
        return Err(malformed("unexpected end of JUnit document"));
    }
    if !root_seen {
        return Err(JunitError::Empty);
    }

    let mut summary = TestSummary {
        total: 0,
        passed: 0,
        failed: 0,
        skipped: 0,
        errors: 0,
    };
    for case in suites.iter().flat_map(|suite| &suite.cases) {
        summary.total += 1;
        match case.status {
            TestStatus::Passed => summary.passed += 1,
            TestStatus::Failed => summary.failed += 1,
            TestStatus::Skipped => summary.skipped += 1,
            TestStatus::Error => summary.errors += 1,
        }
    }

    Ok(TestReport {
        summary,
        suites,
        extracted_errors: Vec::new(),
    })
}

pub fn parse_normalized<R: BufRead>(reader: R) -> NormalizedParse<TestReport> {
    match parse(reader) {
        Ok(report) => NormalizedParse::default()
            .with_metrics(ExecutionMetrics::from(&report.summary))
            .with_payload(report),
        Err(error) => NormalizedParse::default().with_errors(vec![match error {
            JunitError::Empty => ExecutionError::new("junit_empty", "junit file is empty"),
            JunitError::Malformed(message) => {
                ExecutionError::new("junit_malformed", "failed to parse junit xml")
                    .with_details(vec![message])
            }
        }]),
    }
}

#[derive(Default)]
struct Attributes {
    name: Option<String>,
    class_name: Option<String>,
    package: Option<String>,
    context: Option<String>,
    time: Option<String>,
    message: Option<String>,
    kind: Option<String>,
    value: Option<String>,
}

fn read_attributes(event: &BytesStart<'_>, decoder: Decoder) -> Result<Attributes, JunitError> {
    let mut fields = Attributes::default();
    for attribute in event.attributes() {
        let attribute = attribute.map_err(malformed)?;
        let value = attribute
            .decode_and_unescape_value(decoder)
            .map_err(malformed)?;
        if value.is_empty() {
            continue;
        }
        let destination = match attribute.key.as_ref() {
            b"name" => &mut fields.name,
            b"classname" => &mut fields.class_name,
            b"package" => &mut fields.package,
            b"context" => &mut fields.context,
            b"time" => &mut fields.time,
            b"message" => &mut fields.message,
            b"type" => &mut fields.kind,
            b"value" => &mut fields.value,
            _ => continue,
        };
        *destination = Some(value.into_owned());
    }
    Ok(fields)
}

fn problem_status(name: &[u8]) -> Option<TestStatus> {
    Some(match name {
        b"failure" => TestStatus::Failed,
        b"error" => TestStatus::Error,
        b"skipped" => TestStatus::Skipped,
        _ => return None,
    })
}

fn read_problem<R: BufRead>(
    xml: &mut Reader<R>,
    event: &BytesStart<'_>,
    status: TestStatus,
) -> Result<TestProblem, JunitError> {
    let attributes = read_attributes(event, xml.decoder())?;
    let mut depth = 1;
    let mut buf = Vec::new();
    let mut text = String::new();
    while depth != 0 {
        match xml.read_event_into(&mut buf).map_err(malformed)? {
            Event::Text(value) => text.push_str(&value.unescape().map_err(malformed)?),
            Event::CData(value) => {
                text.push_str(&xml.decoder().decode(value.as_ref()).map_err(malformed)?)
            }
            Event::Start(value) => {
                read_attributes(&value, xml.decoder())?;
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            Event::Eof => return Err(malformed("unexpected end of JUnit problem")),
            Event::Decl(_) | Event::DocType(_) => {
                return Err(malformed("unexpected XML declaration in JUnit problem"));
            }
            _ => {}
        }
        buf.clear();
    }
    let text = text.trim();
    let stack_trace = (!text.is_empty()).then(|| text.to_owned());
    Ok(TestProblem {
        status,
        message: attributes.message.or_else(|| stack_trace.clone()),
        kind: attributes.kind,
        stack_trace,
    })
}

fn apply_problem(case: &mut TestCase, problem: TestProblem) {
    // YaXUnit can report several diagnostics for a single case. A later skip or
    // failure must not hide an earlier execution error in the case summary.
    let priority = |status: &TestStatus| match status {
        TestStatus::Passed => 0,
        TestStatus::Skipped => 1,
        TestStatus::Failed => 2,
        TestStatus::Error => 3,
    };
    if priority(&problem.status) >= priority(&case.status) {
        case.status = problem.status.clone();
        if case.status != TestStatus::Skipped {
            case.failure_message.clone_from(&problem.message);
            case.stack_trace.clone_from(&problem.stack_trace);
        }
    }
    case.problems.push(problem);
}

fn seconds_attr_to_ms(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.parse::<f64>().ok())
        .map(|seconds| (seconds * 1000.0).round() as u64)
        .unwrap_or(0)
}

fn malformed(error: impl std::fmt::Display) -> JunitError {
    JunitError::Malformed(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{parse, parse_normalized, JunitError};

    const JUNIT_REPORT_FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/parsers/junit_report.xml"
    ));

    #[test]
    fn parses_nested_suites_and_multiline_failures_from_fixture() {
        let report = parse(std::io::Cursor::new(JUNIT_REPORT_FIXTURE)).expect("report");
        assert_eq!(report.summary.total, 2);
        assert_eq!(report.summary.failed, 1);
        assert_eq!(report.suites.len(), 2);
        assert!(report.suites.iter().any(|suite| suite.name == "nested"));
        let failed = report
            .suites
            .iter()
            .flat_map(|suite| &suite.cases)
            .find(|case| case.name == "bad")
            .expect("failed case");
        assert_eq!(failed.failure_message.as_deref(), Some("boom"));
        assert!(failed
            .stack_trace
            .as_deref()
            .expect("stack")
            .contains("stack trace line 2"));
    }

    #[test]
    fn rejects_empty_junit_file() {
        let err = parse(std::io::Cursor::new("")).expect_err("empty");
        assert!(matches!(err, JunitError::Empty | JunitError::Malformed(_)));
    }

    #[test]
    fn rejects_malformed_xml() {
        let err = parse(std::io::Cursor::new("<testsuite>")).expect_err("malformed");
        assert!(matches!(err, JunitError::Malformed(_)));
    }

    #[test]
    fn parses_self_closing_failure_and_error_nodes() {
        let xml = r#"
<testsuite name="suite">
  <testcase name="failed"><failure message="boom"/></testcase>
  <testcase name="errored"><error message="oops"/></testcase>
</testsuite>
"#;
        let report = parse(std::io::Cursor::new(xml)).expect("report");
        assert_eq!(report.summary.failed, 1);
        assert_eq!(report.summary.errors, 1);
    }

    #[test]
    fn normalizes_metrics_from_report() {
        let normalized = parse_normalized(std::io::Cursor::new(JUNIT_REPORT_FIXTURE));
        assert_eq!(normalized.metrics.expect("metrics").total, 2);
        assert!(normalized.errors.is_empty());
    }

    #[test]
    fn normalizes_empty_report_into_structured_error() {
        let normalized = parse_normalized(std::io::Cursor::new(""));
        assert_eq!(normalized.errors[0].code, "junit_empty");
        assert!(normalized.payload.is_none());
    }

    #[test]
    fn preserves_yaxunit_suite_and_case_diagnostics_and_decodes_xml() {
        let xml = r#"<testsuites>
          <testsuite name="ПроверкаСтрок [Сервер]" classname="ПроверкаСтрок" package="Tests&amp;QA" context="Сервер" time="0.061">
            <error message="setup &lt;failed&gt;" type="Исполнения">setup &amp; stack</error>
            <failure message="teardown failed" />
            <testcase name="Успех" classname="ПроверкаСтрок.Успех" time="0.002" />
            <testcase name="Упала &#x414;(&quot;A&quot;)" classname="ПроверкаСтрок.Упала" time="0.004">
              <failure message="expected &quot;A&quot;" type="Утверждений"><![CDATA[line & raw]]>
<expected>А &amp; Б</expected><actual>В</actual></failure>
              <failure message="second assertion"/>
            </testcase>
            <testcase name="Ошибка" classname="ПроверкаСтрок.Ошибка" time="0.008">
              <error message="caught &amp; retained" type="Исполнения"/>
              <skipped message="also skipped"/>
            </testcase>
          </testsuite>
        </testsuites>"#;
        let report = parse(std::io::Cursor::new(xml)).expect("report");
        assert_eq!(report.summary.total, 3);
        assert_eq!(report.summary.passed, 1);
        assert_eq!(report.summary.failed, 1);
        assert_eq!(report.summary.errors, 1);
        let suite = &report.suites[0];
        assert_eq!(suite.duration_ms, 61);
        assert_eq!(suite.class_name.as_deref(), Some("ПроверкаСтрок"));
        assert_eq!(suite.package.as_deref(), Some("Tests&QA"));
        assert_eq!(suite.context.as_deref(), Some("Сервер"));
        assert_eq!(suite.problems.len(), 2);
        assert_eq!(
            suite.problems[0].status,
            crate::domain::test::TestStatus::Error
        );
        assert_eq!(suite.problems[0].message.as_deref(), Some("setup <failed>"));
        assert_eq!(
            suite.problems[0].stack_trace.as_deref(),
            Some("setup & stack")
        );
        assert_eq!(
            suite.problems[1].status,
            crate::domain::test::TestStatus::Failed
        );
        let failed = &suite.cases[1];
        assert_eq!(failed.name, "Упала Д(\"A\")");
        assert_eq!(failed.class_name.as_deref(), Some("ПроверкаСтрок.Упала"));
        assert_eq!(failed.duration_ms, 4);
        assert_eq!(failed.problems.len(), 2);
        assert_eq!(failed.problems[0].kind.as_deref(), Some("Утверждений"));
        assert_eq!(
            failed.problems[0].message.as_deref(),
            Some("expected \"A\"")
        );
        assert!(failed.problems[0]
            .stack_trace
            .as_deref()
            .expect("stack")
            .contains("line & raw"));
        assert_eq!(
            failed.problems[1].message.as_deref(),
            Some("second assertion")
        );
        let errored = &suite.cases[2];
        assert_eq!(errored.status, crate::domain::test::TestStatus::Error);
        assert_eq!(
            errored.failure_message.as_deref(),
            Some("caught & retained")
        );
        assert_eq!(errored.problems.len(), 2);
        assert_eq!(errored.problems[1].message.as_deref(), Some("also skipped"));
    }

    #[test]
    fn distinguishes_zero_tests_and_a_suite_error_from_invalid_junit() {
        for empty_selection in [
            "<testsuites/>",
            "<testsuite name='zero' />",
            "<testsuites><testsuite name='zero' /></testsuites>",
        ] {
            let report =
                parse(std::io::Cursor::new(empty_selection)).expect("valid zero-test report");
            assert_eq!(report.summary.total, 0);
            assert!(report.suites.iter().all(|suite| suite.problems.is_empty()));
        }
        let no_cases =
            "<testsuite name='setup'><error message='initialization failed'/></testsuite>";
        let report = parse(std::io::Cursor::new(no_cases)).expect("valid suite error report");
        assert_eq!(report.summary.total, 0);
        assert_eq!(report.suites[0].problems.len(), 1);

        for broken in [
            "<html/>",
            "<testsuites><testsuite name='valid'/></testsuites><testsuite name='extra'/>",
            "<testsuites><testsuite name='truncated'/>",
            "<testsuite name='bad &unknown;'/>",
            "<testsuite/>trailing junk",
            "<?xml version='1.0'?>",
            "<testsuite><error><?xml version='1.0'?></error></testsuite>",
        ] {
            assert!(
                matches!(
                    parse(std::io::Cursor::new(broken)),
                    Err(JunitError::Malformed(_))
                ),
                "{broken}"
            );
        }
        assert!(matches!(
            parse(std::io::Cursor::new("  \n\t")),
            Err(JunitError::Empty)
        ));
    }
}
