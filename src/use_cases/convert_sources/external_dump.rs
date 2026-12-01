use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};
use walkdir::WalkDir;

use crate::domain::convert::{DumpFile, ExternalDump};
use crate::support::error::AppError;
use crate::support::path::is_safe_path_segment;
use crate::support::source_descriptor::{
    designer_external_file_children, parse_external_descriptor,
};
use crate::use_cases::external_artifacts::map_external_purpose;

pub(super) fn file_digest(path: &Path) -> io::Result<(u64, String)> {
    let mut digest = Sha256::new();
    let size = io::copy(&mut fs::File::open(path)?, &mut digest)?;
    Ok((size, format!("{:x}", digest.finalize())))
}

pub(super) fn inspect(root: &Path, descriptor: &Path) -> Result<ExternalDump, AppError> {
    let relative = descriptor.strip_prefix(root).map_err(invalid)?;
    let name = relative
        .to_str()
        .filter(|name| is_safe_path_segment(name))
        .ok_or_else(|| invalid("expected a root descriptor filename"))?;
    let stem = relative
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("expected a root descriptor stem"))?;
    // Look up declarations only among regular files from this private dump.
    let files = inventory(root)?;
    let has = |path: &str| {
        files
            .binary_search_by(|file| file.path.as_str().cmp(path))
            .is_ok()
    };
    if !has(name) {
        return Err(invalid(format!("missing descriptor '{name}'")));
    }
    let xml = fs::read_to_string(descriptor).map_err(invalid)?;
    let parsed = parse_external_descriptor(&xml)
        .map_err(|error| invalid(format!("'{}': {error:?}", descriptor.display())))?;
    if !is_safe_path_segment(&parsed.logical_name) {
        return Err(invalid(format!("invalid Properties/Name in '{name}'")));
    }
    let children = designer_external_file_children(&xml, parsed.purpose)
        .ok_or_else(|| invalid(format!("invalid Designer child declarations in '{name}'")))?;
    verify_children(root, stem, children, has)?;
    Ok(ExternalDump {
        object_type: map_external_purpose(parsed.purpose, descriptor)?,
        object_name: parsed.logical_name,
        descriptor: name.to_owned(),
        files,
    })
}

fn inventory(root: &Path) -> Result<Vec<DumpFile>, AppError> {
    let mut files = Vec::new();
    for entry in WalkDir::new(root).follow_root_links(false) {
        let entry = entry.map_err(invalid)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if entry.metadata().map_err(invalid)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                return Err(invalid(format!(
                    "unexpected reparse point '{}'",
                    entry.path().display()
                )));
            }
        }
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            return Err(invalid(format!(
                "unexpected entry '{}'",
                entry.path().display()
            )));
        }
        let relative = entry.path().strip_prefix(root).map_err(invalid)?;
        let mut path = String::new();
        for part in relative {
            let part = part
                .to_str()
                .filter(|part| is_safe_path_segment(part))
                .ok_or_else(|| invalid(format!("invalid dump path '{}'", relative.display())))?;
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
        }
        let (size, sha256) = file_digest(entry.path()).map_err(invalid)?;
        files.push(DumpFile { path, size, sha256 });
    }
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn verify_children(
    root: &Path,
    stem: &str,
    children: Vec<(String, String)>,
    has: impl Fn(&str) -> bool,
) -> Result<(), AppError> {
    for (kind, child_name) in children {
        if !is_safe_path_segment(&child_name) {
            return Err(invalid(format!("invalid child name '{child_name}'")));
        }
        let folder = match kind.as_str() {
            "Form" => "Forms",
            "Template" => "Templates",
            _ => return Err(invalid(format!("unexpected external child kind '{kind}'"))),
        };
        let base = format!("{stem}/{folder}/{child_name}");
        let child_xml = format!("{base}.xml");
        if !has(&child_xml) {
            return Err(invalid(format!("missing child descriptor '{child_xml}'")));
        }
        let child_metadata = read_metadata(&root.join(&child_xml))?;
        let (properties, body_found) = match (kind.as_str(), child_metadata) {
            ("Form", Metadata::Form(details)) => {
                let ext = if details.properties.form_type.as_deref() == Some("Ordinary") {
                    "bin"
                } else {
                    "xml"
                };
                (details.properties, has(&format!("{base}/Ext/Form.{ext}")))
            }
            ("Template", Metadata::Template(details)) => {
                let kind = details
                    .properties
                    .template_type
                    .as_deref()
                    .ok_or_else(|| invalid(format!("missing TemplateType in '{child_xml}'")))?;
                let found = template_body_present(root, &base, kind, &has)?;
                (details.properties, found)
            }
            _ => return Err(invalid(format!("wrong metadata kind in '{child_xml}'"))),
        };
        if properties.name != child_name || !body_found {
            return Err(invalid(format!("incomplete declared child '{base}'")));
        }
    }
    Ok(())
}

fn template_body_present(
    root: &Path,
    base: &str,
    kind: &str,
    has: impl Fn(&str) -> bool,
) -> Result<bool, AppError> {
    let payload = format!("{base}/Ext/Template");
    let extensions: &[&str] = match kind {
        "HTMLDocument" => {
            let manifest = format!("{payload}.xml");
            if !has(&manifest) {
                return Ok(false);
            }
            let HtmlManifest::Help { pages } = read_xml(&root.join(&manifest))?;
            for page in pages {
                if !is_safe_path_segment(&page) {
                    return Err(invalid(format!(
                        "invalid HTML page '{page}' in '{manifest}'"
                    )));
                }
                let path = format!("{payload}/{page}.html");
                if !has(&path) {
                    return Err(invalid(format!("missing HTML page '{path}'")));
                }
            }
            return Ok(true);
        }
        "BinaryData" | "AddIn" => &["bin"],
        "TextDocument" => &["txt"],
        "SpreadsheetDocument"
        | "DataCompositionSchema"
        | "DataCompositionAppearanceTemplate"
        | "GraphicalSchema" => &["xml"],
        // Other platform releases may use template types without a measured wire format.
        _ => &["xml", "txt", "bin"],
    };
    Ok(extensions
        .iter()
        .any(|ext| has(&format!("{payload}.{ext}"))))
}

fn invalid(error: impl std::fmt::Display) -> AppError {
    AppError::InvalidOutput(format!("invalid external dump: {error}"))
}

#[derive(Deserialize)]
enum Document {
    MetaDataObject {
        #[serde(rename = "$value")]
        object: Metadata,
    },
}

#[derive(Deserialize)]
enum Metadata {
    Form(Details),
    Template(Details),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Details {
    properties: Properties,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Properties {
    name: String,
    form_type: Option<String>,
    template_type: Option<String>,
}

#[derive(Deserialize)]
enum HtmlManifest {
    Help {
        #[serde(rename = "Page", default)]
        pages: Vec<String>,
    },
}

fn read_xml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, AppError> {
    let content = fs::read_to_string(path).map_err(invalid)?;
    let mut reader =
        quick_xml::de::Deserializer::from_str(content.trim_start_matches('\u{feff}').trim());
    let value =
        T::deserialize(&mut reader).map_err(|e| invalid(format!("'{}': {e}", path.display())))?;
    if !reader.is_empty() {
        return Err(invalid(format!(
            "unexpected trailing XML in '{}'",
            path.display()
        )));
    }
    Ok(value)
}

fn read_metadata(path: &Path) -> Result<Metadata, AppError> {
    let Document::MetaDataObject { object } = read_xml(path)?;
    let details = match &object {
        Metadata::Form(d) | Metadata::Template(d) => d,
    };
    if !is_safe_path_segment(&details.properties.name) {
        return Err(invalid(format!(
            "invalid Properties/Name in '{}'",
            path.display()
        )));
    }
    Ok(object)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::fs::copy_dir_recursively;
    use tempfile::tempdir;

    #[test]
    fn inventories_the_files_and_verifies_declared_children_of_both_external_kinds() {
        for (fixture, name, kind, child, body) in [
            (
                "processor",
                "ВнешняяОбработка1",
                "ExternalDataProcessor",
                "Forms/Форма",
                "Form.xml",
            ),
            (
                "report",
                "ВнешнийОтчет1",
                "ExternalReport",
                "Templates/ОсновнаяСхемаКомпоновкиДанных",
                "Template.xml",
            ),
        ] {
            let dir = tempdir().unwrap();
            let root = dir.path();
            copy_dir_recursively(
                &Path::new("tests/fixtures/designer/external").join(fixture),
                root,
            )
            .unwrap();
            let descriptor = root.join("External.xml");
            fs::rename(root.join(format!("{name}.xml")), &descriptor).unwrap();
            fs::rename(root.join(name), root.join("External")).unwrap();
            let module = root.join("External/Ext/ObjectModule.bsl");
            fs::create_dir(module.parent().unwrap()).unwrap();
            fs::write(&module, b"abc").unwrap();
            let dump = inspect(root, &descriptor).unwrap();
            assert_eq!(dump.object_type.root_tag(), kind);
            assert_eq!(dump.object_name, name);
            assert_eq!(dump.descriptor, "External.xml");
            assert!(dump
                .files
                .windows(2)
                .all(|pair| pair[0].path < pair[1].path));
            let bsl = dump
                .files
                .iter()
                .find(|f| f.path == "External/Ext/ObjectModule.bsl")
                .unwrap();
            assert_eq!(bsl.size, 3);
            assert_eq!(
                bsl.sha256,
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            );
            let body_path = root.join("External").join(child).join("Ext").join(body);
            fs::remove_file(&body_path).unwrap();
            assert!(matches!(
                inspect(root, &descriptor),
                Err(AppError::InvalidOutput(_))
            ));
            fs::write(&body_path, "restored").unwrap();
            fs::remove_file(root.join("External").join(format!("{child}.xml"))).unwrap();
            assert!(matches!(
                inspect(root, &descriptor),
                Err(AppError::InvalidOutput(_))
            ));
        }
    }

    #[test]
    fn verifies_every_declared_html_page_and_the_payload_format_of_other_templates() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let descriptor = root.join("External.xml");
        fs::write(&descriptor, "<MetaDataObject><ExternalReport><Properties><Name>Report</Name></Properties><ChildObjects><Template>Layout</Template></ChildObjects></ExternalReport></MetaDataObject>").unwrap();
        let templates = root.join("External/Templates");
        let ext = templates.join("Layout/Ext");
        let pages = ext.join("Template");
        fs::create_dir_all(&pages).unwrap();
        let set_type = |kind: &str| {
            fs::write(templates.join("Layout.xml"), format!("<MetaDataObject><Template><Properties><Name>Layout</Name><TemplateType>{kind}</TemplateType></Properties></Template></MetaDataObject>")).unwrap();
        };
        set_type("HTMLDocument");
        let manifest = ext.join("Template.xml");
        fs::write(&manifest, r#"<Help xmlns="http://v8.1c.ru/8.3/xcf/extrnprops"><Page>ru</Page><Page>en</Page></Help>"#).unwrap();
        fs::write(pages.join("ru.html"), "<p>RU</p>").unwrap();
        fs::write(pages.join("en.html"), "<p>EN</p>").unwrap();
        inspect(root, &descriptor).unwrap();
        fs::remove_file(pages.join("en.html")).unwrap();
        assert!(matches!(
            inspect(root, &descriptor),
            Err(AppError::InvalidOutput(_))
        ));
        fs::write(&manifest, "<Help><Page>../escape</Page></Help>").unwrap();
        assert!(
            matches!(inspect(root, &descriptor), Err(AppError::InvalidOutput(reason)) if reason.contains("invalid HTML page"))
        );
        fs::write(&manifest, "<Unexpected/>").unwrap();
        assert!(matches!(
            inspect(root, &descriptor),
            Err(AppError::InvalidOutput(_))
        ));
        fs::remove_file(&manifest).unwrap();
        for (kind, extension, wrong) in [
            ("TextDocument", "txt", "bin"),
            ("BinaryData", "bin", "xml"),
            ("AddIn", "bin", "txt"),
            ("SpreadsheetDocument", "xml", "bin"),
            ("DataCompositionSchema", "xml", "txt"),
            ("DataCompositionAppearanceTemplate", "xml", "txt"),
            ("GraphicalSchema", "xml", "bin"),
        ] {
            set_type(kind);
            let payload = ext.join(format!("Template.{extension}"));
            let wrong = ext.join(format!("Template.{wrong}"));
            fs::write(&payload, b"payload").unwrap();
            inspect(root, &descriptor).unwrap();
            fs::rename(payload, &wrong).unwrap();
            assert!(
                matches!(inspect(root, &descriptor), Err(AppError::InvalidOutput(_))),
                "{kind}"
            );
            fs::remove_file(wrong).unwrap();
        }
    }

    #[test]
    fn external_dump_keeps_inline_attributes_and_tabular_sections() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let descriptor = root.join("External.xml");
        let forms = root.join("External/Forms");
        fs::create_dir_all(forms.join("Main/Ext")).unwrap();
        fs::write(forms.join("Main.xml"), "<MetaDataObject><Form><Properties><Name>Main</Name><FormType>Managed</FormType></Properties></Form></MetaDataObject>").unwrap();
        fs::write(forms.join("Main/Ext/Form.xml"), "<Form/>").unwrap();
        fs::write(&descriptor, "<MetaDataObject><ExternalReport><ChildObjects><Attribute><Properties><Name>Filter</Name></Properties></Attribute><TabularSection><Properties><Name>Rows</Name></Properties><ChildObjects><Attribute><Properties><Name>Value</Name></Properties></Attribute></ChildObjects></TabularSection><Form>Main</Form></ChildObjects><Properties><Name>Report</Name></Properties></ExternalReport></MetaDataObject>").unwrap();

        let dump = inspect(root, &descriptor).unwrap();
        assert_eq!(dump.object_name, "Report");
        assert_eq!(dump.object_type.root_tag(), "ExternalReport");
        assert_eq!(dump.files.len(), 3);
    }

    #[test]
    fn refuses_malformed_or_ambiguous_dump_metadata() {
        let dir = tempdir().unwrap();
        let descriptor = dir.path().join("External.xml");
        let properties = "<Properties><Name>Tool</Name></Properties>";
        for xml in [
            format!("<MetaDataObject><ExternalReport>{properties}"),
            format!("<MetaDataObject><Catalog>{properties}</Catalog></MetaDataObject>"),
            format!("<MetaDataObject><ExternalReport>{properties}</ExternalReport></MetaDataObject><Extra/>"),
            format!("<MetaDataObject><ExternalReport>{properties}<ChildObjects><Form>../Other</Form></ChildObjects></ExternalReport></MetaDataObject>"),
        ] {
            fs::write(&descriptor, &xml).unwrap();
            assert!(matches!(inspect(dir.path(), &descriptor), Err(AppError::InvalidOutput(_))), "{xml}");
        }
        let malformed_form = format!("<MetaDataObject><ExternalReport>{properties}<ChildObjects><Form><Name>Nested</Name></Form></ChildObjects></ExternalReport></MetaDataObject>");
        fs::write(&descriptor, malformed_form).unwrap();
        assert!(
            matches!(inspect(dir.path(), &descriptor), Err(AppError::InvalidOutput(detail))
                if detail.contains("invalid Designer child declarations"))
        );
    }
}
