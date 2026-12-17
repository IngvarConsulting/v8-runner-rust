//! One command owns stdin and stdout for the lifetime of the project exchange.
use std::io::{self, BufRead, BufReader, Read};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::de::{self, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::domain::source_history::{Analysis, Position, Project, Query};
use crate::output::presenter::Presenter;
use crate::output::text::JsonPresenter;
use crate::support::error::AppError;
use crate::use_cases::context::{ExecutionContext, HistoryChannel};

const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn attach(context: ExecutionContext, presenter: &Presenter) -> ExecutionContext {
    let Some(analyses) = presenter.source_history() else {
        return context;
    };
    context.with_source_history(Arc::new(StdioHistory {
        analyses,
        failed: Mutex::new(false),
    }))
}

#[derive(Debug)]
struct StdioHistory {
    analyses: Arc<Mutex<Vec<Analysis>>>,
    // Serialize requests. A late answer must never be read by the next analysis.
    failed: Mutex<bool>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    #[schemars(range(min = 2, max = 2))]
    version: u32,
    #[schemars(regex(pattern = "^request$"))]
    phase: &'static str,
    nonce: &'a str,
    #[serde(flatten)]
    query: &'a Query,
}

impl HistoryChannel for StdioHistory {
    fn request(
        &self,
        query: &Query,
        interrupted: &mut dyn FnMut() -> Option<AppError>,
    ) -> Result<Option<Project>, AppError> {
        let mut failed = self
            .failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *failed {
            return Err(disconnected());
        }
        *failed = true;
        if let Some(error) = interrupted() {
            return Err(error);
        }
        let nonce = uuid::Uuid::new_v4().to_string();
        let _wait = crate::support::timing::client("client.history");
        JsonPresenter::write_frame(&Request {
            version: 2,
            phase: "request",
            nonce: &nonce,
            query,
        })
        .map_err(|_| AppError::Runtime("Cannot write source history request".into()))?;
        let answer = read_reply(&nonce, &query.binding, interrupted)?;
        *failed = false;
        Ok(answer)
    }

    fn record(&self, analysis: Analysis) {
        let mut analyses = self
            .analyses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = analyses
            .iter_mut()
            .find(|item| item.binding == analysis.binding)
        {
            *previous = analysis;
        } else {
            analyses.push(analysis);
        }
    }
}

fn disconnected() -> AppError {
    AppError::Runtime("Source history channel closed before the response ended".into())
}

// Only the worker can block on a pipe read. Stop at the first LF, leaving any
// following bytes in stdin's shared buffer. A failed exchange ends the command.
fn read_reply(
    nonce: &str,
    binding: &str,
    interrupted: &mut dyn FnMut() -> Option<AppError>,
) -> Result<Option<Project>, AppError> {
    let (send, input) = mpsc::sync_channel(2);
    std::thread::Builder::new()
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            while let Ok(bytes) = stdin.fill_buf() {
                if bytes.is_empty() {
                    break;
                }
                let end = bytes.iter().position(|&b| b == b'\n');
                let len = end.map_or(bytes.len(), |i| i + 1);
                let sent = send.send(bytes[..len].to_vec());
                stdin.consume(len);
                if end.is_some() || sent.is_err() {
                    break;
                }
            }
        })
        .map_err(|_| AppError::Runtime("Cannot start source history reader".into()))?;
    let mut frame = Frame {
        input,
        interrupted,
        pending: io::Cursor::default(),
        done: false,
        failure: None,
    };
    let result = parse_reply(BufReader::new(&mut frame), nonce, binding);
    // A syntax error can precede the last chunk. Only a *terminated* malformed
    // line is a validation error, even if the invalid byte was the first one.
    if !frame.done && frame.failure.is_none() {
        let _ = io::copy(&mut frame, &mut io::sink());
    }
    if let Some(error) = frame.failure {
        return Err(error);
    }
    if let Some(error) = interrupted() {
        return Err(error);
    }
    result
}

struct Frame<'a> {
    input: mpsc::Receiver<Vec<u8>>,
    interrupted: &'a mut dyn FnMut() -> Option<AppError>,
    pending: io::Cursor<Vec<u8>>,
    done: bool,
    failure: Option<AppError>,
}

impl Read for Frame<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.pending.fill_buf()?.is_empty() {
            return self.pending.read(buf);
        }
        if self.done || self.failure.is_some() || buf.is_empty() {
            return Ok(0);
        }
        let deadline = Instant::now() + TIMEOUT;
        let error = loop {
            if let Some(error) = (self.interrupted)() {
                break error;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break AppError::TimedOut("Timed out waiting for source history".into());
            }
            match self
                .input
                .recv_timeout(remaining.min(Duration::from_millis(10)))
            {
                Ok(chunk) => {
                    self.done = chunk.ends_with(b"\n");
                    self.pending = io::Cursor::new(chunk);
                    return self.pending.read(buf);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break disconnected(),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        self.failure = Some(error);
        Ok(0)
    }
}

fn parse_reply(reader: impl Read, nonce: &str, binding: &str) -> Result<Option<Project>, AppError> {
    use serde::Deserializer;
    let mut input = serde_json::Deserializer::from_reader(reader);
    input
        .deserialize_map(Reply { nonce, binding })
        .and_then(|reply| input.end().map(|()| reply))
        .map_err(|_| AppError::Validation("Invalid source history response".into()))
}

struct Reply<'a> {
    nonce: &'a str,
    binding: &'a str,
}

impl<'de> Visitor<'de> for Reply<'_> {
    type Value = Option<Project>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a project or unavailable response")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let invalid = || A::Error::custom("invalid response");
        let mut version = None;
        let mut phase = None;
        let mut nonce = None;
        let mut binding = None;
        let mut base = None;
        let mut position = None;
        let mut has_entries = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "version" if version.is_none() => version = Some(map.next_value::<u32>()?),
                "phase" if phase.is_none() => phase = Some(map.next_value::<String>()?),
                "nonce" if nonce.is_none() => nonce = Some(map.next_value::<String>()?),
                "binding" if binding.is_none() => binding = Some(map.next_value::<String>()?),
                "base" if base.is_none() => {
                    base = Some(map.next_value::<Option<WirePosition>>()?.map(|p| p.0))
                }
                "position" if position.is_none() => {
                    position = Some(map.next_value::<WirePosition>()?.0)
                }
                "entries" => {
                    has_entries = true;
                    break;
                }
                _ => return Err(invalid()),
            }
        }
        if version != Some(2)
            || nonce.as_deref() != Some(self.nonce)
            || binding.as_deref() != Some(self.binding)
        {
            return Err(invalid());
        }
        if !has_entries
            && phase.as_deref() == Some("unavailable")
            && base.is_none()
            && position.is_none()
        {
            return Ok(None);
        }
        if !has_entries || phase.as_deref() != Some("project") {
            return Err(invalid());
        }
        let base = base.ok_or_else(invalid)?;
        let position = position.ok_or_else(invalid)?;
        let entries: Vec<(String, Option<String>)> = map.next_value()?;
        if map.next_key::<String>()?.as_deref() != Some("count")
            || map.next_value::<u64>()? != entries.len() as u64
            || map.next_key::<String>()?.is_some()
            || !entries.windows(2).all(|pair| pair[0].0 < pair[1].0)
            || entries.iter().any(|(_, hash)| match hash {
                Some(hash) => {
                    hash.len() != 40
                        || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                }
                None => base.is_none(),
            })
        {
            return Err(invalid());
        }
        Ok(Some(Project {
            base,
            position,
            entries,
        }))
    }
}

// Derived struct deserializers also accept positional arrays. The protocol
// requires an object, including when the position occurs in the nullable base.
struct WirePosition(Position);
impl<'de> Deserialize<'de> for WirePosition {
    fn deserialize<D: de::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = WirePosition;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a source position object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let position = Position::deserialize(de::value::MapAccessDeserializer::new(map))?;
                if !(1..=256).contains(&position.epoch.len()) {
                    return Err(A::Error::custom("invalid epoch"));
                }
                Ok(WirePosition(position))
            }
        }
        input.deserialize_map(Object)
    }
}

// The independent push_scope frame retains its total deadline and size limit.
pub(crate) fn read_frame(
    limit: u64,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<Option<Vec<u8>>, AppError> {
    let deadline = Instant::now() + TIMEOUT;
    let (send, input) = mpsc::sync_channel(1);
    // A pipe read can block past cancellation. At most one such reader survives
    // until process exit, since a timeout disables the channel for this command.
    std::thread::Builder::new()
        .spawn(move || {
            let mut bytes = Vec::new();
            let read = std::io::stdin()
                .lock()
                .take(limit + 1)
                .read_until(b'\n', &mut bytes);
            if read.is_ok() && !bytes.is_empty() && bytes.len() as u64 <= limit {
                let _ = send.send(bytes);
            }
        })
        .map_err(|_| AppError::Validation("Cannot start source history reader".into()))?;
    loop {
        if interrupted() {
            return Ok(None);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        match input.recv_timeout(remaining.min(Duration::from_millis(10))) {
            Ok(bytes) => return Ok(Some(bytes)),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code, reason = "schema for incoming project answers")]
    struct ProjectResponse {
        #[schemars(range(min = 2, max = 2))]
        version: u32,
        #[schemars(regex(pattern = "^project$"))]
        phase: String,
        nonce: String,
        binding: String,
        #[serde(flatten)]
        project: Project,
        count: u64,
    }

    #[derive(schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code, reason = "schema for explicit unavailability")]
    struct Unavailable {
        #[schemars(range(min = 2, max = 2))]
        version: u32,
        #[schemars(regex(pattern = "^unavailable$"))]
        phase: String,
        nonce: String,
        binding: String,
    }

    #[derive(schemars::JsonSchema)]
    #[serde(untagged)]
    #[allow(dead_code, reason = "schema for both sides of the stdio exchange")]
    enum Message {
        Query(Request<'static>),
        Project(ProjectResponse),
        Unavailable(Unavailable),
        Result(crate::output::presenter::Terminal<'static, serde_json::Value>),
    }

    #[test]
    fn generated_source_history_schema_is_current() {
        use serde_json::json;
        let mut schema =
            crate::command_data::generated_schema(schemars::schema_for!(Message), "source-history");
        schema["$id"] = json!(format!(
            "{}/source-history.schema.json",
            crate::command_data::REPOSITORY_RAW_SCHEMA_ROOT
        ));
        schema["title"] = json!("v8-runner source history v2");
        // These Options are always sent, including when the value is null.
        for (name, field) in [
            ("Request", "position"),
            ("ProjectResponse", "base"),
            ("Analysis", "checked"),
            ("Analysis", "stored"),
        ] {
            schema["$defs"][name]["required"]
                .as_array_mut()
                .unwrap()
                .push(json!(field));
        }
        let entries = &mut schema["$defs"]["ProjectResponse"]["properties"]["entries"]["items"];
        entries["prefixItems"][1]["pattern"] = json!("^[0-9a-f]{40}$");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("docs/schemas/source-history.schema.json");
        let expected = crate::command_data::schema_json_pretty(&schema);
        if std::env::var_os("UPDATE_SOURCE_HISTORY_SCHEMA").is_some() {
            std::fs::write(&path, &expected).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            expected,
            "UPDATE_SOURCE_HISTORY_SCHEMA=1 cargo test generated_source_history_schema_is_current"
        );
        let validator = jsonschema::validator_for(&schema).unwrap();

        let mut request = json!({"version":2,"phase":"request","nonce":"n","binding":"b","source_set":"main","root":"/main","scope":"Push","position":null});
        assert!(validator.is_valid(&request));
        request.as_object_mut().unwrap().remove("position");
        assert!(!validator.is_valid(&request));
        let mut reply: serde_json::Value = serde_json::from_str(REPLY).unwrap();
        assert!(validator.is_valid(&reply));
        reply["entries"][0][1] = json!("abc");
        assert!(!validator.is_valid(&reply));
        assert!(validator
            .is_valid(&json!({"version":2,"phase":"unavailable","nonce":"n","binding":"b"})));
    }

    const REPLY: &str = concat!(
        r#"{"version":2,"phase":"project","nonce":"n","binding":"b","base":null,"position":{"epoch":"e","number":0},"entries":[["a","e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"]],"count":1}"#,
        "\n"
    );

    #[test]
    fn history_requires_the_expected_request_and_binding() {
        assert!(matches!(
            parse_reply(REPLY.as_bytes(), "n", "b"),
            Ok(Some(_))
        ));
        for (nonce, binding) in [("foreign", "b"), ("n", "foreign")] {
            assert!(matches!(
                parse_reply(REPLY.as_bytes(), nonce, binding),
                Err(AppError::Validation(_))
            ));
        }
    }

    #[test]
    fn history_rejects_malformed_frames_and_unknown_versions() {
        for (before, after) in [
            ("\"version\":2", "\"version\":1"),
            ("\"epoch\"", "\"other\":1,\"epoch\""),
            ("\"epoch\"", "\"epoch\":\"e\",\"epoch\""),
            ("\"nonce\"", "\"nonce\":\"n\",\"nonce\""),
            ("\"base\":null,", ""),
            ("\"base\":null,", "\"count\":1,\"base\":null,"),
            ("\"count\":1", "\"count\":2"),
            ("\"count\":1", "\"count\":1.0"),
            ("\"count\":1", "\"count\":1,\"count\":1"),
            ("\"number\":0", "\"number\":18446744073709551616"),
            ("{\"epoch\":\"e\",\"number\":0}", "[\"e\",0]"),
            ("\"epoch\":\"e\"", "\"epoch\":\"\""),
            ("e69de29b", "E69de29b"),
            ("\"e69de29bb2d1d6434b8b29ae775ad8c2e48c5391\"", "null"),
        ] {
            let line = REPLY.replace(before, after);
            assert!(
                matches!(
                    parse_reply(line.as_bytes(), "n", "b"),
                    Err(AppError::Validation(_))
                ),
                "{line}"
            );
        }
        for length in [128, 129] {
            let line = REPLY
                .replace("\"e\"", &format!("\"{}\"", "я".repeat(length)))
                .replace("\"number\":0", "\"number\":18446744073709551615");
            assert_eq!(
                parse_reply(line.as_bytes(), "n", "b").is_ok(),
                length == 128
            );
        }
    }
}
