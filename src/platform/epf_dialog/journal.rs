//! Narrow corroboration for generic Windows error dialogs, file log v2 only.
//! Ignore earlier records, rotated logs, ambiguous or interleaved sessions.
use super::Block;
#[cfg(windows)]
use super::V8Connection;
#[cfg(windows)]
use std::{
    fs::{self, File},
    io::{Seek, SeekFrom},
    path::PathBuf,
};

#[cfg(windows)]
pub(super) struct Journal {
    file: PathBuf,
    offset: u64,
    user: String,
}
#[cfg(windows)]
impl Journal {
    pub fn capture(connection: &V8Connection) -> Option<Self> {
        let base = std::path::Path::new(connection.file_path()?);
        let user = connection.user.as_ref()?.clone();
        if !base.is_absolute() || user.is_empty() {
            return None;
        }
        let file = fs::read_dir(crate::support::path::resolve_from(
            base,
            std::path::Path::new("1Cv8Log"),
        ))
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "lgp"))
        .max()?;
        let offset = file.metadata().ok()?.len();
        Some(Self { file, offset, user })
    }
    pub fn evidence(&self, path: &str) -> Option<Block> {
        let mut data = File::open(&self.file).ok()?;
        data.seek(SeekFrom::Start(self.offset)).ok()?;
        let records = bounded_text(data, 256 * 1024)?;
        let dictionary = bounded_text(
            File::open(self.file.with_file_name("1Cv8.lgf")).ok()?,
            4 * 1024 * 1024,
        )?;
        correlate(&dictionary, &records, &self.user, path)
    }
}

fn bounded_text(reader: impl std::io::Read, limit: u64) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    reader.take(limit + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

fn correlate(dict: &str, records: &str, user: &str, path: &str) -> Option<Block> {
    if !dict
        .trim_start_matches('\u{feff}')
        .starts_with("1CV8LOG(ver 2.0)")
    {
        return None;
    }
    let id = |prefix: &str| -> Option<&str> {
        let mut matches = dict.lines().filter_map(|line| {
            line.strip_prefix(prefix)?
                .trim_end_matches(',')
                .strip_suffix('}')
        });
        let value = matches.next()?;
        (matches.next().is_none() && value.parse::<u32>().is_ok()).then_some(value)
    };
    let event = |name: &str| id(&format!("{{4,\"{name}\","));
    let client = id("{3,\"1CV8C\",")?;
    let normalized = records.replace("\r\n", "\n");
    let mut entries = normalized
        .strip_prefix(",\n")?
        .strip_suffix("\n{0}\n}")?
        .split("\n{0}\n},\n");
    let auth_record = entries.next()?;
    let start_record = entries.next()?;
    let error_record = entries.next()?;
    if entries.next().is_some() {
        return None;
    }
    fn header(record: &str) -> Option<&str> {
        let mut lines = record.lines();
        let stamp = lines.next()?.strip_prefix('{')?.strip_suffix(",N,")?;
        if stamp.len() != 14 || !stamp.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        lines.next()?.strip_prefix("{0,0},")
    }
    let auth = header(auth_record)?;
    let start = header(start_record)?;
    let error = header(error_record)?;
    let mut fields = auth.split(',');
    let uid = fields.next()?;
    let host = fields.next()?;
    if fields.next()? != client {
        return None;
    }
    let session = fields.next()?;
    let prefix = format!("{uid},{host},{client},{session},");
    if auth.strip_prefix(&prefix)? != format!("{},I,\"\",0,", event("_$Session$_.Authentication")?)
        || start.strip_prefix(&prefix)? != format!("{},I,\"\",0,", event("_$Session$_.Start")?)
        || !auth_record
            .lines()
            .any(|s| s == format!("{{\"S\",\"{}\"}},", user.replace('"', "\"\"")))
    {
        return None;
    }
    let error = error.strip_prefix(&prefix)?;
    if event("_$Access$_.AccessDenied").is_some_and(|n| error == format!("{n},I,\"\",0,"))
        && error_record
            .lines()
            .any(|line| line == r#"{"S","ИнтерактивноеОткрытиеВнешнихОбработок"}"#)
    {
        return Some(Block::Denied);
    }
    if error
        == format!(
            "{},E,\"Ошибка подключения внешних метаданных",
            event("_$Session$_.ExternalDataProcessorConnectError")?
        )
        && error_record
            .lines()
            .any(|line| line == format!("{{\"S\",\"{path}\"}},"))
        && error_record.contains("Неверный формат хранилища данных")
    {
        return Some(Block::Invalid);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    const DICT: &str = "\u{feff}1CV8LOG(ver 2.0)\r\n\
        {3,\"1CV8C\",2},\r\n\
        {4,\"_$Session$_.Authentication\",1},\r\n\
        {4,\"_$Session$_.Start\",2},\r\n\
        {4,\"_$Access$_.AccessDenied\",16}";
    const LOG: &str = r#",
{20261228211238,N,
{0,0},2,1,2,1,1,I,"",0,
{"S","User"},
{0}
},
{20261228211238,N,
{0,0},2,1,2,1,2,I,"",0,
{0}
},
{20261228211239,N,
{0,0},2,1,2,1,16,I,"",0,
{"S","ИнтерактивноеОткрытиеВнешнихОбработок"}
{0}
}"#;

    #[test]
    fn denial_is_specific_to_one_new_thin_session_and_right() {
        let check = |log: &str| correlate(DICT, log, "User", "x.epf");
        assert_eq!(check(LOG), Some(Block::Denied));
        assert_eq!(check(&LOG[..LOG.len() - 1]), None);
        assert_eq!(bounded_text(LOG.as_bytes(), LOG.len() as u64 - 1), None);
        assert_eq!(check(&LOG.replace("{0,0}", "{1,2}")), None);
        assert_eq!(check(&LOG.replace("User", "Other")), None);
        assert_eq!(check(&LOG.replace("1,16,I", "2,16,I")), None);
        assert_eq!(check(&LOG.replace("Обработок", "Отчетов")), None);
        assert_eq!(check(&format!("{LOG}\n{LOG}")), None);
    }
}
