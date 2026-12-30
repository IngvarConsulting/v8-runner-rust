pub(super) mod manager;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use uuid::Uuid;

use crate::config::model::{AppConfig, VanessaProfileConfig};
use crate::domain::runner::LaunchOptions;
use crate::platform::enterprise::normalize_launch_payload_path;
use crate::support::error::AppError;
use crate::support::path::is_safe_path_segment;

pub(crate) struct VanessaLaunch {
    pub(crate) epf_path: PathBuf,
    pub(crate) params_path: PathBuf,
}

pub(crate) struct VanessaTestArtifacts<'a> {
    pub(crate) run_dir: &'a Path,
    pub(crate) allure: bool,
    pub(crate) junit_dir: &'a Path,
    pub(crate) runner_log: &'a Path,
}

pub(crate) fn prepare_test_launch(
    config: &AppConfig,
    profile_name: &str,
    privacy: &mut super::run_tests::Privacy,
    artifacts: VanessaTestArtifacts<'_>,
) -> Result<VanessaLaunch, AppError> {
    let va = &config.tests.va;
    let (epf_path, params_template_path) = resolve_vanessa_paths(config)?;
    let profile = resolve_profile(va, profile_name)?;

    fs::create_dir_all(artifacts.junit_dir)
        .map_err(|error| AppError::Runtime(format!("failed to create JUnit directory: {error}")))?;

    let runtime_params_path = artifacts.run_dir.join("va-params.json");
    validate_params_payload_path(&runtime_params_path, "test va")?;

    let mut payload = read_params_template(params_template_path)?;
    let object = payload
        .as_object_mut()
        .ok_or_else(|| AppError::Runtime("Vanessa params JSON must be an object".to_owned()))?;
    if profile.session.is_some() && !object.is_empty() {
        return Err(AppError::Validation(
            "VA session requires an empty JSON object as params template".into(),
        ));
    }
    apply_workspace_root_overlay(object, &config.base_path);
    apply_profile_overlay(object, profile, va.fail_fast);
    if profile.manager_infobase.is_some() || profile.session.is_some() {
        manager::add_client(config, object)?;
        privacy.isolate(artifacts.run_dir, object).map_err(|e| {
            AppError::Runtime(format!("cannot isolate Vanessa temporary files: {e}"))
        })?;
    }
    let dir = artifacts.run_dir;
    apply_test_overlay(object, artifacts);
    if profile.manager_infobase.is_some() || profile.session.is_some() {
        privacy
            .protect(dir, &payload, config)
            .map_err(|e| AppError::Runtime(format!("cannot protect VA parameters: {e}")))?;
    }
    write_params_file(&runtime_params_path, &payload)
        .map_err(|error| AppError::Runtime(format!("failed to write Vanessa params: {error}")))?;

    Ok(VanessaLaunch {
        epf_path,
        params_path: runtime_params_path,
    })
}

pub(crate) fn prepare_client_mcp_launch(config: &AppConfig) -> Result<VanessaLaunch, AppError> {
    crate::config::validate::validate_vanessa_launch_config(config)
        .map_err(|error| AppError::Validation(error.to_string()))?;
    let va = &config.tests.va;
    let (epf_path, params_template_path) = resolve_vanessa_paths(config)?;
    let profile_name = va
        .profile
        .as_deref()
        .ok_or_else(|| AppError::Validation("tests.va.profile is not configured".to_owned()))?;
    let profile = resolve_profile(va, profile_name)?;

    let run_dir = config
        .work_path
        .join("temp")
        .join("client-mcp")
        .join("va")
        .join(format!(
            "{}-{}-{}",
            chrono::Utc::now().timestamp_millis(),
            std::process::id(),
            Uuid::new_v4().simple()
        ));
    fs::create_dir_all(&run_dir).map_err(|error| {
        AppError::Runtime(format!(
            "failed to create Vanessa params directory: {error}"
        ))
    })?;
    set_dir_permissions(&run_dir).map_err(|error| {
        AppError::Runtime(format!("failed to chmod Vanessa params directory: {error}"))
    })?;

    let runtime_params_path = run_dir.join("va-params.json");
    validate_params_payload_path(&runtime_params_path, "launch mcp")?;

    let mut payload = read_params_template(params_template_path)?;
    let object = payload
        .as_object_mut()
        .ok_or_else(|| AppError::Runtime("Vanessa params JSON must be an object".to_owned()))?;
    apply_workspace_root_overlay(object, &config.base_path);
    apply_profile_overlay(object, profile, va.fail_fast);
    apply_logging_overlay(
        object,
        &run_dir.join("va-text.log"),
        &run_dir.join("va-status.log"),
    );
    write_params_file(&runtime_params_path, &payload)
        .map_err(|error| AppError::Runtime(format!("failed to write Vanessa params: {error}")))?;

    Ok(VanessaLaunch {
        epf_path,
        params_path: runtime_params_path,
    })
}

pub(crate) fn apply_test_player_launch(
    base: &LaunchOptions,
    launch: &VanessaLaunch,
) -> LaunchOptions {
    let mut options = base.clone();
    options.execute = Some(normalize_launch_payload_path(&launch.epf_path));
    options.c = Some(format!(
        "StartFeaturePlayer;VAParams={}",
        normalize_launch_payload_path(&launch.params_path)
    ));
    options
}

pub(crate) fn apply_client_mcp_launch(
    launch: &mut LaunchOptions,
    payload: &mut String,
    va: &VanessaLaunch,
) {
    launch.execute = Some(normalize_launch_payload_path(&va.epf_path));
    payload.push_str(&format!(
        ";VAParams={}",
        normalize_launch_payload_path(&va.params_path)
    ));
}

fn resolve_vanessa_paths(config: &AppConfig) -> Result<(PathBuf, &Path), AppError> {
    let epf_path =
        config.tools.va.epf_path.clone().ok_or_else(|| {
            AppError::Validation("tools.va.epf_path is not configured".to_owned())
        })?;
    let params_path =
        config.tests.va.params_path.as_deref().ok_or_else(|| {
            AppError::Validation("tests.va.params_path is not configured".to_owned())
        })?;
    Ok((epf_path, params_path))
}

fn resolve_profile<'a>(
    va: &'a crate::config::model::VanessaTestConfig,
    profile_name: &str,
) -> Result<&'a VanessaProfileConfig, AppError> {
    if !is_safe_path_segment(profile_name) {
        return Err(AppError::Validation(format!(
            "tests.va.profile contains unsafe path characters: {profile_name}"
        )));
    }
    va.profiles.get(profile_name).ok_or_else(|| {
        AppError::Validation(format!(
            "unknown Vanessa Automation profile '{profile_name}'"
        ))
    })
}

fn validate_params_payload_path(path: &Path, command: &str) -> Result<(), AppError> {
    let payload_path = normalize_launch_payload_path(path);
    if payload_path.contains(';') {
        return Err(AppError::Validation(format!(
            "generated Vanessa params path for {command} must not contain ';' because the /C payload is semicolon-delimited"
        )));
    }
    Ok(())
}

fn read_params_template(path: &Path) -> Result<Value, AppError> {
    let base = fs::read_to_string(path).map_err(|error| {
        AppError::Runtime(format!("failed to read Vanessa params template: {error}"))
    })?;
    serde_json::from_str(&base)
        .map_err(|error| AppError::Runtime(format!("failed to parse Vanessa params JSON: {error}")))
}

fn apply_profile_overlay(
    object: &mut Map<String, Value>,
    profile: &VanessaProfileConfig,
    fail_fast: bool,
) {
    object.insert(
        "ОстановкаПриВозникновенииОшибки".to_owned(),
        Value::Bool(fail_fast),
    );
    if let Some(feature_path) = profile.feature_path.as_ref() {
        object.insert(
            "КаталогФич".to_owned(),
            Value::String(feature_path.display().to_string()),
        );
    }
    insert_string_array_if_non_empty(object, "СписокФичДляВыполнения", &profile.features_to_run);
    insert_normalized_tag_array_if_non_empty(object, "СписокТеговОтбор", &profile.filter_tags);
    insert_normalized_tag_array_if_non_empty(object, "СписокТеговИсключение", &profile.ignore_tags);
    insert_string_array_if_non_empty(
        object,
        "СписокСценариевДляВыполнения",
        &profile.scenario_filter,
    );
}

fn apply_workspace_root_overlay(object: &mut Map<String, Value>, base_path: &Path) {
    if object
        .get("WorkspaceRoot")
        .is_some_and(|value| !value.is_null())
    {
        return;
    }
    object.insert(
        "WorkspaceRoot".to_owned(),
        Value::String(base_path.display().to_string()),
    );
}

fn apply_test_overlay(object: &mut Map<String, Value>, artifacts: VanessaTestArtifacts<'_>) {
    object.insert("ВыполнитьСценарии".to_owned(), Value::Bool(true));
    object.insert("ЗавершитьРаботуСистемы".to_owned(), Value::Bool(true));
    object.insert(
        "ЗакрытьTestClientПослеЗапускаСценариев".to_owned(),
        Value::Bool(true),
    );
    object.insert(
        "ЗакрыватьКлиентТестированияПринудительно".to_owned(),
        Value::Bool(true),
    );
    object.insert("ДелатьОтчетВФорматеjUnit".to_owned(), Value::Bool(true));
    apply_junit_dir_overlay(object, artifacts.junit_dir);
    if artifacts.allure {
        apply_allure_dir_overlay(object, &artifacts.run_dir.join("allure"));
    }
    apply_logging_overlay(
        object,
        artifacts.runner_log,
        &artifacts.run_dir.join("va-status.log"),
    );
}

fn apply_allure_dir_overlay(object: &mut Map<String, Value>, dir: &Path) {
    const SECTION: &str = "ОтчетAllure";
    // Vanessa resolves parameter names case-insensitively at both levels.
    let section_key = SECTION.to_lowercase();
    let mut nested = Map::new();
    object.retain(|key, section| {
        if key.to_lowercase() != section_key {
            return true;
        }
        if let Value::Object(fields) = section {
            nested.append(fields);
        }
        false
    });
    // Vanessa's fullName may include the feature path, while JUnit uses
    // its title. Ask the engine for that same suite label unless configured.
    const GROUPING: &str = "ГруппировкаTestSuites";
    let grouping_key = GROUPING.to_lowercase();
    if !object
        .keys()
        .chain(nested.keys())
        .any(|k| k.to_lowercase() == grouping_key)
    {
        let grouping = Value::String("ИмяФичи".to_owned());
        object.insert(GROUPING.to_owned(), grouping.clone());
        nested.insert(GROUPING.to_owned(), grouping);
    }
    // A base directory makes Vanessa append the build name and clean
    // that directory. Legacy template keys can override the run path.
    for section in [&mut *object, &mut nested] {
        section.retain(|key, _| {
            !matches!(
                key.to_lowercase().as_str(),
                "каталогoutputallure"
                    | "каталогoutputallureбазовый"
                    | "каталогвыгрузкиallure"
                    | "каталогвыгрузкиallureбазовый"
                    | "делатьотчетвформатеаллюр"
            )
        });
    }
    for (key, value) in [
        ("ДелатьОтчетВФорматеАллюр", Value::Bool(true)),
        (
            "КаталогВыгрузкиAllure",
            Value::String(dir.display().to_string()),
        ),
        ("КаталогВыгрузкиAllureБазовый", Value::String(String::new())),
    ] {
        nested.insert(key.to_owned(), value.clone());
        object.insert(key.to_owned(), value);
    }
    object.insert(SECTION.to_owned(), Value::Object(nested));
}

/// Каталог JUnit-отчёта направляется в каталог прогона и в верхнем поле, и во вложенном
/// `ОтчетJUnit`: нынешняя Vanessa Automation читает вложенное, прежние — верхнее. Вложенный
/// объект создаётся, если шаблон его не задаёт или задаёт не объектом, — так прогон не
/// зависит от того, какое поле прочтёт установленная версия; прочие ключи объекта остаются.
fn apply_junit_dir_overlay(object: &mut Map<String, Value>, junit_dir: &Path) {
    const JUNIT_DIR_KEY: &str = "КаталогВыгрузкиJUnit";
    let junit_dir = Value::String(junit_dir.display().to_string());
    let nested = object.entry("ОтчетJUnit").or_insert(Value::Null);
    if !nested.is_object() {
        *nested = Value::Object(Map::new());
    }
    if let Some(nested) = nested.as_object_mut() {
        nested.insert(JUNIT_DIR_KEY.to_owned(), junit_dir.clone());
    }
    object.insert(JUNIT_DIR_KEY.to_owned(), junit_dir);
}

fn apply_logging_overlay(
    object: &mut Map<String, Value>,
    text_log_path: &Path,
    status_path: &Path,
) {
    object.insert(
        "ДелатьЛогВыполненияСценариевВТекстовыйФайл".to_owned(),
        Value::Bool(true),
    );
    object.insert("ВыводитьВЛогВыполнениеШагов".to_owned(), Value::Bool(true));
    object.insert(
        "ПодробныйЛогВыполненияСценариев".to_owned(),
        Value::Number(1.into()),
    );
    object.insert(
        "ВыгружатьСтатусВыполненияСценариевВФайл".to_owned(),
        Value::Bool(true),
    );
    object.insert(
        "ПутьКФайлуДляВыгрузкиСтатусаВыполненияСценариев".to_owned(),
        Value::String(status_path.display().to_string()),
    );
    object.insert(
        "ИмяФайлаЛогВыполненияСценариев".to_owned(),
        Value::String(text_log_path.display().to_string()),
    );
}

fn insert_string_array_if_non_empty(object: &mut Map<String, Value>, key: &str, values: &[String]) {
    if values.is_empty() {
        object.remove(key);
        return;
    }
    object.insert(
        key.to_owned(),
        Value::Array(values.iter().cloned().map(Value::String).collect()),
    );
}

fn insert_normalized_tag_array_if_non_empty(
    object: &mut Map<String, Value>,
    key: &str,
    values: &[String],
) {
    if values.is_empty() {
        object.remove(key);
        return;
    }
    object.insert(
        key.to_owned(),
        Value::Array(
            values
                .iter()
                .map(|value| Value::String(value.strip_prefix('@').unwrap_or(value).to_owned()))
                .collect(),
        ),
    );
}

pub(super) fn write_params_file(path: &Path, payload: &Value) -> std::io::Result<()> {
    let payload = serde_json::to_vec_pretty(payload)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(&payload)?;
    set_file_permissions(path)?;
    Ok(())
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
    use super::*;

    #[test]
    fn allure_resolves_template_keys_like_vanessa() {
        let mut params = serde_json::json!({
            "каталогвыгрузкиallureбазовый": "old",
            "ОтчетAllure": {"КаталогВыгрузкиAllure":"old","custom":true},
            "отчетALLURE": {"ГРУППИРОВКАtestsuites":"Каталог1","каталогoutputallure":"old"}
        });
        apply_allure_dir_overlay(params.as_object_mut().unwrap(), Path::new("allure"));
        assert!(params.get("каталогвыгрузкиallureбазовый").is_none());
        assert!(params.get("отчетALLURE").is_none());
        assert!(params.get("ГруппировкаTestSuites").is_none());
        let nested = &params["ОтчетAllure"];
        assert!(nested.get("ГруппировкаTestSuites").is_none());
        assert_eq!(nested["ГРУППИРОВКАtestsuites"], "Каталог1");
        assert_eq!(nested["custom"], true);
        assert!(nested.get("каталогoutputallure").is_none());
        assert_eq!(nested["КаталогВыгрузкиAllure"], "allure");
    }

    #[test]
    fn allure_preserves_explicit_grouping_in_either_template_section() {
        let key = "ГруппировкаTestSuites";
        for mut params in [
            serde_json::json!({"ГруппировкаTestSuites":"Каталог1"}),
            serde_json::json!({"ОтчетAllure":{"ГруппировкаTestSuites":""}}),
        ] {
            let original = params.clone();
            apply_allure_dir_overlay(params.as_object_mut().unwrap(), Path::new("allure"));
            assert_eq!(params[key], original[key]);
            assert_eq!(params["ОтчетAllure"][key], original["ОтчетAllure"][key]);
        }
    }

    #[test]
    fn junit_dir_overlay_replaces_a_non_object_nested_report_section() {
        let mut object = Map::new();
        object.insert(
            "ОтчетJUnit".to_owned(),
            Value::String("build/out".to_owned()),
        );
        object.insert(
            "КаталогВыгрузкиJUnit".to_owned(),
            Value::String("build/out/junit".to_owned()),
        );

        apply_junit_dir_overlay(&mut object, Path::new("/runs/1/junit"));

        assert_eq!(object["КаталогВыгрузкиJUnit"], "/runs/1/junit");
        assert_eq!(
            object["ОтчетJUnit"],
            serde_json::json!({ "КаталогВыгрузкиJUnit": "/runs/1/junit" })
        );
    }
}
