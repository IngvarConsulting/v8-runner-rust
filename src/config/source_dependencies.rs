use std::collections::{BTreeSet, HashMap};

use crate::config::model::{SourceSetConfig, SourceSetPurpose};

/// Interpret dependencies in a project. The input order breaks ties between
/// independent sets. With a named selection, return only its transitive closure.
pub(crate) fn dependency_order<'a>(
    sets: Vec<&'a SourceSetConfig>,
    selected: Option<&str>,
) -> Result<Vec<&'a SourceSetConfig>, String> {
    if sets.iter().all(|set| set.depends_on.is_empty()) {
        return match selected {
            Some(name) => sets
                .into_iter()
                .find(|set| set.name == name)
                .map(|set| vec![set])
                .ok_or_else(|| format!("unknown source-set '{name}'")),
            None => Ok(sets),
        };
    }
    let by_name: HashMap<_, _> = sets
        .iter()
        .enumerate()
        .map(|(index, set)| (set.name.as_str(), index))
        .collect();
    let selected = selected
        .map(|name| {
            by_name
                .get(name)
                .copied()
                .ok_or_else(|| format!("unknown source-set '{name}'"))
        })
        .transpose()?;
    if by_name.len() != sets.len() {
        return Err("source-set dependency graph has duplicate source-set names".into());
    }

    let mut dependencies = vec![Vec::new(); sets.len()];
    let mut dependents = vec![Vec::new(); sets.len()];
    for (index, set) in sets.iter().enumerate() {
        if !set.depends_on.is_empty() && set.purpose == SourceSetPurpose::Configuration {
            return Err(format!(
                "CONFIGURATION source-set '{}' cannot declare dependsOn",
                set.name
            ));
        }
        let mut seen = BTreeSet::new();
        for name in &set.depends_on {
            let Some(&target) = by_name.get(name.as_str()) else {
                return Err(format!(
                    "source-set '{}' depends on unknown source-set '{name}'",
                    set.name
                ));
            };
            if target == index {
                return Err(format!("source-set '{}' cannot depend on itself", set.name));
            }
            if !seen.insert(target) {
                return Err(format!(
                    "source-set '{}' repeats dependency '{name}'",
                    set.name
                ));
            }
            if !matches!(
                sets[target].purpose,
                SourceSetPurpose::Configuration | SourceSetPurpose::Extension
            ) {
                return Err(format!(
                    "source-set '{}' dependency '{name}' is not a configuration or extension",
                    set.name
                ));
            }
            dependencies[index].push(target);
            dependents[target].push(index);
        }
    }

    let mut remaining: Vec<_> = dependencies.iter().map(Vec::len).collect();
    let mut ready: BTreeSet<_> = (0..sets.len())
        .filter(|&index| remaining[index] == 0)
        .collect();
    let mut ordered = Vec::with_capacity(sets.len());
    while let Some(index) = ready.pop_first() {
        ordered.push(index);
        for &dependent in &dependents[index] {
            remaining[dependent] -= 1;
            if remaining[dependent] == 0 {
                ready.insert(dependent);
            }
        }
    }
    if let Some(index) = remaining.iter().position(|&count| count > 0) {
        return Err(cycle_error(&sets, &dependencies, &remaining, index));
    }
    validate_roots(&sets, &dependencies, &ordered)?;

    if let Some(index) = selected {
        let mut included = vec![false; sets.len()];
        let mut pending = vec![index];
        while let Some(index) = pending.pop() {
            if !included[index] {
                included[index] = true;
                pending.extend(&dependencies[index]);
            }
        }
        ordered.retain(|&index| included[index]);
    }
    Ok(ordered.into_iter().map(|index| sets[index]).collect())
}

fn cycle_error(
    sets: &[&SourceSetConfig],
    dependencies: &[Vec<usize>],
    remaining: &[usize],
    mut index: usize,
) -> String {
    let mut path = Vec::new();
    let mut positions = HashMap::new();
    loop {
        if let Some(start) = positions.insert(index, path.len()) {
            path.push(sets[index].name.as_str());
            return format!(
                "source-set dependency cycle: {}",
                path[start..].join(" -> ")
            );
        }
        path.push(sets[index].name.as_str());
        let Some(&next) = dependencies[index]
            .iter()
            .find(|&&next| remaining[next] > 0)
        else {
            return format!("unresolved source-set dependencies: {}", path.join(" -> "));
        };
        index = next;
    }
}

fn validate_roots(
    sets: &[&SourceSetConfig],
    dependencies: &[Vec<usize>],
    ordered: &[usize],
) -> Result<(), String> {
    let mut roots = vec![None; sets.len()];
    for &index in ordered {
        let set = sets[index];
        if set.purpose == SourceSetPurpose::Configuration {
            roots[index] = Some(set.name.as_str());
        } else if !dependencies[index].is_empty() {
            let mut configurations = dependencies[index].iter().filter_map(|&index| roots[index]);
            let Some(first) = configurations.next() else {
                return Err(format!(
                    "source-set '{}' dependency graph has no CONFIGURATION",
                    set.name
                ));
            };
            if let Some(other) = configurations.find(|&name| name != first) {
                return Err(format!(
                    "source-set '{}' dependency graph has multiple CONFIGURATION roots: '{first}' and '{other}'",
                    set.name
                ));
            }
            roots[index] = Some(first);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::SourceSetPurpose::{
        Configuration, Extension, ExternalDataProcessors, ExternalReports,
    };
    use std::path::PathBuf;

    fn set(name: &str, purpose: SourceSetPurpose, depends_on: &[&str]) -> SourceSetConfig {
        SourceSetConfig {
            name: name.into(),
            purpose,
            path: PathBuf::from(name),
            depends_on: depends_on.iter().map(|name| (*name).into()).collect(),
        }
    }

    fn names(sets: Vec<&SourceSetConfig>) -> Vec<&str> {
        sets.into_iter().map(|set| set.name.as_str()).collect()
    }

    fn resolve<'a>(
        sets: &'a [SourceSetConfig],
        selected: Option<&str>,
    ) -> Result<Vec<&'a SourceSetConfig>, String> {
        dependency_order(sets.iter().collect(), selected)
    }

    #[test]
    fn scoped_build_expands_reversed_declarations_and_leaves_unrelated_extensions_out() {
        let sets = [
            set("tests", Extension, &["yaxunit"]),
            set("unrelated", Extension, &[]),
            set("yaxunit", Extension, &["main"]),
            set("main", Configuration, &[]),
        ];
        assert_eq!(
            names(resolve(&sets, Some("tests")).unwrap()),
            ["main", "yaxunit", "tests"]
        );
        assert_eq!(
            names(resolve(&sets, Some("unrelated")).unwrap()),
            ["unrelated"]
        );
    }

    #[test]
    fn external_sets_select_their_own_dependencies_once() {
        let sets = [
            set("reports", ExternalReports, &["main", "sales"]),
            set("tools", ExternalDataProcessors, &["main"]),
            set("sales", Extension, &["main"]),
            set("main", Configuration, &[]),
        ];
        assert_eq!(
            names(resolve(&sets, Some("reports")).unwrap()),
            ["main", "sales", "reports"]
        );
        assert_eq!(
            names(resolve(&sets, Some("tools")).unwrap()),
            ["main", "tools"]
        );
    }

    #[test]
    fn configurations_cannot_declare_dependencies() {
        let sets = [
            set("main", Configuration, &["other"]),
            set("other", Configuration, &[]),
        ];
        assert!(resolve(&sets, None).is_err());
    }

    #[test]
    fn a_diamond_builds_the_shared_base_once_in_stable_order() {
        let sets = [
            set("main", Configuration, &[]),
            set("tests", Extension, &["testing_tools", "business"]),
            set("business", Extension, &["main"]),
            set("testing_tools", Extension, &["main"]),
            set("export", ExternalReports, &[]),
        ];
        assert_eq!(
            names(resolve(&sets, Some("tests")).unwrap()),
            ["main", "business", "testing_tools", "tests"]
        );
        assert_eq!(
            names(resolve(&sets, None).unwrap()),
            ["main", "business", "testing_tools", "tests", "export"]
        );
    }

    #[test]
    fn a_scoped_build_without_declared_dependencies_keeps_the_existing_selection() {
        let sets = [
            set("other", Configuration, &[]),
            set("main", Configuration, &[]),
            set("tests", Extension, &[]),
        ];
        assert_eq!(names(resolve(&sets, Some("tests")).unwrap()), ["tests"]);
        assert_eq!(
            names(resolve(&sets, None).unwrap()),
            ["other", "main", "tests"]
        );
    }

    #[test]
    fn reports_the_closed_cycle_instead_of_a_dependent_branch() {
        let sets = [
            set("main", Configuration, &[]),
            set("tests", Extension, &["left"]),
            set("left", Extension, &["right"]),
            set("right", Extension, &["left"]),
        ];
        assert!(resolve(&sets, Some("main"))
            .unwrap_err()
            .contains("left -> right -> left"));
    }

    #[test]
    fn rejects_invalid_edges_and_ambiguous_roots_before_resolving_any_plan() {
        for (dependencies, reason) in [
            (&["missing"][..], "unknown source-set 'missing'"),
            (&["tests"][..], "cannot depend on itself"),
            (&["main", "main"][..], "repeats dependency 'main'"),
            (&["report"][..], "not a configuration or extension"),
            (&["tools"][..], "not a configuration or extension"),
            (&["unbound"][..], "no CONFIGURATION"),
            (&["other_config", "yaxunit"][..], "multiple CONFIGURATION"),
        ] {
            for purpose in [Extension, ExternalDataProcessors, ExternalReports] {
                let sets = [
                    set("main", Configuration, &[]),
                    set("other_config", Configuration, &[]),
                    set("report", ExternalReports, &[]),
                    set("tools", ExternalDataProcessors, &[]),
                    set("unbound", Extension, &[]),
                    set("yaxunit", Extension, &["main"]),
                    set("tests", purpose, dependencies),
                ];
                assert!(
                    resolve(&sets, Some("other_config"))
                        .unwrap_err()
                        .contains(reason),
                    "{purpose:?}: {reason}"
                );
            }
        }
    }

    #[test]
    fn independent_roots_can_coexist_in_a_project() {
        let sets = [
            set("main", Configuration, &[]),
            set("second", Configuration, &[]),
            set("tests", Extension, &["main"]),
        ];
        assert!(resolve(&sets, None).is_ok());
        assert_eq!(
            names(resolve(&sets, Some("tests")).unwrap()),
            ["main", "tests"]
        );
    }
}
