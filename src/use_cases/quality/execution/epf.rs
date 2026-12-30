//! The client can exit normally after an EPF has caught a preparation error.
use crate::{
    platform::extension_inventory::is_windows_device_name,
    support::{
        fs::open_regular_file_without_following_leaf,
        path::{is_safe_path_segment, single_link},
    },
};
use serde::Deserialize;
use std::{
    fs,
    io::{ErrorKind, Read},
    path::Path,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EpfResult {
    file: String,
    success: String,
}

impl EpfResult {
    pub fn validate(&self) -> Result<(), &'static str> {
        let name = self.file.to_ascii_lowercase();
        if !is_safe_path_segment(&self.file)
            || self.file.ends_with(['.', ' '])
            || matches!(name.as_str(), "report" | "snapshot")
            || name
                .strip_prefix("sources-")
                .is_some_and(|index| index.parse::<usize>().is_ok())
            || is_windows_device_name(self.file.split('.').next().unwrap_or_default().trim_end())
        {
            return Err("epf_result.file must be a file name in the run directory");
        }
        if self.success.trim().is_empty() || self.success.contains(['\r', '\n']) {
            return Err("epf_result.success must be one nonempty line");
        }
        Ok(())
    }

    pub fn before_launch(&self, dir: &Path) -> Result<(), &'static str> {
        match fs::symlink_metadata(dir.join(&self.file)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err("cannot inspect EPF result before launch"),
            Ok(_) => Err("EPF result already exists before launch"),
        }
    }

    pub fn verify(&self, dir: &Path) -> Result<(), &'static str> {
        let file = open_regular_file_without_following_leaf(
            fs::OpenOptions::new().read(true),
            &dir.join(&self.file),
        )
        .map_err(|_| "missing or unreadable EPF result")?;
        if !single_link(&file).unwrap_or(false) {
            return Err("EPF result must not be a hard link");
        }
        // Allow the UTF-8 BOM and one line ending written by TextDocument.
        // Read one extra byte so a longer file cannot match by its prefix.
        let mut bytes = Vec::new();
        file.take(self.success.len() as u64 + 6)
            .read_to_end(&mut bytes)
            .map_err(|_| "cannot read EPF result")?;
        let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let value = text
            .strip_suffix(b"\r\n")
            .or_else(|| text.strip_suffix(b"\n"))
            .unwrap_or(text);
        if value != self.success.as_bytes() {
            return Err("EPF result does not match the expected success value");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fresh_exact_epf_success_marker_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let check = EpfResult {
            file: "result.txt".into(),
            success: "Успех".into(),
        };
        let path = dir.join(&check.file);
        check.before_launch(dir).unwrap();
        assert!(check.verify(dir).is_err());
        for value in ["Успех", "\u{feff}Успех\r\n", "Успех\n"] {
            fs::write(&path, value).unwrap();
            check.verify(dir).unwrap();
            assert!(check.before_launch(dir).is_err());
        }
        for value in [
            "",
            "Ошибка",
            "успех",
            "Успех ",
            "Успех\nОшибка",
            "\u{feff}Успех\r\nX",
        ] {
            fs::write(&path, value).unwrap();
            assert!(check.verify(dir).is_err());
        }
        fs::write(&path, "{Ошибка обработки при подготовке}").unwrap();
        assert_eq!(
            check.verify(dir),
            Err("EPF result does not match the expected success value")
        );
        fs::write(&path, [0xff]).unwrap();
        assert!(check.verify(dir).is_err());
        fs::write(&path, "Успех").unwrap();
        fs::hard_link(&path, dir.join("other")).unwrap();
        assert!(check.verify(dir).is_err());
    }
}
