use super::*;
use serde_json::Value;
use std::io;

// Do not expose a list of secrets via Debug, even on a failed test.
#[derive(Default)]
pub(crate) struct Privacy {
    pub(super) protected: bool,
    temp: Option<va_temp::ManagerTemp>,
    reports: Vec<PathBuf>,
    secrets: Vec<String>,
    params: Option<(PathBuf, fs::File)>,
}

impl std::fmt::Debug for Privacy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Privacy")
    }
}

impl Privacy {
    pub(crate) fn isolate(
        &mut self,
        dir: &Path,
        obj: &mut serde_json::Map<String, Value>,
    ) -> io::Result<()> {
        let temp = va_temp::ManagerTemp::create(dir)?;
        temp.overlay(obj)?;
        self.temp = Some(temp);
        Ok(())
    }

    pub(super) fn temp_path(&self) -> Option<&Path> {
        self.temp.as_ref().map(|t| t.path.as_path())
    }

    pub(crate) fn protect(
        &mut self,
        dir: &Path,
        payload: &Value,
        config: &AppConfig,
    ) -> io::Result<()> {
        self.protected = true;
        self.params = Some((dir.join("va-params.json"), open_run_directory(dir)?));
        if let Some(p) = config.infobase.password.as_deref() {
            self.remember(p);
        }
        if let Some(profiles) = payload.as_object() {
            for (key, rows) in profiles {
                if matches!(
                    key.to_lowercase().as_str(),
                    "клиентытестирования"
                        | "данныеклиентовтестирования"
                        | "testclienttable"
                        | "datatestclients"
                ) {
                    self.collect(rows);
                }
            }
        }
        Ok(())
    }
    pub(super) fn remember(&mut self, v: &str) {
        if !v.is_empty() {
            self.secrets.push(v.to_owned());
            self.secrets.push(v.replace('"', "\"\"").replace('%', "%%"));
        }
    }
    fn collect(&mut self, value: &Value) {
        match value {
            Value::Object(fields) => {
                for (key, v) in fields {
                    if let Some(s) = v.as_str() {
                        if matches!(
                            key.to_lowercase().as_str(),
                            "путькинфобазе" | "pathtoinfobase"
                        ) {
                            use crate::platform::connection::{
                                declared_file_value, declared_parameters,
                            };
                            if let Some(parts) = declared_parameters(s) {
                                for (_, raw) in parts.iter().filter(|(key, _)| key == "pwd") {
                                    let password = declared_file_value(raw);
                                    self.remember(&password);
                                    self.remember(&password.replace("%%", "%"));
                                }
                            }
                        }
                        if matches!(key.to_lowercase().as_str(), "пароль" | "password" | "pwd")
                        {
                            self.remember(s)
                        }
                        if matches!(
                            key.to_lowercase().as_str(),
                            "доппараметры"
                                | "additionalparameters"
                                | "additionalparams"
                                | "addparams"
                        ) {
                            for p in crate::platform::secrets::va_password_arguments(s) {
                                self.remember(p);
                                self.remember(&p.replace("\"\"", "\"").replace("%%", "%"));
                            }
                        }
                    }
                }
            }
            Value::Array(rows) => {
                for row in rows {
                    self.collect(row)
                }
            }
            _ => {}
        }
    }
    pub(super) fn remove_params(&mut self) -> io::Result<()> {
        if let Some((path, dir)) = &self.params {
            let id = open_file_identity(dir)?;
            if !id.reliable() || filesystem_object_identity(path.parent().unwrap())? != id {
                return Err(io::Error::other("manager run directory changed"));
            }
            match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => self.params = None,
            }
        }
        Ok(())
    }
    pub(super) fn unsafe_xml(&self, bytes: &[u8]) -> bool {
        use quick_xml::events::Event;
        let Ok(raw) = std::str::from_utf8(bytes) else {
            return true;
        };
        let mut reader = quick_xml::Reader::from_str(raw);
        let mut text = String::new();
        loop {
            match reader.read_event() {
                Ok(Event::Start(tag) | Event::Empty(tag)) => {
                    for attr in tag.attributes() {
                        let Ok(attr) = attr else { return true };
                        let Ok(value) = attr.decode_and_unescape_value(reader.decoder()) else {
                            return true;
                        };
                        if !junit_metric(tag.name().as_ref(), attr.key.as_ref(), &value)
                            && self.unsafe_text(&value)
                        {
                            return true;
                        }
                    }
                    if self.unsafe_text(&text) {
                        return true;
                    }
                    text.clear();
                }
                Ok(Event::Text(v)) => match v.unescape() {
                    Ok(v) => text.push_str(&v),
                    Err(_) => return true,
                },
                Ok(Event::CData(v)) => text.push_str(&String::from_utf8_lossy(&v)),
                Ok(Event::End(_)) => {
                    if self.unsafe_text(&text) {
                        return true;
                    }
                    text.clear();
                }
                Ok(Event::Comment(v)) => {
                    if self.unsafe_text(&String::from_utf8_lossy(&v)) {
                        return true;
                    }
                }
                Ok(Event::Eof) => return self.unsafe_text(&text),
                Ok(Event::Decl(_)) => {}
                _ => return true,
            }
        }
    }

    // Inspect raw attachments as well as JSON strings after unescaping.
    pub(super) fn unsafe_allure(&self, name: &str, bytes: &[u8]) -> bool {
        if !self.protected {
            return false;
        }
        if self.unsafe_text(name) {
            return true;
        }
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let text = if bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"\xfe\xff") {
            let le = bytes[0] == 0xff;
            let words = bytes[2..].as_chunks::<2>().0.iter().map(|pair| {
                if le {
                    u16::from_le_bytes(*pair)
                } else {
                    u16::from_be_bytes(*pair)
                }
            });
            std::borrow::Cow::Owned(String::from_utf16_lossy(&words.collect::<Vec<_>>()))
        } else {
            String::from_utf8_lossy(bytes)
        };
        let name = name.to_ascii_lowercase();
        if name.ends_with(".json") && serde_json::from_str::<serde::de::IgnoredAny>(&text).is_err()
        {
            return true;
        }
        let metrics = name.ends_with("-result.json") || name.ends_with("-container.json");
        if !metrics && !text.contains('\\') {
            return self.unsafe_text(&text);
        }
        // Match whole string tokens so text imitating a timestamp inside a
        // message cannot be exempted. Keep duplicate keys and their values.
        static TOKEN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r#"("(?:[^"\\]|\\.)*")(?:\s*:\s*(?:(\[)|([0-9]+(?:\.[0-9]+)?(?:[Ee][+-]?[0-9]+)?)))?|[{}\[\]]"#)
                .unwrap()
        });
        // Only the root and execution records inside steps/before/after lists
        // have timestamps. Never exempt identically named custom properties.
        enum Scope {
            Record,
            Records,
            Other,
        }
        let mut scopes = Vec::new();
        let mut from = 0;
        for token in TOKEN.captures_iter(&text) {
            let timed = matches!(scopes.last(), Some(Scope::Record));
            match &token[0] {
                "{" => scopes.push(
                    if metrics
                        && (scopes.is_empty() || matches!(scopes.last(), Some(Scope::Records)))
                    {
                        Scope::Record
                    } else {
                        Scope::Other
                    },
                ),
                "[" => scopes.push(Scope::Other),
                "}" | "]" => {
                    scopes.pop();
                }
                _ => {
                    let raw = &token[1];
                    let decoded;
                    let key = if raw.contains('\\') {
                        let Ok(value) = serde_json::from_str::<String>(raw) else {
                            if name.ends_with(".json") {
                                return true;
                            }
                            continue;
                        };
                        if self.unsafe_text(&value) {
                            return true;
                        }
                        decoded = value;
                        decoded.as_str()
                    } else {
                        &raw[1..raw.len() - 1]
                    };
                    if token.get(2).is_some() {
                        scopes.push(if timed && matches!(key, "steps" | "befores" | "afters") {
                            Scope::Records
                        } else {
                            Scope::Other
                        });
                    } else if let Some(time) = token.get(3).filter(|t| {
                        timed
                            && matches!(key, "start" | "stop")
                            && t.as_str().bytes().all(|c| c.is_ascii_digit())
                    }) {
                        if self.unsafe_text(&text[from..time.start()]) {
                            return true;
                        }
                        from = time.end();
                    }
                }
            }
        }
        self.unsafe_text(&text[from..])
    }
    pub(super) fn unsafe_text(&self, s: &str) -> bool {
        static PASSWORD_STEP: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r#"(?i)(?:с\s+паролем|with\s+password)\s+["'\x60]"#).unwrap()
        });
        PASSWORD_STEP.is_match(s) || self.secrets.iter().any(|p| s.contains(p))
    }
    pub(super) fn filter(&self, s: &mut String) {
        if self.unsafe_text(s) {
            *s = "Vanessa diagnostic omitted: sensitive authentication data".into()
        }
    }
}
impl Drop for Privacy {
    fn drop(&mut self) {
        if self.remove_params().is_err() {
            tracing::warn!("cannot remove sensitive Vanessa parameters");
        }
    }
}
// Only structural fields produced by JUnit can be exempt from literal matching.
// Names, messages, output and arbitrary attributes can contain even a one-character secret.
fn junit_metric(tag: &[u8], key: &[u8], value: &str) -> bool {
    let suite = matches!(tag, b"testsuites" | b"testsuite");
    if !suite && tag != b"testcase" {
        return false;
    }
    match key {
        b"tests" | b"errors" | b"failures" | b"skipped" | b"disabled" if suite => {
            value.bytes().all(|c| c.is_ascii_digit())
        }
        b"time" => {
            let mut parts = value.splitn(2, '.');
            parts.all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
        }
        b"timestamp" => chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S").is_ok(),
        b"StartDate" | b"EndDate" => {
            chrono::NaiveDateTime::parse_from_str(value, "%Y%m%d%H%M%S").is_ok()
        }
        _ => false,
    }
}

pub(super) fn discard_sensitive(artifacts: &mut RunArtifacts) -> io::Result<()> {
    check_run_dir(artifacts)?;
    let mut result = discard_allure(artifacts);
    for path in artifacts.privacy.reports.drain(..) {
        let removal = require_path_in_run(&path, &artifacts.canonical_run_dir)
            .and_then(|_| fs::remove_file(path));
        result = result.and(removal);
    }
    result
}

// Never follow a report's attachment source. Allure files belong to this
// flat directory only, including orphan attachments from an aborted run.
fn allure_dir(artifacts: &RunArtifacts) -> io::Result<Option<PathBuf>> {
    check_run_dir(artifacts)?;
    let dir = artifacts.canonical_run_dir.join("allure");
    match dir.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(meta) if meta.is_dir() && dir.canonicalize()? == dir => Ok(Some(dir)),
        _ => Err(io::Error::other("invalid private Allure directory")),
    }
}

pub(super) fn discard_allure(artifacts: &RunArtifacts) -> io::Result<()> {
    if let Some(dir) = allure_dir(artifacts)? {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

fn sensitive_allure(artifacts: &RunArtifacts) -> io::Result<bool> {
    use crate::support::path::single_link;
    use std::io::Read;
    let Some(dir) = allure_dir(artifacts)? else {
        return Ok(false);
    };
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file() || path.canonicalize()? != path {
            return Ok(true);
        }
        let expected = filesystem_object_identity(&path)?;
        let mut file = fs::File::open(&path)?;
        if !expected.reliable()
            || !single_link(&file)?
            || open_file_identity(&file)? != expected
            || path.canonicalize()? != path
            || filesystem_object_identity(&path)? != expected
        {
            return Ok(true);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        if artifacts
            .privacy
            .unsafe_allure(&entry.file_name().to_string_lossy(), &bytes)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn finish(artifacts: &mut RunArtifacts) -> io::Result<()> {
    let mut result = artifacts.privacy.remove_params();
    check_run_dir(artifacts)?;
    let isolated = artifacts.privacy.temp.take();
    if let Some(temp) = &isolated {
        result = result.and(temp.clean().map_err(|error| {
            io::Error::other(format!("cannot clean private Vanessa BAT files: {error}"))
        }));
    }
    match sensitive_allure(artifacts) {
        Ok(false) => {}
        Ok(true) => artifacts.sensitive_report = true,
        Err(_) => {
            artifacts.sensitive_report = true;
            result = result.and(Err(io::Error::other(
                "cannot verify private Allure results",
            )));
        }
    }
    // A locked file must not prevent cleanup of independent logs or reports.
    // An arbitrary XML in TEMP is not a Vanessa test report.
    let files = walkdir::WalkDir::new(&artifacts.run_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() != 1
                || !(entry.file_name().eq_ignore_ascii_case("allure")
                    || (isolated.is_some() && entry.file_name().eq_ignore_ascii_case("va-tmp")))
        });
    for entry in files {
        let checked = match entry {
            Ok(entry) if entry.file_type().is_file() => inspect_file(artifacts, entry.path()),
            Ok(_) => continue,
            Err(error) => Err(error.into()),
        };
        result = result.and(checked);
    }
    result
}

fn inspect_file(artifacts: &mut RunArtifacts, path: &Path) -> io::Result<()> {
    let xml = path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("xml"));
    if !xml
        && !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("log"))
    {
        return Ok(());
    }
    let bytes = fs::read(path)?;
    if xml {
        if artifacts.privacy.unsafe_xml(&bytes) {
            artifacts.sensitive_report = true;
            artifacts.privacy.reports.push(path.to_owned());
        }
    } else if artifacts
        .privacy
        .unsafe_text(&String::from_utf8_lossy(&bytes))
    {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn va_manager_recognizes_connection_and_pwd_switches() {
        let mut privacy = Privacy::default();
        privacy.collect(&serde_json::json!([
            {"ПутьКИнфобазе":"Srvr=a;Ref=b;Pwd=\"s;e\"\"cret\";"},
            {"PathToInfobase":"File=x;PWD='another key';"},
            {"AdditionalParameters":"/Nuser /Pwd \"switch value\""},
            {"ДопПараметры":"-PWD=third"}
        ]));
        for secret in ["s;e\"cret", "another key", "switch value", "third"] {
            assert!(privacy.unsafe_text(secret));
            assert!(privacy.unsafe_xml(format!("<failure>{secret}</failure>").as_bytes()));
        }
        assert!(!privacy.unsafe_text("a safe text"));
    }

    #[test]
    fn va_manager_checks_short_passwords_only_in_content_not_junit_metrics() {
        let mut privacy = Privacy::default();
        privacy.remember("1");
        assert!(!privacy.unsafe_xml(br#"<?xml version="1.0"?><testsuite tests="1" time="1.0"><testcase name="safe" StartDate="20261228231105" timestamp="2026-12-28T23:11:05"/></testsuite>"#));
        for xml in [
            r#"<testcase name="1"/>"#,
            r#"<failure message="&#49;"/>"#,
            "<failure><![CDATA[1]]></failure>",
            "<testcase><!--1--></testcase>",
            r#"<property time="1"/>"#,
        ] {
            assert!(privacy.unsafe_xml(xml.as_bytes()));
        }
        assert!(!privacy.unsafe_text("Вход с паролем проверен"));
        assert!(privacy.unsafe_text("with password \"hidden\""));
    }

    #[test]
    fn va_allure_exempts_only_numeric_result_and_container_times() {
        let mut privacy = Privacy::default();
        privacy.protected = true;
        privacy.remember("1");
        let safe =
            br#"{"uuid":"u","name":"ok","status":"passed","start":1,"steps":[{"stop": 123}]}"#;
        for name in ["u-result.json", "u-container.json"] {
            assert!(!privacy.unsafe_allure(name, safe));
            assert!(!privacy.unsafe_allure(name, br#"{"sta\u0072t":123}"#));
            assert!(!privacy.unsafe_allure(name, br#"{"custom":{"x":2},"start":123}"#));
            for unsafe_data in [
                r#"{"steps":[{"stop":2}],"custom":{"start":123}}"#,
                r#"{"stop":1.5}"#,
                r#"{"start":1e2}"#,
                r#"{"custom":{"start":123}}"#,
                r#"{"custom":[{"stop":123}]}"#,
                r#"{"name":"1","start":1}"#,
                r#"{"start":"1"}"#,
                r#"{"start":1,"message":"\u0031"}"#,
                r#"{"message":"\"start\":1,"}"#,
                r#"{"other":1}"#,
                r#"{"stop":1"#,
            ] {
                assert!(privacy.unsafe_allure(name, unsafe_data.as_bytes()));
            }
        }
        assert!(privacy.unsafe_allure("u-attachment.json", safe));
        assert!(privacy.unsafe_allure("u-attachment.txt", b"1"));
    }

    #[test]
    fn va_manager_masks_template_and_gherkin_secrets() {
        let mut privacy = Privacy::default();
        privacy.collect(&serde_json::json!([{"ДопПараметры":"/N\"Имя\" /P\"ab%%xy\"\"z\""}]));
        for text in ["ab%%xy\"\"z", "ab%xy\"z", "Шаг: с паролем 'other'"] {
            assert!(privacy.unsafe_text(text));
        }
        assert!(!privacy.unsafe_text("safe"));
        privacy.remember("p&z");
        assert!(privacy.unsafe_xml(br#"<failure message="p&amp;z"><![CDATA[A & B]]></failure>"#));
        assert!(!privacy.unsafe_xml(br#"<failure message="p&amp;q"><![CDATA[A & B]]></failure>"#));
    }
}
