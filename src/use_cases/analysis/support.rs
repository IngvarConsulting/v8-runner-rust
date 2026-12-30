use crate::config::model::AnalysisConfig;
use anyhow::Result;
use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Serialize, Default, schemars::JsonSchema)]
pub(super) struct Stats {
    pub original: usize,
    excluded: usize,
    pub project_excluded: usize,
    pub support_excluded: usize,
    pub remaining: usize,
    pub unresolved: usize,
    reasons: std::collections::BTreeMap<String, usize>,
    audit: Vec<Exclusion>,
}
impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} original, {} excluded ({} project, {} support), {} remaining ({} unresolved)",
            self.original,
            self.excluded,
            self.project_excluded,
            self.support_excluded,
            self.remaining,
            self.unresolved
        )
    }
}
#[derive(Serialize, schemars::JsonSchema)]
struct Exclusion {
    report: usize,
    run: usize,
    result: usize,
    id: Option<String>,
    index: usize,
    rule: Option<String>,
    reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(extend("type" = "string"))]
    logical_object: Option<String>,
    modules: Vec<Module>,
}
#[derive(Serialize, schemars::JsonSchema)]
struct Module {
    module: PathBuf,
    state: Mode,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Locked,
    Editable,
    Own,
    Removed,
    Unknown,
}
impl Stats {
    pub fn append(&mut self, mut next: Self) {
        for item in &mut next.audit {
            item.index += self.original;
        }
        self.original += next.original;
        self.excluded += next.excluded;
        self.project_excluded += next.project_excluded;
        self.support_excluded += next.support_excluded;
        self.remaining += next.remaining;
        self.unresolved += next.unresolved;
        for (reason, count) in next.reasons {
            *self.reasons.entry(reason).or_default() += count;
        }
        if self.audit.is_empty() {
            self.audit = next.audit;
        } else {
            self.audit.append(&mut next.audit);
        }
    }
}

type Map = HashMap<Uuid, Mode>;
fn insert(map: &mut Map, id: Uuid, mode: Mode) {
    map.entry(id)
        .and_modify(|old| {
            if *old != mode {
                *old = Mode::Unknown
            }
        })
        .or_insert(mode);
}

// Designer writes a flat list. Quoted vendor names may contain commas and doubled quotes.
fn designer(data: &str) -> Option<Map> {
    let data = data
        .trim_start_matches('\u{feff}')
        .trim()
        .strip_prefix('{')?
        .strip_suffix('}')?;
    let mut quoted = false;
    let mut fields = data
        .split(|c| {
            if c == '"' {
                quoted = !quoted
            }
            c == ',' && !quoted
        })
        .map(str::trim);
    let mut map = Map::new();
    fields.next()?.parse::<u32>().ok()?;
    fields.next()?.parse::<u32>().ok()?;
    for _ in 0..fields.next()?.parse::<usize>().ok()? {
        for _ in 0..6 {
            fields.next()?;
        }
        for _ in 0..fields.next()?.parse::<usize>().ok()? {
            let mode = match fields.next()? {
                "1" => Mode::Editable,
                "2" => Mode::Locked,
                "0" => Mode::Removed,
                _ => Mode::Unknown,
            };
            fields.next()?.parse::<u32>().ok()?;
            let id = fields.next()?.parse().ok()?;
            fields.next()?.parse::<Uuid>().ok()?;
            insert(&mut map, id, mode);
        }
    }
    Some(map)
}

fn attr(node: &BytesStart<'_>, key: &str) -> Option<String> {
    node.try_get_attribute(key)
        .ok()??
        .unescape_value()
        .ok()
        .map(|v| v.into_owned())
}
fn edt(data: &str) -> Option<Map> {
    let mut reader = Reader::from_str(data);
    let mut map = Map::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(n) | Event::Empty(n) if n.local_name().as_ref() == b"items" => {
                let mode = match (attr(&n, "used").as_deref(), attr(&n, "userMode").as_deref()) {
                    (Some("false"), _) => Mode::Removed,
                    (None | Some("true"), None | Some("ChangesNotAllowed")) => Mode::Locked,
                    (None | Some("true"), Some("ChangesAllowed")) => Mode::Editable,
                    _ => Mode::Unknown,
                };
                insert(&mut map, attr(&n, "userId")?.parse().ok()?, mode);
            }
            Event::Eof => return (reader.buffer_position() > 0).then_some(map),
            _ => {}
        }
    }
}

fn descriptor(path: &Path) -> Option<Uuid> {
    let data = fs::read_to_string(path).ok()?;
    let mut reader = Reader::from_str(&data);
    loop {
        match reader.read_event().ok()? {
            Event::Start(n) | Event::Empty(n) if n.local_name().as_ref() != b"MetaDataObject" => {
                return attr(&n, "uuid")?.parse().ok()
            }
            Event::Eof => return None,
            _ => {}
        }
    }
}

pub(super) struct Sources {
    pub root: PathBuf,
    canonical_root: Option<PathBuf>,
    pub project_base: Option<PathBuf>,
    modes: Option<Map>,
    locked: bool,
    editable: bool,
    keep: Vec<Regex>,
    cache: HashMap<PathBuf, Mode>,
}
impl Sources {
    pub fn new(root: PathBuf, p: &AnalysisConfig) -> Result<Self> {
        let keep = p
            .keep_common
            .iter()
            .map(|m| {
                let pattern = regex::escape(m).replace(r"\*", ".*").replace(r"\?", ".");
                Regex::new(&format!("(?i)^{pattern}$"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let modes = if root.join("Configuration.xml").is_file() {
            fs::read_to_string(root.join("Ext").join("ParentConfigurations.bin"))
                .ok()
                .and_then(|s| designer(&s))
        } else {
            fs::read_to_string(root.join("src/Configuration/Configuration.distr"))
                .ok()
                .and_then(|s| edt(&s))
        };
        let descriptor_path = if root.join("Configuration.xml").is_file() {
            "Configuration.xml"
        } else {
            "src/Configuration/Configuration.mdo"
        };
        let modes = modes.filter(|map| {
            map.is_empty()
                || descriptor(&root.join(descriptor_path)).is_some_and(|id| map.contains_key(&id))
        });
        Ok(Self {
            canonical_root: root.canonicalize().ok(),
            root,
            project_base: None,
            modes,
            locked: p.exclude_locked,
            editable: p.exclude_editable,
            keep,
            cache: HashMap::new(),
        })
    }

    fn resolve(&mut self, loc: &Value) -> Option<(PathBuf, Mode, bool)> {
        let artifact = &loc["physicalLocation"]["artifactLocation"];
        if !artifact["uriBaseId"].is_null() {
            return None;
        }
        let uri = artifact["uri"].as_str()?;
        let path = if uri.starts_with("file:") {
            url::Url::parse(uri).ok()?.to_file_path().ok()?
        } else {
            let decoded = percent_encoding::percent_decode_str(uri)
                .decode_utf8()
                .ok()?;
            self.project_base
                .as_ref()
                .unwrap_or(&self.root)
                .join(decoded.replace('\\', "/"))
        };
        let relative = path.strip_prefix(&self.root).ok()?;
        if relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
            || path.extension()? != "bsl"
        {
            return None;
        }
        let mode = if let Some(mode) = self.cache.get(&path) {
            *mode
        } else {
            // A link in the module path can leave the set despite the lexical prefix.
            let physical = path.canonicalize().ok()?;
            if !physical.starts_with(self.canonical_root.as_ref()?) || !physical.is_file() {
                return None;
            }
            let mode = self
                .modes
                .as_ref()
                .and_then(|modes| {
                    let owner = owner_descriptor(&self.root, &path)?;
                    let id = descriptor(&owner)?;
                    Some(modes.get(&id).copied().unwrap_or(Mode::Own))
                })
                .unwrap_or(Mode::Unknown);
            self.cache.insert(path.clone(), mode);
            mode
        };
        let mut parts = relative.iter().filter_map(|s| s.to_str());
        let common = parts
            .find(|part| part.eq_ignore_ascii_case("CommonModules"))
            .and_then(|_| parts.next());
        let preserve = common.is_some_and(|name| self.keep.iter().any(|re| re.is_match(name)));
        let hide = !preserve
            && match mode {
                Mode::Editable => self.editable,
                Mode::Locked => self.locked,
                _ => false,
            };
        Some((relative.to_owned(), mode, hide))
    }

    pub fn filter(
        &mut self,
        run: &mut Value,
        report: usize,
        run_index: usize,
        rules: &[crate::config::model::AnalysisExclusion],
    ) -> Stats {
        let mut stats = Stats::default();
        let check = super::is_check(run);
        let matches = super::exclusions::matches(run, rules);
        let set = run["properties"]["v8SourceSet"].clone();
        let Some(results) = run["results"].as_array_mut() else {
            return stats;
        };
        results.retain(|finding| {
            let index = stats.original;
            stats.original += 1;
            let result = index;
            if let Some(rule) = matches.get(&result) {
                stats.excluded += 1;
                stats.project_excluded += 1;
                stats.audit.push(Exclusion {
                    report,
                    run: run_index,
                    result,
                    index,
                    id: Some(rule.id.clone()),
                    rule: Some(rule.code.clone()),
                    reason: rule.reason.clone(),
                    logical_object: super::exclusions::logical_object(finding, rule),
                    modules: vec![],
                });
                return false;
            }
            if super::exclusions::other_set(finding, &set, check) {
                stats.unresolved += 1;
                stats.remaining += 1;
                return true;
            }
            self.keep_finding(finding, report, run_index, result, &mut stats)
        });
        stats
    }

    fn keep_finding(
        &mut self,
        finding: &Value,
        report: usize,
        run: usize,
        result: usize,
        stats: &mut Stats,
    ) -> bool {
        let places = ["locations", "relatedLocations"]
            .iter()
            .flat_map(|key| finding[key].as_array().into_iter().flatten())
            .map(|loc| self.resolve(loc))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        let incomplete = finding["locations"].as_array().is_none_or(Vec::is_empty)
            || (!finding["relatedLocations"].is_null() && !finding["relatedLocations"].is_array())
            || ["codeFlows", "stacks", "graphs"]
                .iter()
                .any(|key| finding[*key].as_array().is_some_and(|a| !a.is_empty()));
        if incomplete
            || places.is_empty()
            || places.iter().any(|(_, mode, _)| *mode == Mode::Unknown)
        {
            stats.unresolved += 1;
        } else if places.iter().all(|(_, _, hide)| *hide) {
            let reason = if places.iter().all(|(_, m, _)| *m == Mode::Locked) {
                "locked"
            } else if places.iter().all(|(_, m, _)| *m == Mode::Editable) {
                "editable"
            } else {
                "mixed"
            };
            stats.excluded += 1;
            stats.support_excluded += 1;
            *stats.reasons.entry(reason.into()).or_default() += 1;
            let modules = places
                .into_iter()
                .map(|(module, state, _)| Module { module, state })
                .collect();
            stats.audit.push(Exclusion {
                report,
                run,
                result,
                id: None,
                index: result,
                rule: finding["ruleId"].as_str().map(str::to_owned),
                reason: reason.into(),
                logical_object: None,
                modules,
            });
            return false;
        }
        stats.remaining += 1;
        true
    }
}

fn owner_descriptor(root: &Path, path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    if parent.file_name()? == "Ext" {
        let dir = parent.parent()?;
        if dir == root {
            return Some(root.join("Configuration.xml"));
        }
        let mut name = dir.as_os_str().to_owned();
        name.push(".xml");
        return Some(name.into());
    }
    if parent.file_name()? == "Form" && parent.parent()?.file_name()? == "Ext" {
        return owner_descriptor(root, &parent.with_extension("bsl"));
    }
    if parent.starts_with(root.join("src")) {
        let mut name = parent.file_name()?.to_owned();
        name.push(".mdo");
        return Some(parent.join(name));
    }
    None
}

impl Stats {
    pub fn unassigned(count: usize) -> Self {
        Self {
            original: count,
            remaining: count,
            unresolved: count,
            ..Self::default()
        }
    }
}
