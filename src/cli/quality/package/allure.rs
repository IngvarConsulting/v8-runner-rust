use super::{directory, hash, invalid, read, require, safe_name, sanitize, scrub, Files};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Batch {
    directory: String,
    files: BTreeMap<String, String>,
}

fn result(name: &str) -> bool {
    name.ends_with("-result.json") || name.ends_with("-container.json")
}

fn references(item: &Value, refs: &mut BTreeSet<String>) -> io::Result<()> {
    if let Some(list) = item.get("attachments") {
        for entry in list
            .as_array()
            .ok_or_else(|| invalid("invalid attachments"))?
        {
            let source = entry["source"]
                .as_str()
                .ok_or_else(|| invalid("missing attachment source"))?;
            require(
                safe_name(source) && !result(source),
                "unsafe attachment name",
            )?;
            refs.insert(source.to_owned());
        }
    }
    for key in ["steps", "befores", "afters"] {
        if let Some(list) = item.get(key) {
            for child in list
                .as_array()
                .ok_or_else(|| invalid("invalid Allure steps"))?
            {
                references(child, refs)?;
            }
        }
    }
    Ok(())
}

// Only published result records and their referenced attachments belong to this step.
fn load(root: &Path, name: &str) -> io::Result<BTreeMap<String, Vec<u8>>> {
    require(safe_name(name), "unsafe Allure directory")?;
    directory(root)?;
    let path = root.join(name);
    directory(&path)?;
    let mut files = BTreeMap::new();
    let mut refs = BTreeSet::new();
    for item in fs::read_dir(&path)? {
        let item = item?;
        let file = item
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid Allure name"))?;
        if !result(&file) {
            continue;
        }
        require(safe_name(&file), "unsafe Allure name")?;
        let bytes = read(&item.path())?;
        let v: Value =
            serde_json::from_slice(&bytes).map_err(|_| invalid("invalid Allure JSON"))?;
        references(&v, &mut refs)?;
        files.insert(file, bytes);
    }
    require(
        files.keys().any(|s| s.ends_with("-result.json")),
        "no Allure results",
    )?;
    for file in refs {
        files.insert(file.clone(), read(&path.join(file))?);
    }
    Ok(files)
}

fn digests(files: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, String> {
    files.iter().map(|(k, v)| (k.clone(), hash(v))).collect()
}
pub(crate) fn capture(root: &Path, name: &str) -> io::Result<Batch> {
    Ok(Batch {
        directory: name.into(),
        files: digests(&load(root, name)?),
    })
}

fn filter(item: &mut Value) -> io::Result<()> {
    let obj = item
        .as_object_mut()
        .ok_or_else(|| invalid("expected Allure object"))?;
    obj.retain(|k, _| {
        matches!(
            k.as_str(),
            "uuid"
                | "name"
                | "fullName"
                | "testCaseId"
                | "historyId"
                | "status"
                | "stage"
                | "start"
                | "stop"
                | "statusDetails"
                | "labels"
                | "steps"
                | "befores"
                | "afters"
                | "children"
                | "attachments"
        )
    });
    for key in ["steps", "befores", "afters"] {
        if let Some(items) = obj.get_mut(key).and_then(Value::as_array_mut) {
            for child in items {
                filter(child)?;
            }
        }
    }
    if let Some(details) = obj.get_mut("statusDetails").and_then(Value::as_object_mut) {
        details.retain(|k, _| matches!(k.as_str(), "message" | "flaky" | "muted" | "known"));
    }
    for key in ["labels", "attachments"] {
        if let Some(items) = obj.get_mut(key).and_then(Value::as_array_mut) {
            if key == "labels" {
                items.retain(|v| {
                    matches!(
                        v["name"].as_str(),
                        Some(
                            "suite"
                                | "parentSuite"
                                | "subSuite"
                                | "testClass"
                                | "testMethod"
                                | "package"
                                | "framework"
                                | "language"
                                | "severity"
                                | "feature"
                                | "story"
                                | "epic"
                                | "tag"
                        )
                    )
                });
            }
            for entry in items {
                if key == "attachments" {
                    let name = entry["name"].as_str().unwrap_or_default();
                    let mut checked = name.to_owned();
                    scrub(&mut checked);
                    require(checked == name, "sensitive attachment")?;
                }
                let row = entry
                    .as_object_mut()
                    .ok_or_else(|| invalid("invalid Allure entry"))?;
                row.retain(|k, _| {
                    if key == "labels" {
                        matches!(k.as_str(), "name" | "value")
                    } else {
                        matches!(k.as_str(), "name" | "source" | "type")
                    }
                });
                require(
                    row.values().all(Value::is_string),
                    "invalid Allure entry value",
                )?;
            }
        }
    }
    for (key, val) in obj.iter() {
        let valid = match key.as_str() {
            "steps" | "befores" | "afters" | "labels" | "attachments" => val.is_array(),
            "children" => val
                .as_array()
                .is_some_and(|a| a.iter().all(Value::is_string)),
            "statusDetails" => val
                .as_object()
                .is_some_and(|d| d.values().all(|v| v.is_boolean() || v.is_string())),
            _ => val.is_string() || val.is_number() || val.is_null(),
        };
        require(valid, "invalid Allure field")?;
    }
    Ok(())
}

fn portable(name: &str, bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut checked = name.to_owned();
    scrub(&mut checked);
    require(checked == name, "sensitive Allure filename")?;
    if result(name) {
        let mut item: Value =
            serde_json::from_slice(bytes).map_err(|_| invalid("invalid Allure JSON"))?;
        require(
            item["uuid"].as_str().is_some_and(safe_name),
            "missing Allure UUID",
        )?;
        if name.ends_with("-result.json") {
            require(
                item["name"].is_string() && item["status"].is_string(),
                "invalid Allure result",
            )?;
        }
        filter(&mut item)?;
        sanitize(&mut item);
        return Ok(serde_json::to_vec(&item)?);
    }
    match name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "txt" | "log" | "csv" | "json" | "xml" => {
            let mut s = std::str::from_utf8(bytes)
                .map_err(|_| invalid("invalid text attachment"))?
                .to_owned();
            require(!s.contains('\0'), "binary attachment")?;
            scrub(&mut s);
            Ok(s.into_bytes())
        }
        "png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => Ok(bytes.to_vec()),
        "jpg" | "jpeg" if bytes.starts_with(b"\xff\xd8\xff") => Ok(bytes.to_vec()),
        _ => Err(invalid("unsupported attachment type")),
    }
}

pub(super) fn append(
    root: &Path,
    batch: &Batch,
    files: &mut Files,
    names: &mut BTreeSet<String>,
) -> io::Result<()> {
    let data = load(root, &batch.directory)?;
    require(
        digests(&data) == batch.files,
        "Allure results changed after execution",
    )?;
    for (name, bytes) in data {
        let key = format!("allure-results/{name}");
        require(
            names.insert(name.to_lowercase()),
            "duplicate Allure filename",
        )?;
        files.insert(
            key,
            (
                if result(&name) {
                    "allure"
                } else {
                    "attachment"
                },
                portable(&name, &bytes)?,
            ),
        );
    }
    Ok(())
}

pub(super) fn validate(data: BTreeMap<String, Vec<u8>>, files: &mut Files) -> io::Result<()> {
    let mut refs = BTreeSet::new();
    require(
        data.is_empty() || data.keys().any(|s| s.ends_with("-result.json")),
        "no Allure results",
    )?;
    let mut attachments = BTreeSet::new();
    for (name, bytes) in data {
        require(portable(&name, &bytes)? == bytes, "unsafe Allure data")?;
        let role = if result(&name) {
            references(&serde_json::from_slice(&bytes)?, &mut refs)?;
            "allure"
        } else {
            attachments.insert(name.clone());
            "attachment"
        };
        files.insert(format!("allure-results/{name}"), (role, bytes));
    }
    require(
        refs == attachments,
        "missing or unreferenced Allure attachment",
    )
}
