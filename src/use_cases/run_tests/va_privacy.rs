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
                            for caps in password_arg().captures_iter(s) {
                                let p = caps.get(1).or_else(|| caps.get(2)).unwrap().as_str();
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

fn password_arg() -> &'static Regex {
    static PATTERN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?i)(?:^|\s)[/-](?:pwd[=:]?\s*|p\s*)(?:"((?:""|[^"])*)"|([^\s"]+))"#).unwrap()
    });
    &PATTERN
}

pub(super) fn discard_sensitive(artifacts: &mut RunArtifacts) -> io::Result<()> {
    if artifacts.privacy.reports.is_empty() {
        return Ok(());
    }
    check_run_dir(artifacts)?;
    let mut result = Ok(());
    for path in artifacts.privacy.reports.drain(..) {
        let removal = require_path_in_run(&path, &artifacts.canonical_run_dir)
            .and_then(|_| fs::remove_file(path));
        result = result.and(removal);
    }
    result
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
    // A locked file must not prevent cleanup of independent logs or reports.
    // An arbitrary XML in TEMP is not a Vanessa test report.
    let files = walkdir::WalkDir::new(&artifacts.run_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            !(isolated.is_some()
                && entry.depth() == 1
                && entry.file_name().eq_ignore_ascii_case("va-tmp"))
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
