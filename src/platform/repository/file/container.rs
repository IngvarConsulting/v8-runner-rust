//! Read the page and table directories of a 1CD 8.3.8.0 repository.
//! Format reference: https://github.com/vengeoff/1creader/blob/44bd270cfc56cf45ff9ff8477a33ce247977c0c1/src/onecreader/raw1cd.py
use super::{Failure, Result, BAD};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use tokio_util::sync::CancellationToken;

pub(super) struct Container<'a> {
    file: &'a mut File,
    cancel: &'a CancellationToken,
    size: usize,
    count: u32,
    used_pages: HashSet<u32>,
}

fn word(bytes: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or(BAD)?
            .try_into()
            .map_err(|_| BAD)?,
    ))
}

fn read_at(file: &mut File, offset: u64, bytes: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(bytes))
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::UnexpectedEof => BAD,
            _ => Failure::FileUnavailable,
        })
}

impl<'a> Container<'a> {
    pub(super) fn open(file: &'a mut File, cancel: &'a CancellationToken) -> Result<Self> {
        let mut header = [0; 24];
        read_at(file, 0, &mut header)?;
        let size = word(&header, 20)? as usize;
        let count = word(&header, 12)?;
        if &header[..12] != b"1CDBMSV8\x08\x03\x08\0"
            || !matches!(size, 4096 | 8192 | 16384 | 32768 | 65536)
            || count < 3
            || u64::from(count) * size as u64
                != file.metadata().map_err(|_| Failure::FileUnavailable)?.len()
        {
            return Err(BAD);
        }
        Ok(Self {
            file,
            cancel,
            size,
            count,
            used_pages: HashSet::new(),
        })
    }

    fn page(&mut self, page: u32) -> Result<Vec<u8>> {
        let mut bytes = vec![0; self.size];
        self.part(page, 0, &mut bytes)?;
        Ok(bytes)
    }

    fn part(&mut self, page: u32, offset: usize, bytes: &mut [u8]) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        if !(2..self.count).contains(&page) || offset + bytes.len() > self.size {
            return Err(BAD);
        }
        read_at(
            self.file,
            u64::from(page) * self.size as u64 + offset as u64,
            bytes,
        )
    }

    // A level-zero object has a direct page list. Level one adds one index page per group.
    fn object(&mut self, id: u32) -> Result<(usize, Vec<u32>)> {
        if !self.used_pages.insert(id) {
            return Err(BAD);
        }
        let head = self.page(id)?;
        let length = usize::try_from(u64::from_le_bytes(
            head[16..24].try_into().map_err(|_| BAD)?,
        ))
        .map_err(|_| BAD)?;
        let needed = length.div_ceil(self.size);
        let level = u16::from_le_bytes([head[2], head[3]]);
        if head[..2] != [0x1c, 0xfd]
            || level > 1
            || needed > self.count as usize
            || needed > 4_194_304
        {
            return Err(BAD);
        }
        let mut list = Vec::new();
        for index in (24..self.size).step_by(4) {
            if list.len() == needed {
                break;
            }
            let p = word(&head, index)?;
            if level == 0 {
                list.push(p);
            } else {
                if p <= 2 || !self.used_pages.insert(p) {
                    return Err(BAD);
                }
                let map = self.page(p)?;
                for offset in (0..self.size).step_by(4).take(needed - list.len()) {
                    list.push(word(&map, offset)?);
                }
            }
        }
        if list.len() != needed
            || list
                .iter()
                .any(|p| *p <= 2 || *p >= self.count || !self.used_pages.insert(*p))
        {
            return Err(BAD);
        }
        Ok((length, list))
    }

    pub(super) fn tables(&mut self) -> Result<HashMap<String, Table>> {
        let (length, pages) = self.object(2)?;
        if length > 8 * 1024 * 1024 {
            return Err(BAD);
        }
        let mut directory = Vec::new();
        for p in pages {
            directory.extend(self.page(p)?)
        }
        directory.truncate(length);
        let (blocks, _) = directory.as_chunks::<256>();
        let mut used = HashSet::new();
        let mut blob = |mut id: u32| -> Result<Vec<u8>> {
            let mut data = Vec::new();
            while id != 0 {
                if !used.insert(id) {
                    return Err(BAD);
                }
                let block = blocks.get(id as usize).ok_or(BAD)?;
                let n = u16::from_le_bytes([block[4], block[5]]) as usize;
                data.extend_from_slice(block.get(6..6 + n).ok_or(BAD)?);
                id = word(block, 0)?;
            }
            Ok(data)
        };
        let root = blob(1)?;
        let count = word(&root, 32)? as usize;
        if count > 1024 || root.len() < 36 + count * 4 {
            return Err(BAD);
        }
        let mut tables = HashMap::new();
        for i in 0..count {
            let descriptor = blob(word(&root, 36 + i * 4)?)?;
            let text = std::str::from_utf8(&descriptor).map_err(|_| BAD)?;
            let name = text
                .strip_prefix("{\"")
                .and_then(|s| s.split_once('"'))
                .ok_or(BAD)?
                .0;
            if matches!(name, "OBJECTS" | "USERS" | "HISTORY")
                && tables
                    .insert(name.to_owned(), Table::parse(text)?)
                    .is_some()
            {
                return Err(BAD);
            }
        }
        if tables.len() != 3 {
            return Err(BAD);
        }
        Ok(tables)
    }

    // Scan complete data pages for large tables. For USERS, read only the
    // public prefix through NAME; do not fetch the rest of a user record.
    pub(super) fn rows(
        &mut self,
        table: &Table,
        prefix: Option<usize>,
        mut visit: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        let (length, pages) = self.object(table.page)?;
        if length % table.width != 0 {
            return Err(BAD);
        }
        let take = prefix.unwrap_or(table.width);
        if take > table.width || take == 0 {
            return Err(BAD);
        }
        let mut row = vec![0; take];
        let mut cache = Vec::new();
        let mut cached = None;
        for start in (0..length).step_by(table.width) {
            let mut done = 0;
            while done < take {
                let pos = start + done;
                let p = *pages.get(pos / self.size).ok_or(BAD)?;
                let offset = pos % self.size;
                let n = (self.size - offset).min(take - done);
                let part = &mut row[done..done + n];
                if prefix.is_some() {
                    self.part(p, offset, part)?;
                } else {
                    if cached != Some(p) {
                        cache = self.page(p)?;
                        cached = Some(p);
                    }
                    part.copy_from_slice(&cache[offset..offset + n]);
                }
                done += n;
            }
            match row[0] {
                0 => visit(&row)?,
                1 => (),
                _ => return Err(BAD),
            }
        }
        Ok(())
    }
}

pub(super) struct Table {
    page: u32,
    width: usize,
    fields: HashMap<String, Column>,
}
pub(super) struct Column {
    start: usize,
    pub(super) end: usize,
    nullable: bool,
    kind: String,
}
impl Column {
    pub(super) fn get<'a>(&self, row: &'a [u8]) -> Result<Option<&'a [u8]>> {
        let bytes = row.get(self.start..self.end).ok_or(BAD)?;
        if !self.nullable {
            return Ok(Some(bytes));
        }
        match bytes.split_first() {
            Some((0, _)) => Ok(None),
            Some((1, data)) => Ok(Some(data)),
            _ => Err(BAD),
        }
    }
    pub(super) fn required<'a>(&self, row: &'a [u8]) -> Result<&'a [u8]> {
        self.get(row)?.ok_or(BAD)
    }
}

impl Table {
    fn parse(text: &str) -> Result<Self> {
        let (_, rest) = text.split_once("{\"Fields\",\n").ok_or(BAD)?;
        let (description, rest) = rest.split_once("\n},\n{\"Indexes\"").ok_or(BAD)?;
        let page = rest
            .rsplit_once("{\"Files\",")
            .and_then(|(_, s)| s.split(',').next())
            .and_then(|s| s.parse().ok())
            .ok_or(BAD)?;
        let mut width = if description.contains(",\"RV\",") {
            17
        } else {
            1
        };
        let mut fields = HashMap::new();
        for line in description.lines() {
            let raw = line
                .trim_end_matches(',')
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .ok_or(BAD)?;
            let mut parts = raw.split(',');
            let name = parts.next().ok_or(BAD)?.trim_matches('"');
            let kind = parts.next().ok_or(BAD)?.trim_matches('"');
            let nullable = match parts.next() {
                Some("0") => false,
                Some("1") => true,
                _ => return Err(BAD),
            };
            let len: usize = parts.next().ok_or(BAD)?.parse().map_err(|_| BAD)?;
            if len > 65536 || parts.count() != 2 {
                return Err(BAD);
            }
            let bytes = match kind {
                "B" => len,
                "L" => 1,
                "N" => len / 2 + 1,
                "NC" => len * 2,
                "NVC" => len * 2 + 2,
                "RV" => continue,
                "NT" | "I" => 8,
                "DT" => 7,
                _ => return Err(BAD),
            };
            let start = width;
            width += bytes + usize::from(nullable);
            if width > 1024 * 1024
                || fields
                    .insert(
                        name.to_owned(),
                        Column {
                            start,
                            end: width,
                            nullable,
                            kind: kind.to_owned(),
                        },
                    )
                    .is_some()
            {
                return Err(BAD);
            }
        }
        Ok(Self {
            page,
            width: width.max(5),
            fields,
        })
    }
    // A different layout could put unrelated fields in the prefix read for each owner.
    pub(super) fn owner_columns(&self) -> Result<(&Column, &Column)> {
        let user = self.column("USERID", "B")?;
        let name = self.column("NAME", "NVC")?;
        if user.start != 1
            || user.end != 17
            || name.start != user.end
            || name.end > 531
            || user.nullable
            || name.nullable
        {
            return Err(BAD);
        }
        Ok((user, name))
    }
    pub(super) fn column(&self, name: &str, kind: &str) -> Result<&Column> {
        self.fields.get(name).filter(|c| c.kind == kind).ok_or(BAD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn rejects_reused_data_and_index_pages() {
        const PAGE: usize = 4096;
        for level in [0u16, 1] {
            let mut bytes = vec![0; PAGE * 5];
            bytes[..12].copy_from_slice(b"1CDBMSV8\x08\x03\x08\0");
            bytes[12..16].copy_from_slice(&5u32.to_le_bytes());
            bytes[20..24].copy_from_slice(&(PAGE as u32).to_le_bytes());
            let head = &mut bytes[2 * PAGE..3 * PAGE];
            head[..2].copy_from_slice(&[0x1c, 0xfd]);
            head[2..4].copy_from_slice(&level.to_le_bytes());
            head[16..24].copy_from_slice(&(2 * PAGE as u64).to_le_bytes());
            head[24..28].copy_from_slice(&3u32.to_le_bytes());
            head[28..32].copy_from_slice(&3u32.to_le_bytes());
            bytes[3 * PAGE..3 * PAGE + 4].copy_from_slice(&3u32.to_le_bytes());
            bytes[3 * PAGE + 4..3 * PAGE + 8].copy_from_slice(&4u32.to_le_bytes());
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(&bytes).unwrap();
            let cancel = CancellationToken::new();
            let mut db = Container::open(&mut file, &cancel).unwrap();
            assert_eq!(db.object(2), Err(BAD));
        }
    }

    #[test]
    fn owner_prefix_must_only_contain_identifier_and_name() {
        let desc="{\"USERS\",\n{\"Fields\",\n{\"USERID\",\"B\",0,16,0,0},\n{\"OTHER\",\"L\",0,0,0,0},\n{\"NAME\",\"NVC\",0,20,0,0}\n},\n{\"Indexes\"},\n{\"Files\",6,0,0}}";
        assert!(Table::parse(desc).unwrap().owner_columns().is_err());
    }
}
