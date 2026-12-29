use super::model::Report;
use regex::Regex;
use std::{fs, io, path::Path, sync::LazyLock};

// Never copy the input envelope, argv, diagnostics, or files named in tool output.
// Only explicitly supplied publishable text crosses this boundary.
pub(super) fn scrub(text: &mut String) {
    static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)(password|пароль|секрет|passphrase|pwd|token|secret|bearer|authorization|api[_-]?key|private key|(?:^|\s)/p(?:\s|\S)|://[^/\s]+@)"#
    ).unwrap()
    });
    if text.contains("PRIVATE KEY-----") {
        *text = "[скрыто]".into();
        return;
    }
    if SENSITIVE.is_match(text) {
        *text = text
            .split('\n')
            .map(|l| {
                if SENSITIVE.is_match(l) {
                    "[скрыто]"
                } else {
                    l
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
}

pub(super) fn write(report: &mut Report, dir: &Path, limit: usize) -> io::Result<String> {
    scrub(&mut report.profile);
    if let Some(v) = &mut report.revision {
        scrub(v)
    }
    for m in &mut report.modules {
        scrub(&mut m.text);
        scrub(&mut m.object);
        scrub(&mut m.source_set);
        scrub(&mut m.revision);
    }
    for a in &mut report.analyzers {
        scrub(&mut a.name);
        scrub(&mut a.source_set);
        scrub(&mut a.group);
    }
    for (i, row) in report.steps.iter_mut().enumerate() {
        let s = &mut row.step;
        let r = &mut row.result;
        scrub(&mut s.name);
        scrub(&mut s.group);
        for v in [&mut s.analyzer, &mut s.source_set, &mut r.reason]
            .into_iter()
            .flatten()
        {
            scrub(v)
        }
        for c in &mut r.cases {
            scrub(&mut c.name);
            scrub(&mut c.status)
        }
        for f in r.findings.iter_mut().flatten() {
            scrub(&mut f.object);
            scrub(&mut f.message);
            scrub(&mut f.rule);
            scrub(&mut f.severity);
            if let Some(reason) = &mut f.excluded {
                scrub(reason)
            }
        }
        for (j, txt) in r.attachments.iter_mut().enumerate() {
            scrub(txt);
            let name = format!("step-{i}-{j}.txt");
            fs::write(dir.join(&name), txt.as_bytes())?;
            *txt = name;
        }
    }
    let md = markdown(report, limit)?;
    let json = serde_json::to_string(report)?;
    let html = include_str!("report.html").replace("@@REPORT@@", &json.replace('<', "\\u003c"));
    fs::write(dir.join("report.json"), json)?;
    fs::write(dir.join("index.html"), html)?;
    fs::write(dir.join("summary.md"), &md)?;
    Ok(md)
}

fn escape(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.contains(['\\', '/']) {
        return "[путь скрыт]".into();
    }
    let mut out = String::new();
    for c in flat.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\')
        }
        if !c.is_control() {
            out.push(c)
        }
    }
    out
}

fn markdown(report: &Report, limit: usize) -> io::Result<String> {
    let s = &report.summary;
    let mut out = format!(
        "## Quality Gate · {} · {} ms\n\nТесты {} · Замечания {} · Без результата {}\n\n",
        s.decision, s.duration_ms, s.tests, s.findings, s.unavailable
    );
    for (status, n) in &s.statuses {
        out.push_str(&format!("{status} {n}  \n"));
    }
    if let Some(link) = &report.allure {
        out.push_str(&format!("\n[Allure]({link})\n"))
    }
    out.push('\n');
    let mut offsets = vec![];
    for row in &report.steps {
        offsets.push(out.len());
        let reason = row.result.reason.as_deref().unwrap_or_default();
        out.push_str(&format!(
            "- {} · {} · {} · {} ms {} {}\n",
            escape(&row.step.name),
            row.result.status.label(),
            row.quality,
            row.result.duration_ms,
            escape(reason),
            escape(&row.violations.join(", "))
        ));
        if out.len() > limit {
            break;
        }
    }
    if out.len() > limit {
        while let Some(pos) = offsets.pop() {
            out.truncate(pos);
            let tail = format!("\nСкрыто строк — {}\n", report.steps.len() - offsets.len());
            if out.len() + tail.len() <= limit {
                out.push_str(&tail);
                return Ok(out);
            }
        }
        let short = format!(
            "Quality Gate {} · Скрыто строк — {}\n",
            s.decision,
            report.steps.len()
        );
        if short.len() <= limit {
            return Ok(short);
        }
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(out)
}
