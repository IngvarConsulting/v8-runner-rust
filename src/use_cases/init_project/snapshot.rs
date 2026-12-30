use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::use_cases::context::ExecutionContext;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::file_seed::{is_within, resolved_path};
use crate::config::model::AppConfig;
use crate::domain::capability::TargetKind;
use crate::platform::file_base_hold::DATABASE_FILE;
use crate::support::error::AppError;
use crate::support::fs::publish_new_dir;

const IMAGE: &str = "database.bin";
const DESCRIPTION: &str = "snapshot.json";

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Receipt {
    output: PathBuf,
    dry_run: bool,
    image: Option<Image>,
}

#[derive(Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
struct Image {
    size: u64,
    sha256: String,
}

pub(crate) fn capture(
    config: &AppConfig,
    output: &Path,
    dry_run: bool,
    context: &ExecutionContext,
) -> Result<Receipt, AppError> {
    let base = config
        .v8_connection()
        .file_infobase_dir(&config.base_path)
        .filter(|_| config.target_kind() == TargetKind::File)
        .ok_or_else(|| AppError::Validation("snapshots require a file infobase".into()))?;
    capture_file(&base, output, dry_run, context)
}

fn capture_file(
    source: &Path,
    output: &Path,
    dry_run: bool,
    context: &ExecutionContext,
) -> Result<Receipt, AppError> {
    let target = new_target(source, output)?;
    let input = crate::platform::file_base_hold::open_exclusive(&source.join(DATABASE_FILE))
        .map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                AppError::InfobaseBusy(source.display().to_string())
            } else {
                failure(error)
            }
        })?;
    file_size(&input)?;
    let image = if dry_run {
        None
    } else {
        Some(transfer(input, &target, None, context)?)
    };
    Ok(Receipt {
        output: output.to_owned(),
        dry_run,
        image,
    })
}

pub(super) fn materialize(
    source: &Path,
    target: &Path,
    dry_run: bool,
    context: &ExecutionContext,
) -> Result<(), AppError> {
    let target = new_target(source, target)?;
    let description = fs::read(source.join(DESCRIPTION)).map_err(failure)?;
    let image: Image = serde_json::from_slice(&description)
        .map_err(|e| AppError::Validation(format!("invalid snapshot description: {e}")))?;
    let input = File::open(source.join(IMAGE)).map_err(failure)?;
    if file_size(&input)? != image.size {
        return Err(AppError::Validation("snapshot size mismatch".into()));
    }
    if !dry_run {
        transfer(input, &target, Some(image), context)?;
    }
    Ok(())
}

fn file_size(input: &File) -> Result<u64, AppError> {
    let metadata = input.metadata().map_err(failure)?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(AppError::Validation(
            "expected a non-empty database file".into(),
        ));
    }
    Ok(metadata.len())
}

pub(super) fn new_target(source: &Path, output: &Path) -> Result<PathBuf, AppError> {
    let target = resolved_path(output)?;
    if is_within(&target, &resolved_path(source)?) || fs::symlink_metadata(output).is_ok() {
        return Err(AppError::Validation(format!(
            "expected a new directory outside the source: {}",
            output.display()
        )));
    }
    Ok(target)
}

fn transfer(
    mut input: File,
    target: &Path,
    expected: Option<Image>,
    cancel: &ExecutionContext,
) -> Result<Image, AppError> {
    let name = if expected.is_some() {
        DATABASE_FILE
    } else {
        IMAGE
    };
    let parent = target
        .parent()
        .ok_or_else(|| AppError::Validation("missing output parent".into()))?;
    fs::create_dir_all(parent).map_err(failure)?;
    let private =
        crate::support::temp::private_temp_dir_in(parent, ".snapshot-").map_err(failure)?;
    let stage = private.path().join("ready");
    fs::create_dir(&stage).map_err(failure)?;
    let image = copy(&mut input, &stage.join(name), cancel)?;
    drop(input);
    if let Some(expected) = &expected {
        if expected != &image {
            return Err(AppError::Validation(
                "snapshot size or SHA-256 mismatch".into(),
            ));
        }
    } else {
        let json =
            serde_json::to_vec_pretty(&image).map_err(|e| AppError::Runtime(e.to_string()))?;
        fs::write(stage.join(DESCRIPTION), json).map_err(failure)?;
    }
    check(cancel)?;
    publish_new_dir(&stage, target).map_err(failure)?;
    Ok(image)
}

fn failure(error: io::Error) -> AppError {
    AppError::Runtime(format!("file snapshot: {error}"))
}

fn check(cancel: &ExecutionContext) -> Result<(), AppError> {
    match crate::use_cases::interruption::pending_interruption_error(cancel, "file snapshot") {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn copy(input: &mut File, path: &Path, cancel: &ExecutionContext) -> Result<Image, AppError> {
    let mut output = File::create_new(path).map_err(failure)?;
    let mut buffer = vec![0; 1024 * 1024];
    let mut digest = Sha256::new();
    let mut size = 0;
    loop {
        check(cancel)?;
        let n = input.read(&mut buffer).map_err(failure)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n]).map_err(failure)?;
        digest.update(&buffer[..n]);
        size += n as u64;
    }
    output.sync_all().map_err(failure)?;
    Ok(Image {
        size,
        sha256: format!("{:x}", digest.finalize()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_discards_only_the_current_stage() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("base");
        fs::create_dir(&source).unwrap();
        fs::write(source.join(DATABASE_FILE), b"original").unwrap();
        let other = root.path().join(".tmp-other");
        fs::write(&other, b"keep").unwrap();
        let target = root.path().join("snapshot");
        let token = ExecutionContext::cli(crate::use_cases::context::CommandName::InfobaseSnapshot);
        token.cancellation().cancel();
        assert!(matches!(
            capture_file(&source,&target,false,&token),
            Err(ref error) if error.cancellation().is_some()
        ));
        assert_eq!(fs::read(&other).unwrap(), b"keep");
        assert_eq!(fs::read(source.join(DATABASE_FILE)).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }
}
