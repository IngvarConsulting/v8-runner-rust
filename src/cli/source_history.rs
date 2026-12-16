//! One command owns stdin and stdout for the lifetime of the history exchange.
use std::io::{BufRead, Read};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::domain::source_history::{Analysis, Interval, Query};
use crate::output::presenter::Presenter;
use crate::output::text::JsonPresenter;
use crate::support::error::AppError;
use crate::use_cases::context::{ExecutionContext, HistoryChannel};

const MAX_FRAME: u64 = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn attach(
    context: ExecutionContext,
    presenter: &Presenter,
    project: bool,
) -> ExecutionContext {
    let Some(analyses) = presenter.source_history() else {
        return context;
    };
    let channel = StdioHistory {
        analyses,
        project,
        enabled: Mutex::new(true),
    };
    context.with_source_history(Arc::new(channel))
}

#[derive(Debug)]
struct StdioHistory {
    project: bool,
    analyses: Arc<Mutex<Vec<Analysis>>>,
    // Serialize requests and never consume a late answer for the next source set.
    enabled: Mutex<bool>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    #[schemars(range(min = 1, max = 1))]
    version: u32,
    #[schemars(regex(pattern = "^request$"))]
    phase: &'static str,
    nonce: &'a str,
    #[serde(flatten)]
    query: &'a Query,
}

impl HistoryChannel for StdioHistory {
    fn project(&self) -> bool {
        self.project
    }

    fn request(
        &self,
        query: &Query,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Interval>, AppError> {
        let mut enabled = self
            .enabled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !*enabled || interrupted() {
            return Ok(None);
        }
        let nonce = uuid::Uuid::new_v4().to_string();
        let _wait = crate::support::timing::client("client.history");
        JsonPresenter::write_frame(&Request {
            version: 1,
            phase: "request",
            nonce: &nonce,
            query,
        })
        .map_err(|_| AppError::Validation("Cannot write source history request".into()))?;
        let reply = Self::wait_for_reply(&nonce, &query.binding, interrupted);
        *enabled = matches!(reply, Ok(Some(_)));
        reply
    }

    fn record(&self, analysis: Analysis) {
        self.analyses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(analysis);
    }
}

impl StdioHistory {
    fn wait_for_reply(
        nonce: &str,
        binding: &str,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Interval>, AppError> {
        read_frame(MAX_FRAME, interrupted)?
            .map_or(Ok(None), |bytes| parse_reply(&bytes, nonce, binding))
    }
}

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

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Reply {
    #[schemars(range(min = 1, max = 1))]
    version: u32,
    #[schemars(regex(pattern = "^history$"))]
    phase: String,
    nonce: String,
    binding: String,
    #[serde(flatten)]
    interval: Interval,
}

fn parse_reply(bytes: &[u8], nonce: &str, binding: &str) -> Result<Option<Interval>, AppError> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let invalid = || AppError::Validation("Invalid source history response".into());
    if !bytes.ends_with(b"\n") {
        return Err(invalid());
    }
    let Ok(reply) = serde_json::from_slice::<Reply>(bytes) else {
        // A future protocol need not have v1 fields. Only probe its header on failure.
        return match serde_json::from_slice::<Version>(bytes) {
            Ok(header) if header.version != 1 => Ok(None),
            _ => Err(invalid()),
        };
    };
    if reply.version != 1 {
        return Ok(None);
    }
    if reply.phase != "history" || reply.nonce != nonce || reply.binding != binding {
        return Err(invalid());
    }
    Ok(Some(reply.interval))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(schemars::JsonSchema)]
    #[serde(untagged)]
    #[allow(dead_code, reason = "schema for both sides of the stdio exchange")]
    enum Message {
        Query(Request<'static>),
        History(Reply),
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
        schema["title"] = json!("v8-runner source history v1");
        // These Options are always sent, including when the value is null.
        for (name, field) in [
            ("Request", "position"),
            ("Analysis", "checked"),
            ("Analysis", "stored"),
        ] {
            schema["$defs"][name]["required"]
                .as_array_mut()
                .unwrap()
                .push(json!(field));
        }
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
        let mut request = json!({"version":1,"phase":"request","nonce":"n","binding":"b","source_set":"main","position":null});
        assert!(validator.is_valid(&request));
        request.as_object_mut().unwrap().remove("position");
        assert!(!validator.is_valid(&request));
        let mut reply: serde_json::Value = serde_json::from_str(REPLY).unwrap();
        assert!(validator.is_valid(&reply));
        reply["phase"] = json!("request");
        assert!(!validator.is_valid(&reply));
    }

    const REPLY: &str = concat!(
        r#"{"version":1,"phase":"history","nonce":"n","binding":"b","epoch":"e","from":0,"to":0,"complete":true,"events":[]}"#,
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
    fn history_rejects_malformed_frames_and_falls_back_on_unknown_version() {
        let extra = REPLY.replace("\"epoch\"", "\"other\":1,\"epoch\"");
        let duplicate = REPLY.replace("\"nonce\"", "\"nonce\":\"n\",\"nonce\"");
        for frame in [extra.as_str(), duplicate.as_str(), REPLY.trim_end(), "{}\n"] {
            assert!(matches!(
                parse_reply(frame.as_bytes(), "n", "b"),
                Err(AppError::Validation(_))
            ));
        }
        assert!(matches!(
            parse_reply(b"{\"version\":2}\n", "n", "b"),
            Ok(None)
        ));
    }
}
