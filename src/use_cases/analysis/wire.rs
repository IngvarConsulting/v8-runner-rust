use anyhow::{ensure, Result};
use serde::{ser::SerializeSeq, Deserialize, Serializer};
use serde_json::{ser::Formatter, value::RawValue, Value};
use std::io::Write;

#[derive(Deserialize)]
pub(super) struct Document<'a> {
    pub version: String,
    #[serde(borrow)]
    pub runs: Vec<Run<'a>>,
}

// Keep the large result arrays as slices of the original input until their turn.
// Other run fields must survive filtering, including unknown SARIF extensions.
#[derive(Deserialize)]
pub(super) struct Run<'a> {
    #[serde(borrow)]
    results: &'a RawValue,
    #[serde(flatten)]
    header: Value,
}

impl std::ops::Deref for Run<'_> {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.header
    }
}

impl Run<'_> {
    // Validate the entire report before emitting anything from it. The last run
    // may be malformed even if all earlier runs are usable.
    pub fn validate_results(&mut self, single: bool) -> Result<()> {
        let results: Value = serde_json::from_str(self.results.get())?;
        ensure!(
            results
                .as_array()
                .is_some_and(|rs| rs.iter().all(|r| r["message"].is_object())),
            "invalid results"
        );
        // The common single-run case needs no second parse. For multiple runs
        // release the tree now so memory is bounded by the largest result array.
        if single {
            self.header["results"] = results;
        }
        Ok(())
    }

    pub fn materialize(&mut self) -> Result<&mut Value> {
        if self.header.get("results").is_none() {
            self.header["results"] = serde_json::from_str(self.results.get())?;
        }
        Ok(&mut self.header)
    }
}

// Serialize one array element at a time at the same indentation as the original
// pretty-printed document. The outer object also contains the SARIF version.
pub(super) fn serializer<W: Write>(
    mut writer: W,
) -> Result<serde_json::Serializer<W, serde_json::ser::PrettyFormatter<'static>>> {
    let mut formatter = serde_json::ser::PrettyFormatter::new();
    formatter.begin_object(&mut writer)?;
    writer.write_all(b"\n  \"runs\": ")?;
    Ok(serde_json::Serializer::with_formatter(writer, formatter))
}

pub(super) struct Runs<S> {
    seq: S,
    error: Option<serde_json::Error>,
}

pub(super) fn start<S: Serializer<Error = serde_json::Error>>(
    serializer: S,
) -> Result<Runs<S::SerializeSeq>> {
    Ok(Runs {
        seq: serializer.serialize_seq(None)?,
        error: None,
    })
}

impl<S: SerializeSeq<Error = serde_json::Error>> Runs<S> {
    // Output failures are fatal to the whole command, unlike errors in one input.
    pub fn push(&mut self, run: Value) {
        if self.error.is_none() {
            self.error = self.seq.serialize_element(&run).err();
        }
    }

    pub fn check(&mut self) -> Result<()> {
        if let Some(err) = self.error.take() {
            return Err(err.into());
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        self.seq.end()?;
        Ok(())
    }
}
