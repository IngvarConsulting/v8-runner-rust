use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

use crate::config::model::{AppConfig, SourceSetConfig, SourceSetPurpose};
use crate::domain::issue::{Issue, IssueSeverity};
use crate::domain::source_set::extension_name_key;
use crate::domain::syntax::{CheckName, SyntaxCheckResult, SyntaxCheckStatus};
use crate::support::fs::write_file_atomically;
use crate::support::path::is_safe_path_segment;
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind, UseCaseFailure, UseCaseResult};

pub(super) fn export(
    config: &AppConfig,
    path: &Path,
    outcome: UseCaseResult<SyntaxCheckResult>,
) -> UseCaseResult<SyntaxCheckResult> {
    let result = match &outcome {
        Ok(result) => result,
        Err(failure) => match &failure.payload {
            Some(result) => result,
            None => return outcome,
        },
    };
    let report = report(config, result);
    if let Err(error) = write_file_atomically(path, |file| {
        serde_json::to_writer_pretty(file, &report).map_err(std::io::Error::other)
    }) {
        let message = format!("Не удалось записать SARIF в '{}': {error}", path.display());
        return Err(UseCaseFailure::with_payload(
            UseCaseError::new(UseCaseErrorKind::Runtime, message),
            result.clone(),
        ));
    }
    outcome
}

fn report(config: &AppConfig, result: &SyntaxCheckResult) -> Value {
    #[derive(Default)]
    struct Run {
        results: Vec<Value>,
        notifications: Vec<Value>,
    }
    let mut groups = BTreeMap::<Option<&str>, Run>::new();
    for issue in &result.issues {
        let (name, message, severity, line, column, rule) = match issue {
            Issue::Module(m) => (&m.path, &m.message, &m.severity, m.line, m.column, None),
            Issue::Object(o) => (&o.object, &o.message, &o.severity, None, None, None),
            Issue::Edt(e) => (
                &e.path,
                &e.message,
                &e.severity,
                e.line,
                e.column,
                e.check.as_deref(),
            ),
        };
        let (set, logical) = source(config, issue, name);
        let key = set.map(|s| s.name.as_str());
        let run = groups.entry(key).or_default();
        if issue.occurrences().is_empty() {
            run.notifications
                .push(json!({"level":"error","message":{"text":message}}));
            continue;
        }
        let mut location = json!({"logicalLocations":[{"fullyQualifiedName":logical}]});
        if let Some(uri) = set
            .filter(|_| !matches!(issue, Issue::Object(_)))
            .and_then(|s| module_uri(&config.base_path, s, logical, result.check_name))
        {
            let physical = &mut location["physicalLocation"];
            physical["artifactLocation"] = json!({"uri":uri});
            if let Some(start) = line.filter(|n| *n > 0) {
                physical["region"] = json!({"startLine":start});
                if let Some(col) = column.filter(|n| *n > 0) {
                    physical["region"]["startColumn"] = json!(col);
                }
            }
        }
        let level = match severity {
            IssueSeverity::Error => "error",
            IssueSeverity::Warning => "warning",
            IssueSeverity::Info => "note",
        };
        let mut properties = serde_json::to_value(issue).expect("serializable check issue");
        let fields = properties.as_object_mut().expect("tagged issue");
        fields.remove("message");
        fields.remove("severity");
        properties["source_set"] = json!(key);
        run.results.push(json!({
            "ruleId":rule.unwrap_or(result.check_name.as_str()), "level":level,
            "message":{"text":message}, "locations":[location], "properties":properties
        }));
    }
    if groups.is_empty() {
        groups.insert(None, Run::default());
    }
    let success = matches!(
        result.status,
        SyntaxCheckStatus::Clean | SyntaxCheckStatus::IssuesFound
    );
    if !success && groups.values().all(|run| run.notifications.is_empty()) {
        let detail = result
            .message
            .as_deref()
            .or(result.stderr.as_deref())
            .unwrap_or("check failed");
        groups.entry(None).or_default().notifications.push(json!({
            "level":"error", "message":{"text":detail}
        }));
    }
    // Код завершения и статус относятся ко всей команде. Отдельных кодов проектов
    // в SyntaxCheckResult нет. Уведомление при этом принадлежит своему набору.
    let runs: Vec<_> = groups
        .into_iter()
        .map(|(set, Run { results, notifications })| {
            json!({
                "tool":{"driver":{"name":"v8-runner check","version":env!("CARGO_PKG_VERSION")}},
                "properties":{"v8SourceSet":set,"status":result.status},
                "invocations":[{"executionSuccessful":success,"exitCode":result.exit_code,
                    "toolExecutionNotifications":notifications}],
                "results":results
            })
        })
        .collect();
    json!({"version":"2.1.0","runs":runs})
}

fn source<'a, 'b>(
    config: &'a AppConfig,
    issue: &Issue,
    name: &'b str,
) -> (Option<&'a SourceSetConfig>, &'b str) {
    let mut candidates = config.source_sets.iter().filter(|set| match issue {
        Issue::Edt(e) => e.source_set.as_ref() == Some(&set.name),
        _ => match name.split_once(' ').filter(|_| !name.contains(['/', '\\'])) {
            Some((prefix, _)) => {
                set.purpose == SourceSetPurpose::Extension
                    && extension_name_key(&set.name) == extension_name_key(prefix)
            }
            None => set.purpose == SourceSetPurpose::Configuration,
        },
    });
    let set = candidates.next().filter(|_| candidates.next().is_none());
    let logical = if !matches!(issue, Issue::Edt(_))
        && set.is_some_and(|s| s.purpose == SourceSetPurpose::Extension)
    {
        name.split_once(' ').map_or(name, |(_, tail)| tail)
    } else {
        name
    };
    (set, logical)
}

fn module_uri(
    base: &Path,
    set: &SourceSetConfig,
    logical: &str,
    check: CheckName,
) -> Option<String> {
    let root = set.root_in(base);
    let mut paths = Vec::new();
    if logical.ends_with(".bsl") {
        let path = PathBuf::from(logical.replace('\\', "/"));
        if path.components().any(|c| c == Component::ParentDir) {
            return None;
        }
        paths.push(root.join(&path));
        paths.push(base.join(path));
    } else {
        paths.push(root.join(module_path(logical, check)?));
    }
    let mut matches = paths.iter().filter(|p| p.starts_with(&root) && p.is_file());
    let path = matches.next()?;
    if matches.any(|other| other != path) {
        return None;
    }
    let relative = path.strip_prefix(base).ok()?;
    let mut segments = Vec::new();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        const ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'.')
            .remove(b'_')
            .remove(b'-')
            .remove(b'~');
        let escaped = percent_encoding::utf8_percent_encode(part.to_str()?, ESCAPE);
        segments.push(escaped.to_string());
    }
    Some(segments.join("/"))
}

fn module_path(logical: &str, check: CheckName) -> Option<PathBuf> {
    let parts: Vec<_> = logical.split('.').collect();
    if !parts.iter().all(|part| is_safe_path_segment(part)) {
        return None;
    }
    let [kind, name, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let folder = match *kind {
        "CommonModules" if rest.is_empty() => "CommonModules",
        "ОбщийМодуль" | "CommonModule" => "CommonModules",
        "ОбщаяФорма" | "CommonForm" => "CommonForms",
        "Справочник" | "Catalog" => "Catalogs",
        "Документ" | "Document" => "Documents",
        "Обработка" | "DataProcessor" => "DataProcessors",
        "Отчет" | "Report" => "Reports",
        "РегистрСведений" | "InformationRegister" => "InformationRegisters",
        "РегистрНакопления" | "AccumulationRegister" => "AccumulationRegisters",
        "РегистрБухгалтерии" | "AccountingRegister" => "AccountingRegisters",
        "РегистрРасчета" | "CalculationRegister" => "CalculationRegisters",
        "ПланОбмена" | "ExchangePlan" => "ExchangePlans",
        "ПланСчетов" | "ChartOfAccounts" => "ChartsOfAccounts",
        "ПланВидовХарактеристик" | "ChartOfCharacteristicTypes" => {
            "ChartsOfCharacteristicTypes"
        }
        "ПланВидовРасчета" | "ChartOfCalculationTypes" => {
            "ChartsOfCalculationTypes"
        }
        "БизнесПроцесс" | "BusinessProcess" => "BusinessProcesses",
        "Задача" | "Task" => "Tasks",
        "Перечисление" | "Enum" => "Enums",
        "ОбщаяКоманда" | "CommonCommand" => "CommonCommands",
        "HTTPСервис" | "HTTPService" => "HTTPServices",
        "WebСервис" | "WebService" => "WebServices",
        _ => return None,
    };
    let edt = check == CheckName::Edt;
    let mut path = if edt {
        PathBuf::from("src")
    } else {
        PathBuf::new()
    };
    path.push(folder);
    path.push(name);
    let file = match rest {
        [] if *kind == "CommonModules" => "Module.bsl",
        ["Модуль" | "Module"] => "Module.bsl",
        ["МодульОбъекта" | "ObjectModule"] => "ObjectModule.bsl",
        ["МодульМенеджера" | "ManagerModule"] => "ManagerModule.bsl",
        ["МодульНабораЗаписей" | "RecordSetModule"] => "RecordSetModule.bsl",
        ["Форма" | "Form", form, "Форма" | "Form" | "Модуль" | "Module"] => {
            path.push("Forms");
            path.push(form);
            if edt {
                "Module.bsl"
            } else {
                "Form/Module.bsl"
            }
        }
        ["Форма" | "Form"] if folder == "CommonForms" => {
            if edt {
                "Module.bsl"
            } else {
                "Form/Module.bsl"
            }
        }
        ["МодульКоманды" | "CommandModule"] => "CommandModule.bsl",
        _ => return None,
    };
    if !edt {
        path.push("Ext");
    }
    Some(path.join(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{loader::load_config, model::InfobaseSelector};
    use std::fs;

    fn project(root: &Path) -> AppConfig {
        let path = root.join("v8project.yaml");
        fs::write(&path, "infobase:\n  connection: File=ib\nsource-set:\n  - {name: main, type: CONFIGURATION, path: src}\n  - {name: Fix, type: EXTENSION, path: ext}\n").unwrap();
        load_config(path.to_str(), None, &InfobaseSelector::Default)
            .unwrap()
            .config
    }

    fn result(issues: Value) -> SyntaxCheckResult {
        serde_json::from_value(json!({
            "check_name":"designer-config", "exit_code":101, "status":"issues_found",
            "duration_ms":1,"provider_dispatched":true, "issues":issues,
            "summary":{"errors":2,"warnings":0,"info":0,"raw_messages":2,"unique_issues":2}
        }))
        .unwrap()
    }

    #[test]
    fn sarif_distinguishes_sets_and_never_guesses_a_location() {
        let dir = tempfile::tempdir().unwrap();
        let config = project(dir.path());
        let mut issues = Vec::new();
        for prefix in ["", "Fix "] {
            issues.push(
                json!({"kind":"object","object":format!("{prefix}Документ.Заказ"),
                "severity":"ERROR","message":"Ошибка","occurrences":[{"context":null,"count":1}]}),
            );
        }
        let mut check = result(json!(issues));
        let report = report(&config, &check);
        let runs = report["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2);
        for (run, set) in runs.iter().zip(["Fix", "main"]) {
            assert_eq!(run["properties"]["v8SourceSet"], set);
            let finding = &run["results"][0];
            assert_eq!(finding["properties"]["source_set"], set);
            assert_eq!(
                finding["properties"]["occurrences"],
                json!([{"context":null,"count":1}])
            );
            let location = &finding["locations"][0];
            assert_eq!(
                location["logicalLocations"][0]["fullyQualifiedName"],
                "Документ.Заказ"
            );
            assert!(location.get("physicalLocation").is_none());
        }
        check.issues = crate::parsers::designer_validation::parse(
            "{Missing ОбщийМодуль.Test.Модуль(1,2)}: Ошибка",
        );
        let location = &super::report(&config, &check)["runs"][0]["results"][0];
        assert!(location["properties"]["source_set"].is_null());
        assert_eq!(location["properties"]["line"], 1);
        assert!(location["locations"][0].get("physicalLocation").is_none());
    }

    #[test]
    fn sarif_preserves_edt_rule_and_only_resolves_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let config = project(dir.path());
        let file = dir.path().join("src/src/CommonModules/Мой/Module.bsl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "").unwrap();
        let mut check = result(json!([{"kind":"edt","source_set":"main","project":"demo",
            "path":"ОбщийМодуль.Мой.Модуль","line":3,"column":null,"check":"Rule",
            "message":"text","severity":"WARNING","occurrences":[{"context":null,"count":1}]}]));
        check.check_name = CheckName::Edt;
        let finding = &report(&config, &check)["runs"][0]["results"][0];
        assert_eq!(finding["ruleId"], "Rule");
        assert_eq!(finding["level"], "warning");
        let physical = &finding["locations"][0]["physicalLocation"];
        assert_eq!(physical["region"], json!({"startLine":3}));
        assert_eq!(
            physical["artifactLocation"]["uri"],
            "src/src/CommonModules/%D0%9C%D0%BE%D0%B9/Module.bsl"
        );
        fs::remove_file(file).unwrap();
        let missing = &report(&config, &check)["runs"][0]["results"][0];
        assert!(missing["locations"][0].get("physicalLocation").is_none());
    }

    #[test]
    fn sarif_keeps_failure_notifications_in_their_edt_set() {
        let dir = tempfile::tempdir().unwrap();
        let config = project(dir.path());
        let mut check = result(json!([
            {"kind":"edt","source_set":"main","path":"CommonModules.Test","message":"text",
                "severity":"ERROR","occurrences":[{"context":null,"count":1}]},
            {"kind":"edt","source_set":"Fix","path":"Fix","message":"failed",
                "severity":"ERROR","occurrences":[]}
        ]));
        check.check_name = CheckName::Edt;
        check.status = SyntaxCheckStatus::ToolFailed;
        let report = report(&config, &check);
        let runs = report["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["properties"]["v8SourceSet"], "Fix");
        assert_eq!(runs[0]["results"], json!([]));
        let failure = &runs[0]["invocations"][0];
        assert_eq!(failure["executionSuccessful"], false);
        assert_eq!(
            failure["toolExecutionNotifications"][0]["message"]["text"],
            "failed"
        );
        assert_eq!(
            runs[1]["invocations"][0]["toolExecutionNotifications"],
            json!([])
        );
        assert_eq!(runs[1]["results"][0]["message"]["text"], "text");
    }

    #[test]
    fn sarif_resolves_short_module_names_only_within_the_set() {
        let dir = tempfile::tempdir().unwrap();
        let config = project(dir.path());
        let path = "src/CommonModules/Test/Ext/Module.bsl";
        let file = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "").unwrap();
        let resolve = |s| {
            module_uri(
                &config.base_path,
                &config.source_sets[0],
                s,
                CheckName::DesignerConfig,
            )
        };
        assert_eq!(resolve("CommonModules.Test").as_deref(), Some(path));
        assert_eq!(resolve("CommonModules.Missing"), None);
        assert_eq!(resolve("../src/CommonModules/Test/Ext/Module.bsl"), None);
    }
}
