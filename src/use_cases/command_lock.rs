//! Диагностика команды в том же файле, на котором ОС держит блокировку.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::support::fs::{
    read_advisory_lock_metadata, try_acquire_lock_with_metadata, AdvisoryLockGuard,
};

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CommandLockHolder {
    pub(crate) pid: u32,
    pub(crate) command: String,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) canonical_work_path: PathBuf,
}

pub(crate) fn take_command_lock(
    lock_path: &Path,
    command_name: &str,
    canonical_work_path: &Path,
) -> std::io::Result<AdvisoryLockGuard> {
    try_acquire_lock_with_metadata(
        lock_path,
        &CommandLockHolder {
            pid: std::process::id(),
            command: command_name.to_owned(),
            started_at: Utc::now(),
            canonical_work_path: canonical_work_path.to_owned(),
        },
    )
}

/// Последняя доступная запись. После аварии прежние сведения могут быть видны
/// до очистки файла новым держателем. Решение о занятости уже принято ОС.
pub(crate) fn command_lock_holder(lock_path: &Path) -> Option<CommandLockHolder> {
    read_advisory_lock_metadata(lock_path).ok()
}
