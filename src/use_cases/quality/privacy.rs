//! Publication policy. Identity fields must not collapse into the same display label.
use super::model::{identifier, Plan, Status};
use regex::Regex;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub(super) fn sensitive(value: &str) -> bool {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)(password|пароль|секрет|passphrase|pwd|token|secret|bearer|authorization|api[_-]?key|private\s+key|(?:set-)?cookie\b|session(?:id)?\s*[:=]|(?:^|\s)/p\s+|://[^/\s]+@|(?:^|\s)--(?:pass|auth|key)\b)"#
    ).unwrap()
    });
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)([a-z]:[\\/]|\\\\|(?:^|[\s"'=(,:>\[])(?:/[^\s/<>]|\\\S)|(?:^|[/\\])\.\.[/\\]|file:)"#
    ).unwrap()
    });
    PRIVATE.is_match(value) || PATH.is_match(value)
}

pub(super) fn scrub(value: &mut String) {
    if sensitive(value) {
        *value = "[скрыто]".into()
    }
}

fn source(text: &mut String) {
    if !sensitive(text) {
        return;
    }
    // A PEM payload may span many BSL lines. Keep line numbers and redact
    // through the closing boundary, or through EOF for a truncated block.
    static BEGIN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)-----BEGIN\s+(?:[A-Z0-9-]+\s+)*PRIVATE\s+KEY-----").unwrap()
    });
    static END: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)-----END\s+(?:[A-Z0-9-]+\s+)*PRIVATE\s+KEY-----").unwrap()
    });
    let mut in_key = false;
    *text = text
        .split('\n')
        .map(|line| {
            in_key |= BEGIN.is_match(line);
            let hide = in_key || sensitive(line);
            if in_key && END.is_match(line) {
                in_key = false;
            }
            if hide {
                "[скрыто]"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
}

// Reserve existing names before assigning aliases, including names that look like aliases.
fn aliases<'a>(values: impl Iterator<Item = &'a String>) -> BTreeMap<String, String> {
    let names: BTreeSet<_> = values.collect();
    let mut n = 0;
    names
        .iter()
        .filter(|v| sensitive(v))
        .map(|v| {
            let alias = loop {
                n += 1;
                let ext = if v.to_lowercase().ends_with(".bsl") {
                    ".bsl"
                } else {
                    ""
                };
                let s = format!("redacted-{n}{ext}");
                if !names.contains(&s) {
                    break s;
                }
            };
            ((*v).clone(), alias)
        })
        .collect()
}

pub(super) fn prepare(p: &mut Plan) -> Result<(), &'static str> {
    // The model validates run, step, dependency and metric IDs as identifiers.
    // A term such as "tokenizer" is a valid identifier, not a credential.
    if p.revision
        .as_deref()
        .is_some_and(|r| !identifier(r) && sensitive(r))
    {
        return Err("unsafe revision");
    }
    let objects = aliases(
        p.modules.iter().map(|m| &m.object).chain(
            p.results
                .iter()
                .flat_map(|r| r.findings.iter().flatten().map(|f| &f.object)),
        ),
    );
    let sets = aliases(
        p.steps
            .iter()
            .filter_map(|s| s.source_set.as_ref())
            .chain(p.modules.iter().map(|m| &m.source_set)),
    );
    let analyzers = aliases(p.steps.iter().filter_map(|s| s.analyzer.as_ref()));
    let groups = aliases(p.steps.iter().map(|s| &s.group));
    let replace = |key: &mut String, map: &BTreeMap<String, String>| {
        if let Some(alias) = map.get(key) {
            key.clone_from(alias)
        }
    };
    scrub(&mut p.profile);
    for s in &mut p.steps {
        scrub(&mut s.name);
        replace(&mut s.group, &groups);
        if let Some(v) = &mut s.source_set {
            replace(v, &sets)
        }
        if let Some(v) = &mut s.analyzer {
            replace(v, &analyzers)
        }
    }
    for m in &mut p.modules {
        replace(&mut m.source_set, &sets);
        replace(&mut m.object, &objects);
        source(&mut m.text);
    }
    for r in &mut p.results {
        if r.status != Status::Blocked && r.dependency.as_deref().is_some_and(|v| !identifier(v)) {
            r.dependency = None;
        }
        if let Some(reason) = &mut r.reason {
            scrub(reason)
        }
        for c in &mut r.cases {
            scrub(&mut c.name);
            scrub(&mut c.status);
        }
        for f in r.findings.iter_mut().flatten() {
            replace(&mut f.object, &objects);
            for v in [&mut f.rule, &mut f.message, &mut f.severity] {
                scrub(v)
            }
            if let Some(v) = &mut f.excluded {
                scrub(v)
            }
        }
        for text in &mut r.attachments {
            scrub(text)
        }
    }
    Ok(())
}
