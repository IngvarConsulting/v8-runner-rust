//! Interpret only the CRS response sections needed by an explicit lock query.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::{Failure, Lock};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Response {
    CallReturn(Box<Reply>),
    CallException(Exception),
}

#[derive(Deserialize)]
struct Reply {
    ok: Option<Value>,
    exc: Option<Exception>,
    exception: Option<Exception>,
    #[serde(rename = "statMap")]
    stats: Option<Map<State>>,
    users: Option<Map<Details>>,
    objects: Option<Map<Object>>,
    info: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Value {
    #[serde(rename = "@value", alias = "$text")]
    value: String,
}

#[derive(Deserialize)]
struct Exception {
    #[serde(rename = "@value", alias = "$text", default)]
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Map<T> {
    value: Option<Vec<Entry<T>>>,
}
#[derive(Deserialize)]
struct Entry<T> {
    first: Value,
    second: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    revised: Value,
    #[serde(rename = "revisorID")]
    revisor_id: Option<Value>,
    revise_date: Option<Value>,
    ver_num: Value,
}

#[derive(Deserialize)]
struct Details {
    info: Info,
}
#[derive(Deserialize)]
struct Info {
    id: Value,
    name: Value,
}

#[derive(Deserialize)]
struct Object {
    info: ObjectInfo,
}
#[derive(Deserialize)]
struct ObjectInfo {
    #[serde(rename = "_super")]
    identity: Identity,
    name: Value,
    #[serde(rename = "verNum")]
    version: Value,
    removed: Value,
}
#[derive(Deserialize)]
struct Identity {
    id: Value,
}

impl Exception {
    // The same exception class covers both a missing repository and a bad login.
    // Classify known messages locally. Never put the server payload in a diagnostic.
    fn failure(&self) -> Failure {
        let encoded: String = self.value.split_ascii_whitespace().collect();
        let message = STANDARD
            .decode(encoded)
            .ok()
            .and_then(|s| String::from_utf8(s).ok());
        let text = message.as_deref().unwrap_or(&self.value).to_lowercase();
        if text.contains("ошибка аутентификации в хранилище")
            || text.contains("authentication failed")
            || text.contains("repository authentication error")
        {
            Failure::Authentication
        } else if text.contains("недостаточно прав")
            || text.contains("access denied")
            || text.contains("insufficient permissions")
        {
            Failure::Forbidden
        } else {
            Failure::Rejected
        }
    }
}

fn decode(body: &[u8]) -> Result<Box<Reply>, Failure> {
    let response: Response = quick_xml::de::from_reader(body).map_err(|_| Failure::Invalid)?;
    let reply = match response {
        Response::CallReturn(reply) => reply,
        Response::CallException(exception) => return Err(exception.failure()),
    };
    if let Some(exception) = reply
        .exc
        .iter()
        .chain(&reply.exception)
        .find(|e| !e.value.trim().is_empty())
    {
        return Err(exception.failure());
    }
    if reply
        .ok
        .as_ref()
        .is_some_and(|v| !matches!(v.value.as_str(), "true" | "1"))
    {
        return Err(Failure::Rejected);
    }
    Ok(reply)
}

pub(super) fn login(body: &[u8]) -> Result<(), Failure> {
    decode(body)?.info.ok_or(Failure::Invalid)?;
    Ok(())
}

pub(super) struct Held {
    pub id: Uuid,
    pub owner: Uuid,
    pub version: u64,
    pub date: String,
}

impl Value {
    fn id(&self) -> Result<Uuid, Failure> {
        Uuid::parse_str(&self.value).map_err(|_| Failure::Invalid)
    }
}

pub(super) fn statistics(body: &[u8]) -> Result<(Vec<Held>, HashMap<Uuid, String>), Failure> {
    let reply = decode(body)?;
    let mut held = Vec::new();
    let mut seen = HashSet::new();
    for entry in reply
        .stats
        .ok_or(Failure::Invalid)?
        .value
        .unwrap_or_default()
    {
        let id = entry.first.id()?;
        if !seen.insert(id) {
            return Err(Failure::Invalid);
        }
        let state = entry.second;
        match state.revised.value.as_str() {
            "false" | "0" => continue,
            "true" | "1" => {}
            _ => return Err(Failure::Invalid),
        }
        let date = state.revise_date.ok_or(Failure::Invalid)?.value;
        chrono::NaiveDateTime::parse_from_str(&date, "%Y-%m-%dT%H:%M:%S%.f")
            .map_err(|_| Failure::Invalid)?;
        held.push(Held {
            id,
            owner: state.revisor_id.ok_or(Failure::Invalid)?.id()?,
            version: state.ver_num.value.parse().map_err(|_| Failure::Invalid)?,
            date,
        });
    }
    let mut owners = HashMap::new();
    if !held.is_empty() {
        for row in reply
            .users
            .ok_or(Failure::Invalid)?
            .value
            .unwrap_or_default()
        {
            let id = row.first.id()?;
            if id != row.second.info.id.id()?
                || owners.insert(id, row.second.info.name.value).is_some()
            {
                return Err(Failure::Invalid);
            }
        }
    }
    Ok((held, owners))
}

pub(super) fn names(
    body: &[u8],
    version: u64,
    batch: &mut HashMap<Uuid, Lock>,
) -> Result<(), Failure> {
    let objects = decode(body)?.objects.ok_or(Failure::Invalid)?;
    for row in objects.value.unwrap_or_default() {
        // A descriptor is keyed by position. Only the nested identity is the object UUID.
        let info = row.second.info;
        if let Some(lock) = batch.get_mut(&info.identity.id.id()?) {
            if !lock.name.is_empty()
                || info.version.value.parse::<u64>() != Ok(version)
                || !matches!(info.removed.value.as_str(), "false" | "0")
            {
                return Err(Failure::Invalid);
            }
            lock.name = info.name.value;
        }
    }
    if batch.values().any(|l| {
        [&l.owner, &l.name]
            .iter()
            .any(|s| s.trim().is_empty() || s.contains(char::is_control))
    }) {
        return Err(Failure::Invalid);
    }
    Ok(())
}
