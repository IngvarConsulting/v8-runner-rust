use crate::config::model::AnalysisExclusion;
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

pub(super) fn other_set(finding: &Value, set: &Value, check: bool) -> bool {
    finding["properties"]
        .get("v8SourceSet")
        .is_some_and(|s| s != set)
        || (check
            && finding["properties"]
                .get("source_set")
                .is_some_and(|s| s != set))
}

// The caller has validated the run and assigned the input source set.
pub(super) fn matches<'a>(
    run: &Value,
    rules: &'a [AnalysisExclusion],
) -> HashMap<usize, &'a AnalysisExclusion> {
    let mut matched = HashMap::new();
    let driver = &run["tool"]["driver"]["name"];
    let set = &run["properties"]["v8SourceSet"];
    let candidates: Vec<_> = rules
        .iter()
        .filter(|r| driver == r.analyzer.as_str() && set == r.source_set.as_str())
        .collect();
    let Some(first) = candidates.first() else {
        return matched;
    };
    // All matching rules target the same configured analyzer.
    let uses_bsp_check = first.uses_bsp_check();
    let Some(results) = run["results"].as_array() else {
        return matched;
    };
    let mut parents = HashMap::new();
    let mut lines = Vec::new();
    for (i, finding) in results.iter().enumerate() {
        if let Some(guid) = finding["guid"]
            .as_str()
            .and_then(|s| s.parse::<Uuid>().ok())
        {
            // A duplicate GUID cannot establish a unique parent.
            parents
                .entry(guid)
                .and_modify(|p| *p = None)
                .or_insert(Some(i));
        }
        let props = &finding["properties"];
        if other_set(finding, set, super::is_check(run)) {
            continue;
        }
        if let Some(link) = props.get("v8CodeFor") {
            if finding.get("ruleId").is_none() && props.get("check").is_none() {
                if let Some(id) = link.as_str().and_then(|s| s.parse::<Uuid>().ok()) {
                    lines.push((i, id));
                }
            }
            continue;
        }
        let code = match finding.get("ruleId") {
            Some(id) => id,
            None if uses_bsp_check => &props["check"],
            None => continue,
        };
        if let Some(&rule) = candidates
            .iter()
            .find(|r| code == r.code.as_str() && finding["message"]["text"] == r.text)
        {
            matched.insert(i, rule);
        }
    }
    for (i, id) in lines {
        if let Some(Some(parent)) = parents.get(&id) {
            if let Some(&rule) = matched
                .get(parent)
                .filter(|_| results[*parent]["properties"].get("v8CodeFor").is_none())
            {
                matched.insert(i, rule);
            }
        }
    }
    matched
}
