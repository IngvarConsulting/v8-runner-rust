use super::super::privacy::{scrub, sensitive};
use super::super::Registration;
use super::{directory, hash, invalid, open, read, require, safe_name, Entry};
use crate::support::allure::{self, Kind};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

fn sanitize(v: &mut Value) {
    match v {
        Value::String(s) => scrub(s),
        Value::Object(o) => o.values_mut().for_each(sanitize),
        Value::Array(a) => a.iter_mut().for_each(sanitize),
        _ => {}
    }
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
        // Older package readers reject the null message emitted by YaXUnit on success.
        details.retain(|k, v| {
            !v.is_null() && matches!(k.as_str(), "message" | "flaky" | "muted" | "known")
        });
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
            }
        }
    }
    // The shared visitor checks nested structures. A scalar field must not
    // smuggle unfiltered objects or arrays through the publication allowlist.
    for key in ["fullName", "testCaseId", "stage", "start", "stop"] {
        if let Some(value) = obj.get(key) {
            require(
                value.is_string() || value.is_number() || value.is_null(),
                "invalid Allure field",
            )?;
        }
    }
    Ok(())
}

fn record(bytes: &[u8], kind: Kind, refs: &mut BTreeSet<String>) -> io::Result<Vec<u8>> {
    let mut item: Value =
        serde_json::from_slice(bytes).map_err(|_| invalid("invalid Allure JSON"))?;
    // Validate and collect references in one traversal. The package additionally
    // requires stable identity, a verdict and portable file names.
    allure::validate_structure(&item, kind)?;
    if kind == Kind::Result {
        require(item["status"].is_string(), "missing Allure status")?;
    }
    require(
        item["uuid"]
            .as_str()
            .is_some_and(|v| safe_name(v) && !sensitive(v)),
        "missing or unsafe Allure UUID",
    )?;
    allure::visit_attachments(&item, &mut |source| {
        require(
            allure::valid_source(source) && safe_name(source),
            "unsafe attachment name",
        )?;
        refs.insert(source.to_owned());
        Ok(())
    })?;
    filter(&mut item)?;
    sanitize(&mut item);
    Ok(serde_json::to_vec(&item)?)
}

// Read or copy a single attachment with bounded memory. Text with sensitive
// content is rejected as a whole, never published partially or as broken XML/JSON.
fn attachment(
    path: &Path,
    name: &str,
    dest: Option<&Path>,
    inspect: bool,
) -> io::Result<(u64, String)> {
    let mut reader = BufReader::with_capacity(65536, open(path)?);
    let mut output = dest.map(fs::File::create_new).transpose()?;
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut text = false;
    if inspect {
        let prefix = reader.fill_buf()?;
        match name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "txt" | "log" | "csv" | "json" | "xml" => text = true,
            "png" if prefix.starts_with(b"\x89PNG\r\n\x1a\n") => {}
            "jpg" | "jpeg" if prefix.starts_with(b"\xff\xd8\xff") => {}
            _ => return Err(invalid("unsupported attachment type")),
        }
    }
    let mut buf = vec![];
    loop {
        buf.clear();
        if text {
            // Limit the line buffer even for a single unbroken log record.
            const LIMIT: u64 = 1024 * 1024;
            let n = reader
                .by_ref()
                .take(LIMIT + 1)
                .read_until(b'\n', &mut buf)?;
            require(n as u64 <= LIMIT, "attachment line too long")?;
            let line = std::str::from_utf8(&buf).map_err(|_| invalid("invalid text attachment"))?;
            require(
                !line.contains('\0') && !sensitive(line),
                "sensitive or binary text attachment",
            )?;
        } else {
            let block = reader.fill_buf()?;
            buf.extend_from_slice(block);
            reader.consume(buf.len());
        }
        if buf.is_empty() {
            break;
        }
        size += buf.len() as u64;
        hash.update(&buf);
        if let Some(out) = &mut output {
            out.write_all(&buf)?;
        }
    }
    Ok((size, format!("{:x}", hash.finalize())))
}

enum Operation<'a> {
    Register,
    Export { dest: &'a Path, attachments: bool },
    Verify,
}

// All phases use the same inventory, following only direct references to flat files.
fn scan(
    dir: &Path,
    op: Operation<'_>,
    names: &mut BTreeSet<String>,
    entries: &mut Vec<Entry>,
) -> io::Result<BTreeMap<String, String>> {
    directory(dir)?;
    let mut hashes = BTreeMap::new();
    let mut refs = BTreeSet::new();
    let mut other = BTreeSet::new();
    let mut found = false;
    for item in fs::read_dir(dir)? {
        let e = item?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid Allure name"))?;
        let Some(kind) = Kind::from_name(&name) else {
            if matches!(op, Operation::Verify) {
                other.insert(name);
            }
            continue;
        };
        require(
            safe_name(&name) && !sensitive(&name) && names.insert(name.to_lowercase()),
            "unsafe or duplicate Allure name",
        )?;
        found |= matches!(kind, Kind::Result);
        let raw = read(&e.path())?;
        let bytes = record(&raw, kind, &mut refs)?;
        match op {
            Operation::Register => {}
            Operation::Export { dest, .. } => fs::write(dest.join(&name), &bytes)?,
            Operation::Verify => require(raw == bytes, "unsafe Allure record")?,
        }
        hashes.insert(name.clone(), hash(&raw));
        entries.push(Entry {
            role: "allure".into(),
            path: format!("allure-results/{name}"),
            size: bytes.len() as u64,
            sha256: hash(&bytes),
        });
    }
    require(found, "no Allure results")?;
    if matches!(op, Operation::Verify) {
        require(other == refs, "missing or unreferenced Allure attachment")?;
    }
    if matches!(
        op,
        Operation::Export {
            attachments: false,
            ..
        }
    ) {
        require(
            refs.is_empty(),
            "review Allure attachments and specify --include-attachments",
        )?;
    }
    for name in refs {
        require(
            !sensitive(&name) && names.insert(name.to_lowercase()),
            "unsafe or duplicate attachment name",
        )?;
        let dest = match op {
            Operation::Export { dest, .. } => Some(dest.join(&name)),
            _ => None,
        };
        let (size, sha256) = attachment(
            &dir.join(&name),
            &name,
            dest.as_deref(),
            !matches!(op, Operation::Register),
        )?;
        hashes.insert(name.clone(), sha256.clone());
        entries.push(Entry {
            role: "attachment".into(),
            path: format!("allure-results/{name}"),
            size,
            sha256,
        });
    }
    Ok(hashes)
}

pub(crate) fn capture(root: &Path, name: &str) -> Registration {
    if !safe_name(name) || sensitive(name) {
        return Registration::Incomplete;
    }
    match scan(
        &root.join(name),
        Operation::Register,
        &mut BTreeSet::new(),
        &mut vec![],
    ) {
        Ok(files) => Registration::Ready {
            directory: name.into(),
            files,
        },
        Err(_) => Registration::Incomplete,
    }
}

pub(super) fn append(
    root: &Path,
    registration: &Registration,
    stage: &Path,
    attachments: bool,
    entries: &mut Vec<Entry>,
    names: &mut BTreeSet<String>,
) -> io::Result<()> {
    let Registration::Ready {
        directory: name,
        files,
    } = registration
    else {
        return Err(invalid("missing or invalid registered Allure results"));
    };
    directory(root)?;
    require(safe_name(name), "unsafe Allure directory")?;
    let dest = stage.join("allure-results");
    fs::create_dir_all(&dest)?;
    let data = scan(
        &root.join(name),
        Operation::Export {
            dest: &dest,
            attachments,
        },
        names,
        entries,
    )?;
    require(&data == files, "Allure results changed after execution")
}

pub(super) fn validate(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = vec![];
    scan(dir, Operation::Verify, &mut BTreeSet::new(), &mut entries)?;
    Ok(entries)
}
