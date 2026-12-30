//! Shared structure of flat Allure Results. Callers own filesystem and export policy.
use serde_json::Value;
use std::io;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Result,
    Container,
}

impl Kind {
    pub fn from_name(name: &str) -> Option<Self> {
        if name.ends_with("-result.json") {
            Some(Self::Result)
        } else if name.ends_with("-container.json") {
            Some(Self::Container)
        } else {
            None
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Allure record")
}

/// A source is a single file in the batch, never a result or a container.
/// Callers must still check file identity, links and access permissions.
pub fn valid_source(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['/', '\\', ':', '\0'])
        && Kind::from_name(&name.to_ascii_lowercase()).is_none()
}

pub fn validate(item: &Value, kind: Kind) -> io::Result<()> {
    validate_structure(item, kind)?;
    visit_attachments(item, &mut |source| {
        if valid_source(source) {
            Ok(())
        } else {
            Err(invalid())
        }
    })
}

/// Check kind-specific fields. Pair with visit_attachments for recursive validation
/// when the caller needs a custom policy for unavailable sources.
pub fn validate_structure(item: &Value, kind: Kind) -> io::Result<()> {
    if kind == Kind::Result && !item["name"].is_string() {
        return Err(invalid());
    }
    Ok(())
}

fn check_node(item: &Value) -> io::Result<()> {
    if !item.is_object()
        || ["uuid", "historyId", "name", "status"].iter().any(|key| {
            item.get(key)
                .is_some_and(|v| !v.is_null() && !v.is_string())
        })
        || item.get("children").is_some_and(|v| {
            v.as_array()
                .is_none_or(|a| a.iter().any(|v| !v.is_string()))
        })
        || item.get("statusDetails").is_some_and(|v| {
            v.as_object().is_none_or(|d| {
                d.iter().any(|(key, v)| {
                    if matches!(key.as_str(), "message" | "trace") {
                        // YaXUnit 25.12 writes both fields as null on success.
                        !v.is_string() && !v.is_null()
                    } else {
                        !v.is_boolean() && !v.is_string()
                    }
                })
            })
        })
    {
        return Err(invalid());
    }
    if let Some(labels) = item.get("labels") {
        for label in labels.as_array().ok_or_else(invalid)? {
            if !label["name"].is_string() || !label["value"].is_string() {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// Visit every reference in document order, including repeated sources.
/// Propagate visitor failures without visiting later attachments.
pub fn visit_attachments(
    item: &Value,
    visit: &mut impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    check_node(item)?;
    if let Some(list) = item.get("attachments") {
        for entry in list.as_array().ok_or_else(invalid)? {
            if ["name", "type"]
                .iter()
                .any(|key| entry.get(key).is_some_and(|v| !v.is_string()))
            {
                return Err(invalid());
            }
            visit(entry["source"].as_str().ok_or_else(invalid)?)?;
        }
    }
    for key in ["steps", "befores", "afters"] {
        if let Some(list) = item.get(key) {
            for child in list.as_array().ok_or_else(invalid)? {
                visit_attachments(child, visit)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fixtures_preserve_references_and_propagate_errors() {
        let step = json!({"attachments":[{"source":"a.png"}]});
        let item = json!({"children":["u"],"befores":[{"steps":[step]}],"afters":[step]});
        validate(&item, Kind::Container).unwrap();
        let mut seen = Vec::new();
        visit_attachments(&item, &mut |s| {
            seen.push(s.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, ["a.png", "a.png"]);
        let mut n = 0;
        let error = visit_attachments(&item, &mut |_| {
            n += 1;
            Err(io::ErrorKind::Interrupted.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(n, 1);
    }

    #[test]
    fn yaxunit_success_has_null_message_and_trace() {
        let mut item =
            json!({"name":"case","status":"passed","statusDetails":{"message":null,"trace":null}});
        validate(&item, Kind::Result).unwrap();
        item["statusDetails"]["message"] = json!([]);
        assert!(validate(&item, Kind::Result).is_err());
    }

    #[test]
    fn optional_fields_may_be_null_in_saved_batches() {
        validate(&json!({"name":"case","historyId":null}), Kind::Result).unwrap();
        validate(&json!({"name":null,"children":[]}), Kind::Container).unwrap();
        assert!(validate(&json!({"name":null}), Kind::Result).is_err());
    }

    #[test]
    fn rejects_broken_records_and_non_attachment_sources() {
        assert_eq!(Kind::from_name("x-result.json"), Some(Kind::Result));
        assert_eq!(Kind::from_name("c-container.json"), Some(Kind::Container));
        validate(&json!({"name":"case","status":"passed"}), Kind::Result).unwrap();
        for bad in [
            json!({"steps":[{"statusDetails":[]}]}),
            json!({"steps":[{"attachments":[{"name":1,"source":"x.png"}]}]}),
            json!({"steps":{}}),
            json!({"steps":[1]}),
            json!({"attachments":[{}]}),
            json!({"children":[1]}),
            json!({"labels":1}),
            json!({"afters":[{"attachments":false}]}),
        ] {
            assert!(validate(&bad, Kind::Container).is_err());
        }
        for source in [
            "",
            ".",
            "..",
            "a/b",
            r"a\b",
            "c:x",
            "a-result.json",
            "A-CONTAINER.JSON",
        ] {
            assert!(
                validate(&json!({"attachments":[{"source":source}]}), Kind::Container).is_err()
            );
        }
    }
}
