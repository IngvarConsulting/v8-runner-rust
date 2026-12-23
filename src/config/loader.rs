use std::path::{Path, PathBuf};
use thiserror::Error;

use crate::config::model::{
    is_infobase_name, AppConfig, EdtCliConfig, InfobaseConfig, InfobaseSelector,
    DEFAULT_INFOBASE_NAME, INFOBASE_NAME_PATTERN,
};
use crate::config::schema::{
    validate_local_overlay_schema_boundary, validate_main_config_schema_boundary,
};
use crate::config::validate::{
    validate, validate_infobase_export, validate_launch, validate_planned, validate_prepared_test,
    validate_read_only, validate_tools_download_bootstrap, validate_vanessa_download,
    validate_without_infobase, ConfigValidationError,
};
use crate::support::path::{normalize_windows_verbatim_path, resolve_from};

pub const DEFAULT_CONFIG_FILE_NAME: &str = "v8project.yaml";
pub const LOCAL_CONFIG_FILE_NAME: &str = "v8project.local.yaml";

#[derive(Debug, Error)]
pub enum ConfigLoadError {
    #[error("config file not found: {0}")]
    NotFound(String),

    #[error("failed to read config file: {0}")]
    ReadError(#[from] std::io::Error),

    #[error("failed to parse YAML config: {0}")]
    ParseError(#[from] serde_yaml::Error),

    #[error("config validation failed: {0}")]
    ValidationError(#[from] ConfigValidationError),

    #[error("{0} is a local overlay and cannot be used as --config")]
    LocalOverlayAsPrimaryConfig(String),

    #[error("local config overlay cannot override project identity key '{0}'")]
    LocalOverlayForbiddenKey(&'static str),

    #[error("local config overlay does not support top-level key '{0}'")]
    LocalOverlayUnsupportedKey(String),

    #[error("local config overlay contains unsupported key or value: {0}")]
    LocalOverlayUnsupportedShape(String),

    #[error("config contains unsupported key or value: {0}")]
    UnsupportedShape(String),

    /// Стенд выбранной базы в общем `localPath` принадлежит другому проекту: рабочая команда
    /// его не берёт и отказывает `workspace_busy`, а не советует поднять стенд.
    #[error("{0}")]
    StandOfAnotherProject(crate::platform::service_record::StandOfAnotherProject),
}

impl ConfigLoadError {
    /// Шаг, которым вызывающий выходит из отказа, когда он есть.
    pub fn next(&self) -> Option<crate::domain::next_step::NextStep> {
        match self {
            Self::ValidationError(error) => error.next(),
            _ => None,
        }
    }
}

/// A loaded configuration and what the loader wants the user to hear about it.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: AppConfig,
    /// Keys the loader still accepts for one release cycle under their old name. The
    /// caller shows them: in text as a warning of its own node, in JSON in the
    /// envelope's `warnings`.
    pub warnings: Vec<String>,
}

pub fn load_config(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::Full,
    )
}

/// Load and fully validate a project without creating workPath for a preview.
pub fn load_config_for_preview(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::Preview,
    )
}

pub(crate) fn load_config_for_snapshot_pull(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
    platform_from_sources: bool,
    merge_baseline: bool,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::SnapshotPull {
            platform_from_sources,
            merge_baseline,
        },
    )
}

pub fn load_config_for_tools_download(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::ToolsDownload,
    )
}

pub fn load_config_for_vanessa_download(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::VanessaDownload,
    )
}

pub fn load_config_for_prepared_test(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::PreparedTest,
    )
}

pub fn load_config_for_infobase_export(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
    operation: crate::domain::capability::Operation,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::InfobaseExport(operation),
    )
}

/// Команда над исходниками, которой база проекта не нужна (`make`, `convert`): база не
/// выбирается и не проверяется — пакет собирается и разбирается во временной базе раннера.
/// Из `providers.*` читается только ключ `operation`. Превью рабочего каталога не создаёт.
pub fn load_config_without_infobase(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    operation: crate::domain::capability::Operation,
    preview: bool,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        &InfobaseSelector::Default,
        ConfigValidationMode::WithoutInfobase { operation, preview },
    )
}

/// Загрузка для команд `dbms`: нужна только объявленная база.
pub fn load_config_for_managed_dbms(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::ManagedDbms,
    )
}

/// Загрузка для команд `cluster`: нужна только объявленная база.
pub fn load_config_for_managed_cluster(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::ManagedCluster,
    )
}

/// Загрузка для команд `web` без проверки наборов исходников.
pub fn load_config_for_managed_web(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::ManagedWeb,
    )
}

/// Публикация проверяет базу и настройки веб-сервера без проверки исходников.
pub fn load_config_for_publish(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::Publish,
    )
}

/// Загрузка для команд `standalone`: нужна только объявленная база.
pub fn load_config_for_managed_standalone(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::ManagedStandalone,
    )
}

/// Загрузка для `infobase create`: база сервера, которого поднимает раннер, создаётся как файловая.
pub fn load_config_for_infobase_create(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
    preview: bool,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::InfobaseCreate { preview },
    )
}

/// Проверяет проект перед опросом. Допуск каждой цели выполняется отдельно.
pub(crate) fn load_config_for_status(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::Status,
    )
}

/// Восстанавливаем исходную секцию до рабочей проекции. Опрос требует
/// действующего адреса службы.
pub(crate) fn prepare_status_target(
    config: &mut AppConfig,
    name: Option<&str>,
) -> Result<(), ConfigLoadError> {
    if let Some(name) = name {
        config.infobase_name = Some(name.to_owned());
        config.infobase = config.infobases[name].clone();
        project_managed_standalone(config, &ConfigValidationMode::Full)?;
        project_managed_cluster(config, &ConfigValidationMode::Full)?;
    }
    validate_read_only(config)?;
    Ok(())
}

/// Загрузка для команд осмотра: работают и без поднятого сервера.
pub fn load_config_for_inspection(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
    preview: bool,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::Inspecting { preview },
    )
}

pub fn load_config_for_launch(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::Launch,
    )
}

pub fn load_config_for_infobase_runtime(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        selector,
        ConfigValidationMode::InfobaseRuntime,
    )
}

/// Ending a prepared lease needs workspace paths, even when the infobase was removed.
pub fn load_config_for_debug_lease_stop(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
) -> Result<LoadedConfig, ConfigLoadError> {
    load_config_with_mode(
        config_path,
        workdir_override,
        &InfobaseSelector::Default,
        ConfigValidationMode::DebugLeaseStop,
    )
}

/// Два документа проекта одним значением: подряд идущие `&str` переставляются молча, а
/// перестановка меняет и проверки границы, и итоговые настройки.
pub struct ProjectText<'a> {
    /// Содержимое `v8project.yaml`.
    pub project: &'a str,
    /// Содержимое `v8project.local.yaml`.
    pub local_overlay: &'a str,
}

/// Настройки проекта, которого ещё нет на диске: разбирается тот самый текст, который
/// боевой прогон записал бы.
///
/// Второго описания проекта у превью нет — владелец один, и это тот, кто пишет файл.
/// `config_path` называет место будущего проектного файла: от него считаются относительные
/// пути и на него ссылаются сообщения об ошибке.
pub fn load_planned_config(
    config_path: &Path,
    text: ProjectText<'_>,
    selector: &InfobaseSelector,
) -> Result<LoadedConfig, ConfigLoadError> {
    build_config(
        config_path,
        serde_yaml::from_str(text.project)?,
        || Ok(Some(serde_yaml::from_str(text.local_overlay)?)),
        None,
        selector,
        ConfigValidationMode::Planned,
    )
}

enum ConfigValidationMode {
    Status,
    ManagedDbms,
    ManagedStandalone,
    ManagedCluster,
    ManagedWeb,
    Publish,
    InfobaseCreate {
        preview: bool,
    },
    Inspecting {
        preview: bool,
    },
    Full,
    Preview,
    SnapshotPull {
        platform_from_sources: bool,
        merge_baseline: bool,
    },
    Planned,
    InfobaseExport(crate::domain::capability::Operation),
    PreparedTest,
    ToolsDownload,
    VanessaDownload,
    Launch,
    InfobaseRuntime,
    DebugLeaseStop,
    /// `make` и `convert`: базу проекта не выбирают (`select_no_infobase`).
    WithoutInfobase {
        operation: crate::domain::capability::Operation,
        preview: bool,
    },
}

fn load_config_with_mode(
    config_path: Option<&str>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
    validation_mode: ConfigValidationMode,
) -> Result<LoadedConfig, ConfigLoadError> {
    let path = resolve_config_path(config_path)?;
    reject_local_overlay_as_primary_config(&path)?;
    let path = normalize_windows_verbatim_path(&std::fs::canonicalize(&path)?);
    let root = read_yaml_file(&path)?;
    let local_path = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(LOCAL_CONFIG_FILE_NAME);
    build_config(
        &path,
        root,
        || match read_yaml_file(&local_path) {
            Ok(overlay) => Ok(Some(overlay)),
            Err(ConfigLoadError::ReadError(error))
                if error.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(None)
            }
            Err(ConfigLoadError::ReadError(error)) => Err(ConfigLoadError::ReadError(
                std::io::Error::new(error.kind(), format!("{}: {error}", local_path.display())),
            )),
            Err(error) => Err(error),
        },
        workdir_override,
        selector,
        validation_mode,
    )
}

/// Сборка настроек: откуда взялись документы, знает вызывающий, а здесь только разбор,
/// слияние и проверки. Разрез проходит ровно там, где кончается файловая система: у превью
/// `clone` файлов ещё нет, а всё остальное у него то же самое.
///
/// Местный слой запрашивается отложенно и ровно там, где его читали прежде: проверки
/// проектного файла идут раньше, и отказ по нему не должен уступать очередь отказу по
/// слою.
fn build_config(
    path: &Path,
    mut root: serde_yaml::Value,
    overlay: impl FnOnce() -> Result<Option<serde_yaml::Value>, ConfigLoadError>,
    workdir_override: Option<&str>,
    selector: &InfobaseSelector,
    validation_mode: ConfigValidationMode,
) -> Result<LoadedConfig, ConfigLoadError> {
    let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
    reject_legacy_config_keys(&root)?;
    reject_local_keys_in_project_file(&root)?;
    let mut warnings = Vec::new();
    reject_mixed_provider_keys(&root, ConfigFile::Project(path))?;
    // `make` и `convert` базу проекта не выбирают: о синониме её секции им говорить нечего.
    let reads_the_base = !matches!(
        validation_mode,
        ConfigValidationMode::WithoutInfobase { .. } | ConfigValidationMode::DebugLeaseStop
    );
    warnings.extend(fold_push_synonym(&mut root, ConfigFile::Project(path))?);
    warnings.extend(
        fold_infobase_synonym(&mut root, ConfigFile::Project(path))?.filter(|_| reads_the_base),
    );

    // Переопределение провайдера попадает в квитанцию вместе с именем файла, который
    // его поставил: отличать проектный выбор от машинно-локального эксперимента нужно
    // именно там, где читают квитанцию.
    let mut provider_origins = provider_override_keys(&root, DEFAULT_CONFIG_FILE_NAME);

    if let Some(mut overlay) = overlay()? {
        reject_legacy_config_keys(&overlay)?;
        reject_local_overlay_keys(&overlay)?;
        validate_local_overlay_schema_boundary(overlay.clone())
            .map_err(|error| ConfigLoadError::LocalOverlayUnsupportedShape(error.to_string()))?;
        reject_mixed_provider_keys(&overlay, ConfigFile::Local)?;
        warnings.extend(fold_push_synonym(&mut overlay, ConfigFile::Local)?);
        warnings.extend(
            fold_infobase_synonym(&mut overlay, ConfigFile::Local)?.filter(|_| reads_the_base),
        );
        provider_origins.extend(provider_override_keys(&overlay, LOCAL_CONFIG_FILE_NAME));
        merge_yaml_values(&mut root, overlay);
    }

    reject_legacy_config_keys(&root)?;
    // Форма слитого документа: `workPath` из местного слоя дополняет проектный файл, а
    // карту `infobases` главная граница читает, не публикуя, — в проектном файле её
    // отвергли выше, до границы.
    validate_unlock_codes(&root, None)?;
    validate_main_config_schema_boundary(root.clone())
        .map_err(|error| ConfigLoadError::UnsupportedShape(error.to_string()))?;
    let has_selected_infobase = if matches!(
        validation_mode,
        ConfigValidationMode::WithoutInfobase { .. } | ConfigValidationMode::DebugLeaseStop
    ) {
        select_no_infobase(&mut root)?;
        false
    } else {
        let all = matches!(validation_mode, ConfigValidationMode::Status)
            && matches!(selector, InfobaseSelector::Default);
        match select_infobase(&mut root, selector, all) {
            Ok(()) => !all,
            Err(ConfigValidationError::OriginNotDeclared { .. })
                if matches!(validation_mode, ConfigValidationMode::VanessaDownload) =>
            {
                select_no_infobase(&mut root)?;
                false
            }
            Err(error) => return Err(error.into()),
        }
    };
    default_base_path_to_config_dir(&mut root, config_dir)?;

    let mut config: AppConfig = serde_yaml::from_value(root)?;
    if let ConfigValidationMode::SnapshotPull {
        platform_from_sources,
        merge_baseline,
    } = validation_mode
    {
        crate::config::validate::admit_snapshot_pull(&config, merge_baseline)?;
        if platform_from_sources {
            config
                .tools
                .platform
                .version
                .get_or_insert(crate::platform::locator::PlatformVersionSetting::Sources);
        }
    }
    config.provider_origins = provider_origins
        .into_iter()
        .filter_map(|(key, file)| {
            crate::domain::capability::Operation::parse(&key).map(|operation| (operation, file))
        })
        .collect();
    if let Some(name) = path.file_name() {
        config.project_file = name.to_owned();
    }
    normalize_config_paths(&mut config, config_dir);

    if let Some(wd) = workdir_override {
        config.work_path = resolve_from(config_dir, Path::new(wd));
    }
    // Check traversals before any writer can pass the path to Win32, which
    // folds `..`. Keep the configured spelling for target-side overlap checks.
    #[cfg(windows)]
    if config
        .work_path
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        crate::support::path::nearest_existing_canonical_path(&config.work_path).map_err(
            |error| {
                ConfigValidationError::WorkPathInvalid(format!(
                    "cannot resolve '{}': {error}",
                    config.work_path.display()
                ))
            },
        )?;
    }
    crate::config::validate::validate_local_path(&config, config_dir)?;
    // Память управляемой базы привязана к её имени.
    for (name, infobase) in &mut config.infobases {
        if infobase.declares_a_managed_server() {
            infobase.managed_memory = Some(format!("managed:{name}"));
        }
    }
    if !matches!(
        validation_mode,
        ConfigValidationMode::VanessaDownload | ConfigValidationMode::Status
    ) {
        project_managed_standalone(&mut config, &validation_mode)?;
        project_managed_cluster(&mut config, &validation_mode)?;
    }

    match validation_mode {
        ConfigValidationMode::Status => {
            if let Some(name) = config.infobase_name.as_deref() {
                config.infobase.managed_memory = config.infobases[name].managed_memory.clone();
            }
            crate::config::validate::validate_status(&config)?;
        }
        ConfigValidationMode::Full => validate(&config)?,
        ConfigValidationMode::Preview | ConfigValidationMode::SnapshotPull { .. } => {
            validate_read_only(&config)?
        }
        ConfigValidationMode::Planned => validate_planned(&config)?,
        ConfigValidationMode::InfobaseExport(operation) => {
            validate_infobase_export(&config, operation)?
        }
        ConfigValidationMode::PreparedTest => validate_prepared_test(&config)?,
        ConfigValidationMode::ToolsDownload => validate_tools_download_bootstrap(&config)?,
        ConfigValidationMode::VanessaDownload => {
            validate_vanessa_download(&config, has_selected_infobase.then_some(&config.infobase))?
        }
        ConfigValidationMode::Launch => validate_launch(&config)?,
        ConfigValidationMode::DebugLeaseStop => {}
        ConfigValidationMode::InfobaseRuntime => {
            crate::config::validate::validate_infobase_runtime(&config)?
        }
        ConfigValidationMode::ManagedDbms => {
            crate::config::validate::validate_managed_dbms(&config)?
        }
        ConfigValidationMode::ManagedStandalone => {
            crate::config::validate::validate_managed_standalone(&config)?
        }
        ConfigValidationMode::ManagedCluster => {
            crate::config::validate::validate_managed_cluster(&config)?
        }
        ConfigValidationMode::ManagedWeb => crate::config::validate::validate_managed_web(&config)?,
        ConfigValidationMode::Publish => crate::config::validate::validate_publish(&config)?,
        ConfigValidationMode::InfobaseCreate { preview: false }
        | ConfigValidationMode::Inspecting { preview: false } => validate(&config)?,
        ConfigValidationMode::InfobaseCreate { preview: true }
        | ConfigValidationMode::Inspecting { preview: true } => validate_read_only(&config)?,
        ConfigValidationMode::WithoutInfobase { operation, preview } => {
            validate_without_infobase(&config, operation, preview)?
        }
    }
    Ok(LoadedConfig { config, warnings })
}

fn yaml_key(key: &str) -> serde_yaml::Value {
    serde_yaml::Value::String(key.to_owned())
}

fn root_mapping_mut(
    root: &mut serde_yaml::Value,
) -> Result<&mut serde_yaml::Mapping, ConfigValidationError> {
    root.as_mapping_mut().ok_or_else(|| {
        ConfigValidationError::InvalidYamlRoot(
            "expected a YAML mapping at the document root".to_owned(),
        )
    })
}

/// Ключи местного слоя в проектном файле. Карта баз живёт только в местном слое: к какой
/// базе подключён каталог, знает эта машина, а не проект. Отказ называет слой до границы
/// схемы, где ключ был бы просто неизвестным.
fn reject_local_keys_in_project_file(
    root: &serde_yaml::Value,
) -> Result<(), ConfigValidationError> {
    let Some(mapping) = root.as_mapping() else {
        return Err(ConfigValidationError::InvalidYamlRoot(
            "expected a YAML mapping at the document root".to_owned(),
        ));
    };
    if mapping_contains_key(mapping, "infobases") {
        return Err(ConfigValidationError::InfobasesBelongToTheLocalLayer);
    }
    if mapping_contains_key(mapping, "working-copy") {
        return Err(ConfigValidationError::WorkingCopyBelongsToTheLocalLayer);
    }
    if mapping
        .get(yaml_key("infobase"))
        .and_then(serde_yaml::Value::as_mapping)
        .is_some_and(|infobase| mapping_contains_key(infobase, "debug"))
    {
        return Err(ConfigValidationError::InfobaseDebugBelongsToTheLocalLayer);
    }
    Ok(())
}

/// Который из двух файлов свёртывается: от этого зависят имя в отказе и текст
/// предупреждения.
enum ConfigFile<'a> {
    Project(&'a Path),
    Local,
}

impl ConfigFile<'_> {
    fn name(&self) -> String {
        match self {
            Self::Project(path) => path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(DEFAULT_CONFIG_FILE_NAME)
                .to_owned(),
            Self::Local => LOCAL_CONFIG_FILE_NAME.to_owned(),
        }
    }
}

/// Прежнее имя секции `push:`, которое загрузчик сворачивает: `(прежнее, нынешнее)`.
const PUSH_SECTION_SYNONYM: (&str, &str) = ("build", "push");
/// Прежнее имя карты баз, которое загрузчик сворачивает: `(прежнее, нынешнее)`.
pub(crate) const INFOBASE_SECTION_SYNONYM: (&str, &str) = ("infobase", "infobases");
/// Корневые синонимы, которые сворачивает загрузчик, а не `serde`: модель их не видит,
/// поэтому схема сверяется с этим списком
/// (`INV.CONFIG.A-KEY-SYNONYM-IS-MARKED-DEPRECATED-IN-THE-SCHEMA`).
#[cfg(test)]
pub(crate) const ROOT_SECTION_SYNONYMS: [(&str, &str); 2] =
    [PUSH_SECTION_SYNONYM, INFOBASE_SECTION_SYNONYM];

/// Секция `infobases.origin`, какой её соберёт загрузчик из двух слоёв, и предупреждение о
/// синониме `infobase:` проектного файла.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LayeredOrigin {
    /// Слитая секция; `None`, если `origin` не объявлен ни в одном слое.
    pub section: Option<serde_yaml::Mapping>,
    pub project_synonym_warning: Option<String>,
    /// Имена полей, кроме адреса, которые задаёт секция `infobase:` проектного файла:
    /// загрузчик подмешивает их в `origin`, какой бы адрес ни объявил местный слой.
    pub project_fields_besides_address: Vec<String>,
}

/// `origin` двух слоёв тем же путём, что в [`build_config`]: карта `infobases` в проектном
/// файле — отказ, прежний ключ `infobase:` свёрнут в каждом файле отдельно, местный слой
/// наложен на проектный по полям. Схема и пути не проверяются: читателю — `init` — нужна
/// только секция, а проектный файл он не трогает.
pub(crate) fn layered_origin(
    project_path: &Path,
    project: &serde_yaml::Value,
    local: &serde_yaml::Value,
) -> Result<LayeredOrigin, ConfigValidationError> {
    reject_local_keys_in_project_file(project)?;
    let mut merged = project.clone();
    let project_synonym_warning =
        fold_infobase_synonym(&mut merged, ConfigFile::Project(project_path))?;
    let project_fields_besides_address = origin_section(&merged)
        .map(|section| {
            section
                .keys()
                .filter_map(serde_yaml::Value::as_str)
                .filter(|field| *field != "connection")
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut local = local.clone();
    fold_infobase_synonym(&mut local, ConfigFile::Local)?;
    merge_yaml_values(&mut merged, local);
    Ok(LayeredOrigin {
        section: origin_section(&merged).cloned(),
        project_synonym_warning,
        project_fields_besides_address,
    })
}

fn origin_section(document: &serde_yaml::Value) -> Option<&serde_yaml::Mapping> {
    document
        .get("infobases")
        .and_then(|infobases| infobases.get(DEFAULT_INFOBASE_NAME))
        .and_then(serde_yaml::Value::as_mapping)
}

fn reject_legacy_unlock_code(root: &serde_yaml::Value) -> Result<(), ConfigValidationError> {
    if root
        .get("infobase")
        .and_then(|ib| ib.get("unlock-code"))
        .is_some()
    {
        return Err(ConfigValidationError::UnlockCodeOutsideNamedInfobase);
    }
    Ok(())
}

/// Check the merged declarations. A project synonym can supply the connection while
/// the local map supplies the code. During init an address may still be about to be added.
pub(crate) fn validate_unlock_codes(
    root: &serde_yaml::Value,
    new_origin_connection: Option<&str>,
) -> Result<(), ConfigValidationError> {
    reject_legacy_unlock_code(root)?;
    let Some(bases) = root
        .get("infobases")
        .and_then(serde_yaml::Value::as_mapping)
    else {
        return Ok(());
    };
    for (name, base) in bases {
        let Some(code) = base.get("unlock-code") else {
            continue;
        };
        if code.as_str().is_none_or(|value| value.trim().is_empty()) {
            return Err(ConfigValidationError::InvalidUnlockCode);
        }
        let connection = base
            .get("connection")
            .and_then(serde_yaml::Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                new_origin_connection.filter(|_| name.as_str() == Some(DEFAULT_INFOBASE_NAME))
            });
        if connection.is_some_and(|value| {
            crate::platform::connection::V8Connection::from_connection_string(value)
                .has_raw_unlock_code()
        }) {
            return Err(ConfigValidationError::DuplicateUnlockCode);
        }
    }
    Ok(())
}

/// Прежний ключ `infobase:` один цикл выпуска читается как `infobases.origin` — в
/// каждом файле отдельно, чтобы проектный файл с прежним ключом и местный слой с
/// новым сливались по полям, как сливались до переименования. Оба ключа в одном
/// файле — отказ: синоним не даёт объявить одну базу дважды.
///
/// Возвращает предупреждение, которое вызывающий покажет пользователю.
fn fold_infobase_synonym(
    root: &mut serde_yaml::Value,
    file: ConfigFile<'_>,
) -> Result<Option<String>, ConfigValidationError> {
    reject_legacy_unlock_code(root)?;
    let (old, new) = INFOBASE_SECTION_SYNONYM;
    let mapping = root_mapping_mut(root)?;
    let has_old = mapping.contains_key(yaml_key(old));
    let has_new = mapping.contains_key(yaml_key(new));
    if has_old && has_new {
        return Err(ConfigValidationError::InfobaseKeysMixed { file: file.name() });
    }
    let Some(section) = mapping.remove(yaml_key(old)) else {
        return Ok(None);
    };
    let mut origin = serde_yaml::Mapping::new();
    origin.insert(yaml_key(DEFAULT_INFOBASE_NAME), section);
    mapping.insert(yaml_key(new), serde_yaml::Value::Mapping(origin));
    let name = file.name();
    let warning = match file {
        ConfigFile::Local => format!(
            "`infobase:` in {name} is a one-cycle synonym for `infobases.{DEFAULT_INFOBASE_NAME}`; rename the key"
        ),
        ConfigFile::Project(_) => format!(
            "`infobase:` in {name} is a one-cycle synonym for `infobases.{DEFAULT_INFOBASE_NAME}`; the section moves to {LOCAL_CONFIG_FILE_NAME}: which infobase a checkout is attached to is known to this machine, not to the project"
        ),
    };
    Ok(Some(warning))
}

/// Ключ `providers.*` назван именем команды, прежнее имя принимается один цикл выпуска.
/// Оба написания одного ключа в одном файле — отказ: `serde` собирает карту вставками и
/// второе написание молча перебило бы первое, а слияние слоёв перебило бы проектный выбор
/// местным. Проверяется до разбора, пока оба ключа ещё различимы.
fn reject_mixed_provider_keys(
    root: &serde_yaml::Value,
    file: ConfigFile<'_>,
) -> Result<(), ConfigValidationError> {
    let Some(providers) = root
        .as_mapping()
        .and_then(|mapping| mapping.get(yaml_key("providers")))
        .and_then(serde_yaml::Value::as_mapping)
    else {
        return Ok(());
    };
    for operation in crate::domain::capability::Operation::ALL {
        let Some(previous) = operation.previous_key() else {
            continue;
        };
        if providers.contains_key(yaml_key(previous))
            && providers.contains_key(yaml_key(operation.as_str()))
        {
            return Err(ConfigValidationError::ProviderKeysMixed {
                file: file.name(),
                canonical: operation.as_str(),
                previous,
            });
        }
    }
    Ok(())
}

/// Секция настроек отправки названа именем команды. Прежнее имя принимается один цикл
/// выпуска и сворачивается здесь: в карте `serde` оба ключа схлопнулись бы молча, а
/// молчание тут — потерянная настройка.
fn fold_push_synonym(
    root: &mut serde_yaml::Value,
    file: ConfigFile<'_>,
) -> Result<Option<String>, ConfigValidationError> {
    let (old, new) = PUSH_SECTION_SYNONYM;
    let mapping = root_mapping_mut(root)?;
    let has_old = mapping.contains_key(yaml_key(old));
    let has_new = mapping.contains_key(yaml_key(new));
    if has_old && has_new {
        return Err(ConfigValidationError::PushSectionKeysMixed { file: file.name() });
    }
    let Some(section) = mapping.remove(yaml_key(old)) else {
        return Ok(None);
    };
    mapping.insert(yaml_key(new), section);
    let name = file.name();
    Ok(Some(format!(
        "`build:` in {name} is a one-cycle synonym for `push:`; rename the key"
    )))
}

/// Выбирает базу запуска и кладёт её в документ как `infobase` и `infobaseName`.
fn select_infobase(
    root: &mut serde_yaml::Value,
    selector: &InfobaseSelector,
    all: bool,
) -> Result<(), ConfigValidationError> {
    let mapping = root_mapping_mut(root)?;
    // Карта читается на месте: копируется только выбранная секция, не все секции с
    // их паролями.
    let (name, section) = {
        let declared = mapping
            .get(yaml_key("infobases"))
            .and_then(serde_yaml::Value::as_mapping);
        let mut names = Vec::new();
        for key in declared
            .map(serde_yaml::Mapping::keys)
            .into_iter()
            .flatten()
        {
            let name = key.as_str().unwrap_or_default();
            if !is_infobase_name(name) {
                return Err(ConfigValidationError::InfobaseNameInvalid {
                    name: name.to_owned(),
                    pattern: INFOBASE_NAME_PATTERN,
                });
            }
            names.push(name.to_owned());
        }
        if all && !names.is_empty() {
            return select_no_infobase(root);
        }
        let declared_list = if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        };
        let lookup = |name: &str| declared.and_then(|declared| declared.get(yaml_key(name)));
        match selector {
            InfobaseSelector::Default => match lookup(DEFAULT_INFOBASE_NAME) {
                Some(section) => (Some(DEFAULT_INFOBASE_NAME.to_owned()), section.clone()),
                None => {
                    return Err(ConfigValidationError::OriginNotDeclared {
                        declared: declared_list,
                    })
                }
            },
            InfobaseSelector::Name(name) => match lookup(name) {
                Some(section) => (Some(name.clone()), section.clone()),
                None => {
                    return Err(ConfigValidationError::InfobaseNotDeclared {
                        name: name.clone(),
                        declared: declared_list,
                    })
                }
            },
            InfobaseSelector::Connection(connection) => {
                // Что строка не несёт, решает `secrets.rs` — тот же перечень, по которому
                // вывод маскирует: второй список здесь разошёлся бы с маскированием, и
                // строка с ключом, которого он не знает, прошла бы в базу (#380).
                if let Some(found) = crate::platform::secrets::connection_masked_key(connection) {
                    return Err(ConfigValidationError::AdHocConnectionCarriesCredentials {
                        found: found.to_string(),
                    });
                }
                let mut section = serde_yaml::Mapping::new();
                section.insert(
                    yaml_key("connection"),
                    serde_yaml::Value::String(connection.clone()),
                );
                (None, serde_yaml::Value::Mapping(section))
            }
        }
    };
    mapping.insert(yaml_key("infobase"), section);
    mapping.insert(
        yaml_key("infobaseName"),
        name.map_or(serde_yaml::Value::Null, serde_yaml::Value::String),
    );
    Ok(())
}

/// Оставляет в `AppConfig` пустую секцию без адреса и имени для сценариев, которые
/// обходятся без выбранной базы проекта, например `make` или загрузки Vanessa без `origin`.
fn select_no_infobase(root: &mut serde_yaml::Value) -> Result<(), ConfigValidationError> {
    let mapping = root_mapping_mut(root)?;
    mapping.insert(
        yaml_key("infobase"),
        serde_yaml::Value::Mapping(serde_yaml::Mapping::new()),
    );
    mapping.insert(yaml_key("infobaseName"), serde_yaml::Value::Null);
    Ok(())
}

/// Базы, которые объявляет проект в каталоге `project_dir`: карта `infobases` его местного
/// слоя и прежний ключ `infobase:` в обоих файлах, с путями от этого каталога. Проектный
/// файл называет `project_file` — имя файла, которым загружен конфиг команды (`--config` /
/// `V8TR_CONFIG`, по умолчанию `v8project.yaml`); имя с каталогом — ошибка.
///
/// Проверяем объявление ИБ в исходном проекте проекции. Местный слой проходит ту же границу,
/// что у загрузки проекта, а от проектного файла берётся только прежний ключ: остальное
/// проекта к объявлению баз не относится. Нет ни одного из файлов — пустая карта; файл,
/// который не прочитать или не разобрать, — ошибка. Подтвердить отсутствие объявления
/// можно только у неизменившейся пары файлов с прямым маршрутом к каталогу проекта.
pub fn load_declared_infobases(
    project_dir: &Path,
    project_file: &std::ffi::OsStr,
) -> Result<std::collections::BTreeMap<String, InfobaseConfig>, ConfigLoadError> {
    // Местный слой читается отдельно: проектным файлом он не бывает.
    if project_file == std::ffi::OsStr::new(LOCAL_CONFIG_FILE_NAME) {
        return Err(ConfigLoadError::ReadError(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the project file of the working-copy check names the local layer",
        )));
    }
    let project_dir = std::path::absolute(project_dir)?;
    let route = CapturedConfigRoute::capture(&project_dir)?;
    let mut declared = serde_yaml::Value::Mapping(serde_yaml::Mapping::new());
    let project_path = project_dir.join(project_file);
    let mut project_file = CapturedYamlFile::capture(&route, project_file)?;
    #[cfg(test)]
    run_declared_read_hook(DeclaredReadPoint::ProjectCaptured);
    let mut local_file = CapturedYamlFile::capture(&route, LOCAL_CONFIG_FILE_NAME.as_ref())?;
    #[cfg(test)]
    run_declared_read_hook(DeclaredReadPoint::LocalCaptured);
    if let Some(mut project) = project_file.parse()? {
        // Карта infobases в проектном файле недопустима и при проверке исходной копии.
        reject_local_keys_in_project_file(&project)?;
        fold_infobase_synonym(&mut project, ConfigFile::Project(&project_path))?;
        if let Some(infobases) = root_mapping_mut(&mut project)?.remove(yaml_key("infobases")) {
            root_mapping_mut(&mut declared)?.insert(yaml_key("infobases"), infobases);
        }
    }
    if let Some(mut overlay) = local_file.parse()? {
        reject_local_overlay_keys(&overlay)?;
        validate_local_overlay_schema_boundary(overlay.clone())
            .map_err(|error| ConfigLoadError::LocalOverlayUnsupportedShape(error.to_string()))?;
        fold_infobase_synonym(&mut overlay, ConfigFile::Local)?;
        if let Some(infobases) = root_mapping_mut(&mut overlay)?.remove(yaml_key("infobases")) {
            let mut layer = serde_yaml::Mapping::new();
            layer.insert(yaml_key("infobases"), infobases);
            merge_yaml_values(&mut declared, serde_yaml::Value::Mapping(layer));
        }
    }
    validate_unlock_codes(&declared, None)?;
    let mut infobases: std::collections::BTreeMap<String, InfobaseConfig> =
        match root_mapping_mut(&mut declared)?.remove(yaml_key("infobases")) {
            Some(value) if !value.is_null() => serde_yaml::from_value(value)?,
            _ => std::collections::BTreeMap::new(),
        };
    for infobase in infobases.values_mut() {
        normalize_infobase_paths(infobase, &project_dir);
    }
    #[cfg(test)]
    run_declared_read_hook(DeclaredReadPoint::BeforeRecheck);
    project_file.recheck()?;
    #[cfg(test)]
    run_declared_read_hook(DeclaredReadPoint::AfterProjectRecheck);
    local_file.recheck()?;
    // Keep the shared notification check last, including for writes to the
    // project file after its individual recheck.
    route.recheck()?;
    Ok(infobases)
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) enum DeclaredReadPoint {
    ProjectCaptured,
    LocalCaptured,
    BeforeRecheck,
    AfterProjectRecheck,
}

#[cfg(test)]
type DeclaredReadHook = Box<dyn FnMut(DeclaredReadPoint)>;

#[cfg(test)]
thread_local! {
    static DECLARED_READ_HOOK: std::cell::RefCell<Option<DeclaredReadHook>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
pub(crate) fn with_declared_read_hook<R>(
    hook: impl FnMut(DeclaredReadPoint) + 'static,
    read: impl FnOnce() -> R,
) -> R {
    struct Restore(Option<DeclaredReadHook>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DECLARED_READ_HOOK.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(DECLARED_READ_HOOK.with(|slot| slot.replace(Some(Box::new(hook)))));
    read()
}

#[cfg(test)]
fn run_declared_read_hook(point: DeclaredReadPoint) {
    DECLARED_READ_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(point);
        }
    });
}

struct CapturedYamlFile<'a> {
    route: &'a CapturedConfigRoute,
    name: &'a std::ffi::OsStr,
    content: Option<CapturedYamlContent>,
}

struct CapturedYamlContent {
    file: std::fs::File,
    text: String,
    stamp: ConfigObjectStamp,
}

#[derive(PartialEq, Eq)]
struct ConfigObjectStamp {
    identity: crate::support::path::FilesystemObjectIdentity,
    changed: crate::support::path::FileChangeTime,
}

impl ConfigObjectStamp {
    fn read(file: &std::fs::File) -> std::io::Result<Self> {
        Ok(Self {
            identity: crate::support::path::open_file_identity(file)?,
            changed: crate::support::path::open_file_change_time(file)?,
        })
    }
}

struct CapturedConfigDirectory {
    path: PathBuf,
    file: std::fs::File,
    stamp: ConfigObjectStamp,
}

/// Ownership reads one pair through its held project directory. Route identity
/// and self-move witnesses reject an ancestor replaced and restored during the
/// read; its namespace witness also protects captured missing files. On Linux
/// the same queue records modifications to the held YAML inodes.
struct CapturedConfigRoute {
    // Field order keeps the route bound until its notification handle is closed.
    #[cfg(windows)]
    changes: ConfigDirectoryChanges,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    route_changes: ConfigRouteChanges,
    directories: Vec<CapturedConfigDirectory>,
}

impl CapturedConfigRoute {
    fn capture(project: &Path) -> Result<Self, ConfigLoadError> {
        if project
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(changed_declared_config());
        }
        let mut route = Vec::new();
        for path in project.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let file = open_config_entry(path, true)?;
            let stamp = ConfigObjectStamp::read(&file)?;
            route.push(CapturedConfigDirectory {
                path: path.to_path_buf(),
                file,
                stamp,
            });
        }
        Ok(Self {
            #[cfg(windows)]
            changes: ConfigDirectoryChanges::capture(project)?,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            route_changes: ConfigRouteChanges::capture(&route)?,
            directories: route,
        })
    }

    fn recheck(&self) -> Result<(), ConfigLoadError> {
        for directory in &self.directories {
            let named = open_config_entry(&directory.path, true)?;
            if crate::support::path::open_file_identity(&directory.file)?
                != directory.stamp.identity
                || crate::support::path::open_file_identity(&named)? != directory.stamp.identity
            {
                return Err(changed_declared_config());
            }
        }
        #[cfg(not(windows))]
        {
            let project = self.project();
            if ConfigObjectStamp::read(&project.file)? != project.stamp {
                return Err(changed_declared_config());
            }
        }
        #[cfg(windows)]
        self.changes.recheck()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.route_changes.recheck()?;
        Ok(())
    }

    fn project(&self) -> &CapturedConfigDirectory {
        self.directories
            .last()
            .expect("an absolute project path has a root")
    }

    fn open_yaml(&self, name: &std::ffi::OsStr) -> std::io::Result<std::fs::File> {
        // The file is opened inside the held project directory: a name with any other
        // component (`..`, a separator) would leave the captured route, and
        // `O_NOFOLLOW` guards only the last component.
        if Path::new(name).file_name() != Some(name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the project file of the working-copy check is not a plain file name",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::fd::{AsRawFd, FromRawFd};
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::CString::new(name.as_bytes())?;
            // SAFETY: the project keeps its directory fd alive for the call, and the
            // name is a NUL-terminated C string that `openat` only reads.
            let fd = unsafe {
                libc::openat(
                    self.project().file.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                )
            };
            if fd == -1 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: openat just returned this owned fd; this is its only owner.
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            if !file.metadata()?.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "working-copy configuration is not a regular file",
                ));
            }
            Ok(file)
        }
        #[cfg(not(unix))]
        {
            open_config_entry(&self.project().path.join(name), false)
        }
    }
}

/// One synchronous native queue records changes to the objects held for this read.
/// The route drops it before closing the directory descriptors it watches.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct ConfigRouteChanges {
    queue: std::fs::File,
    #[cfg(target_os = "macos")]
    changed: std::cell::Cell<bool>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl ConfigRouteChanges {
    fn capture(directories: &[CapturedConfigDirectory]) -> std::io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};

        // The absolute namespace root cannot move. Its identity and a root
        // project's namespace stamp remain checked by CapturedConfigRoute.
        let movable_directories = directories
            .iter()
            .filter(|entry| entry.path.parent().is_some());
        for directory in movable_directories.clone() {
            let mut filesystem = std::mem::MaybeUninit::<libc::statfs>::zeroed();
            // SAFETY: the route retains this live directory fd; fstatfs writes
            // only into the correctly sized, aligned statfs buffer.
            if unsafe { libc::fstatfs(directory.file.as_raw_fd(), filesystem.as_mut_ptr()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: fstatfs succeeded and the remaining buffer was zeroed.
            if !Self::filesystem_supported(unsafe { &filesystem.assume_init() }) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "working-copy check cannot confirm route changes on this volume",
                ));
            }
        }

        #[cfg(target_os = "linux")]
        // SAFETY: inotify_init1 takes flags and returns a new owned descriptor.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        #[cfg(target_os = "macos")]
        // SAFETY: kqueue has no arguments and returns a new owned descriptor.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: this is the only owner of the new valid descriptor. File
        // closes the queue on every registration failure and on normal drop.
        let queue = unsafe { std::fs::File::from_raw_fd(fd) };
        #[cfg(target_os = "macos")]
        // SAFETY: fd is owned by queue and FD_CLOEXEC is a valid F_SETFD value.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let changes = Self {
            queue,
            #[cfg(target_os = "macos")]
            changed: std::cell::Cell::new(false),
        };
        for directory in movable_directories {
            #[cfg(target_os = "linux")]
            changes.watch_inode(
                &directory.file,
                libc::IN_MOVE_SELF | libc::IN_DELETE_SELF | libc::IN_ONLYDIR,
            )?;
            #[cfg(target_os = "macos")]
            {
                let change = libc::kevent {
                    ident: directory.file.as_raw_fd() as libc::uintptr_t,
                    filter: libc::EVFILT_VNODE,
                    flags: libc::EV_ADD | libc::EV_ENABLE,
                    fflags: libc::NOTE_RENAME | libc::NOTE_DELETE | libc::NOTE_REVOKE,
                    data: 0,
                    udata: std::ptr::null_mut(),
                };
                let immediate = libc::timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                };
                // SAFETY: one initialized change names a retained live fd. With
                // no event output this registers without consuming route events;
                // registration failures are returned as -1, not hidden EV_ERRORs.
                if unsafe { libc::kevent(fd, &change, 1, std::ptr::null_mut(), 0, &immediate) } < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
            }
        }
        Ok(changes)
    }

    #[cfg(target_os = "linux")]
    fn watch_inode(&self, file: &std::fs::File, mask: u32) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;

        // The kernel fd link binds the watch to the object already opened,
        // including modifications through other hardlinks or existing fds.
        let path = std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        // SAFETY: both descriptors and the NUL-terminated fd link stay live
        // throughout the call.
        let watch = unsafe { libc::inotify_add_watch(self.queue.as_raw_fd(), path.as_ptr(), mask) };
        if watch < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn filesystem_supported(filesystem: &libc::statfs) -> bool {
        #[cfg(target_os = "linux")]
        {
            // Linux UAPI include/uapi/linux/magic.h: native local filesystems
            // with inode self-move events. Unknown and remote types stay unreadable.
            matches!(
                filesystem.f_type as u64,
                0xef53 | 0x5846_5342 | 0x9123_683e | 0x0102_1994 | 0x8584_58f6
            )
        }
        #[cfg(target_os = "macos")]
        {
            let name = filesystem.f_fstypename.map(|byte| byte as u8);
            filesystem.f_flags & libc::MNT_LOCAL as u32 != 0
                && std::ffi::CStr::from_bytes_until_nul(&name)
                    .is_ok_and(|name| name.to_bytes() == b"apfs" || name.to_bytes() == b"hfs")
        }
    }

    fn recheck(&self) -> Result<(), ConfigLoadError> {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "linux")]
        {
            let mut state = libc::pollfd {
                fd: self.queue.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: state is one live pollfd and a zero timeout never blocks.
            // Poll does not drain the queue: any queued notification (including
            // modification, overflow or a lost watch) permanently invalidates this read.
            match unsafe { libc::poll(&mut state, 1, 0) } {
                0 => Ok(()),
                -1 => Err(std::io::Error::last_os_error().into()),
                _ => Err(changed_declared_config()),
            }
        }
        #[cfg(target_os = "macos")]
        {
            if self.changed.get() {
                return Err(changed_declared_config());
            }
            let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
            let immediate = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: event is one correctly aligned writable kevent slot; the
            // queue is owned here and the zero timeout makes this a bounded poll.
            let count = unsafe {
                libc::kevent(
                    self.queue.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    event.as_mut_ptr(),
                    1,
                    &immediate,
                )
            };
            if count == 0 {
                Ok(())
            } else {
                // kevent may consume a notification. Once observed, this read
                // must stay invalid on every later check of the same route.
                self.changed.set(true);
                if count < 0 {
                    Err(std::io::Error::last_os_error().into())
                } else {
                    Err(changed_declared_config())
                }
            }
        }
    }
}

#[cfg(windows)]
struct ConfigDirectoryChanges(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl ConfigDirectoryChanges {
    fn capture(project: &Path) -> std::io::Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            FindFirstChangeNotificationW, GetDriveTypeW, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME,
        };
        use windows_sys::Win32::System::WindowsProgramming::{
            DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
        };
        let path = std::fs::canonicalize(project)?;
        let ordinary = normalize_windows_verbatim_path(&path);
        let unc = matches!(ordinary.components().next(),
            Some(std::path::Component::Prefix(prefix))
                if matches!(prefix.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..))
        );
        let root = ordinary.ancestors().last().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "project route has no root",
            )
        })?;
        let root: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: root is an absolute directory root, terminated by a live NUL.
        let drive = unsafe { GetDriveTypeW(root.as_ptr()) };
        if unc
            || !matches!(
                drive,
                DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK
            )
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "working-copy check cannot confirm configuration changes on this volume",
            ));
        }
        let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: the NUL-terminated absolute path stays live for this call. All
        // route handles already deny deletion, binding this watch to the held
        // project directory. The guard owns the returned notification handle.
        let handle = unsafe {
            FindFirstChangeNotificationW(
                path.as_ptr(),
                0,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    fn recheck(&self) -> Result<(), ConfigLoadError> {
        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: this guard retains its notification handle. A zero timeout
        // checks the original watch; it is never reset between the two captures.
        if unsafe { WaitForSingleObject(self.0, 0) } == WAIT_TIMEOUT {
            Ok(())
        } else {
            Err(changed_declared_config())
        }
    }
}

#[cfg(windows)]
impl Drop for ConfigDirectoryChanges {
    fn drop(&mut self) {
        // SAFETY: this guard is the only owner of a FindFirstChangeNotification
        // handle. This API stops monitoring and releases the native resource.
        unsafe {
            windows_sys::Win32::Storage::FileSystem::FindCloseChangeNotification(self.0);
        }
    }
}

fn open_config_entry(path: &Path, directory: bool) -> std::io::Result<std::fs::File> {
    let reject_alias = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "working-copy configuration uses an indirect filesystem route",
        )
    };
    if crate::support::path::is_indirect_entry(&std::fs::symlink_metadata(path)?) {
        return Err(reject_alias());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            libc::O_NONBLOCK | libc::O_NOFOLLOW | if directory { libc::O_DIRECTORY } else { 0 },
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        if directory {
            options.access_mode(FILE_READ_ATTRIBUTES);
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        } else {
            options.share_mode(FILE_SHARE_READ);
        }
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if crate::support::path::is_indirect_entry(&metadata) {
        return Err(reject_alias());
    }
    if (directory && !metadata.is_dir()) || (!directory && !metadata.is_file()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "working-copy configuration has an unexpected filesystem object",
        ));
    }
    Ok(file)
}

impl<'a> CapturedYamlFile<'a> {
    fn capture(
        route: &'a CapturedConfigRoute,
        name: &'a std::ffi::OsStr,
    ) -> Result<Self, ConfigLoadError> {
        use std::io::Read;
        let mut file = match route.open_yaml(name) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    route,
                    name,
                    content: None,
                });
            }
            Err(error) => return Err(error.into()),
        };
        // Register before sampling the file. An ordinary write can restore
        // its bytes and mtime within the same ctime tick.
        #[cfg(target_os = "linux")]
        route.route_changes.watch_inode(&file, libc::IN_MODIFY)?;
        let stamp = ConfigObjectStamp::read(&file)?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        if ConfigObjectStamp::read(&file)? != stamp {
            return Err(changed_declared_config());
        }
        Ok(Self {
            route,
            name,
            content: Some(CapturedYamlContent { file, text, stamp }),
        })
    }

    fn parse(&self) -> Result<Option<serde_yaml::Value>, ConfigLoadError> {
        self.content
            .as_ref()
            .map(|content| parse_yaml_text(&content.text))
            .transpose()
    }

    fn recheck(&mut self) -> Result<(), ConfigLoadError> {
        use std::io::{Read, Seek, SeekFrom};
        let Some(content) = &mut self.content else {
            return match self.route.open_yaml(self.name) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(changed_declared_config()),
            };
        };
        let named = self.route.open_yaml(self.name)?;
        if ConfigObjectStamp::read(&named)? != content.stamp
            || ConfigObjectStamp::read(&content.file)? != content.stamp
        {
            return Err(changed_declared_config());
        }
        content.file.seek(SeekFrom::Start(0))?;
        let mut current = Vec::new();
        content.file.read_to_end(&mut current)?;
        if current != content.text.as_bytes()
            || ConfigObjectStamp::read(&content.file)? != content.stamp
            || ConfigObjectStamp::read(&self.route.open_yaml(self.name)?)? != content.stamp
        {
            return Err(changed_declared_config());
        }
        Ok(())
    }
}

fn changed_declared_config() -> ConfigLoadError {
    ConfigLoadError::ReadError(std::io::Error::other(
        "project configuration changed while its declared infobases were read",
    ))
}

pub fn resolve_primary_config_path(config_path: Option<&str>) -> Result<PathBuf, ConfigLoadError> {
    let path = resolve_config_path(config_path)?;
    reject_local_overlay_as_primary_config(&path)?;
    Ok(normalize_windows_verbatim_path(&std::fs::canonicalize(
        &path,
    )?))
}

fn read_yaml_file(path: &Path) -> Result<serde_yaml::Value, ConfigLoadError> {
    let content = std::fs::read_to_string(path)?;
    parse_yaml_text(&content)
}

fn parse_yaml_text(content: &str) -> Result<serde_yaml::Value, ConfigLoadError> {
    Ok(serde_yaml::from_str(content)?)
}

/// Ключи `providers.*` документа и имя файла, из которого они пришли.
fn provider_override_keys(root: &serde_yaml::Value, file: &str) -> Vec<(String, String)> {
    root.as_mapping()
        .and_then(|mapping| mapping.get(serde_yaml::Value::String("providers".to_owned())))
        .and_then(serde_yaml::Value::as_mapping)
        .map(|providers| {
            providers
                .keys()
                .filter_map(serde_yaml::Value::as_str)
                // Квитанция называет ключ именем команды, как бы его ни написали в файле.
                .map(|key| {
                    let canonical = crate::domain::capability::Operation::parse_config_key(key)
                        .map_or_else(|| key.to_owned(), |operation| operation.as_str().to_owned());
                    (canonical, file.to_owned())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn reject_local_overlay_as_primary_config(path: &Path) -> Result<(), ConfigLoadError> {
    if path.file_name().and_then(|name| name.to_str()) == Some(LOCAL_CONFIG_FILE_NAME) {
        return Err(ConfigLoadError::LocalOverlayAsPrimaryConfig(
            path.display().to_string(),
        ));
    }
    Ok(())
}

fn reject_local_overlay_keys(root: &serde_yaml::Value) -> Result<(), ConfigLoadError> {
    let Some(mapping) = root.as_mapping() else {
        return Err(ConfigLoadError::ValidationError(
            ConfigValidationError::InvalidYamlRoot(
                "expected a YAML mapping at the document root".to_owned(),
            ),
        ));
    };

    for key in mapping.keys() {
        let Some(key) = key.as_str() else {
            return Err(ConfigLoadError::LocalOverlayUnsupportedKey(
                "<non-string>".to_owned(),
            ));
        };
        match key {
            "source-set" => return Err(ConfigLoadError::LocalOverlayForbiddenKey("source-set")),
            "format" => return Err(ConfigLoadError::LocalOverlayForbiddenKey("format")),
            "workPath" | "localPath" | "infobases" | "infobase" | "working-copy" | "tools"
            | "tests" | "providers" => {}
            unsupported => {
                return Err(ConfigLoadError::LocalOverlayUnsupportedKey(
                    unsupported.to_owned(),
                ));
            }
        }
    }

    Ok(())
}

fn default_base_path_to_config_dir(
    root: &mut serde_yaml::Value,
    config_dir: &Path,
) -> Result<(), ConfigLoadError> {
    let Some(mapping) = root.as_mapping_mut() else {
        return Err(ConfigLoadError::ValidationError(
            ConfigValidationError::InvalidYamlRoot(
                "expected a YAML mapping at the document root".to_owned(),
            ),
        ));
    };

    let key = serde_yaml::Value::String("basePath".to_owned());
    if !mapping.contains_key(&key) {
        mapping.insert(
            key,
            serde_yaml::Value::String(config_dir.display().to_string()),
        );
    }

    Ok(())
}

fn merge_yaml_values(base: &mut serde_yaml::Value, overlay: serde_yaml::Value) {
    match (base, overlay) {
        (serde_yaml::Value::Mapping(base), serde_yaml::Value::Mapping(overlay)) => {
            for (key, overlay_value) in overlay {
                match base.get_mut(&key) {
                    Some(base_value) => merge_yaml_values(base_value, overlay_value),
                    None => {
                        base.insert(key, overlay_value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

/// Пути секции базы разрешаются относительно каталога проектного конфига — у каждой
/// объявленной секции, не только у выбранной: местный слой пишут для этой машины.
fn normalize_infobase_paths(infobase: &mut InfobaseConfig, config_dir: &Path) {
    if let Some(db_path) = infobase
        .standalone
        .as_mut()
        .and_then(|standalone| standalone.managed.as_mut())
        .and_then(|managed| managed.db_path.as_mut())
    {
        *db_path = resolve_from(config_dir, db_path);
    }
    infobase.connection = normalize_connection_string(&infobase.connection, config_dir);
    if let Some(crate::config::model::StandaloneExchangeConfig::Dir { dir }) = infobase
        .standalone
        .as_mut()
        .and_then(|standalone| standalone.exchange.as_mut())
    {
        *dir = resolve_from(config_dir, dir);
    }
    if let Some(web) = infobase.web.as_mut() {
        if let Some(path) = web.dir.as_mut() {
            *path = resolve_from(config_dir, path);
        }
        if let Some(path) = web.conf.as_mut() {
            *path = resolve_from(config_dir, path);
        }
    }
}

/// Цель `standalone.managed` адреса в настройках не несёт: у работающего сервера его знает запись, а
/// `infobase create` работает с файловой базой до запуска сервера. После этого шага цель выглядит
/// обычной: выбор исполнителя и матрица её не отличают.
fn project_managed_standalone(
    config: &mut AppConfig,
    validation_mode: &ConfigValidationMode,
) -> Result<(), ConfigLoadError> {
    use crate::config::model::{StandaloneExchangeChannel, StandaloneExchangeConfig};
    if matches!(
        validation_mode,
        ConfigValidationMode::ManagedStandalone
            | ConfigValidationMode::ManagedDbms
            | ConfigValidationMode::ManagedCluster
            | ConfigValidationMode::ManagedWeb
    ) {
        return Ok(());
    }
    let Some(infobase_name) = config.infobase_name.clone() else {
        return Ok(());
    };
    let Some(managed) = config
        .infobase
        .standalone
        .as_ref()
        .and_then(|standalone| standalone.managed.clone())
    else {
        return Ok(());
    };
    refuse_a_stand_of_another_project(config, &infobase_name, validation_mode)?;
    let running =
        crate::platform::service_record::running_standalone(&config.local_dir(), &infobase_name);
    config.infobase.managed_memory = Some(format!("managed:{infobase_name}"));
    if let ConfigValidationMode::InfobaseCreate { .. } = validation_mode {
        if running.is_some() {
            return Err(ConfigValidationError::ManagedServerIsRunning.into());
        }
        match managed.db_path {
            Some(db_path) => {
                config.infobase.connection = format!("File={}", db_path.display());
                config.infobase.standalone = None;
            }
            // База в СУБД: цель остаётся автономной, её создаёт сценарий стенда. Адрес — заглушка
            // для проверок формы: сервера ещё нет.
            None => {
                let name = managed.reference(&infobase_name);
                config.infobase.connection = format!("Srvr=127.0.0.1;Ref={name}");
            }
        }
        return Ok(());
    }
    if let ConfigValidationMode::Inspecting { .. } = validation_mode {
        // Команды осмотра сервера не требуют: показывают память и установки.
        if running.is_none() {
            let name = managed.reference(&infobase_name);
            config.infobase.connection = format!("Srvr=127.0.0.1;Ref={name}");
            return Ok(());
        }
    }
    if let Some(running) = running {
        let reference = managed.reference(&infobase_name);
        #[cfg(target_os = "macos")]
        if !managed.db_path.as_deref().is_some_and(|path| {
            crate::platform::ibsrv::matches_file_server(running.pid, path, &reference)
        }) {
            return Err(ConfigValidationError::ManagedTargetMismatch(running.pid).into());
        }
        config.infobase.connection = running.ports.connection(&reference);
        if let Some(standalone) = config.infobase.standalone.as_mut() {
            standalone.gate = Some(running.ports.gate());
            standalone.host_fingerprint = running.host_fingerprint;
            standalone.exchange = Some(StandaloneExchangeConfig::Named(
                StandaloneExchangeChannel::Sftp,
            ));
        }
    }
    Ok(())
}

/// Цель `cluster.managed` адреса в настройках не несёт: у работающего кластера его знают запись агента
/// и закреплённые порты. Выведенная строка помечена: правило «у `cluster.managed` нет `connection`»
/// касается только объявленной. Доступ к СУБД загрузчик не подставляет: он нужен одному
/// `infobase create`, и тот берёт его сам.
fn project_managed_cluster(
    config: &mut AppConfig,
    validation_mode: &ConfigValidationMode,
) -> Result<(), ConfigLoadError> {
    if matches!(
        validation_mode,
        ConfigValidationMode::ManagedStandalone
            | ConfigValidationMode::ManagedDbms
            | ConfigValidationMode::ManagedCluster
            | ConfigValidationMode::ManagedWeb
    ) {
        return Ok(());
    }
    let Some(infobase_name) = config.infobase_name.clone() else {
        return Ok(());
    };
    let Some(managed) = config
        .infobase
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.managed.clone())
    else {
        return Ok(());
    };
    // Объявленная строка рядом с `cluster.managed` — ошибка, её назовёт проверка.
    if !config.infobase.connection.trim().is_empty() {
        return Ok(());
    }
    refuse_a_stand_of_another_project(config, &infobase_name, validation_mode)?;
    // Память — по имени базы, а не по `Srvr=`: перенос на новый `regport` её не сбрасывает
    // (`INV.USE-CASES.A-MANAGED-TARGET-MEMORY-FOLLOWS-ITS-NAME`).
    config.infobase.managed_memory = Some(format!("managed:{infobase_name}"));
    let name = managed.reference(&infobase_name);
    let running =
        crate::platform::service_record::running_cluster(&config.local_dir(), &infobase_name);
    let project = |config: &mut AppConfig, connection: String| {
        config.infobase.connection = connection;
        config.infobase.connection_projected = true;
    };
    match (validation_mode, running) {
        // Команды осмотра кластера не требуют: показывают память и установки.
        (ConfigValidationMode::Inspecting { .. }, None) => {
            project(config, format!("Srvr=127.0.0.1;Ref={name}"));
        }
        (ConfigValidationMode::InfobaseCreate { .. }, None) => {
            return Err(crate::config::validate::ManagedServer::Cluster
                .not_running()
                .into());
        }
        (
            ConfigValidationMode::InfobaseCreate { .. } | ConfigValidationMode::Inspecting { .. },
            Some(pins),
        ) => {
            project(config, pins.ports.connection(&name));
        }
        // Рабочая команда: без кластера строки нет, и отказ называет `cluster start`.
        (_, None) => {}
        (_, Some(pins)) => {
            let dbms_managed = config
                .infobase
                .dbms
                .as_ref()
                .is_some_and(|dbms| dbms.managed.is_some());
            if dbms_managed
                && !crate::platform::service_record::running_postgres(
                    &config.local_dir(),
                    &infobase_name,
                )
            {
                return Err(ConfigValidationError::ManagedDbmsNotRunning.into());
            }
            if !pins.registered {
                return Err(ConfigValidationError::ManagedBaseNotCreated.into());
            }
            project(config, pins.ports.connection(&name));
        }
    }
    Ok(())
}

/// Стенд базы в общем `localPath` принадлежит другому проекту: рабочая команда и `infobase create`
/// называют тот проект, а не считают стенд незапущенным
/// (`INV.PLATFORM.A-SERVICE-IS-TOLD-APART-BY-ITS-IDENTITY`). Команды осмотра показывают
/// память и установки и стенда не трогают.
fn refuse_a_stand_of_another_project(
    config: &AppConfig,
    infobase_name: &str,
    validation_mode: &ConfigValidationMode,
) -> Result<(), ConfigLoadError> {
    if matches!(validation_mode, ConfigValidationMode::Inspecting { .. }) {
        return Ok(());
    }
    match crate::platform::service_record::stand_of_another_project(
        &config.local_dir(),
        infobase_name,
    ) {
        Some(refusal) => Err(ConfigLoadError::StandOfAnotherProject(refusal)),
        None => Ok(()),
    }
}

fn normalize_config_paths(config: &mut AppConfig, config_dir: &Path) {
    config.base_path = resolve_from(config_dir, &config.base_path);
    config.work_path = resolve_from(config_dir, &config.work_path);
    config.local_path = resolve_from(config_dir, &config.local_path);
    // Местный слой лежит рядом с проектным файлом: путь копии — от того же каталога.
    if let Some(working_copy) = config.working_copy.as_mut() {
        *working_copy = resolve_from(config_dir, working_copy);
    }
    normalize_infobase_paths(&mut config.infobase, config_dir);
    for infobase in config.infobases.values_mut() {
        normalize_infobase_paths(infobase, config_dir);
    }

    if let Some(path) = config.tools.apache.path.as_mut() {
        *path = resolve_from(config_dir, path);
    }
    if let Some(path) = config.tools.postgres.path.as_mut() {
        *path = resolve_from(config_dir, path);
    }
    if let Some(path) = config.tools.va.epf_path.as_mut() {
        *path = resolve_from(config_dir, path);
    }
    if let Some(path) = config.tools.platform.path.as_mut() {
        *path = resolve_from(config_dir, path);
    }
    // Голое имя без каталога — подсказка автопоиска EDT, а не путь.
    if let Some(path) = config
        .tools
        .edt_cli
        .path
        .as_mut()
        .filter(|path| EdtCliConfig::names_location(path))
    {
        *path = resolve_from(config_dir, path);
    }
    // Ключ хоста и `AgentBaseDir` раннер открывает со своей стороны.
    let agent = &mut config.tools.designer_agent;
    for path in [agent.host_key.as_mut(), agent.base_dir.as_mut()]
        .into_iter()
        .flatten()
    {
        *path = resolve_from(config_dir, path);
    }
    if let Some(extension) = config.tools.client_mcp.extension.as_mut() {
        if let Some(source) = extension.source_mut() {
            source.path = resolve_from(config_dir, &source.path);
        }
        if let Some(artifact) = extension.artifact_mut() {
            artifact.path = resolve_from(config_dir, &artifact.path);
        }
    }
    let va = &mut config.tests.va;
    if let Some(path) = va.params_path.as_mut() {
        *path = resolve_from(config_dir, path);
    }
    for profile in va.profiles.values_mut() {
        if let Some(path) = profile.feature_path.as_mut() {
            *path = resolve_from(config_dir, path);
        }
    }
}

fn reject_legacy_config_keys(root: &serde_yaml::Value) -> Result<(), ConfigValidationError> {
    let Some(mapping) = root.as_mapping() else {
        return Err(ConfigValidationError::InvalidYamlRoot(
            "expected a YAML mapping at the document root".to_owned(),
        ));
    };

    if mapping_contains_key(mapping, "connection") {
        return Err(ConfigValidationError::LegacyTopLevelConnection);
    }

    if mapping_contains_key(mapping, "credentials") {
        return Err(ConfigValidationError::LegacyTopLevelCredentials);
    }

    if mapping_contains_key(mapping, "execution_timeout_seconds") {
        return Err(ConfigValidationError::LegacyTopLevelExecutionTimeoutSeconds);
    }

    if mapping_contains_key(mapping, "builder") {
        return Err(ConfigValidationError::BuilderKeyRemoved);
    }

    if mapping_contains_key(mapping, "execution_timeout") {
        return Err(ConfigValidationError::ExecutionTimeoutKeyRemoved);
    }

    // Порога больше нет, и синонимом `build:` ключ не проходит: отказ идёт раньше
    // свёртки синонима, иначе автор получил бы совет переименовать секцию, в которой
    // строку надо удалить (`INV.CONFIG.PARTIAL-LOAD-THRESHOLD-KEY-IS-REJECTED`).
    for section in ["push", "build"] {
        if mapping
            .get(yaml_key(section))
            .and_then(serde_yaml::Value::as_mapping)
            .is_some_and(|body| mapping_contains_key(body, "partialLoadThreshold"))
        {
            return Err(ConfigValidationError::PartialLoadThresholdKeyRemoved { section });
        }
    }

    if let Some(va) = mapping
        .get(serde_yaml::Value::String("tests".to_owned()))
        .and_then(serde_yaml::Value::as_mapping)
        .and_then(|tests| tests.get(serde_yaml::Value::String("va".to_owned())))
        .and_then(serde_yaml::Value::as_mapping)
    {
        if mapping_contains_key(va, "epf_path") {
            return Err(ConfigValidationError::LegacyVanessaEpfPath);
        }
    }

    Ok(())
}

fn mapping_contains_key(mapping: &serde_yaml::Mapping, key: &str) -> bool {
    mapping.contains_key(serde_yaml::Value::String(key.to_owned()))
}

fn normalize_connection_string(connection: &str, config_dir: &Path) -> String {
    use crate::platform::connection::{
        connection_segment, control_character, declared_file_value, declared_parameter,
        declared_parts,
    };

    // Строку с управляющим символом разбор не трогает: обрезка частей убрала бы его с края
    // строки, а отказ ему даёт проверка формы (#638).
    if control_character(connection).is_some() {
        return connection.to_owned();
    }
    let trimmed = connection.trim();
    if trimmed.starts_with('/') || trimmed.starts_with('-') {
        return normalize_raw_connection_args(trimmed, config_dir);
    }

    let Some(parts) = declared_parts(connection) else {
        return connection.to_owned();
    };
    let mut changed = false;
    let parts: Vec<_> = parts
        .into_iter()
        .map(|part| {
            let Some((key, value)) = declared_parameter(part) else {
                return part.to_owned();
            };
            if key != "file" {
                return part.to_owned();
            }
            let path = declared_file_value(value);
            if path.trim().is_empty() {
                return part.to_owned();
            }
            let normalized = normalize_connection_file_path(&path, config_dir);
            let file = connection_segment("File", &normalized);
            if file.strip_prefix("File=") == Some(value) {
                return part.to_owned();
            }
            changed = true;
            file
        })
        .collect();

    if changed {
        parts.join(";")
    } else {
        connection.to_owned()
    }
}

fn normalize_raw_connection_args(connection: &str, config_dir: &Path) -> String {
    use crate::platform::connection::unquote_connection_value;

    let mut args = crate::platform::connection::split_arg_string(connection);
    let mut changed = false;
    let mut index = 0;
    while index + 1 < args.len() {
        if args[index].eq_ignore_ascii_case("/f") || args[index].eq_ignore_ascii_case("-f") {
            let path = unquote_connection_value(args[index + 1].trim());
            let normalized = normalize_connection_file_path(path, config_dir);
            changed |= normalized != args[index + 1];
            args[index + 1] = normalized;
            index += 2;
        } else {
            index += 1;
        }
    }

    if changed {
        join_arg_string(&args)
    } else {
        connection.to_owned()
    }
}

fn normalize_connection_file_path(path: &str, config_dir: &Path) -> String {
    resolve_from(config_dir, Path::new(path))
        .display()
        .to_string()
}

fn join_arg_string(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.is_empty() || arg.chars().any(char::is_whitespace) {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn resolve_config_path(config_path: Option<&str>) -> Result<PathBuf, ConfigLoadError> {
    if let Some(p) = config_path {
        let path = Path::new(p);
        if !path.exists() {
            return Err(ConfigLoadError::NotFound(p.to_string()));
        }
        return Ok(path.to_path_buf());
    }

    let path = Path::new(DEFAULT_CONFIG_FILE_NAME);
    match path.symlink_metadata() {
        Ok(_) => Ok(path.to_path_buf()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
            ConfigLoadError::NotFound(format!("{DEFAULT_CONFIG_FILE_NAME} (default config file)")),
        ),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        load_config, load_config_for_preview, ConfigLoadError, InfobaseSelector,
        LOCAL_CONFIG_FILE_NAME,
    };
    use crate::config::validate::ConfigValidationError;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    fn write_minimal_project_config(config_dir: &Path, body: &str) -> std::path::PathBuf {
        std::fs::create_dir_all(config_dir.join("src")).expect("src dir");
        let config_path = config_dir.join("v8project.yaml");
        std::fs::write(&config_path, body).expect("write config");
        config_path
    }

    fn canonical(path: &Path) -> PathBuf {
        crate::support::path::normalize_windows_verbatim_path(
            &std::fs::canonicalize(path).expect("canonical test path"),
        )
    }

    fn minimal_config_without_base_path(extra: &str) -> String {
        format!(
            "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: \"File=build/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n{extra}"
        )
    }

    #[test]
    fn load_config_defaults_missing_base_path_to_primary_config_dir() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.base_path, canonical(&config_dir));
        assert_eq!(config.work_path, config.base_path.join("work"));
        assert_eq!(
            config.infobase.connection,
            format!(
                "File={}",
                config.base_path.join("build").join("ib").display()
            )
        );
    }

    /// Управляющий символ строки соединения из местного слоя доходит до проверки формы и на
    /// краю относительного пути, который нормализация путей обрезала бы: загрузка
    /// отказывает, не называя значения (#638).
    #[test]
    fn load_config_refuses_a_connection_with_a_control_character() {
        for escaped in ["\\n", "\\0", "\\r"] {
            let dir = tempdir().expect("tempdir");
            let config_dir = dir.path().join("project");
            let config_path = write_minimal_project_config(
                &config_dir,
                "workPath: work\nformat: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
            );
            std::fs::write(
                config_dir.join(LOCAL_CONFIG_FILE_NAME),
                format!(
                    "infobases:\n  origin:\n    connection: \"File=build/secret-ib{escaped}\"\n"
                ),
            )
            .expect("local layer");

            let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
                .expect_err(escaped);

            assert!(
                matches!(
                    error,
                    ConfigLoadError::ValidationError(
                        ConfigValidationError::ConnectionHasControlCharacter { .. }
                    )
                ),
                "{escaped}: {error}"
            );
            assert!(!error.to_string().contains("secret-ib"), "{error}");
        }
    }

    #[test]
    fn load_config_applies_local_overlay_next_to_primary_config() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("nested").join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: \"File=build/ib\"\n  user: ProjectUser\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\ntools:\n  client_mcp:\n    port: 1111\n  enterprise:\n    additional-launch-keys:\n      - /PROJECT\n",
        );
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "workPath: local-work\ninfobase:\n  user: LocalUser\n  password: secret\ntools:\n  client_mcp:\n    port: 9874\n  enterprise:\n    additional-launch-keys:\n      - /LOCAL\n",
        )
        .expect("write local overlay");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.base_path, canonical(&config_dir));
        assert_eq!(config.work_path, config.base_path.join("local-work"));
        assert_eq!(config.infobase.user.as_deref(), Some("LocalUser"));
        assert_eq!(config.infobase.password.as_deref(), Some("secret"));
        assert_eq!(config.tools.client_mcp.port, Some(9874));
        assert_eq!(
            config.tools.enterprise.additional_launch_keys,
            vec!["/LOCAL".to_owned()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn load_config_reports_local_overlay_lookup_errors() {
        let dir = tempdir().expect("tempdir");
        let config_path = write_minimal_project_config(
            dir.path(),
            "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: 'File=build/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
        );
        std::os::unix::fs::symlink(
            LOCAL_CONFIG_FILE_NAME,
            dir.path().join(LOCAL_CONFIG_FILE_NAME),
        )
        .expect("create self-referential local overlay");

        let result = load_config(config_path.to_str(), None, &InfobaseSelector::Default);
        assert!(matches!(result, Err(ConfigLoadError::ReadError(_))));
    }

    #[test]
    fn load_config_names_an_unreadable_local_overlay() {
        let dir = tempdir().expect("tempdir");
        let config_path = write_minimal_project_config(
            dir.path(),
            "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: 'File=build/ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
        );
        std::fs::create_dir(dir.path().join(LOCAL_CONFIG_FILE_NAME)).expect("create directory");

        let Err(error @ ConfigLoadError::ReadError(_)) =
            load_config(config_path.to_str(), None, &InfobaseSelector::Default)
        else {
            panic!("reading a directory as the local overlay must fail");
        };
        assert!(
            error.to_string().contains(LOCAL_CONFIG_FILE_NAME),
            "{error}"
        );
    }

    #[test]
    fn load_config_discovers_local_overlay_next_to_explicit_config() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("subproject");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(config_dir.join(LOCAL_CONFIG_FILE_NAME), "workPath: right\n")
            .expect("local overlay");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.work_path, config.base_path.join("right"));
    }

    #[test]
    fn load_config_cli_workdir_override_wins_over_local_overlay() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "workPath: local-work\n",
        )
        .expect("local overlay");

        let config = load_config(
            config_path.to_str(),
            Some("cli-work"),
            &InfobaseSelector::Default,
        )
        .map(|loaded| loaded.config)
        .expect("load config");

        assert_eq!(config.work_path, canonical(&config_dir).join("cli-work"));
    }

    /// `workPath` по умолчанию — `.build/v8-runner` от каталога проектного файла: ключ
    /// необязателен. Явный ключ и `--workdir` его заменяют
    /// (`INV.CONFIG.WORKPATH-DEFAULTS-TO-THE-BUILD-DIRECTORY`).
    #[test]
    fn work_path_defaults_to_the_build_directory_beside_the_project_file() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let without_key = minimal_config_without_base_path("").replace(
            "workPath: work
",
            "",
        );
        let config_path = write_minimal_project_config(&config_dir, &without_key);
        let load_work = |workdir: Option<&str>| {
            load_config(config_path.to_str(), workdir, &InfobaseSelector::Default)
                .map(|loaded| loaded.config.work_path)
                .expect("load config")
        };
        assert_eq!(
            load_work(None),
            canonical(&config_dir).join(".build").join("v8-runner")
        );
        assert_eq!(
            load_work(Some("cli-work")),
            canonical(&config_dir).join("cli-work")
        );

        write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        assert_eq!(load_work(None), canonical(&config_dir).join("work"));
    }

    /// `localPath` по умолчанию — `.local` рядом с проектным файлом; ключ проектного файла
    /// уступает местному слою, а `--workdir` его не трогает
    /// (`INV.CONFIG.LOCAL-PATH-HOLDS-THE-PERSONAL-STATE`).
    #[test]
    fn local_path_defaults_beside_the_project_file_and_the_local_layer_wins() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        let load_local = |workdir: Option<&str>| {
            load_config(config_path.to_str(), workdir, &InfobaseSelector::Default)
                .map(|loaded| loaded.config.local_path)
                .expect("load config")
        };
        assert_eq!(load_local(None), canonical(&config_dir).join(".local"));
        assert_eq!(
            load_local(Some("cli-work")),
            canonical(&config_dir).join(".local")
        );

        write_minimal_project_config(
            &config_dir,
            &minimal_config_without_base_path(
                "localPath: state
",
            ),
        );
        assert_eq!(load_local(None), canonical(&config_dir).join("state"));

        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "localPath: mine
",
        )
        .expect("local overlay");
        assert_eq!(load_local(None), canonical(&config_dir).join("mine"));
    }

    /// `localPath` не держит проекта и наборов и не пересекается с `workPath` и каталогом
    /// обмена: отказ проверки, на диске — ничего, и в превью тоже.
    #[test]
    fn a_local_path_over_the_project_a_set_or_the_work_path_is_refused_and_creates_nothing() {
        for (local_path, workdir, expected) in [
            (".", None, "holds the project directory"),
            ("..", None, "holds the project directory"),
            ("src", None, "holds the root of source-set 'main'"),
            ("work", None, "overlaps workPath"),
            ("work/inner", None, "overlaps workPath"),
            ("personal", Some("personal/work"), "overlaps workPath"),
        ] {
            let dir = tempdir().expect("tempdir");
            let config_dir = dir.path().join("project");
            let config_path = write_minimal_project_config(
                &config_dir,
                &minimal_config_without_base_path(&format!(
                    "localPath: '{local_path}'
"
                )),
            );
            let before = std::fs::read_dir(&config_dir).expect("dir").count();
            for preview in [false, true] {
                let loaded = if preview {
                    super::load_config_for_preview(
                        config_path.to_str(),
                        workdir,
                        &InfobaseSelector::Default,
                    )
                } else {
                    load_config(config_path.to_str(), workdir, &InfobaseSelector::Default)
                };
                let error = loaded.expect_err("refused").to_string();
                assert!(error.contains(expected), "{local_path}: {error}");
                assert!(error.contains("localPath"), "{local_path}: {error}");
            }
            assert_eq!(
                std::fs::read_dir(&config_dir).expect("dir").count(),
                before,
                "{local_path}: the check writes nothing"
            );
        }
    }

    /// На Windows регистр пути не различается: `SRC` — тот же каталог, что набор `src`, а `WORK` —
    /// тот же, что `workPath: work`.
    #[cfg(windows)]
    #[test]
    fn a_local_path_spelled_in_another_case_is_the_same_directory() {
        for (local_path, expected) in [
            ("SRC", "holds the root of source-set 'main'"),
            ("WORK", "overlaps workPath"),
            ("Work/Inner", "overlaps workPath"),
        ] {
            let dir = tempdir().expect("tempdir");
            let config_dir = dir.path().join("project");
            let config_path = write_minimal_project_config(
                &config_dir,
                &minimal_config_without_base_path(&format!(
                    "localPath: '{local_path}'
"
                )),
            );
            let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
                .expect_err("refused")
                .to_string();
            assert!(error.contains(expected), "{local_path}: {error}");
        }
    }

    /// Ссылка на набор — тот же набор: проверка разрешает ссылки, ничего не создавая.
    #[cfg(unix)]
    #[test]
    fn a_local_path_through_a_link_to_a_set_is_refused() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            &minimal_config_without_base_path(
                "localPath: personal
",
            ),
        );
        std::os::unix::fs::symlink(config_dir.join("src"), config_dir.join("personal"))
            .expect("link");
        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .expect_err("refused")
            .to_string();
        assert!(
            error.contains("holds the root of source-set 'main'"),
            "{error}"
        );
    }

    #[test]
    fn a_local_path_over_the_standalone_exchange_directory_is_refused() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            "workPath: work
localPath: shared/personal
format: DESIGNER
source-set:
  - name: main
    type: CONFIGURATION
    path: src
",
        );
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:
  origin:
    connection: 'Srvr=srv:1541;Ref=demo'
    standalone:
      gate: srv:1543
      exchange:
        dir: shared
",
        )
        .expect("local overlay");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .expect_err("refused")
            .to_string();

        assert!(
            error.contains("localPath stays on the runner's side"),
            "{error}"
        );
    }

    fn load(
        config_path: &Path,
        selector: &InfobaseSelector,
    ) -> Result<super::LoadedConfig, ConfigLoadError> {
        load_config(config_path.to_str(), None, selector)
    }

    #[test]
    fn unlock_code_follows_only_the_selected_name() {
        let dir = tempdir().expect("tempdir");
        let config_path =
            write_minimal_project_config(dir.path(), &minimal_config_without_base_path(""));
        std::fs::write(
            dir.path().join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  origin:\n    unlock-code: ' код \"первый\" '\n  other:\n    connection: 'File=other'\n    unlock-code: second-code\n",
        )
        .expect("local overlay");
        for (selector, expected) in [
            (InfobaseSelector::Default, Some(" код \"первый\" ")),
            (InfobaseSelector::Name("other".into()), Some("second-code")),
            (InfobaseSelector::Connection("File=other".into()), None),
        ] {
            let config = load(&config_path, &selector).expect("load").config;
            assert_eq!(config.v8_connection().unlock_code.as_deref(), expected);
            let json = serde_json::to_string(&config).expect("json");
            let debug = format!("{config:?}");
            for secret in ["первый", "second-code"] {
                assert!(!json.contains(secret) && !debug.contains(secret));
            }
        }
    }

    #[test]
    fn unlock_code_conflict_is_refused_after_merging_layers() {
        let dir = tempdir().expect("tempdir");
        for arg in ["/UC raw-value", "/uc=raw-value", "/UCraw-value"] {
            let project = minimal_config_without_base_path("")
                .replace("File=build/ib", &format!("/F build/ib {arg}"));
            let config_path = write_minimal_project_config(dir.path(), &project);
            std::fs::write(
                dir.path().join(LOCAL_CONFIG_FILE_NAME),
                "infobases:\n  origin:\n    unlock-code: local-value\n",
            )
            .expect("local overlay");
            let error = load(&config_path, &InfobaseSelector::Default)
                .expect_err("two sources of /UC")
                .to_string();
            assert!(error.contains("unlock-code") && error.contains("/UC"));
            assert!(!error.contains("raw-value") && !error.contains("local-value"));
        }
    }

    /// Проектный `infobase:` и местная карта — одна база `origin`, слитая по полям, и
    /// одно предупреждение: о переезде секции в местный слой.
    #[test]
    fn the_project_synonym_and_the_local_map_merge_into_origin() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  origin:\n    user: Admin\n  test:\n    connection: \"File=build/test-ib\"\n",
        )
        .expect("local overlay");

        let loaded = load(&config_path, &InfobaseSelector::Default).expect("load config");

        let config = &loaded.config;
        assert_eq!(config.infobase_name.as_deref(), Some("origin"));
        assert_eq!(config.infobase.user.as_deref(), Some("Admin"));
        assert_eq!(
            config.infobase.connection,
            format!(
                "File={}",
                config.base_path.join("build").join("ib").display()
            )
        );
        assert_eq!(config.infobases.len(), 2, "{:?}", config.infobases.keys());
        assert_eq!(
            config.infobases["origin"].connection, config.infobase.connection,
            "the selected section is its declared entry"
        );
        assert_eq!(
            config.infobases["test"].connection,
            format!(
                "File={}",
                config.base_path.join("build").join("test-ib").display()
            ),
            "every declared section is normalized against the config dir"
        );
        assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
        assert!(
            loaded.warnings[0].contains("v8project.yaml"),
            "{:?}",
            loaded.warnings
        );
        assert!(
            loaded.warnings[0].contains("moves to v8project.local.yaml"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn a_config_without_the_synonym_loads_without_warnings() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            "workPath: work\nformat: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
        );
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  origin:\n    connection: \"File=build/ib\"\n",
        )
        .expect("local overlay");

        let loaded = load(&config_path, &InfobaseSelector::Default).expect("load config");

        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.config.infobase_name.as_deref(), Some("origin"));
    }

    #[test]
    fn a_name_selects_its_section_and_a_connection_string_selects_an_ad_hoc_base() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            "workPath: work\nformat: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
        );
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  origin:\n    connection: \"File=build/ib\"\n  test:\n    connection: \"Srvr=srv;Ref=erp_test\"\n    user: tester\n",
        )
        .expect("local overlay");

        let by_name = load(&config_path, &InfobaseSelector::Name("test".to_owned()))
            .expect("load config")
            .config;
        assert_eq!(by_name.infobase_name.as_deref(), Some("test"));
        assert_eq!(by_name.infobase.connection, "Srvr=srv;Ref=erp_test");
        assert_eq!(by_name.infobase.user.as_deref(), Some("tester"));

        let ad_hoc = load(
            &config_path,
            &InfobaseSelector::Connection("Srvr=ci;Ref=job-417".to_owned()),
        )
        .expect("load config")
        .config;
        assert_eq!(ad_hoc.infobase_name, None);
        assert_eq!(ad_hoc.infobase.connection, "Srvr=ci;Ref=job-417");
        assert_eq!(ad_hoc.infobase.user, None);
        assert_eq!(ad_hoc.infobases.len(), 2, "an ad hoc base is not declared");
    }

    #[test]
    fn a_null_map_in_the_local_layer_is_rejected() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(config_dir.join(LOCAL_CONFIG_FILE_NAME), "infobases: null\n")
            .expect("local overlay");

        let error = load(&config_path, &InfobaseSelector::Default).expect_err("null map");

        assert!(error.to_string().contains("null is not allowed"), "{error}");
    }

    /// Два написания одного ключа исполнителя в файле — отказ: в карте `serde` второе
    /// молча перебило бы первое, а через слияние слоёв местный слой так же молча перебил
    /// бы проектный выбор.
    #[test]
    fn both_spellings_of_one_provider_key_in_one_file_are_refused() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            &minimal_config_without_base_path("providers:\n  build: ibcmd\n  push: designer\n"),
        );

        let error = load(&config_path, &InfobaseSelector::Default).expect_err("two spellings");

        let message = error.to_string();
        assert!(message.contains("providers.build"), "{message}");
        assert!(message.contains("providers.push"), "{message}");
    }

    /// Три уровня учётных данных лежат в местном слое порознь: пользователь базы — в
    /// секции базы, администратор кластера и агент центрального сервера — в `cluster`;
    /// все шесть ключей секции доходят до модели рядом с `infobase.user`
    /// (`DEC.2026-09-21.THE-CLUSTER-SECTION-HOLDS-RAS-AND-TWO-ADMIN-LEVELS`).
    #[test]
    fn the_cluster_section_is_read_from_the_local_layer_next_to_the_infobase_user() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            "workPath: work\nformat: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
        );
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  origin:\n    connection: \"Srvr=srv:1541;Ref=demo\"\n    user: ib-admin\n    password: ib-secret\n    cluster:\n      ras: srv:1545\n      user: cluster-admin\n      password: cluster-secret\n      agent:\n        address: srv:1540\n        user: agent-admin\n        password: agent-secret\n",
        )
        .expect("local overlay");

        let loaded = load(&config_path, &InfobaseSelector::Default).expect("load config");

        let infobase = &loaded.config.infobase;
        assert_eq!(infobase.user.as_deref(), Some("ib-admin"));
        assert_eq!(infobase.password.as_deref(), Some("ib-secret"));
        let cluster = infobase.cluster.as_ref().expect("cluster section");
        assert_eq!(cluster.ras.as_deref(), Some("srv:1545"));
        assert_eq!(cluster.user.as_deref(), Some("cluster-admin"));
        assert_eq!(cluster.password.as_deref(), Some("cluster-secret"));
        let agent = cluster.agent.as_ref().expect("agent section");
        assert_eq!(agent.address.as_deref(), Some("srv:1540"));
        assert_eq!(agent.user.as_deref(), Some("agent-admin"));
        assert_eq!(agent.password.as_deref(), Some("agent-secret"));
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }

    /// Форма невыбранной секции проверяется и называет секцию по имени; среда — нет.
    #[test]
    fn every_declared_section_is_checked_for_form_and_named_when_wrong() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  prod:\n    connection: \"File=/srv/ib\"\n    dbms:\n      kind: PostgreSQL\n",
        )
        .expect("local overlay");

        let error = load(&config_path, &InfobaseSelector::Default).expect_err("prod is wrong");

        let message = error.to_string();
        assert!(message.contains("infobases.prod:"), "{message}");
        assert!(
            message.contains("infobase.dbms is not allowed for file-based"),
            "{message}"
        );
    }

    #[test]
    fn the_selector_reads_a_name_or_a_connection_string() {
        assert_eq!(InfobaseSelector::from_flag(None), InfobaseSelector::Default);
        assert_eq!(
            InfobaseSelector::from_flag(Some("  ")),
            InfobaseSelector::Default
        );
        assert_eq!(
            InfobaseSelector::from_flag(Some("ci-42")),
            InfobaseSelector::Name("ci-42".to_owned())
        );
        assert_eq!(
            InfobaseSelector::from_flag(Some("Srvr=srv;Ref=erp")),
            InfobaseSelector::Connection("Srvr=srv;Ref=erp".to_owned())
        );
        assert_eq!(
            InfobaseSelector::from_flag(Some("/S srv\\erp")),
            InfobaseSelector::Connection("/S srv\\erp".to_owned())
        );
    }

    #[test]
    fn load_config_rejects_project_identity_keys_in_local_overlay() {
        for key in ["source-set", "format"] {
            let dir = tempdir().expect("tempdir");
            let config_dir = dir.path().join("project");
            let config_path =
                write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
            let value = if key == "source-set" {
                "[]".to_owned()
            } else {
                "DESIGNER".to_owned()
            };
            std::fs::write(
                config_dir.join(LOCAL_CONFIG_FILE_NAME),
                format!("{key}: {value}\n"),
            )
            .expect("local overlay");

            let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
                .map(|loaded| loaded.config)
                .expect_err("forbidden local overlay key");

            assert!(
                error
                    .to_string()
                    .contains(&format!("cannot override project identity key '{key}'")),
                "{error}"
            );
        }
    }

    /// Снятый ключ отклоняется и в оверлее, и с той же подсказкой, что в основном файле.
    #[test]
    fn load_config_names_the_replacement_for_a_builder_key_in_the_local_overlay() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(config_dir.join(LOCAL_CONFIG_FILE_NAME), "builder: IBCMD\n")
            .expect("local overlay");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("builder is removed");

        assert!(
            error.to_string().contains("providers.<operation>"),
            "{error}"
        );
    }

    #[test]
    fn load_config_rejects_unsupported_top_level_keys_in_local_overlay() {
        for key in ["basePath", "build", "unknown"] {
            let dir = tempdir().expect("tempdir");
            let config_dir = dir.path().join("project");
            let config_path =
                write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
            std::fs::write(
                config_dir.join(LOCAL_CONFIG_FILE_NAME),
                format!("{key}: value\n"),
            )
            .expect("local overlay");

            let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
                .map(|loaded| loaded.config)
                .expect_err("unsupported local overlay key");

            assert!(
                error
                    .to_string()
                    .contains(&format!("does not support top-level key '{key}'")),
                "{error}"
            );
        }
    }

    #[test]
    fn load_config_rejects_local_overlay_as_primary_config() {
        let dir = tempdir().expect("tempdir");
        let local_path = dir.path().join(LOCAL_CONFIG_FILE_NAME);
        std::fs::write(&local_path, "workPath: local\n").expect("local overlay");

        let error = load_config(local_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("local overlay cannot be primary");

        assert!(error.to_string().contains("cannot be used as --config"));
    }

    #[test]
    fn load_config_rejects_legacy_keys_from_local_overlay() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "credentials:\n  user: Admin\n",
        )
        .expect("local overlay");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("reject legacy local key");

        assert!(matches!(
            error,
            ConfigLoadError::ValidationError(ConfigValidationError::LegacyTopLevelCredentials)
        ));
    }

    #[test]
    fn load_config_allows_local_null_for_optional_fields_only() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: \"File=build/ib\"\n  user: Admin\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
        );
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "infobase:\n  user: null\n",
        )
        .expect("local overlay");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.infobase.user, None);
    }

    #[test]
    fn a_local_overlay_cannot_unpin_a_declared_host_key() {
        // `null` в локальном слое — общий способ сбросить значение проекта. Для
        // отпечатка ключа это значило бы «снять сверку», причём молча и из файла,
        // которого нет в репозитории. Схема такое запрещает, и загрузчик тоже.
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: \"File=build/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\ntools:\n  designer_agent:\n    attach: 127.0.0.1:1543\n    base-dir: /tmp/agent\n    host-fingerprint: 'SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU'\n",
        );
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "tools:\n  designer_agent:\n    host-fingerprint: null\n",
        )
        .expect("local overlay");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("a declared fingerprint cannot be reset to null");

        assert!(
            error
                .to_string()
                .contains("local config overlay contains unsupported key or value"),
            "{error}"
        );
    }

    #[test]
    fn removed_agent_settings_are_unknown_in_both_layers() {
        for field in ["live: false", "live: true", "live-max: 3"] {
            let settings = format!("tools:\n  designer_agent:\n    {field}\n");
            let name = field.split_once(':').unwrap().0;
            for local in [false, true] {
                let dir = tempdir().expect("tempdir");
                let config_dir = dir.path().join("project");
                let path = write_minimal_project_config(
                    &config_dir,
                    &minimal_config_without_base_path(if local { "" } else { &settings }),
                );
                if local {
                    std::fs::write(config_dir.join(LOCAL_CONFIG_FILE_NAME), &settings).unwrap();
                }
                let error = load_config(path.to_str(), None, &InfobaseSelector::Default)
                    .map(|loaded| loaded.config)
                    .expect_err("removed agent setting");
                let message = error.to_string();
                assert!(
                    message.contains("unknown field") && message.contains(name),
                    "{field}, local={local}: {message}"
                );
            }
        }
    }

    #[test]
    fn load_config_rejects_local_null_for_required_fields() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(config_dir.join(LOCAL_CONFIG_FILE_NAME), "workPath: null\n")
            .expect("local overlay");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("required field cannot be reset to null");

        assert!(
            error
                .to_string()
                .contains("local config overlay contains unsupported key or value"),
            "{error}"
        );
    }

    #[test]
    fn load_config_rejects_legacy_source_set_purpose_key() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\nsource-set:\n  - name: main\n    purpose: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("reject legacy purpose key");

        assert!(
            error
                .to_string()
                .contains("config contains unsupported key or value"),
            "{error}"
        );
    }

    /// Ключ порога отклоняется по имени в проектном файле — в секции `push` и в прежней
    /// `build` без цикла синонима — и в местном слое; отказ говорит, что строку удалить,
    /// а полную загрузку даёт `push --full`.
    #[test]
    fn the_partial_load_threshold_key_is_refused_by_name() {
        for (section, file, body) in [
            ("push", "project", "push:\n  partialLoadThreshold: 20\n"),
            ("build", "project", "build:\n  partialLoadThreshold: 7\n"),
            ("push", "local", "push:\n  partialLoadThreshold: 20\n"),
            ("build", "local", "build:\n  partialLoadThreshold: 20\n"),
        ] {
            let dir = tempdir().expect("tempdir");
            let config_dir = dir.path().join("project");
            let project = if file == "project" { body } else { "" };
            let config_path = write_minimal_project_config(
                &config_dir,
                &minimal_config_without_base_path(project),
            );
            if file == "local" {
                std::fs::write(config_dir.join(LOCAL_CONFIG_FILE_NAME), body)
                    .expect("local overlay");
            }

            let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
                .map(|loaded| loaded.config)
                .expect_err("the threshold key must be refused");

            assert!(
                matches!(
                    error,
                    ConfigLoadError::ValidationError(
                        ConfigValidationError::PartialLoadThresholdKeyRemoved { section: named }
                    ) if named == section
                ),
                "{section} in the {file} file: {error}"
            );
            let message = error.to_string();
            assert!(
                message.contains(&format!("{section}.partialLoadThreshold")),
                "{message}"
            );
            assert!(message.contains("delete the line"), "{message}");
            assert!(message.contains("--full"), "{message}");
            assert!(!message.contains("synonym"), "{message}");
        }
    }

    /// Секция `push` без ключа порога по-прежнему принимается — пустой.
    #[test]
    fn an_empty_push_section_is_accepted() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path = write_minimal_project_config(
            &config_dir,
            &minimal_config_without_base_path("push: {}\n"),
        );

        load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .expect("an empty push section is accepted");
    }

    #[test]
    fn source_set_dependency_names_are_read_from_the_project_and_validated() {
        let dir = tempdir().expect("tempdir");
        let config = |dependency: &str| {
            format!(
                "format: DESIGNER\ninfobase:\n  connection: 'File=/tmp/ib'\nsource-set:\n  - {{ name: tests, type: EXTENSION, path: src/tests, dependsOn: [yaxunit] }}\n  - {{ name: yaxunit, type: EXTENSION, path: src/yaxunit, dependsOn: [{dependency}] }}\n  - {{ name: main, type: CONFIGURATION, path: src/cf }}\n"
            )
        };
        let config_path = write_minimal_project_config(dir.path(), &config("main"));
        let loaded =
            load_config_for_preview(config_path.to_str(), None, &InfobaseSelector::Default)
                .expect("load dependencies");
        assert_eq!(loaded.config.source_sets[0].depends_on, ["yaxunit"]);
        assert_eq!(loaded.config.source_sets[1].depends_on, ["main"]);
        assert!(loaded.config.source_sets[2].depends_on.is_empty());

        std::fs::write(&config_path, config("tests")).expect("write cyclic project");
        let error = load_config_for_preview(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("refuse a cyclic project");
        assert!(
            matches!(
                error,
                ConfigLoadError::ValidationError(
                    ConfigValidationError::InvalidSourceSetDependencies(_)
                )
            ),
            "{error}"
        );
        assert!(error.to_string().contains("tests -> yaxunit -> tests"));
    }

    #[test]
    fn load_config_reads_test_timeout_from_exact_yaml_key() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntests:\n  execution_timeout_seconds: 17\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.tests.execution_timeout_seconds, 17);
    }

    /// Наложение проходит тот же именной отказ, и раньше общего «ключ не поддержан»:
    /// автор локального файла должен узнать, куда переехал предел, а не что ключ лишний.
    #[test]
    fn local_overlay_refuses_the_retired_execution_timeout_key_by_name_too() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let config_path =
            write_minimal_project_config(&config_dir, &minimal_config_without_base_path(""));
        std::fs::write(
            config_dir.join(LOCAL_CONFIG_FILE_NAME),
            "execution_timeout: 300000\n",
        )
        .expect("local overlay");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("a retired key must be refused in the overlay as well");

        let message = error.to_string();
        assert!(
            message.contains("a command has no deadline"),
            "the overlay must get the named refusal, not the generic one: {message}"
        );
    }

    #[test]
    fn load_config_refuses_the_retired_execution_timeout_key_by_name() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nexecution_timeout: 4321\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("a retired key must be refused, not silently ignored");

        let message = error.to_string();
        assert!(
            message.contains("execution_timeout"),
            "the refusal must name the key the author wrote: {message}"
        );
        assert!(
            message.contains("a command has no deadline"),
            "the refusal must say why the key is gone: {message}"
        );
        assert!(
            message.contains("tools.edt_cli.command_timeout_ms"),
            "the refusal must name a step bound: {message}"
        );
    }

    #[test]
    fn load_config_rejects_top_level_execution_timeout_seconds() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "basePath: {}\nworkPath: {}\nexecution_timeout_seconds: 300\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
                base.display(),
                work.display()
            ),
        )
        .expect("write config");

        let err = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("expected legacy key error");

        assert!(matches!(
            err,
            ConfigLoadError::ValidationError(
                ConfigValidationError::LegacyTopLevelExecutionTimeoutSeconds
            )
        ));
    }

    #[test]
    fn load_config_normalizes_vanessa_paths_relative_to_config_dir() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        let features = dir.path().join("cfg").join("features");
        let va = dir.path().join("cfg").join("va");
        std::fs::create_dir_all(&src).expect("src dir");
        std::fs::create_dir_all(&features).expect("features dir");
        std::fs::create_dir_all(&va).expect("va dir");
        std::fs::write(va.join("runner.epf"), "epf").expect("epf");
        std::fs::write(va.join("params.json"), "{}").expect("params");
        let config_dir = dir.path().join("cfg");
        std::fs::create_dir_all(&config_dir).expect("config dir");
        let config_path = config_dir.join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  va:\n    epf_path: va/runner.epf\ntests:\n  va:\n    params_path: va/params.json\n    profile: smoke\n    profiles:\n      smoke:\n        feature_path: features\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: ../base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(
            config.tools.va.epf_path.expect("epf"),
            canonical(&config_dir).join("va/runner.epf")
        );
        assert_eq!(
            config.tests.va.params_path.expect("params"),
            canonical(&config_dir).join("va/params.json")
        );
        assert_eq!(
            config
                .tests
                .va
                .profiles
                .get("smoke")
                .and_then(|profile| profile.feature_path.clone())
                .expect("feature path"),
            canonical(&config_dir).join("features")
        );
    }

    #[test]
    fn load_config_absolutizes_relative_core_paths_from_config_dir() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let base = config_dir.join("sources");
        std::fs::create_dir_all(&base).expect("base dir");
        let config_path = config_dir.join("v8project.yaml");
        std::fs::write(
            &config_path,
            "workPath: build\nformat: DESIGNER\ninfobase:\n  connection: \"File=build/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\n",
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        let canonical_config_dir = canonical(&config_dir);
        assert_eq!(config.base_path, canonical_config_dir);
        assert_eq!(config.work_path, config.base_path.join("build"));
        assert_eq!(
            config.infobase.connection,
            format!(
                "File={}",
                config.base_path.join("build").join("ib").display()
            )
        );
    }

    /// Путь к утилите и к ключу агента считается от каталога конфига, а не от рабочего
    /// каталога процесса; голое имя EDT остаётся именем — его ищет локатор.
    #[test]
    fn tool_paths_resolve_from_the_config_directory() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        std::fs::create_dir_all(config_dir.join("sources")).expect("base dir");
        let config_path = config_dir.join("v8project.yaml");
        let project = "workPath: build\nformat: DESIGNER\ninfobase:\n  connection: \"File=build/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\n";

        std::fs::write(
            &config_path,
            format!("{project}tools:\n  edt_cli:\n    path: ./tools/edt/1cedtcli\n  designer_agent:\n    host-key: keys/agent_host\n"),
        )
        .expect("write managed config");
        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load managed config");
        let config_dir = canonical(&config_dir);
        assert_eq!(
            config.tools.edt_cli.path,
            Some(config_dir.join("tools").join("edt").join("1cedtcli"))
        );
        assert_eq!(
            config.tools.designer_agent.host_key,
            Some(config_dir.join("keys").join("agent_host"))
        );

        std::fs::write(
            &config_path,
            format!("{project}tools:\n  edt_cli:\n    path: 1cedtcli\n  designer_agent:\n    attach: 127.0.0.1:1543\n    base-dir: agent\n"),
        )
        .expect("write attached config");
        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load attached config");
        assert_eq!(
            config.tools.edt_cli.path,
            Some(std::path::PathBuf::from("1cedtcli"))
        );
        assert_eq!(
            config.tools.designer_agent.base_dir,
            Some(config_dir.join("agent"))
        );
    }

    #[test]
    fn spaced_file_parameters_use_the_project_directory_for_runtime_and_memory() {
        use crate::platform::connection::V8Connection;
        let dir = tempdir().expect("tempdir");
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join("sources")).expect("source");
        let config_path = project.join("v8project.yaml");
        for connection in ["File=db", "File = db", "fIlE  =  'db'"] {
            std::fs::write(&config_path, format!(
                "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: \"{connection}\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\n"
            )).expect("config");
            let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
                .expect("load")
                .config;
            let runtime = config.v8_connection();
            let expected = canonical(&project).join("db");
            assert_eq!(runtime.file_path(), expected.to_str(), "{connection}");
            let absolute =
                V8Connection::from_connection_string(&format!("File={}", expected.display()));
            assert_eq!(
                runtime.snapshot_identity(&config.base_path),
                absolute.snapshot_identity(&config.base_path)
            );
        }
    }

    #[test]
    fn a_file_path_keeps_its_semicolons_when_resolved_from_yaml() {
        let root = tempdir().expect("tempdir");
        let project = root.path().join("project;copy");
        for (connection, name) in [
            ("File=db;Locale=ru;", "db"),
            (r#"File="db;copy";Locale=ru;"#, "db;copy"),
            (r#"File='db";copy';Locale=ru;"#, r#"db";copy"#),
        ] {
            let expected = project.join(name);
            let normalized = super::normalize_connection_string(connection, &project);
            assert_eq!(
                normalized,
                format!(
                    r#"File="{}";Locale=ru;"#,
                    expected.to_string_lossy().replace('"', "\"\"")
                )
            );
            assert_eq!(
                crate::platform::connection::V8Connection::from_connection_string(&normalized)
                    .file_path(),
                expected.to_str()
            );
        }
    }

    #[test]
    fn load_config_preserves_server_connection_string() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let base = config_dir.join("sources");
        std::fs::create_dir_all(&base).expect("base dir");
        let config_path = config_dir.join("v8project.yaml");
        std::fs::write(
            &config_path,
            "workPath: build\nformat: DESIGNER\ninfobase:\n  connection: \"Srvr=cluster:1541;Ref=demo\"\n  dbms:\n    kind: PostgreSQL\n    server: localhost\n    name: demo\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\n",
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.infobase.connection, "Srvr=cluster:1541;Ref=demo");
    }

    #[test]
    fn load_config_rejects_legacy_top_level_connection_key() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "basePath: {}\nworkPath: {}\nformat: DESIGNER\nconnection: \"File=/tmp/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
                base.display(),
                work.display()
            ),
        )
        .expect("write config");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("reject legacy connection");

        assert!(error
            .to_string()
            .contains("legacy top-level key 'connection'"));
    }

    #[test]
    fn load_config_rejects_the_removed_mcp_section() {
        let dir = tempdir().expect("tempdir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            "workPath: work\nformat: DESIGNER\ninfobase:\n  connection: \"File=build/ib\"\nmcp:\n  client:\n    port: 9874\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
        )
        .expect("write config");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("reject unknown mcp section");

        assert!(error.to_string().contains("unknown field `mcp`"), "{error}");
    }

    #[test]
    fn load_config_rejects_legacy_tests_va_epf_path() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "basePath: {}\nworkPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntests:\n  va:\n    epf_path: /tmp/vanessa.epf\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
                base.display(),
                work.display()
            ),
        )
        .expect("write config");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("reject legacy va epf");

        assert!(error.to_string().contains("use tools.va.epf_path"));
    }

    #[test]
    fn load_config_rejects_mixed_new_and_legacy_infobase_keys() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "basePath: {}\nworkPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ncredentials:\n  password: secret\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n",
                base.display(),
                work.display()
            ),
        )
        .expect("write config");

        let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect_err("reject legacy credentials");

        assert!(error
            .to_string()
            .contains("legacy top-level key 'credentials'"));
    }

    #[test]
    fn a_managed_standalone_without_a_running_server_has_no_address_and_keeps_its_memory_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = managed_standalone_config(dir.path());
        super::project_managed_standalone(&mut config, &super::ConfigValidationMode::Full).unwrap();
        assert!(config.infobase.connection.is_empty());
        assert_eq!(
            config.infobase.memory_address(dir.path()).as_deref(),
            Some("managed:origin")
        );
    }

    #[test]
    fn a_managed_cluster_keeps_its_memory_by_name_whatever_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = managed_standalone_config(dir.path());
        config.infobase.standalone = None;
        config.infobase.cluster = Some(crate::config::model::InfobaseClusterConfig {
            managed: Some(crate::config::model::ManagedServerConfig {
                name: Some("demo".to_owned()),
                db_path: None,
            }),
            ..Default::default()
        });
        super::project_managed_cluster(
            &mut config,
            &super::ConfigValidationMode::Inspecting { preview: false },
        )
        .unwrap();
        assert_eq!(config.infobase.connection, "Srvr=127.0.0.1;Ref=demo");
        assert_eq!(
            config.infobase.memory_address(dir.path()).as_deref(),
            Some("managed:origin"),
            "the memory is bound to the name, not to Srvr= and its regport"
        );
    }

    #[test]
    fn infobase_create_sees_the_managed_standalone_as_its_file_base_with_the_same_memory() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = managed_standalone_config(dir.path());
        super::project_managed_standalone(
            &mut config,
            &super::ConfigValidationMode::InfobaseCreate { preview: false },
        )
        .unwrap();
        assert!(config.infobase.standalone.is_none());
        assert!(config.infobase.connection.starts_with("File="));
        assert_eq!(
            config.infobase.memory_address(dir.path()).as_deref(),
            Some("managed:origin")
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_running_cluster_without_its_base_or_postgres_names_the_next_command() {
        use crate::platform::ragent::ClusterPorts;
        use crate::platform::service_record::{
            stand_machine_fingerprint, write_json, ClusterPins, RecordState, ServicePaths,
            ServiceRecord,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut config = managed_standalone_config(dir.path());
        config.infobase.standalone = None;
        config.infobase.cluster = Some(crate::config::model::InfobaseClusterConfig {
            managed: Some(crate::config::model::ManagedServerConfig {
                name: Some("demo".to_owned()),
                db_path: None,
            }),
            ..Default::default()
        });
        config.infobase.dbms = Some(crate::config::model::InfobaseDbmsConfig {
            managed: Some(crate::config::model::ManagedDbmsConfig::default()),
            name: Some("demo_data".to_owned()),
            ..Default::default()
        });
        let paths = ServicePaths::new(
            &config.local_dir(),
            "origin",
            crate::platform::service_record::StandService::Cluster,
        );
        let pid = std::process::id();
        let facts = crate::platform::service::process_facts(pid).unwrap();
        let mut pins = ClusterPins {
            ports: ClusterPorts::from_first(24000),
            registry: "registry-24001".to_owned(),
            registered: false,
            previous: None,
            debug: false,
        };
        write_json(&paths.pins(), &pins).unwrap();
        write_json(
            &paths.record(),
            &ServiceRecord {
                state: RecordState::Running,
                pid: Some(pid),
                started: Some(facts.started),
                image: Some(facts.image),
                machine: stand_machine_fingerprint(),
                starter: None,
                port: 24000,
                explicit: true,
                bin: std::path::PathBuf::from("ragent"),
                version: None,
                agent: None,
                location: paths.location(),
            },
        )
        .unwrap();
        let project = |config: &mut crate::config::model::AppConfig| {
            super::project_managed_cluster(config, &super::ConfigValidationMode::Full)
        };
        let refused = project(&mut config.clone()).unwrap_err();
        assert!(refused.to_string().contains("dbms start"), "{refused}");
        config.infobase.dbms.as_mut().unwrap().managed = None;
        let refused = project(&mut config.clone()).unwrap_err();
        assert!(refused.to_string().contains("infobase create"), "{refused}");
        pins.registered = true;
        write_json(&paths.pins(), &pins).unwrap();
        project(&mut config).unwrap();
        assert_eq!(config.infobase.connection, "Srvr=127.0.0.1:24001;Ref=demo");
        assert!(config.infobase.connection_projected);
    }

    #[cfg(windows)]
    #[test]
    fn a_running_server_gives_the_target_its_addresses() {
        use crate::platform::ibsrv::ServerPorts;
        use crate::platform::service_record::{
            stand_machine_fingerprint, write_json, RecordState, ServicePaths, ServiceRecord,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut config = managed_standalone_config(dir.path());
        let paths = ServicePaths::new(
            &config.local_dir(),
            "origin",
            crate::platform::service_record::StandService::Standalone,
        );
        let pid = std::process::id();
        let facts = crate::platform::service::process_facts(pid).unwrap();
        write_json(&paths.pins(), &ServerPorts::from_first(24000)).unwrap();
        write_json(
            &paths.record(),
            &ServiceRecord {
                state: RecordState::Running,
                pid: Some(pid),
                started: Some(facts.started),
                image: Some(facts.image),
                machine: stand_machine_fingerprint(),
                starter: None,
                port: 24000,
                explicit: true,
                bin: std::path::PathBuf::from("ibsrv"),
                version: None,
                agent: None,
                location: paths.location(),
            },
        )
        .unwrap();
        super::project_managed_standalone(&mut config, &super::ConfigValidationMode::Full).unwrap();
        assert_eq!(config.infobase.connection, "Srvr=127.0.0.1:24000;Ref=demo");
        let standalone = config.infobase.standalone.as_ref().unwrap();
        assert_eq!(standalone.gate.as_deref(), Some("127.0.0.1:24001"));
        assert!(standalone.exchange.is_some());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn infobase_create_is_refused_under_the_running_server() {
        use crate::platform::ibsrv::ServerPorts;
        use crate::platform::service_record::{
            stand_machine_fingerprint, write_json, RecordState, ServicePaths, ServiceRecord,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut config = managed_standalone_config(dir.path());
        let paths = ServicePaths::new(
            &config.local_dir(),
            "origin",
            crate::platform::service_record::StandService::Standalone,
        );
        let pid = std::process::id();
        let facts = crate::platform::service::process_facts(pid).unwrap();
        write_json(&paths.pins(), &ServerPorts::from_first(24000)).unwrap();
        write_json(
            &paths.record(),
            &ServiceRecord {
                state: RecordState::Running,
                pid: Some(pid),
                started: Some(facts.started),
                image: Some(facts.image),
                machine: stand_machine_fingerprint(),
                starter: None,
                port: 24000,
                explicit: true,
                bin: std::path::PathBuf::from("ibsrv"),
                version: None,
                agent: None,
                location: paths.location(),
            },
        )
        .unwrap();
        #[cfg(target_os = "macos")]
        {
            let refused =
                super::project_managed_standalone(&mut config, &super::ConfigValidationMode::Full)
                    .unwrap_err();
            assert!(matches!(refused, super::ConfigLoadError::ValidationError(
                super::ConfigValidationError::ManagedTargetMismatch(id)) if id == pid));
            assert!(config.infobase.connection.is_empty());
            assert!(config.infobase.standalone.as_ref().unwrap().gate.is_none());
        }
        let refused = super::project_managed_standalone(
            &mut config,
            &super::ConfigValidationMode::InfobaseCreate { preview: false },
        )
        .unwrap_err();
        assert!(refused.to_string().contains("standalone stop"), "{refused}");
    }

    /// Стенд базы в общем `localPath` принадлежит другому проекту — работает он или нет. Рабочая
    /// команда над ним и `infobase create` файловой базы автономного сервера отказывают
    /// `workspace_busy`, называя тот проект, а не советуют `cluster start` или
    /// `standalone start`; `status` по-прежнему показывает память.
    #[test]
    fn a_working_command_names_the_project_owning_a_shared_stand() {
        use crate::platform::service_record::{ServicePaths, StandService};
        use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};
        let dir = tempfile::tempdir().unwrap();
        let owner = dir.path().join("owner");
        std::fs::create_dir_all(&owner).unwrap();
        let mut config = managed_standalone_config(dir.path());
        let mut owner_local = config.clone();
        owner_local.base_path = owner.clone();
        ServicePaths::new(&owner_local.local_dir(), "origin", StandService::Standalone)
            .prepare()
            .unwrap();
        let busy = |error: super::ConfigLoadError| {
            assert!(
                matches!(error, super::ConfigLoadError::StandOfAnotherProject(_)),
                "{error}"
            );
            let message = error.to_string();
            assert!(message.contains(&owner.display().to_string()), "{message}");
            let error = UseCaseError::from(crate::support::error::AppError::from(error));
            assert_eq!(error.kind(), UseCaseErrorKind::WorkspaceBusy);
        };
        for mode in [
            super::ConfigValidationMode::Full,
            super::ConfigValidationMode::InfobaseCreate { preview: false },
        ] {
            busy(super::project_managed_standalone(&mut config.clone(), &mode).unwrap_err());
        }
        super::project_managed_standalone(
            &mut config.clone(),
            &super::ConfigValidationMode::Inspecting { preview: false },
        )
        .unwrap();

        config.infobase.standalone = None;
        config.infobase.cluster = Some(crate::config::model::InfobaseClusterConfig {
            managed: Some(crate::config::model::ManagedServerConfig {
                name: Some("demo".to_owned()),
                db_path: None,
            }),
            ..Default::default()
        });
        for mode in [
            super::ConfigValidationMode::Full,
            super::ConfigValidationMode::InfobaseCreate { preview: false },
        ] {
            busy(super::project_managed_cluster(&mut config.clone(), &mode).unwrap_err());
        }
    }

    fn managed_standalone_config(dir: &Path) -> crate::config::model::AppConfig {
        std::fs::write(
            dir.join("v8project.yaml"),
            "workPath: work\nformat: DESIGNER\nsource-set: []\n",
        )
        .unwrap();
        let mut infobase = crate::config::model::InfobaseConfig::file(String::new());
        infobase.standalone = Some(crate::config::model::StandaloneConfig {
            managed: Some(crate::config::model::ManagedServerConfig {
                name: Some("demo".to_owned()),
                db_path: Some(dir.join("ib")),
            }),
            gate: None,
            host_fingerprint: None,
            exchange: None,
        });
        crate::config::model::AppConfig {
            local_path: dir.join(".local"),
            base_path: dir.to_path_buf(),
            work_path: dir.join("work"),
            format: crate::config::model::SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase,
            infobases: Default::default(),
            infobase_name: Some("origin".to_owned()),
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: Vec::new(),
            tools: Default::default(),
            tests: Default::default(),
        }
    }

    #[test]
    fn load_config_absolutizes_raw_file_connection_from_config_dir() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("project");
        let base = config_dir.join("sources");
        std::fs::create_dir_all(&base).expect("base dir");
        let config_path = config_dir.join("v8project.yaml");
        std::fs::write(
            &config_path,
            "workPath: build\nformat: DESIGNER\ninfobase:\n  connection: '/F \"build/my ib\"'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: sources\n",
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(
            config.v8_connection().file_path(),
            Some(
                canonical(&config_dir)
                    .join("build")
                    .join("my ib")
                    .to_string_lossy()
                    .as_ref()
            )
        );
    }

    #[test]
    fn load_config_reads_client_mcp_and_edt_timeouts() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        let extension_src = dir.path().join("exts").join("client-mcp");
        std::fs::create_dir_all(&src).expect("src dir");
        std::fs::create_dir_all(&extension_src).expect("extension dir");
        std::fs::write(
            extension_src.join("Configuration.xml"),
            "<Configuration><ConfigurationExtensionPurpose>Extension</ConfigurationExtensionPurpose></Configuration>",
        )
        .expect("extension marker");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  client_mcp:\n    port: 9874\n    wait_ready_timeout_ms: 4321\n    extension:\n      name: client_mcp\n      source:\n        path: exts/client-mcp\n        format: DESIGNER\n  enterprise:\n    additional-launch-keys:\n      - /TESTMANAGER\n  edt_cli:\n    interactive-mode: true\n    startup_timeout_ms: 1234\n    command_timeout_ms: 5678\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.tools.client_mcp.port, Some(9874));
        assert_eq!(config.tools.client_mcp.wait_ready_timeout_ms, Some(4321));
        assert_eq!(
            config.tools.enterprise.additional_launch_keys,
            vec!["/TESTMANAGER".to_owned()]
        );
        assert!(config.tools.edt_cli.interactive_mode);
        assert_eq!(config.tools.edt_cli.startup_timeout_ms, 1234);
        assert_eq!(config.tools.edt_cli.command_timeout_ms, 5678);
        let extension = config
            .tools
            .client_mcp
            .extension
            .expect("client mcp extension");
        assert_eq!(extension.name, "client_mcp");
        assert_eq!(
            extension.source().expect("source").path,
            canonical(dir.path()).join("exts").join("client-mcp")
        );
    }

    #[test]
    fn load_config_rejects_client_mcp_extension_with_multiple_or_missing_inputs() {
        for (case, extension_body) in [
            (
                "both",
                "      name: client_mcp\n      source:\n        path: ext\n      artifact:\n        path: ext.cfe\n",
            ),
            ("neither", "      name: client_mcp\n"),
        ] {
            let dir = tempdir().expect("tempdir");
            let base = dir.path().join("base");
            let work = dir.path().join("work");
            let src = base.join("src");
            std::fs::create_dir_all(&src).expect("src dir");
            let config_path = dir.path().join(format!("{case}.yaml"));
            std::fs::write(
                &config_path,
                format!(
                    "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  client_mcp:\n    extension:\n{extension_body}source-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                    work.display()
                ),
            )
            .expect("write config");

            let error = load_config(config_path.to_str(), None, &InfobaseSelector::Default).map(|loaded| loaded.config)
                .expect_err("invalid extension input should fail");

            assert!(
                error
                    .to_string()
                    .contains("must specify exactly one of source or artifact"),
                "{error}"
            );
        }
    }

    #[test]
    fn load_config_accepts_enterprise_additional_launch_keys() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");

        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  enterprise:\n    additional-launch-keys:\n      - /TESTMANAGER\n      - /TCUser\n      - ci-user\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");
        assert_eq!(
            config.tools.enterprise.additional_launch_keys,
            vec![
                "/TESTMANAGER".to_owned(),
                "/TCUser".to_owned(),
                "ci-user".to_owned()
            ]
        );
    }

    #[test]
    fn load_config_rejects_removed_config_aliases() {
        let cases = [
            ("executionTimeout", "executionTimeout: 300000\n"),
            ("execution_timeout_ms", "execution_timeout_ms: 300000\n"),
            (
                "edt-cli",
                "tools:\n  edt-cli:\n    startup_timeout_ms: 2222\n",
            ),
            (
                "additional_launch_keys",
                "tools:\n  enterprise:\n    additional_launch_keys:\n      - /TESTMANAGER\n",
            ),
            (
                "additionalLaunchKeys",
                "tools:\n  enterprise:\n    additionalLaunchKeys:\n      - /TESTMANAGER\n",
            ),
            (
                "startup-timeout-ms",
                "tools:\n  edt_cli:\n    startup-timeout-ms: 2222\n",
            ),
            (
                "command-timeout-ms",
                "tools:\n  edt_cli:\n    command-timeout-ms: 3333\n",
            ),
        ];

        for (name, extra_yaml) in cases {
            let dir = tempdir().expect("tempdir");
            let base = dir.path().join("base");
            let work = dir.path().join("work");
            let src = base.join("src");
            std::fs::create_dir_all(&src).expect("src dir");
            let config_path = dir.path().join(format!("{name}.yaml"));
            std::fs::write(
                &config_path,
                format!(
                    "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\n{extra_yaml}source-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                    work.display()
                ),
            )
            .expect("write config");

            load_config(config_path.to_str(), None, &InfobaseSelector::Default)
                .map(|loaded| loaded.config)
                .expect_err(&format!("{name} alias must be rejected"));
        }
    }

    #[test]
    fn load_config_uses_edt_timeout_defaults_when_sections_are_omitted() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.tools.edt_cli.startup_timeout_ms, 300_000);
        assert_eq!(config.tools.edt_cli.command_timeout_ms, 300_000);
    }

    #[test]
    fn load_config_accepts_canonical_edt_timeout_keys() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  edt_cli:\n    startup_timeout_ms: 2222\n    command_timeout_ms: 3333\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(config.tools.edt_cli.startup_timeout_ms, 2222);
        assert_eq!(config.tools.edt_cli.command_timeout_ms, 3333);
    }

    #[test]
    fn load_config_reads_edt_version_hint_fields() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  platform:\n    version: 8.3.27.1859\n  edt_cli:\n    path: 1c-edt-2025.2.3\n    version: 1c-edt-2025.2.3\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert_eq!(
            config.tools.platform.version,
            crate::platform::locator::PlatformVersionSetting::parse("8.3.27.1859")
        );
        assert_eq!(
            config.tools.edt_cli.path.as_deref(),
            Some(std::path::Path::new("1c-edt-2025.2.3"))
        );
        assert_eq!(
            config.tools.edt_cli.version.as_deref(),
            Some("1c-edt-2025.2.3")
        );
    }

    /// `tools.platform.version` разбирается при загрузке: `sources` становится типом, а
    /// значение, которое не маска и не `sources`, — отказ загрузки.
    #[test]
    fn load_config_parses_the_platform_version_once() {
        let dir = tempdir().expect("tempdir");
        let src = dir.path().join("base").join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        let write = |version: &str| {
            std::fs::write(
                &config_path,
                format!(
                    "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  platform:\n    version: {version}\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                    dir.path().join("work").display()
                ),
            )
            .expect("write config");
        };

        write("sources");
        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");
        assert_eq!(
            config.tools.platform.version,
            Some(crate::platform::locator::PlatformVersionSetting::Sources)
        );

        write("'8'");
        let Err(error) = load_config(config_path.to_str(), None, &InfobaseSelector::Default) else {
            panic!("an invalid version is refused");
        };
        assert!(
            error
                .to_string()
                .contains("platform version must use format"),
            "{error}"
        );
    }

    #[test]
    fn snapshot_platform_from_sources_is_in_memory_and_preserves_an_explicit_version() {
        use crate::platform::locator::PlatformVersionSetting;

        let dir = tempdir().expect("tempdir");
        let project = dir.path().join("project");
        let local = "infobases:\n  origin:\n    connection: File=build/ib\n";
        let primary = "workPath: work\nformat: DESIGNER\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src\n";
        let config_path = write_minimal_project_config(&project, primary);
        let local_path = project.join(LOCAL_CONFIG_FILE_NAME);
        std::fs::write(&local_path, local).unwrap();
        let load = |from_sources| {
            super::load_config_for_snapshot_pull(
                config_path.to_str(),
                None,
                &InfobaseSelector::Default,
                from_sources,
                false,
            )
            .expect("read-only snapshot configuration")
            .config
            .tools
            .platform
            .version
        };

        assert_eq!(load(false), None);
        assert_eq!(load(true), Some(PlatformVersionSetting::Sources));
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), primary);
        assert_eq!(std::fs::read_to_string(&local_path).unwrap(), local);
        assert!(!project.join("work").exists());

        let pinned = format!("{primary}tools:\n  platform:\n    version: 8.3.27.1859\n");
        std::fs::write(&config_path, &pinned).unwrap();
        assert_eq!(load(true), PlatformVersionSetting::parse("8.3.27.1859"));
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), pinned);
    }

    #[test]
    fn load_config_defaults_platform_strict_to_false() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");

        assert!(!config.tools.platform.strict);
    }

    #[test]
    fn load_config_accepts_strict_platform_without_path() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  platform:\n    strict: true\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("strict without path");

        assert!(config.tools.platform.strict);
        assert!(config.tools.platform.path.is_none());
    }

    #[test]
    fn load_config_normalizes_relative_platform_path_against_config_directory() {
        let dir = tempdir().expect("tempdir");
        let base = dir.path().join("base");
        let work = dir.path().join("work");
        let src = base.join("src");
        std::fs::create_dir_all(&src).expect("src dir");
        let config_path = dir.path().join("v8project.yaml");
        std::fs::write(
            &config_path,
            format!(
                "workPath: {}\nformat: DESIGNER\ninfobase:\n  connection: \"File=/tmp/ib\"\ntools:\n  platform:\n    path: platform/bin\n    strict: false\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: base/src\n",
                work.display()
            ),
        )
        .expect("write config");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .map(|loaded| loaded.config)
            .expect("load config");
        let config_dir = canonical(dir.path());
        let expected = config_dir.join("platform").join("bin");

        assert_eq!(
            config.tools.platform.path.as_deref().map(Path::as_os_str),
            Some(expected.as_os_str())
        );
    }

    /// Объявленные базы проекта читаются из обоих его файлов: карта местного слоя и
    /// прежний ключ проектного файла, пути — от его каталога; без файлов — ничего, а слой,
    /// который не разобрать, — ошибка, а не «ничего не объявляет».
    #[test]
    fn declared_infobases_come_from_both_files_with_paths_from_the_project() {
        let dir = tempdir().expect("tempdir");
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).expect("project");
        let project = canonical(&project);
        assert!(
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref())
                .expect("no files")
                .is_empty()
        );

        std::fs::write(
            project.join("v8project.yaml"),
            "workPath: build\ninfobase:\n  connection: 'File=build/ib'\n",
        )
        .expect("project file");
        std::fs::write(
            project.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  test:\n    connection: 'File=other/ib'\n",
        )
        .expect("local layer");
        let declared =
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref())
                .expect("declared");
        assert_eq!(
            declared.keys().map(String::as_str).collect::<Vec<_>>(),
            ["origin", "test"]
        );
        assert_eq!(
            declared["origin"].connection,
            format!("File={}", project.join("build").join("ib").display())
        );

        std::fs::write(project.join(LOCAL_CONFIG_FILE_NAME), "infobases: [\n").expect("broken");
        assert!(
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref())
                .is_err()
        );
    }

    /// Проектный файл объявлений — тот, которым загружен конфиг (`--config other.yaml`), а не
    /// только `v8project.yaml`; имя, которое не один компонент пути, или имя местного слоя —
    /// ошибка (#638).
    #[test]
    fn declared_infobases_read_the_project_file_named_by_the_config() {
        let dir = tempdir().expect("tempdir");
        let project = canonical(dir.path());
        std::fs::write(
            project.join("other.yaml"),
            "workPath: build\ninfobase:\n  connection: 'File=build/ib'\n",
        )
        .expect("project file");

        let declared =
            super::load_declared_infobases(&project, "other.yaml".as_ref()).expect("declared");
        assert_eq!(
            declared["origin"].connection,
            format!("File={}", project.join("build").join("ib").display())
        );
        assert!(
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref())
                .expect("no v8project.yaml")
                .is_empty()
        );
        for name in ["nested/other.yaml", "..", LOCAL_CONFIG_FILE_NAME] {
            assert!(
                super::load_declared_infobases(&project, name.as_ref()).is_err(),
                "{name}"
            );
        }
    }

    /// Имя проектного файла из --config используется и в исходной копии.
    #[test]
    fn the_loaded_config_names_its_project_file() {
        let dir = tempdir().expect("tempdir");
        let config_path = dir.path().join("other.yaml");
        std::fs::write(&config_path, minimal_config_without_base_path("")).expect("config");
        std::fs::create_dir_all(dir.path().join("src")).expect("sources");

        let config = load_config(config_path.to_str(), None, &InfobaseSelector::Default)
            .expect("load config")
            .config;

        assert_eq!(config.project_file, "other.yaml");
    }

    #[test]
    fn a_project_file_cannot_select_an_external_debugger() {
        let project = serde_yaml::from_str(
            "infobase: {connection: 'File=ib', debug: {url: 'http://127.0.0.1:15000'}}",
        )
        .unwrap();
        assert!(matches!(
            super::reject_local_keys_in_project_file(&project),
            Err(
                crate::config::validate::ConfigValidationError::InfobaseDebugBelongsToTheLocalLayer
            )
        ));
    }

    #[cfg(unix)]
    #[test]
    fn declared_infobases_refuse_a_primary_aba_around_a_missing_local_layer() {
        use super::DeclaredReadPoint;
        use std::fs;
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        fs::write(&primary, "format: DESIGNER\n").unwrap();
        fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
        let old_primary = fs::read(&primary).unwrap();
        let captured_identity = crate::support::path::filesystem_object_identity(&primary).unwrap();
        let during = project.clone();
        let result = super::with_declared_read_hook(
            move |point| match point {
                DeclaredReadPoint::ProjectCaptured => {
                    fs::rename(&primary, during.join("previous-primary")).unwrap();
                    fs::write(&primary, "null\n").unwrap();
                    fs::rename(&local, during.join("previous-local")).unwrap();
                }
                DeclaredReadPoint::LocalCaptured => {
                    fs::remove_file(&primary).unwrap();
                    fs::write(&primary, &old_primary).unwrap();
                    fs::rename(during.join("previous-local"), &local).unwrap();
                    assert_ne!(
                        crate::support::path::filesystem_object_identity(&primary).unwrap(),
                        captured_identity
                    );
                }
                DeclaredReadPoint::BeforeRecheck | DeclaredReadPoint::AfterProjectRecheck => {}
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(
            matches!(result, Err(ConfigLoadError::ReadError(_))),
            "a mixed snapshot must not report that the project stopped declaring its base"
        );
    }

    #[test]
    fn declared_infobases_refuse_an_absence_that_was_restored_before_recheck() {
        use super::DeclaredReadPoint;
        use std::fs;
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        fs::write(&primary, "format: DESIGNER\n").unwrap();
        fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
        let during = project.clone();
        let result = super::with_declared_read_hook(
            move |point| match point {
                DeclaredReadPoint::ProjectCaptured => {
                    fs::rename(&local, during.join("previous-local")).unwrap();
                }
                DeclaredReadPoint::LocalCaptured => {
                    fs::rename(during.join("previous-local"), &local).unwrap();
                }
                DeclaredReadPoint::BeforeRecheck | DeclaredReadPoint::AfterProjectRecheck => {}
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(
            matches!(result, Err(ConfigLoadError::ReadError(_))),
            "a transient local absence cannot hide a declared base"
        );
    }

    #[cfg(unix)]
    #[test]
    fn declared_infobases_refuse_a_rewrite_of_the_captured_local_file() {
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        std::fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
        let result = super::with_declared_read_hook(
            move |point| {
                if matches!(point, super::DeclaredReadPoint::BeforeRecheck) {
                    std::fs::write(&local, "infobases: {}\n").unwrap();
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(matches!(result, Err(ConfigLoadError::ReadError(_))));
    }

    #[cfg(unix)]
    #[test]
    fn declared_infobases_refuse_replacing_a_primary_with_identical_bytes() {
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let bytes = b"format: DESIGNER\n";
        std::fs::write(&primary, bytes).unwrap();
        let result = super::with_declared_read_hook(
            move |point| {
                if matches!(point, super::DeclaredReadPoint::BeforeRecheck) {
                    std::fs::remove_file(&primary).unwrap();
                    std::fs::write(&primary, bytes).unwrap();
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(
            matches!(result, Err(ConfigLoadError::ReadError(_))),
            "equal bytes on a replacement inode are not the captured file"
        );
    }

    #[cfg(unix)]
    #[test]
    fn declared_infobases_refuse_a_rewrite_even_when_bytes_and_mtime_are_restored() {
        use std::io::{Seek, SeekFrom, Write};
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let bytes = b"format: DESIGNER\n";
        std::fs::write(&primary, bytes).unwrap();
        let result = super::with_declared_read_hook(
            move |point| {
                if matches!(point, super::DeclaredReadPoint::BeforeRecheck) {
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .open(&primary)
                        .unwrap();
                    let modified = file.metadata().unwrap().modified().unwrap();
                    file.write_all(b"format: TEMPORAR\n").unwrap();
                    file.seek(SeekFrom::Start(0)).unwrap();
                    file.write_all(bytes).unwrap();
                    file.set_modified(modified).unwrap();
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(
            matches!(result, Err(ConfigLoadError::ReadError(_))),
            "restoring bytes and mtime must not hide a rewrite"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn declared_infobases_refuse_a_hardlink_rewrite_after_the_primary_recheck() {
        use std::io::{Seek, SeekFrom, Write};
        use std::os::unix::fs::MetadataExt;

        let directory = tempdir().unwrap();
        let root = canonical(directory.path());
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let bytes = b"format: DESIGNER\n";
        std::fs::write(&primary, bytes).unwrap();
        std::fs::write(
            project.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  origin:\n    connection: File=ib\n",
        )
        .unwrap();
        let alias = root.join("writer.yaml");
        std::fs::hard_link(&primary, &alias).unwrap();
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&alias)
            .unwrap();
        let before = writer.metadata().unwrap();
        let accessed = before.accessed().unwrap();
        let modified = before.modified().unwrap();

        let result = super::with_declared_read_hook(
            move |point| {
                // No primary stamp is read after this hook. The outcome must
                // therefore be independent of whether the kernel changes ctime.
                if matches!(point, super::DeclaredReadPoint::AfterProjectRecheck) {
                    writer.write_all(b"format: TEMPORAR\n").unwrap();
                    writer.seek(SeekFrom::Start(0)).unwrap();
                    writer.write_all(bytes).unwrap();
                    // Restore both times so the restoration generates IN_ATTRIB,
                    // leaving the writes as the source of IN_MODIFY.
                    writer
                        .set_times(
                            std::fs::FileTimes::new()
                                .set_accessed(accessed)
                                .set_modified(modified),
                        )
                        .unwrap();
                    let after = writer.metadata().unwrap();
                    assert_eq!(after.ino(), before.ino());
                    assert_eq!(after.len(), before.len());
                    assert_eq!(after.modified().unwrap(), modified);
                    assert_eq!(std::fs::read(&primary).unwrap(), bytes);
                    // The hook owns the writer until after the final queue check.
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(
            matches!(result, Err(ConfigLoadError::ReadError(ref error))
                if error.to_string() == "project configuration changed while its declared infobases were read"),
            "a write after the primary recheck must invalidate the pair: {result:?}"
        );
    }

    #[test]
    fn declared_infobases_refuse_a_file_that_appeared_after_captured_absence() {
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let result = super::with_declared_read_hook(
            move |point| {
                if matches!(point, super::DeclaredReadPoint::BeforeRecheck) {
                    std::fs::write(&primary, "format: DESIGNER\n").unwrap();
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(matches!(result, Err(ConfigLoadError::ReadError(_))));
    }

    #[test]
    fn declared_infobases_accept_a_completed_removal_of_the_base_declaration() {
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        std::fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
        assert_eq!(
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref())
                .unwrap()
                .len(),
            1
        );
        std::fs::remove_file(local).unwrap();
        assert!(
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn declared_infobases_keep_a_stable_pair_with_both_declarations() {
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        std::fs::write(
            project.join(super::DEFAULT_CONFIG_FILE_NAME),
            "infobase:\n  connection: File=primary-ib\n",
        )
        .unwrap();
        std::fs::write(
            project.join(LOCAL_CONFIG_FILE_NAME),
            "infobases:\n  second:\n    connection: File=local-ib\n",
        )
        .unwrap();
        let declarations =
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref())
                .unwrap();
        assert_eq!(declarations.len(), 2);
        assert_eq!(
            declarations["origin"].connection,
            format!("File={}", project.join("primary-ib").display())
        );
        assert_eq!(
            declarations["second"].connection,
            format!("File={}", project.join("local-ib").display())
        );
    }

    #[test]
    fn declared_infobases_keep_a_stable_pair_during_unrelated_ancestor_child_churn() {
        use super::DeclaredReadPoint;
        use std::fs;

        let directory = tempdir().unwrap();
        let ancestor = canonical(directory.path());
        let project = ancestor.join("project");
        fs::create_dir(&project).unwrap();
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        fs::write(&primary, "infobase:\n  connection: File=primary-ib\n").unwrap();
        fs::write(
            &local,
            "infobases:\n  second:\n    connection: File=local-ib\n",
        )
        .unwrap();
        let primary_bytes = fs::read(&primary).unwrap();
        let local_bytes = fs::read(&local).unwrap();
        let project_directory = super::open_config_entry(&project, true).unwrap();
        let project_stamp = super::ConfigObjectStamp::read(&project_directory).unwrap();
        let sibling = ancestor.join("unrelated-sibling");
        assert!(!sibling.exists());
        let during = project.clone();
        let declared = super::with_declared_read_hook(
            move |point| {
                if matches!(point, DeclaredReadPoint::BeforeRecheck) {
                    // Work beside the project changes the ancestor's namespace,
                    // while the named project route and both YAML files stay put.
                    fs::create_dir(&sibling).unwrap();
                    fs::remove_dir(&sibling).unwrap();
                    assert!(!sibling.exists());
                    assert_eq!(fs::read(&primary).unwrap(), primary_bytes);
                    assert_eq!(fs::read(&local).unwrap(), local_bytes);
                    let named_project = super::open_config_entry(&during, true).unwrap();
                    assert!(
                        super::ConfigObjectStamp::read(&named_project).unwrap() == project_stamp,
                        "unrelated ancestor-child work does not change the named project"
                    );
                    assert!(
                        super::ConfigObjectStamp::read(&project_directory).unwrap()
                            == project_stamp,
                        "the held project directory remains the same unchanged object"
                    );
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        )
        .expect("unrelated ancestor-child work must preserve a readable stable declaration pair");
        assert_eq!(declared.len(), 2);
        assert_eq!(
            declared["origin"].connection,
            format!("File={}", project.join("primary-ib").display())
        );
        assert_eq!(
            declared["second"].connection,
            format!("File={}", project.join("local-ib").display())
        );
    }

    #[test]
    fn declared_infobases_refuse_two_absences_that_never_existed_together() {
        use super::DeclaredReadPoint;
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        std::fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
        let result = super::with_declared_read_hook(
            move |point| match point {
                DeclaredReadPoint::ProjectCaptured | DeclaredReadPoint::AfterProjectRecheck => {
                    std::fs::write(&primary, "infobase:\n  connection: File=ib\n").unwrap();
                    std::fs::remove_file(&local).unwrap();
                }
                DeclaredReadPoint::LocalCaptured => {
                    std::fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n")
                        .unwrap();
                    std::fs::remove_file(&primary).unwrap();
                }
                DeclaredReadPoint::BeforeRecheck => {}
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(
            matches!(result, Err(ConfigLoadError::ReadError(_))),
            "two transient absences cannot hide a continuously declared base"
        );
    }

    #[cfg(unix)]
    #[test]
    fn declared_infobases_survive_two_immutable_symlink_targets() {
        use super::DeclaredReadPoint;
        use std::fs;
        use std::os::unix::fs::symlink;
        let directory = tempdir().unwrap();
        let project = canonical(directory.path());
        let a = project.join("primary-empty");
        let b = project.join("primary-declares");
        let c = project.join("local-empty");
        let d = project.join("local-declares");
        fs::write(&a, "format: DESIGNER\n").unwrap();
        fs::write(&b, "infobase:\n  connection: File=ib\n").unwrap();
        fs::write(&c, "infobases: {}\n").unwrap();
        fs::write(&d, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        symlink(&a, &primary).unwrap();
        symlink(&d, &local).unwrap();
        let replace = |target: &Path, path: &Path| {
            let next = path.with_extension("next");
            symlink(target, &next).unwrap();
            fs::rename(next, path).unwrap();
        };
        let result = super::with_declared_read_hook(
            move |point| match point {
                DeclaredReadPoint::ProjectCaptured | DeclaredReadPoint::AfterProjectRecheck => {
                    replace(&b, &primary);
                    replace(&c, &local);
                }
                DeclaredReadPoint::LocalCaptured => {
                    replace(&d, &local);
                    replace(&a, &primary);
                }
                DeclaredReadPoint::BeforeRecheck => {}
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(
            matches!(result, Err(ConfigLoadError::ReadError(_))),
            "an always-declared base cannot become a coherent empty pair by alias ABA"
        );
    }

    #[cfg(unix)]
    #[test]
    fn declared_infobases_keep_alias_routes_unreadable_even_when_currently_empty() {
        use std::os::unix::fs::symlink;
        let directory = tempdir().unwrap();
        let root = canonical(directory.path());
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let empty = root.join("empty.yaml");
        std::fs::write(&empty, "format: DESIGNER\n").unwrap();
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        symlink(&empty, &primary).unwrap();
        assert!(matches!(
            super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
            Err(ConfigLoadError::ReadError(_))
        ));
        std::fs::remove_file(primary).unwrap();
        let alias = root.join("project-alias");
        symlink(&project, &alias).unwrap();
        write_minimal_project_config(&project, &minimal_config_without_base_path(""));
        assert_eq!(
            load_config(
                alias.join(super::DEFAULT_CONFIG_FILE_NAME).to_str(),
                None,
                &InfobaseSelector::Default,
            )
            .expect("ordinary config loading still follows aliases")
            .config
            .base_path,
            project
        );
        assert!(matches!(
            super::load_declared_infobases(&alias, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
            Err(ConfigLoadError::ReadError(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn declared_infobases_refuse_a_directory_aba_after_the_primary_recheck() {
        let directory = tempdir().unwrap();
        let root = canonical(directory.path());
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(
            project.join(super::DEFAULT_CONFIG_FILE_NAME),
            "format: DESIGNER\n",
        )
        .unwrap();
        let held = root.join("held-project");
        let during = project.clone();
        let result = super::with_declared_read_hook(
            move |point| {
                if matches!(point, super::DeclaredReadPoint::AfterProjectRecheck) {
                    std::fs::rename(&during, &held).unwrap();
                    std::fs::rename(&held, &during).unwrap();
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert!(matches!(result, Err(ConfigLoadError::ReadError(_))));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn config_route_notifications_require_a_confirmed_native_filesystem() {
        // SAFETY: statfs contains only integer fields and fixed integer arrays;
        // a zeroed value is valid input to the pure filesystem classifier.
        let mut filesystem: libc::statfs = unsafe { std::mem::zeroed() };
        #[cfg(target_os = "linux")]
        {
            for kind in [
                0xef53_u64,
                0x5846_5342,
                0x9123_683e,
                0x0102_1994,
                0x8584_58f6,
            ] {
                filesystem.f_type = kind as _;
                assert!(super::ConfigRouteChanges::filesystem_supported(&filesystem));
            }
            for kind in [
                0x6969_u64,
                0xff53_4d42,
                0xfe53_4d42,
                0x6573_5546,
                0x794c_7630,
                0,
            ] {
                filesystem.f_type = kind as _;
                assert!(!super::ConfigRouteChanges::filesystem_supported(&filesystem),
                    "remote, userspace, overlay and unknown filesystems do not prove native route notifications");
            }
        }
        #[cfg(target_os = "macos")]
        {
            for name in [b"apfs".as_slice(), b"hfs".as_slice()] {
                filesystem.f_fstypename.fill(0);
                for (slot, byte) in filesystem.f_fstypename.iter_mut().zip(name) {
                    *slot = *byte as libc::c_char;
                }
                filesystem.f_flags = libc::MNT_LOCAL as u32;
                assert!(super::ConfigRouteChanges::filesystem_supported(&filesystem));
                filesystem.f_flags = 0;
                assert!(!super::ConfigRouteChanges::filesystem_supported(
                    &filesystem
                ));
            }
            for name in [b"nfs".as_slice(), b"smbfs", b"osxfuse", b"unknown", b""] {
                filesystem.f_fstypename.fill(0);
                for (slot, byte) in filesystem.f_fstypename.iter_mut().zip(name) {
                    *slot = *byte as libc::c_char;
                }
                filesystem.f_flags = libc::MNT_LOCAL as u32;
                assert!(!super::ConfigRouteChanges::filesystem_supported(
                    &filesystem
                ));
            }
            filesystem.f_fstypename.fill(b'a' as libc::c_char);
            assert!(
                !super::ConfigRouteChanges::filesystem_supported(&filesystem),
                "an unterminated native name is not an admitted filesystem"
            );
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn config_route_move_witness_stays_invalid_after_rechecking() {
        let directory = tempdir().unwrap();
        let root = canonical(directory.path());
        let ancestor = root.join("ancestor");
        let project = ancestor.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let route = super::CapturedConfigRoute::capture(&project).unwrap();
        let held = root.join("held-ancestor");
        std::fs::rename(&ancestor, &held).unwrap();
        std::fs::rename(&held, &ancestor).unwrap();
        assert!(
            super::ConfigObjectStamp::read(&route.project().file).unwrap() == route.project().stamp,
            "only an ancestor was moved"
        );
        for _ in 0..2 {
            assert!(
                matches!(route.recheck(), Err(ConfigLoadError::ReadError(_))),
                "an observed ancestor move stays invalid even if a native event was retrieved"
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn declared_infobases_refuse_an_ancestor_exchange_without_a_named_declaration_gap() {
        use super::DeclaredReadPoint;
        use std::ffi::CString;
        use std::fs;
        use std::os::unix::ffi::OsStrExt;

        fn exchange_directories(left: &Path, right: &Path) {
            let left = CString::new(left.as_os_str().as_bytes()).unwrap();
            let right = CString::new(right.as_os_str().as_bytes()).unwrap();
            // SAFETY: both absolute names are live NUL-terminated strings. The
            // same-volume exchange is atomic; no missing-project interval is used.
            #[cfg(target_os = "macos")]
            let status =
                unsafe { libc::renamex_np(left.as_ptr(), right.as_ptr(), libc::RENAME_SWAP) };
            // SAFETY: renameat2 receives live absolute names and valid AT_FDCWD
            // sentinels. The syscall avoids a libc-symbol-version dependency.
            #[cfg(target_os = "linux")]
            let status = unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    libc::AT_FDCWD,
                    left.as_ptr(),
                    libc::AT_FDCWD,
                    right.as_ptr(),
                    libc::RENAME_EXCHANGE,
                )
            };
            assert_eq!(
                status,
                0,
                "the causal test requires real atomic directory exchange: {}",
                std::io::Error::last_os_error()
            );
        }

        fn assert_named_project_declares(project: &Path, primary: &[u8], local: &[u8]) {
            let actual_primary = fs::read(project.join(super::DEFAULT_CONFIG_FILE_NAME)).unwrap();
            let actual_local = fs::read(project.join(LOCAL_CONFIG_FILE_NAME)).unwrap();
            assert!(
                actual_primary == primary || actual_local == local,
                "the named project must declare the same base at every controlled step"
            );
        }

        let directory = tempdir().unwrap();
        let root = canonical(directory.path());
        let original_ancestor = root.join("original-ancestor");
        let decoy_ancestor = root.join("decoy-ancestor");
        let project = original_ancestor.join("project");
        let held_project = decoy_ancestor.join("project");
        let base = root.join("base");
        fs::create_dir(&base).unwrap();
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&held_project).unwrap();
        let connection = format!("File={}", base.display()).replace('\'', "''");
        let declaring_primary = format!("infobase:\n  connection: '{connection}'\n").into_bytes();
        let declaring_local =
            format!("infobases:\n  origin:\n    connection: '{connection}'\n").into_bytes();
        for path in [&project, &held_project] {
            fs::write(
                path.join(super::DEFAULT_CONFIG_FILE_NAME),
                "format: DESIGNER\n",
            )
            .unwrap();
            fs::write(path.join(LOCAL_CONFIG_FILE_NAME), &declaring_local).unwrap();
        }
        let held_directory = super::open_config_entry(&project, true).unwrap();
        let project_stamp = super::ConfigObjectStamp::read(&held_directory).unwrap();
        assert_named_project_declares(&project, &declaring_primary, &declaring_local);
        let during = project.clone();
        let result = super::with_declared_read_hook(
            move |point| {
                assert_named_project_declares(&during, &declaring_primary, &declaring_local);
                match point {
                    DeclaredReadPoint::ProjectCaptured => {
                        exchange_directories(&original_ancestor, &decoy_ancestor);
                        assert_named_project_declares(
                            &during,
                            &declaring_primary,
                            &declaring_local,
                        );
                        // B becomes empty before its capture through the held P fd.
                        // Its existing inode and the P directory entries stay put.
                        fs::write(held_project.join(LOCAL_CONFIG_FILE_NAME), "infobases: {}\n")
                            .unwrap();
                    }
                    DeclaredReadPoint::AfterProjectRecheck => {
                        // Restore a declaration in the held original P before it
                        // returns to the named route, without changing P's entries.
                        fs::write(
                            held_project.join(super::DEFAULT_CONFIG_FILE_NAME),
                            &declaring_primary,
                        )
                        .unwrap();
                        assert_named_project_declares(
                            &during,
                            &declaring_primary,
                            &declaring_local,
                        );
                        exchange_directories(&original_ancestor, &decoy_ancestor);
                    }
                    DeclaredReadPoint::LocalCaptured | DeclaredReadPoint::BeforeRecheck => {}
                }
                assert_named_project_declares(&during, &declaring_primary, &declaring_local);
                assert!(
                    super::ConfigObjectStamp::read(&held_directory).unwrap() == project_stamp,
                    "only an ancestor is exchanged; the held project directory stamp is unchanged"
                );
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        match result {
            Err(ConfigLoadError::ReadError(_)) => {}
            Ok(declared) => panic!(
                "a continuously declaring named project was accepted as {} declarations through ancestor ABA",
                declared.len()
            ),
            Err(error) => panic!("the causal fixture produced an unrelated error: {error}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn declared_infobases_hold_the_windows_route_and_captured_files_against_mutation() {
        let directory = tempdir().unwrap();
        let root = canonical(directory.path());
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let primary = project.join(super::DEFAULT_CONFIG_FILE_NAME);
        let local = project.join(LOCAL_CONFIG_FILE_NAME);
        std::fs::write(&primary, "format: DESIGNER\n").unwrap();
        std::fs::write(&local, "infobases:\n  origin:\n    connection: File=ib\n").unwrap();
        let during = project.clone();
        let held = root.join("held-project");
        let local_after_read = local.clone();
        let held_after_read = held.clone();
        let result = super::with_declared_read_hook(
            move |point| {
                if matches!(point, super::DeclaredReadPoint::BeforeRecheck) {
                    assert!(std::fs::write(&primary, "null\n").is_err());
                    assert!(std::fs::remove_file(&primary).is_err());
                    assert!(std::fs::write(&local, "infobases: {}\n").is_err());
                    assert!(std::fs::remove_file(&local).is_err());
                    assert!(std::fs::rename(&during, &held).is_err());
                }
            },
            || super::load_declared_infobases(&project, super::DEFAULT_CONFIG_FILE_NAME.as_ref()),
        );
        assert_eq!(result.unwrap().len(), 1);
        std::fs::remove_file(local_after_read).expect("the read releases its sharing restriction");
        std::fs::rename(&project, held_after_read)
            .expect("the read releases its directory binding");
    }
}
