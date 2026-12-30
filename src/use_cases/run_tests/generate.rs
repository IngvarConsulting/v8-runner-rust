use super::*;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

use crate::domain::test::{SMOKE_ACTIONS as ACTIONS, SMOKE_KINDS as KINDS};
use std::sync::LazyLock;

// VA 1.2.043.55 writes the folder predicate into the query selecting the test object.
// The item query negates it. Scenario captions and synonyms can contain arbitrary text.
static FOLDER_QUERY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*\|[^\n]*?\bИ[ \t]+ТекДанныеИсточник\.ЭтоГруппа\b").unwrap()
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    kinds: BTreeSet<String>,
    actions: BTreeSet<String>,
    only_with_data: bool,
    mode: Mode,
    #[serde(default)]
    exclusions: Vec<Rule>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Exclude,
    Skipped,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    kind: String,
    object: String,
    action: Option<String>,
    group: Option<bool>,
}

#[derive(Default, Serialize)]
pub struct Report {
    pub files: Vec<PathBuf>,
    pub scenarios: usize,
    pub skipped: usize,
    pub excluded: usize,
    pub matches: BTreeMap<String, Vec<String>>,
    pub unmatched: Vec<String>,
}

fn io_error(e: std::io::Error) -> AppError {
    AppError::Runtime(format!("Vanessa smoke generation: {e}"))
}

impl Profile {
    fn parse(text: &str) -> Result<Self, AppError> {
        let profile: Self =
            serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| {
                AppError::Validation(format!(
                    "invalid smoke profile at line {}, column {}",
                    e.line(),
                    e.column()
                ))
            })?;
        if profile.kinds.is_empty()
            || profile.actions.is_empty()
            || profile.kinds.iter().any(|k| !KINDS.contains(&k.as_str()))
            || profile
                .actions
                .iter()
                .any(|a| !ACTIONS.contains(&a.as_str()))
        {
            return Err(AppError::Validation(
                "expected nonempty kinds and actions using Vanessa metadata and action names"
                    .into(),
            ));
        }
        let mut ids = BTreeSet::new();
        for rule in &profile.exclusions {
            if rule.id.trim().is_empty()
                || !ids.insert(&rule.id)
                || !KINDS.contains(&rule.kind.as_str())
                || rule.object.trim().is_empty()
                || rule
                    .action
                    .as_ref()
                    .is_some_and(|a| !ACTIONS.contains(&a.as_str()))
            {
                return Err(AppError::Validation(
                    "invalid smoke exclusion or duplicate rule id".into(),
                ));
            }
        }
        Ok(profile)
    }

    // VA merges CSV rows with its defaults. Explicitly reset every unselected cell.
    fn table(&self) -> String {
        let mut csv = format!("\u{feff}ОбъектМетаданных;{}\r\n", ACTIONS.join(";"));
        for &kind in KINDS {
            csv.push_str(kind);
            for &action in ACTIONS {
                csv.push_str(
                    if self.kinds.contains(kind) && self.actions.contains(action) {
                        ";true"
                    } else {
                        ";false"
                    },
                );
            }
            csv.push_str("\r\n");
        }
        csv
    }

    fn render(
        &self,
        kind: &str,
        action: &str,
        text: &str,
        report: &mut Report,
    ) -> Result<Option<String>, AppError> {
        let invalid = || AppError::Runtime("unsupported Vanessa smoke feature format".into());
        let text = text.replace("\r\n", "\n");
        let mut parts = text.split("\nСценарий: ");
        let header = parts.next().ok_or_else(invalid)?;
        if !header.lines().any(|line| {
            line.split_once("Функциональность:")
                .is_some_and(|(key, value)| key.trim().is_empty() && !value.trim().is_empty())
        }) {
            return Err(invalid());
        }
        let mut scenarios = parts.collect::<Vec<_>>();
        if scenarios.is_empty() {
            return Err(invalid());
        }
        scenarios.sort_unstable();
        let mut result = String::new();
        for part in scenarios {
            let (title, body) = part.split_once('\n').ok_or_else(invalid)?;
            let (_, object) = title
                .trim_end()
                .strip_suffix(')')
                .and_then(|s| s.rsplit_once(" ("))
                .ok_or_else(invalid)?;
            if object.is_empty() || body.trim().is_empty() {
                return Err(invalid());
            }
            let group = FOLDER_QUERY.is_match(body);
            let mut excluded = false;
            for rule in &self.exclusions {
                if rule.kind == kind
                    && rule.object == object
                    && rule.action.as_deref().is_none_or(|a| a == action)
                    && rule.group.is_none_or(|g| g == group)
                {
                    report
                        .matches
                        .entry(rule.id.clone())
                        .or_default()
                        .push(format!("{kind}.{object} / {title}"));
                    excluded = true;
                }
            }
            if excluded && self.mode == Mode::Exclude {
                report.excluded += 1;
                continue;
            }
            report.scenarios += 1;
            result.push_str(&format!("\nСценарий: {title}\n"));
            if excluded {
                report.skipped += 1;
                result.push_str("\tТогда я останавливаю выполнение сценария \"Skipped\"\n");
            } else {
                result.push_str(body.trim_end());
                result.push('\n');
            }
        }
        Ok((!result.is_empty()).then(|| format!("{}\n{result}", header.trim_end())))
    }

    fn publish(&self, raw: &Path, output: &Path) -> Result<Report, AppError> {
        let mut report = Report::default();
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(raw).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "feature") {
                continue;
            }
            let invalid = || AppError::Runtime("unexpected Vanessa smoke file".into());
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(invalid)?;
            let (number, rest) = name.split_once('_').ok_or_else(invalid)?;
            let (kind, action) = rest.split_once('_').ok_or_else(invalid)?;
            if !entry.file_type().map_err(io_error)?.is_file()
                || number.parse::<u32>().is_err()
                || !KINDS.contains(&kind)
                || !ACTIONS.contains(&action)
            {
                return Err(invalid());
            }
            if self.kinds.contains(kind) && self.actions.contains(action) {
                files.insert(entry.file_name(), (kind.to_owned(), action.to_owned()));
            }
        }
        let mut rendered = Vec::new();
        for (name, (kind, action)) in files {
            let text = fs::read_to_string(raw.join(&name)).map_err(io_error)?;
            if let Some(content) = self.render(&kind, &action, &text, &mut report)? {
                rendered.push((output.join(name), content));
            }
        }
        for rule in &self.exclusions {
            if !report.matches.contains_key(&rule.id) {
                report.unmatched.push(rule.id.clone());
            }
        }
        fs::create_dir_all(output).map_err(io_error)?;
        use std::io::Write;
        for (path, content) in rendered {
            let mut file = fs::File::create_new(&path).map_err(io_error)?;
            file.write_all(content.as_bytes()).map_err(io_error)?;
            report.files.push(path);
        }
        Ok(report)
    }
}

pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    profile: &Path,
    output: &Path,
    mode: LaunchClientModeRequest,
    launch: crate::domain::runner::LaunchOptions,
) -> Result<Report, AppError> {
    let profile = Profile::parse(&fs::read_to_string(profile).map_err(io_error)?)?;
    if output.try_exists().map_err(io_error)?
        && fs::read_dir(output).map_err(io_error)?.next().is_some()
    {
        return Err(AppError::Validation(
            "smoke output directory must be empty".into(),
        ));
    }
    coordinator::validate_prepared_infobase(config)?;
    let epf_path = config
        .tools
        .va
        .epf_path
        .clone()
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            AppError::Validation("tools.va.epf_path must point to a Vanessa EPF".into())
        })?;
    let artifacts = create_artifacts(config, "va-generate", true).map_err(io_error)?;
    let result = profile
        .generate(context, config, &artifacts, epf_path, mode, launch)
        .and_then(|raw| profile.publish(&raw, output));
    cleanup_run_dir(&artifacts);
    result
}

impl Profile {
    fn generate(
        &self,
        context: &ExecutionContext,
        config: &AppConfig,
        artifacts: &RunArtifacts,
        epf_path: PathBuf,
        mode: LaunchClientModeRequest,
        mut launch: crate::domain::runner::LaunchOptions,
    ) -> Result<PathBuf, AppError> {
        use crate::platform::enterprise::normalize_launch_payload_path as path;
        let raw = artifacts.run_dir.join("features");
        let exceptions = artifacts.run_dir.join("exceptions");
        let table = artifacts.run_dir.join("actions.csv");
        let params_path = artifacts.config_json.clone();
        vanessa::validate_params_payload_path(&params_path, "test va generate")?;
        // VA creates this directory even for an empty selection. Leave it absent
        // so an early client exit cannot look like an empty generated suite.
        fs::create_dir(&exceptions).map_err(io_error)?;
        fs::write(&table, self.table()).map_err(io_error)?;
        write_json_file(
            &params_path,
            &serde_json::json!({"ДымовыеТесты":{
                "ДымовыеТестыЯзыкШагов":"ru",
                "ДымовыеТестыКаталогВыходныхФайлов":path(&raw),
                "ДымовыеТестыКаталогФайловИсключений":path(&exceptions),
                "ДымовыеТестыПутьКФайлуНастроекСценариев":path(&table),
                "ДымовыеТестыТолькоВведенныеОбъекты":self.only_with_data,
                "ДымовыеТестыОчищатьКаталогВыходныхФайлов":false,
                "ДымовыеТестыТолькоИзмененныеОтносительноКонфигурацииПоставщика":false,
                "ДымовыеТестыИмяКонфигурацииПоставщика":"",
                "ДымовыеТестыПользовательИнформационнойБазы":"",
                "ДымовыеТестыНачальнаяДатаДляПодбораДокументов":null,
                "ДымовыеТестыСортироватьДокументыПоДатеУбыв":false
            }}),
        )
        .map_err(io_error)?;
        launch.execute = Some(path(&epf_path));
        launch.c = Some(format!(
            "GenerateSmokeTest;ЗавершитьРаботуСистемы;VAParams={}",
            path(&params_path)
        ));
        let prepared = PreparedRun::Vanessa {
            epf_path,
            params_path,
        };
        let address = helpers::test_client_address(config, mode.into())?;
        let (enterprise, _) = build_enterprise_dsl(
            context,
            config,
            artifacts,
            &prepared,
            &launch,
            &crate::platform::process::ProcessExecutor,
            mode,
            address,
            None,
        )?;
        let result = enterprise
            .run_launch(&launch)
            .map_err(|error| enterprise_failure(error).error)?;
        if result.process.outcome().is_err() || !raw.is_dir() {
            return Err(AppError::Runtime(format!(
                "Vanessa did not confirm smoke generation (exit code {})",
                result.process.exit_code
            )));
        }
        Ok(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PROFILE: &str = r#"{"kinds":["Справочники"],"actions":["Запись"],"only_with_data":false,"mode":"skipped","exclusions":[{"id":"groups","kind":"Справочники","object":"Товары","group":true},{"id":"save","kind":"Справочники","object":"Товары","action":"Запись","group":true},{"id":"old","kind":"Документы","object":"Заказ"}]}"#;
    const HEADER: &str = "Функциональность: Тест\nКонтекст:\n\tДано контекст\n";
    const GROUP: &str =
        "\nСценарий: Произвольное название \"Товары\" (Товары)\n\tИ запись группы\n\t|И ТекДанныеИсточник.ЭтоГруппа\n";
    const ITEM:&str="\nСценарий: Запись элемента справочника \"элемента группы\" (Товары)\n\tИ запись элемента\n\t|И НЕ ТекДанныеИсточник.ЭтоГруппа\n";
    #[test]
    fn smoke_rules_are_independent_and_order_is_stable() {
        let root = tempfile::tempdir().unwrap();
        let raw = root.path().join("raw");
        fs::create_dir(&raw).unwrap();
        let path = raw.join("013_Справочники_Запись.feature");
        let mut profile = Profile::parse(PROFILE).unwrap();
        let mut previous = String::new();
        for (dir, text) in [
            ("one", format!("{HEADER}{GROUP}{ITEM}")),
            ("two", format!("{HEADER}{ITEM}{GROUP}")),
        ] {
            fs::write(&path, text).unwrap();
            let r = profile.publish(&raw, &root.path().join(dir)).unwrap();
            assert_eq!((r.scenarios, r.skipped, r.excluded), (2, 1, 0));
            assert_eq!(r.matches["groups"], r.matches["save"]);
            assert_eq!(r.matches["groups"].len(), 1);
            assert_eq!(r.unmatched, ["old"]);
            let content = fs::read_to_string(&r.files[0]).unwrap();
            assert!(content.contains("И запись элемента") && !content.contains("И запись группы"));
            assert_eq!(content.matches("\"Skipped\"").count(), 1);
            if !previous.is_empty() {
                assert_eq!(previous, content);
            }
            previous = content;
        }
        profile.mode = Mode::Exclude;
        let r = profile.publish(&raw, &root.path().join("exclude")).unwrap();
        assert_eq!((r.scenarios, r.skipped, r.excluded), (1, 0, 1));
        assert!(!fs::read_to_string(&r.files[0])
            .unwrap()
            .contains("запись группы"));
    }

    #[test]
    fn empty_selection_exclusion_and_skip_have_distinct_results() {
        let root = tempfile::tempdir().unwrap();
        let raw = root.path().join("features");
        let output = root.path().join("output");
        let mut profile = Profile::parse(PROFILE).unwrap();

        // A missing output directory is not an empty selection.
        assert!(profile.publish(&raw, &output).is_err());
        assert!(!output.exists());
        fs::create_dir(&raw).unwrap();
        let empty = profile.publish(&raw, &output).unwrap();
        assert!(empty.files.is_empty() && empty.matches.is_empty());
        assert_eq!((empty.scenarios, empty.skipped, empty.excluded), (0, 0, 0));
        assert_eq!(empty.unmatched, ["groups", "save", "old"]);

        fs::write(
            raw.join("013_Справочники_Запись.feature"),
            format!("{HEADER}{GROUP}"),
        )
        .unwrap();
        profile.mode = Mode::Exclude;
        let excluded = profile.publish(&raw, &output).unwrap();
        assert_eq!(
            (excluded.scenarios, excluded.skipped, excluded.excluded),
            (0, 0, 1)
        );
        assert!(excluded.files.is_empty());
        assert!(fs::read_dir(&output).unwrap().next().is_none());

        profile.mode = Mode::Skipped;
        let skipped = profile.publish(&raw, &output).unwrap();
        assert_eq!(
            (skipped.scenarios, skipped.skipped, skipped.excluded),
            (1, 1, 0)
        );
        assert_eq!(skipped.matches, excluded.matches);
        assert_eq!(skipped.unmatched, ["old"]);
        assert_eq!(skipped.files.len(), 1);
        let feature = fs::read_to_string(&skipped.files[0]).unwrap();
        assert!(feature.contains("Тогда я останавливаю выполнение сценария \"Skipped\""));
        assert!(!feature.contains("И запись группы"));
    }

    #[test]
    fn smoke_table_resets_unselected_defaults() {
        let profile = Profile::parse(PROFILE).unwrap();
        let table = profile.table();
        assert_eq!(table.lines().count(), KINDS.len() + 1);
        assert_eq!(table.matches(";true").count(), 1);
        assert!(table.contains("Справочники;false;false;true;false;false;false"));
        assert!(Profile::parse(&PROFILE.replace("save", "groups")).is_err());
    }
}
