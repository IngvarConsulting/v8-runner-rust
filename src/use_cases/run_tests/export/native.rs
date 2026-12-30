//! Validate the complete batch before adding any results to a shared CI directory.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;
use uuid::Uuid;

use super::super::{check_run_dir, RunArtifacts};
use super::{stage_file, status, write_new, RunnerKind, TestReport};
use crate::support::allure::{self, Kind};
use crate::support::path::{filesystem_object_identity, open_file_identity, single_link};

pub(super) struct Batch<'a> {
    run: &'a RunArtifacts,
    results: Vec<Value>,
    containers: Vec<Value>,
    files: HashMap<String, (String, tempfile::TempPath)>,
}

// Both engines write flat Allure 2 directories. Never resolve an attachment
// against the workspace or follow a link into another run.
fn open(run: &RunArtifacts, name: &str) -> io::Result<fs::File> {
    let invalid = || io::Error::other("invalid native Allure file");
    if name.is_empty() || name.contains(['/', '\\', ':']) || matches!(name, "." | "..") {
        return Err(invalid());
    }
    check_run_dir(run)?;
    let path = run.canonical_run_dir.join("allure").join(name);
    if !path.symlink_metadata()?.is_file() || path.canonicalize()? != path {
        return Err(invalid());
    }
    let expected = filesystem_object_identity(&path)?;
    let file = fs::File::open(&path)?;
    if !expected.reliable()
        || open_file_identity(&file)? != expected
        || !single_link(&file)?
        || path.canonicalize()? != path
        || filesystem_object_identity(&path)? != expected
    {
        return Err(invalid());
    }
    Ok(file)
}

pub(super) fn load<'a>(
    run: &'a RunArtifacts,
    report: &TestReport,
    engine: &RunnerKind,
) -> io::Result<Batch<'a>> {
    if report.suites.iter().any(|suite| !suite.problems.is_empty()) {
        return Err(io::Error::other(
            "JUnit suite problems require generated fixtures",
        ));
    }
    check_run_dir(run)?;
    let dir = run.canonical_run_dir.join("allure");
    if dir.canonicalize().ok().as_ref() != Some(&dir) {
        return Err(io::Error::other("no native results in this run"));
    }
    let mut results = Vec::new();
    let mut containers = Vec::new();
    let mut ids = HashSet::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        let Some(kind) = Kind::from_name(&name) else {
            continue;
        };
        let items = match kind {
            Kind::Result => &mut results,
            Kind::Container => &mut containers,
        };
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut open(run, &name)?, &mut bytes)?;
        check_private(run, &name, &bytes)?;
        let item: Value =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .map_err(|_| io::Error::other("malformed native JSON"))?;
        allure::validate_structure(&item, kind)?;
        // The export drops unavailable links individually after checking the entire tree.
        allure::visit_attachments(&item, &mut |_| Ok(()))?;
        let id = item["uuid"].as_str().unwrap_or_default();
        if id.is_empty() || !ids.insert(id.to_owned()) {
            return Err(io::Error::other("missing or duplicate Allure uuid"));
        }
        items.push(item);
    }
    if results.is_empty() || results.len() != report.summary.total as usize {
        return Err(io::Error::other(format!(
            "{} Allure results for {} JUnit cases",
            results.len(),
            report.summary.total
        )));
    }
    if !containers.is_empty() {
        let tests: HashSet<_> = results
            .iter()
            .filter_map(|item| item["uuid"].as_str())
            .collect();
        for container in &containers {
            let children = container["children"]
                .as_array()
                .ok_or_else(|| io::Error::other("invalid Allure container"))?;
            if children
                .iter()
                .any(|child| !tests.contains(child.as_str().unwrap_or_default()))
            {
                return Err(io::Error::other("unknown test in Allure container"));
            }
        }
    }
    reconcile(&mut results, report, engine)?;
    Ok(Batch {
        run,
        results,
        containers,
        files: HashMap::new(),
    })
}

#[derive(Default)]
struct Attempts {
    statuses: Vec<&'static str>,
    seen: usize,
    last_start: Option<i64>,
}

#[derive(Hash, PartialEq, Eq)]
struct Identity<'a> {
    suite: &'a str,
    package: Option<&'a str>,
    suite_class: Option<&'a str>,
    suite_context: Option<&'a str>,
    class: Option<&'a str>,
    context: Option<&'a str>,
}

fn reconcile(results: &mut [Value], report: &TestReport, engine: &RunnerKind) -> io::Result<()> {
    // JUnit lists attempts in execution order. Allure filenames are random.
    results.sort_by_key(|item| item["start"].as_i64());
    let mut cases = HashMap::new();
    for suite in &report.suites {
        for case in &suite.cases {
            let key = Identity {
                suite: &suite.name,
                package: suite.package.as_deref(),
                suite_class: suite.class_name.as_deref(),
                suite_context: suite.context.as_deref(),
                class: case.class_name.as_deref(),
                context: case.context.as_deref(),
            };
            cases
                .entry(case.name.as_str())
                .or_insert_with(HashMap::new)
                .entry(key)
                .or_insert_with(Attempts::default)
                .statuses
                .push(status(&case.status));
        }
    }
    for item in results {
        let name = item["name"].as_str().unwrap_or_default();
        let candidates = cases
            .get_mut(name)
            .ok_or_else(|| io::Error::other("Allure test name missing in JUnit"))?;
        let mut matches: Vec<_> = candidates.iter_mut().collect();
        // Allure suite labels may be customized. Use them to disambiguate
        // repeated names, not as a mandatory spelling of the JUnit suite.
        let full = item["fullName"].as_str().unwrap_or_default();
        let label = |key: &str| {
            item["labels"]
                .as_array()?
                .iter()
                .find(|l| l["name"] == key)?["value"]
                .as_str()
        };
        let (method, mode) = full
            .strip_suffix(']')
            .and_then(|s| s.rsplit_once(" ["))
            .map_or((full, None), |(method, mode)| (method, Some(mode)));
        // Only YaXUnit records the JUnit method and context in fullName.
        // Vanessa may instead supply a feature path or a custom grouping.
        if *engine == RunnerKind::YaXUnit && !method.is_empty() {
            matches.retain(|(id, _)| {
                id.class.is_none_or(|class| class == method)
                    && mode
                        .zip(id.context)
                        .is_none_or(|(expected, actual)| actual == expected)
            });
        }
        let mut narrow = |agrees: &dyn Fn(&Identity) -> bool| {
            if matches.len() > 1 && matches.iter().any(|(id, _)| agrees(id)) {
                matches.retain(|(id, _)| agrees(id));
            }
        };
        if *engine == RunnerKind::YaXUnit {
            narrow(&|id| id.class == Some(label("testClass").unwrap_or(method)));
        }
        narrow(&|id| Some(id.suite) == label("subSuite"));
        narrow(&|id| {
            Some(id.suite) == label("suite")
                || id.suite_class.is_some() && id.suite_class == label("suite")
        });
        narrow(&|id| id.package.is_some() && id.package == label("package"));
        let [(identity, attempt)] = matches.as_mut_slice() else {
            return Err(io::Error::other("ambiguous Allure test identity"));
        };
        let start = item["start"].as_i64();
        if attempt.statuses.len() > 1 && (start.is_none() || start == attempt.last_start) {
            return Err(io::Error::other("ambiguous Allure retry order"));
        }
        let expected = attempt
            .statuses
            .get(attempt.seen)
            .ok_or_else(|| io::Error::other("extra Allure attempt"))?;
        attempt.seen += 1;
        attempt.last_start = start;
        if item["status"] != *expected {
            return Err(io::Error::other(format!(
                "status mismatch for JUnit test {} / {}, attempt {} (expected {})",
                identity.suite, name, attempt.seen, expected
            )));
        }
    }
    Ok(())
}

fn check_private(run: &RunArtifacts, name: &str, bytes: &[u8]) -> io::Result<()> {
    if run.privacy.unsafe_allure(name, bytes) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "sensitive Vanessa report withheld",
        ));
    }
    Ok(())
}

impl Batch<'_> {
    pub(super) fn stage(&mut self, dir: &Path, warnings: &mut Vec<String>) -> io::Result<()> {
        for item in self.results.iter_mut().chain(&mut self.containers) {
            attachments(item, self.run, dir, warnings, &mut self.files)?;
        }
        Ok(())
    }

    pub(super) fn publish(self, dir: &Path) -> io::Result<()> {
        for (name, temp) in self.files.into_values() {
            temp.persist_noclobber(dir.join(name))?;
        }
        for (items, kind) in [(self.results, "result"), (self.containers, "container")] {
            for item in items {
                let path = dir.join(format!("{}-{kind}.json", Uuid::new_v4()));
                write_new(&path, &serde_json::to_vec(&item)?)?;
            }
        }
        Ok(())
    }
}

fn attachments(
    item: &mut Value,
    run: &RunArtifacts,
    dir: &Path,
    warnings: &mut Vec<String>,
    files: &mut HashMap<String, (String, tempfile::TempPath)>,
) -> io::Result<()> {
    if let Some(list) = item.get_mut("attachments").and_then(Value::as_array_mut) {
        let mut valid = Vec::new();
        for mut entry in list.drain(..) {
            let source = entry["source"].as_str().unwrap_or_default();
            if let Some((name, _)) = files.get(source) {
                entry["source"] = Value::String(name.clone());
                valid.push(entry);
                continue;
            }
            let Some(mut input) = allure::valid_source(source)
                .then(|| open(run, source).ok())
                .flatten()
            else {
                warnings
                    .push("Native Allure attachment unavailable or outside this run".to_owned());
                continue;
            };
            let extension = Path::new(source)
                .extension()
                .and_then(|s| s.to_str())
                .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric()))
                .unwrap_or("bin");
            let file = format!("{}-attachment.{extension}", Uuid::new_v4());
            let path = dir.join(&file);
            let temp = if run.privacy.protected {
                // Inspect a whole private attachment so split and escaped secrets are visible.
                let mut bytes = Vec::new();
                io::Read::read_to_end(&mut input, &mut bytes)?;
                check_private(run, source, &bytes)?;
                stage_file(&path, &mut bytes.as_slice())?
            } else {
                stage_file(&path, &mut input)?
            };
            files.insert(source.to_owned(), (file.clone(), temp));
            entry["source"] = Value::String(file);
            valid.push(entry);
        }
        *list = valid;
    }
    for key in ["steps", "befores", "afters"] {
        if let Some(children) = item.get_mut(key).and_then(Value::as_array_mut) {
            for child in children {
                attachments(child, run, dir, warnings, files)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{reconcile, RunnerKind};
    use crate::parsers::junit;
    use serde_json::json;

    #[test]
    fn vanessa_matches_identical_scenario_titles_by_feature_not_file_name() {
        let xml = r#"<testsuites>
          <testsuite name="Набор А"><testcase classname="Набор А" name="Проверка"/></testsuite>
          <testsuite name="Набор Б"><testcase classname="Набор Б" name="Проверка"><failure/></testcase></testsuite>
        </testsuites>"#;
        let report = junit::parse(xml.as_bytes()).unwrap();
        let mut results = [
            json!({"name":"Проверка","fullName":"features/second.feature_проверка","status":"failed","labels":[{"name":"suite","value":"Набор Б"}]}),
            json!({"name":"Проверка","fullName":"features/check.feature_проверка","status":"passed","labels":[{"name":"suite","value":"Набор А"}]}),
        ];
        reconcile(&mut results, &report, &RunnerKind::Vanessa).unwrap();
        results[0]["labels"] = json!([]);
        assert!(reconcile(&mut results, &report, &RunnerKind::Vanessa).is_err());
    }

    #[test]
    fn unique_yaxunit_name_does_not_override_a_different_method() {
        let report = junit::parse(br#"<testsuite name="S"><testcase classname="A.t" context="Client" name="t"/></testsuite>"#.as_slice()).unwrap();
        let mut items = [json!({"name":"t","fullName":"B.t [Client]","status":"passed"})];
        assert!(reconcile(&mut items, &report, &RunnerKind::YaXUnit).is_err());
        reconcile(&mut items, &report, &RunnerKind::Vanessa).unwrap();
        items[0]["fullName"] = json!("B.t");
        assert!(reconcile(&mut items, &report, &RunnerKind::YaXUnit).is_err());
        items[0]["fullName"] = json!("A.t");
        reconcile(&mut items, &report, &RunnerKind::YaXUnit).unwrap();
    }

    #[test]
    fn yaxunit_context_distinguishes_tests_with_the_same_name() {
        let xml = br#"<testsuite name="S"><testcase classname="A" context="Client" name="t"/><testcase classname="A" context="Server" name="t"><error/></testcase></testsuite>"#;
        let report = junit::parse(xml.as_slice()).unwrap();
        let mut results = [
            json!({"name":"t","fullName":"A [Server]","status":"broken"}),
            json!({"name":"t","fullName":"A [Client]","status":"passed"}),
        ];
        reconcile(&mut results, &report, &RunnerKind::YaXUnit).unwrap();
        results[0]["fullName"] = json!("A [Client]");
        assert!(reconcile(&mut results, &report, &RunnerKind::YaXUnit).is_err());
    }

    #[test]
    fn attempts_require_distinct_start_times_and_matching_classes() {
        let xml = br#"<testsuite name="S"><testcase classname="A" name="t"><failure/></testcase><testcase classname="A" name="t"/><testcase classname="B" name="t"><error/></testcase></testsuite>"#;
        let report = junit::parse(xml.as_slice()).unwrap();
        let mut results = [
            json!({"name":"t","fullName":"A [Client]","status":"passed","start":2}),
            json!({"name":"t","fullName":"B [Client]","status":"broken","start":1,"labels":[{"name":"suite","value":"S"}]}),
            json!({"name":"t","fullName":"A [Client]","status":"failed","start":1}),
        ];
        reconcile(&mut results, &report, &RunnerKind::YaXUnit).unwrap();
        results[2]["start"] = json!(1);
        assert!(reconcile(&mut results, &report, &RunnerKind::YaXUnit).is_err());
        results[2]["start"] = json!(null);
        assert!(reconcile(&mut results, &report, &RunnerKind::YaXUnit).is_err());
    }
}
