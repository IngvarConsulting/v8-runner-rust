use crate::domain::quality::Report;
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::Path,
};
pub(crate) fn write(report: &mut Report, dir: &Path, limit: usize) -> io::Result<String> {
    for (i, row) in report.steps.iter_mut().enumerate() {
        let r = &mut row.result;
        for (j, txt) in r.attachments.iter_mut().enumerate() {
            let name = format!("step-{i}-{j}.txt");
            fs::write(dir.join(&name), txt.as_bytes())?;
            *txt = name;
        }
    }

    let md = markdown(report, limit)?;
    let json = serde_json::to_string(report)?;
    let (head, tail) = include_str!("quality.html")
        .split_once("@@REPORT@@")
        .expect("report data slot");
    let mut html = BufWriter::with_capacity(65536, fs::File::create(dir.join("index.html"))?);
    html.write_all(head.as_bytes())?;
    // Write directly from the serialized report. Never put a literal '<' in the data script.
    let mut sections = json.split('<');
    html.write_all(sections.next().unwrap_or_default().as_bytes())?;
    for part in sections {
        html.write_all(b"\\u003c")?;
        html.write_all(part.as_bytes())?;
    }
    html.write_all(tail.as_bytes())?;
    html.flush()?;
    fs::write(dir.join("report.json"), json)?;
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
