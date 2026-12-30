use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{ser::Formatter, value::RawValue, Value};
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
};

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
    #[serde(borrow, default)]
    results: Option<&'a RawValue>,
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
    pub fn materialize(
        &mut self,
        name: Option<&str>,
        prepare: impl FnOnce(&str) -> Result<()>,
    ) -> Result<&mut Value> {
        ensure!(
            self.header
                .pointer("/tool/driver/name")
                .and_then(Value::as_str)
                .is_some(),
            "missing driver"
        );

        let results: Value = serde_json::from_str(self.results.context("missing results")?.get())?;
        ensure!(
            results
                .as_array()
                .is_some_and(|rs| rs.iter().all(|r| r["message"].is_object())),
            "invalid results"
        );
        self.header["results"] = results;
        let run = &mut self.header;
        ensure!(
            run["properties"].is_null() || run["properties"].is_object(),
            "invalid run properties"
        );
        let declared = &run["properties"]["v8SourceSet"];
        if let Some(expected) = name {
            ensure!(
                declared.is_null() || declared == expected,
                "source set mismatch"
            );
        } else if let Some(actual) = declared.as_str() {
            prepare(actual)?;
        } else {
            ensure!(
                declared.is_null() && super::is_check(run),
                "missing v8SourceSet: use SET=SARIF"
            );
        }
        Ok(run)
    }
}

const PREFIX: &[u8] = b"{\n  \"runs\": [";

pub(super) struct Runs<'a> {
    writer: BufWriter<&'a mut File>,
    empty: bool,
    error: Option<anyhow::Error>,
}

impl<'a> Runs<'a> {
    pub fn new(file: &'a mut File) -> Result<Self> {
        let mut writer = BufWriter::new(file);
        writer.write_all(PREFIX)?;
        Ok(Self {
            writer,
            empty: true,
            error: None,
        })
    }

    pub fn checkpoint(&mut self) -> Result<u64> {
        Ok(self.writer.stream_position()?)
    }

    pub fn rollback(&mut self, position: u64) -> Result<()> {
        self.writer.seek(SeekFrom::Start(position))?;
        self.writer.get_mut().set_len(position)?;
        self.empty = position == PREFIX.len() as u64;
        Ok(())
    }

    // Start a fresh formatter at the depth of a runs element. A rollback then
    // needs only the file position, with no hidden serializer state to rewind.
    fn write_run(&mut self, run: &Value) -> Result<()> {
        let mut formatter = serde_json::ser::PrettyFormatter::new();
        formatter.begin_object(&mut std::io::sink())?;
        formatter.begin_array(&mut std::io::sink())?;
        formatter.begin_array_value(&mut self.writer, self.empty)?;
        run.serialize(&mut serde_json::Serializer::with_formatter(
            &mut self.writer,
            formatter,
        ))?;
        self.empty = false;
        Ok(())
    }

    // Output failures are fatal to the whole command, unlike errors in one input.
    pub fn push(&mut self, run: Value) {
        if self.error.is_none() {
            self.error = self.write_run(&run).err();
        }
    }

    pub fn check(&mut self) -> Result<()> {
        self.error.take().map_or(Ok(()), Err)
    }

    pub fn finish(mut self) -> Result<()> {
        if !self.empty {
            self.writer.write_all(b"\n  ")?;
        }
        self.writer.write_all(b"],\n  \"version\": \"2.1.0\"\n}")?;
        self.writer.flush()?;
        Ok(())
    }
}
