use std::path::Path;

use crate::config::model::{AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose};
use crate::support::edt_project;
use crate::support::error::AppError;

/// Extension name passed to platform commands (`-Extension` / `--name`).
///
/// The configured source-set name is the extension identity for both Designer and EDT.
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
/// Платформе раннер называет расширение по имени набора ([`platform_extension_name`]), а
/// сайт обещает имя набора псевдонимом (#218). Пока обещание не выполнено, это имя служит
/// только сверке: набор, исходники которого называют другое расширение, не должен молча
/// считаться набором ни того, ни другого.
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

/// Имя расширения в базе для `upload --ref <NAME>`.
///
/// Набор `EXTENSION` с именем `NAME` называет расширение так же, как у `push`, — по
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
