//! Read only current locks from a repository directory accessible to the OS user.
mod container;

use super::{Failure, Lock};
use crate::support::path::{filesystem_object_identity, open_file_identity};
use container::Container;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::Path;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Result<T> = std::result::Result<T, Failure>;
const BAD: Failure = Failure::FileFormat;

pub(super) fn locks(dir: &Path, cancel: &CancellationToken) -> Result<Vec<Lock>> {
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    let path = dir.join("1cv8ddb.1CD");
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options.open(&path).map_err(|_| Failure::FileUnavailable)?;
    if !file
        .metadata()
        .map_err(|_| Failure::FileUnavailable)?
        .is_file()
    {
        return Err(Failure::FileUnavailable);
    }
    consistent_read(&path, &mut file, |f| snapshot(f, cancel))
}

// Do not exclude other writers. A repository version alone misses an unlock.
// This detects observed changes, not a transaction paused between writes.
fn consistent_read(
    path: &Path,
    file: &mut File,
    mut read: impl FnMut(&mut File) -> Result<Vec<Lock>>,
) -> Result<Vec<Lock>> {
    let id = open_file_identity(file).map_err(|_| Failure::FileUnavailable)?;
    let stamp = |file: &File| {
        let meta = file.metadata().map_err(|_| Failure::FileUnavailable)?;
        let modified = meta.modified().map_err(|_| Failure::FileUnavailable)?;
        #[cfg(unix)]
        let changed = {
            use std::os::unix::fs::MetadataExt;
            (meta.ctime(), meta.ctime_nsec())
        };
        #[cfg(not(unix))]
        let changed = ();
        if filesystem_object_identity(path).as_ref().ok() != Some(&id) {
            return Err(Failure::FileChanged);
        }
        Ok((meta.len(), modified, changed))
    };
    let before = stamp(file)?;
    let first = read(file)?;
    if stamp(file)? != before || read(file)? != first || stamp(file)? != before {
        return Err(Failure::FileChanged);
    }
    Ok(first)
}

fn id(data: &[u8]) -> Result<Uuid> {
    let value = Uuid::from_slice_le(data).map_err(|_| BAD)?;
    if value.is_nil() {
        return Err(BAD);
    }
    Ok(value)
}

fn name(bytes: &[u8]) -> Result<String> {
    let (count, body) = bytes.split_first_chunk::<2>().ok_or(BAD)?;
    let used = body
        .get(..usize::from(u16::from_le_bytes(*count)) * 2)
        .ok_or(BAD)?;
    let text = char::decode_utf16(
        used.chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
    )
    .collect::<std::result::Result<String, _>>()
    .map_err(|_| BAD)?;
    if text.trim().is_empty() || text.contains(char::is_control) {
        return Err(BAD);
    }
    Ok(text)
}

fn captured_at(bytes: &[u8]) -> Result<String> {
    let [a, b, m, d, h, min, s] = bytes else {
        return Err(BAD);
    };
    let bcd = |n: &u8| {
        let (hi, lo) = (n >> 4, n & 15);
        if hi > 9 || lo > 9 {
            return Err(BAD);
        }
        Ok(u32::from(hi * 10 + lo))
    };
    let year = bcd(a)? * 100 + bcd(b)?;
    let date = chrono::NaiveDate::from_ymd_opt(year as i32, bcd(m)?, bcd(d)?).ok_or(BAD)?;
    let time = date.and_hms_opt(bcd(h)?, bcd(min)?, bcd(s)?).ok_or(BAD)?;
    Ok(time.format("%Y-%m-%dT%H:%M:%S").to_string())
}

fn snapshot(file: &mut File, cancel: &CancellationToken) -> Result<Vec<Lock>> {
    let mut db = Container::open(file, cancel)?;
    let tables = db.tables()?;
    let objects = &tables["OBJECTS"];
    let object_id = objects.column("OBJID", "B")?;
    let revised = objects.column("REVISED", "L")?;
    let owner_id = objects.column("REVISORID", "B")?;
    let date = objects.column("REVISEDATE", "DT")?;
    let version = objects.column("SELFVERNUM", "N")?;
    let mut held = BTreeMap::new();
    let mut owners = HashMap::new();
    db.rows(objects, None, |row| {
        match revised.get(row)? {
            None | Some([0]) => return Ok(()),
            Some([1]) => (),
            _ => return Err(BAD),
        }
        let object = id(object_id.required(row)?)?;
        let owner = id(owner_id.required(row)?)?;
        let timestamp = captured_at(date.required(row)?)?;
        let ver = version.required(row)?.to_vec();
        owners.entry(owner).or_insert(None);
        if held.insert(object, (owner, timestamp, ver, None)).is_some() {
            return Err(BAD);
        }
        Ok(())
    })?;

    let users = &tables["USERS"];
    let (user_id, user_name) = users.owner_columns()?;
    let history = &tables["HISTORY"];
    let history_id = history.column("OBJID", "B")?;
    let history_version = history.column("VERNUM", "N")?;
    let object_name = history.column("OBJNAME", "NVC")?;
    if held.is_empty() {
        return Ok(Vec::new());
    }
    db.rows(users, Some(user_name.end), |row| {
        if let Some(value) = owners.get_mut(&id(user_id.required(row)?)?) {
            if value.replace(name(user_name.required(row)?)?).is_some() {
                return Err(BAD);
            }
        }
        Ok(())
    })?;
    db.rows(history, None, |row| {
        if let Some((_, _, expected, value)) = held.get_mut(&id(history_id.required(row)?)?) {
            if history_version.required(row)? == expected.as_slice()
                && value.replace(name(object_name.required(row)?)?).is_some()
            {
                return Err(BAD);
            }
        }
        Ok(())
    })?;
    held.into_iter()
        .map(|(object, (owner, captured_at, _, label))| {
            Ok(Lock {
                object_id: object.to_string(),
                owner: owners
                    .get(&owner)
                    .and_then(Option::as_ref)
                    .ok_or(BAD)?
                    .clone(),
                name: label.ok_or(BAD)?,
                captured_at,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_changed_results_and_replacement_without_blocking_writers() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("1cv8ddb.1CD");
        std::fs::write(&path, b"first").unwrap();
        let mut file = File::open(&path).unwrap();
        let mut reads = 0;
        let result = consistent_read(&path, &mut file, |_| {
            reads += 1;
            Ok(vec![Lock {
                name: format!("Name{reads}"),
                object_id: String::new(),
                owner: String::new(),
                captured_at: String::new(),
            }])
        });
        assert_eq!(result.err(), Some(Failure::FileChanged));
        assert_eq!(reads, 2);
        let result = consistent_read(&path, &mut file, |_| {
            std::fs::rename(&path, tmp.path().join("old")).unwrap();
            std::fs::write(&path, b"other").unwrap();
            Ok(vec![])
        });
        assert_eq!(result.err(), Some(Failure::FileChanged));
    }

    #[test]
    fn cancelled_read_returns_no_file_data() {
        let stop = CancellationToken::new();
        stop.cancel();
        assert_eq!(locks(Path::new("."), &stop).err(), Some(Failure::Cancelled));
    }
}
