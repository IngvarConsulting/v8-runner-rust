use std::path::Path;

use crate::config::model::{AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose};
use crate::support::edt_project;
use crate::support::error::AppError;

/// Extension name passed to platform commands (`-Extension` / `--name`).
///
/// Bulk exports still address extensions by their configured set name.
/// EDT `.project` name is a workspace/project identity and must not override it.
pub fn platform_extension_name(source_set: &SourceSetConfig) -> &str {
    debug_assert_eq!(source_set.purpose, SourceSetPurpose::Extension);
    source_set.name.as_str()
}

/// Ключ, по которому имя расширения сравнивается с другим: 1С регистр в именах не
/// различает, поэтому `old` в проекте — то же расширение, что `Old` в базе. Одно правило на
/// все сопоставления набора с составом базы (`pull --all`, `download` без набора).
pub fn extension_name_key(name: &str) -> String {
    name.to_lowercase()
}

/// Имя расширения, которое называют исходники набора: `Name` в `Configuration.xml`
/// (у EDT — в `src/Configuration/Configuration.mdo`); `None`, пока описания нет.
///
/// При отправке это имя определяет цель. Массовая выгрузка проверяет совпадение с именем набора.
pub fn source_extension_name(
    format: SourceFormat,
    root: &Path,
) -> Result<Option<String>, AppError> {
    let marker = match format {
        SourceFormat::Designer => root.join("Configuration.xml"),
        SourceFormat::Edt => edt_project::ordinary_root_marker_path(root),
    };
    if !marker.is_file() {
        return Ok(None);
    }
    Ok(
        crate::use_cases::config_init::read_configuration_logical_name(&marker)?
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty()),
    )
}

/// Native metadata marker for the configured format; the set remains an alias.
pub(crate) fn extension_descriptor_path(
    config: &AppConfig,
    set: &SourceSetConfig,
) -> std::path::PathBuf {
    let root = set.root_in(&config.base_path);
    match config.format {
        SourceFormat::Designer => root.join("Configuration.xml"),
        SourceFormat::Edt => edt_project::ordinary_root_marker_path(&root),
    }
}

pub(crate) fn build_extension_name(
    context: &super::context::ExecutionContext,
    config: &AppConfig,
    set: &SourceSetConfig,
) -> Result<Option<String>, AppError> {
    if let Some(name) = context
        .extension_targets
        .get()
        .and_then(|names| names.get(&set.name))
    {
        return Ok(Some(name.clone()));
    }
    resolved_extension_name(config, set)
}

pub(crate) fn check_load_target(
    context: &super::context::ExecutionContext,
    set: &SourceSetConfig,
    root: &Path,
) -> Result<(), AppError> {
    if let Some(name) = context
        .extension_targets
        .get()
        .and_then(|names| names.get(&set.name))
    {
        if let Some(actual) = source_extension_name(SourceFormat::Designer, root)? {
            if actual != *name {
                return Err(AppError::Validation(format!(
                    "extension Name for '{}' changed from '{name}' to '{actual}' before import",
                    set.name
                )));
            }
        }
    }
    Ok(())
}

/// Resolve only by the declared metadata name. XML UUIDs never choose an installed instance.
pub(crate) fn resolved_extension_name(
    config: &AppConfig,
    set: &SourceSetConfig,
) -> Result<Option<String>, AppError> {
    if set.purpose != SourceSetPurpose::Extension {
        return Ok(None);
    }
    let root = set.root_in(&config.base_path);
    let name = source_extension_name(config.format, &root)?.ok_or_else(|| {
        AppError::Validation(format!(
            "source-set '{}' requires an extension Name in '{}'",
            set.name,
            extension_descriptor_path(config, set).display()
        ))
    })?;
    if !crate::platform::extension_inventory::is_extension_identifier(&name) {
        return Err(AppError::Validation(format!(
            "source-set '{}' has an invalid extension Name '{name}'",
            set.name
        )));
    }
    Ok(Some(name))
}

/// Имя расширения в базе для `upload --ref <NAME>`.
///
/// Набор `EXTENSION` с именем `NAME` называет расширение по
/// имени набора ([`platform_extension_name`]); `Name` из его `Configuration.xml` не читается.
/// Без такого набора `NAME` и есть имя расширения в базе.
pub(super) fn upload_extension_name(config: &AppConfig, reference: String) -> String {
    config
        .source_sets
        .iter()
        .find(|source_set| {
            source_set.purpose == SourceSetPurpose::Extension && source_set.name == reference
        })
        .map_or(reference, |source_set| {
            platform_extension_name(source_set).to_owned()
        })
}

#[cfg(test)]
mod tests {
    use super::platform_extension_name;
    use crate::config::model::{SourceSetConfig, SourceSetPurpose};
    use std::path::PathBuf;

    #[test]
    fn platform_extension_name_uses_source_set_name() {
        let source_set = SourceSetConfig {
            depends_on: Vec::new(),
            name: "SalesAddon".to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: PathBuf::from("extensions/sales-project"),
        };

        assert_eq!(platform_extension_name(&source_set), "SalesAddon");
    }
}
