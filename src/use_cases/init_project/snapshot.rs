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

pub(crate) enum Operation<'a> {
    Capture(&'a Path),
    Create(&'a Path),
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Receipt {
    pub output: PathBuf,
    dry_run: bool,
    image: Option<Image>,
}

#[derive(Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
struct Image {
    size: u64,
    sha256: String,
}

impl Operation<'_> {
    pub(crate) fn run(
        self,
        config: &AppConfig,
        dry_run: bool,
        cancel: &ExecutionContext,
    ) -> Result<(Receipt, Option<String>), AppError> {
        let base = config
            .v8_connection()
            .file_infobase_dir(&config.base_path)
            .filter(|_| config.target_kind() == TargetKind::File)
            .ok_or_else(|| AppError::Validation("snapshots require a file infobase".into()))?;
        if let Self::Create(snapshot) = self {
            for path in [base.as_path(), snapshot] {
                super::file_seed::validate_state_overlap(config, &resolved_path(path)?)?;
            }
        }
        let creating = matches!(self, Self::Create(_));
        let receipt = self.transfer(&base, dry_run, cancel)?;
        let warning = if creating && !dry_run {
            crate::use_cases::exchange_guard::forget_base_memory(config)
        } else {
            None
        };
        Ok((receipt, warning))
    }

    fn transfer(
        self,
        base: &Path,
        dry_run: bool,
        cancel: &ExecutionContext,
    ) -> Result<Receipt, AppError> {
        let (source, output) = match self {
            Self::Capture(dir) => (base, dir),
            Self::Create(dir) => (dir, base),
        };
        let target = resolved_path(output)?;
        if is_within(&target, &resolved_path(source)?) || fs::symlink_metadata(output).is_ok() {
            return Err(AppError::Validation(format!(
                "expected a new directory outside the source: {}",
                output.display()
            )));
        }
        let (mut input, name, expected) = match self {
            Self::Capture(_) => (exclusive(&source.join(DATABASE_FILE))?, IMAGE, None),
            Self::Create(_) => {
                let description = fs::read(source.join(DESCRIPTION)).map_err(failure)?;
                let image: Image = serde_json::from_slice(&description).map_err(|e| {
                    AppError::Validation(format!("invalid snapshot description: {e}"))
                })?;
                (
                    File::open(source.join(IMAGE)).map_err(failure)?,
                    DATABASE_FILE,
                    Some(image),
                )
            }
        };
        let metadata = input.metadata().map_err(failure)?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(AppError::Validation(
                "expected a non-empty database file".into(),
            ));
        }
        let mut receipt = Receipt {
            output: output.to_owned(),
            dry_run,
            image: expected,
        };
        if dry_run {
            return Ok(receipt);
        }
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
        if let Some(expected) = &receipt.image {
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
        publish_new_dir(&stage, &target).map_err(failure)?;
        receipt.image = Some(image);
        Ok(receipt)
    }
}

impl Receipt {
    pub(crate) fn creation(self, started: std::time::Instant) -> crate::domain::init::InitResult {
        use crate::domain::init::{InitStep, InitStepStatus};
        let step = InitStep {
            target: "infobase".into(),
            action: "create".into(),
            status: if self.dry_run {
                InitStepStatus::Planned
            } else {
                InitStepStatus::Ok
            },
            message: Some(format!(
                "file infobase from snapshot: {}",
                self.output.display()
            )),
            duration_ms: started.elapsed().as_millis() as u64,
        };
        super::init_result(started, vec![step], true)
    }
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

fn exclusive(path: &Path) -> Result<File, AppError> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    #[cfg(unix)]
    options.write(true);
    let file = options.open(path).map_err(|error| {
        if crate::platform::file_base_hold::is_sharing_violation(&error) {
            AppError::InfobaseBusy(path.display().to_string())
        } else {
            failure(error)
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: zero start and length cover the entire file. The descriptor
        // stays open through the copy, holding the same record locks 1C uses.
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = libc::F_WRLCK as _;
        lock.l_whence = libc::SEEK_SET as _;
        // SAFETY: lock is initialized and lives through this nonblocking call.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) } == -1 {
            let error = io::Error::last_os_error();
            return Err(match error.raw_os_error() {
                Some(libc::EACCES | libc::EAGAIN) => {
                    AppError::InfobaseBusy(path.display().to_string())
                }
                _ => failure(error),
            });
        }
    }
    Ok(file)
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
            Operation::Capture(&target).transfer(&source, false, &token),
            Err(ref error) if error.cancellation().is_some()
        ));
        assert_eq!(fs::read(&other).unwrap(), b"keep");
        assert_eq!(fs::read(source.join(DATABASE_FILE)).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }
}
