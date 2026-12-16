//! The cluster marks the lock. Local state records the original settings before RAC changes
//! them, so a separate process can restore them after an interrupted command.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;
use uuid::Uuid;

use super::{
    cluster_auth, name, rac_call, Backend, Endpoint, Request, BASE_CREDENTIALS, CLUSTER_CREDENTIALS,
};
use crate::domain::sessions::SessionsLockResult;
use crate::platform::rac::{self, Credentials, InfobaseTarget, LockInfo, LockUpdate};
use crate::support::error::AppError;
use crate::use_cases::context::InterruptionSafetyClass;
use crate::use_cases::interruption::collecting_deferrals;

mod recovery_code;
use recovery_code::{Codes, RecoveryCode};

pub(crate) fn verify_transfer_code(
    context: &super::ExecutionContext,
    config: &super::AppConfig,
    code: &str,
) -> Result<MaintenanceTransfer, AppError> {
    if code.is_empty() || code.chars().any(|ch| ch.is_control() || ch == '"') || code != code.trim()
    {
        return Err(AppError::Validation(
            "invalid maintenance code format".to_owned(),
        ));
    }
    let runner = crate::platform::process::ProcessExecutor;
    let backend = Backend::open(context, config, &runner, &Request::Allow)?;
    let Endpoint::Cluster { admin, base } = &backend.endpoint else {
        return Err(AppError::environment(
            "maintenance transfers require a cluster infobase",
        ));
    };
    let connection = config.v8_connection();
    let target = InfobaseTarget {
        cluster: admin.cluster(),
        id: base,
        cluster_auth: cluster_auth(config),
        infobase_auth: Credentials {
            user: connection.user.as_deref(),
            password: connection.password.as_deref(),
        },
    };
    let path = config
        .local_dir()
        .path()
        .join("maintenance")
        .join(format!("{}-{base}.json", admin.cluster()));
    let guard = lock_maintenance_operation(&path)?;
    let intent = Intent::read(&path)?
        .filter(|intent| !intent.allowing)
        .ok_or_else(foreign_lock)?;
    if field_hash(&intent.token, code) != intent.code_hash {
        return Err(foreign_lock());
    }
    let policy = context.process_policy(
        InterruptionSafetyClass::GracefulThenKill,
        Some(super::TIMEOUT),
    );
    let command = rac::infobase_info(admin.rac(), admin.address(), &target);
    let result = rac::probe_infobases(&runner, &command, &policy)?;
    if result.outcome().is_err() {
        return Err(AppError::Platform(
            "RAC could not confirm the maintenance window".to_owned(),
        ));
    }
    let lock = rac::lock_info(&result.stdout, base).ok_or_else(foreign_lock)?;
    if !lock.sessions_denied || !intent.owns(&lock) {
        return Err(foreign_lock());
    }
    let codes = intent.codes(Some(code))?;
    check_rac_code(&codes.original)?;
    let pending = path.with_extension("restore-pending");
    ensure_no_pending_restore(&pending)?;
    Ok(MaintenanceTransfer {
        _guard: guard,
        pending,
    })
}

pub(crate) struct MaintenanceTransfer {
    _guard: crate::support::fs::AdvisoryLockGuard,
    pending: std::path::PathBuf,
}

impl MaintenanceTransfer {
    pub(crate) fn start_restore(&self) -> Result<(), AppError> {
        crate::support::fs::create_file_once(&self.pending, |file| {
            std::io::Write::write_all(
                file,
                b"Designer restore completion has not been confirmed.\n",
            )
        })
        .map_err(state_error)?
        .then_some(())
        .ok_or_else(pending_restore)
    }

    pub(crate) fn confirm_restore_finished(&self) -> Result<(), AppError> {
        remove_intent(&self.pending)
    }
}

fn pending_restore() -> AppError {
    AppError::environment("a previous Designer restore may still be running; verify its outcome before releasing the maintenance window")
}

fn ensure_no_pending_restore(path: &Path) -> Result<(), AppError> {
    if path.try_exists().map_err(state_error)? {
        return Err(pending_restore());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn losing_the_transfer_guard_keeps_restore_recovery_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("window.json");
    let pending = path.with_extension("restore-pending");
    let transfer = MaintenanceTransfer {
        _guard: lock_maintenance_operation(&path).unwrap(),
        pending: pending.clone(),
    };
    transfer.start_restore().unwrap();
    assert!(lock_maintenance_operation(&path).is_err());
    drop(transfer);
    let transfer = MaintenanceTransfer {
        _guard: lock_maintenance_operation(&path).unwrap(),
        pending: pending.clone(),
    };
    assert!(ensure_no_pending_restore(&pending).is_err());
    transfer.confirm_restore_finished().unwrap();
    assert!(ensure_no_pending_restore(&pending).is_ok());
}

fn lock_maintenance_operation(
    path: &Path,
) -> Result<crate::support::fs::AdvisoryLockGuard, AppError> {
    crate::support::fs::try_acquire_advisory_lock(&path.with_extension("operation.lock")).map_err(
        |error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                AppError::environment("another command is using this maintenance window")
            } else {
                state_error(error)
            }
        },
    )
}

#[derive(Deserialize, Serialize)]
struct Intent {
    token: String,
    changed_jobs: bool,
    previous_jobs: bool,
    message_hash: String,
    code_hash: String,
    allowing: bool,
    #[serde(default)]
    require_owner_code: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery_code: Option<RecoveryCode>,
}

impl Intent {
    fn owns(&self, lock: &LockInfo) -> bool {
        lock.sessions_denied
            && lock.marker == self.token
            && !lock.scheduled
            && field_hash(&self.token, &lock.message) == self.message_hash
            && field_hash(&self.token, &lock.code) == self.code_hash
            && lock.jobs_denied == (self.previous_jobs || self.changed_jobs)
    }

    fn matches_original(&self, lock: &LockInfo, codes: &Codes) -> bool {
        !has_foreign_settings(lock)
            && lock.jobs_denied == self.previous_jobs
            && lock.code == codes.original
    }

    fn codes(&self, owner_code: Option<&str>) -> Result<Codes, AppError> {
        match &self.recovery_code {
            Some(code) => code.load(&self.token, owner_code),
            None => Ok(Codes::default()),
        }
    }

    fn finish(&self, path: &Path) -> Result<(), AppError> {
        remove_intent(path)?;
        if let Some(code) = &self.recovery_code {
            code.remove(&self.token)?;
        }
        Ok(())
    }

    fn read(path: &Path) -> Result<Option<Self>, AppError> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes)
                .ok()
                .filter(|saved| Uuid::parse_str(&saved.token).is_ok())
                .map(Some)
                .ok_or_else(|| {
                    AppError::Runtime("the maintenance recovery record is invalid".to_owned())
                }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(state_error(error)),
        }
    }

    fn stage(&self, path: &Path) -> Result<(), AppError> {
        crate::support::fs::create_file_once(path, |file| {
            serde_json::to_writer(file, self).map_err(io::Error::other)
        })
        .map_err(state_error)?
        .then_some(())
        .ok_or_else(|| {
            AppError::Runtime("another command is preparing the maintenance lock".to_owned())
        })
    }

    fn prepare_allow(&mut self, path: &Path) -> Result<(), AppError> {
        self.allowing = true;
        crate::support::fs::write_file_atomically(path, |file| {
            serde_json::to_writer(file, self).map_err(io::Error::other)
        })
        .map_err(state_error)
    }
}

fn field_hash(token: &str, value: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(token);
    hash.update(value);
    format!("{:x}", hash.finalize())
}

fn has_foreign_settings(lock: &LockInfo) -> bool {
    lock.sessions_denied || lock.scheduled || !lock.marker.is_empty() || !lock.message.is_empty()
}

fn state_error(error: io::Error) -> AppError {
    AppError::Runtime(format!("maintenance recovery record: {error}"))
}

fn remove_intent(path: &Path) -> Result<(), AppError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(state_error(error)),
    }
}

fn foreign_lock() -> AppError {
    AppError::environment("the selected infobase has a foreign maintenance lock; verify it with the cluster administrator")
}

fn changed_lock() -> AppError {
    AppError::environment("the maintenance settings changed outside this operation; the selected infobase has a foreign maintenance lock, so the runner left it untouched")
}

fn check_rac_code(code: &str) -> Result<(), AppError> {
    let args = [format!("--permission-code={code}")];
    if code.contains('\0')
        || !crate::support::path::child_line(&args, None).is_ok_and(|line| line.args[0] == args[0])
    {
        return Err(AppError::Validation(
            "RAC cannot receive this permission code unchanged".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn a_code_that_windows_would_rewrite_is_refused_without_echoing_it() {
    for code in [r"secret\\?\C:\path", r"secret\\?\Volume{private}\path"] {
        let error = check_rac_code(code).unwrap_err();
        assert!(!error.to_string().contains("secret"));
        assert!(!error.to_string().contains("private"));
    }
}

impl Backend<'_> {
    pub(super) fn change_lock(
        &self,
        operation: Request<'_>,
    ) -> Result<SessionsLockResult, AppError> {
        let owner_code = std::env::var_os(crate::platform::secrets::MAINTENANCE_CODE_ENV)
            .map(|code| {
                code.into_string()
                    .ok()
                    .filter(|code| !code.is_empty())
                    .ok_or_else(|| {
                        AppError::Validation("invalid maintenance code in environment".to_owned())
                    })
            })
            .transpose()?;
        if owner_code.is_some() && matches!(operation, Request::Deny { code: Some(_), .. }) {
            return Err(AppError::Validation(
                "use either --code or V8TR_MAINTENANCE_CODE".to_owned(),
            ));
        }
        let Endpoint::Cluster { admin, base } = &self.endpoint else {
            unreachable!("maintenance only accepts a cluster endpoint");
        };
        let cluster_auth = cluster_auth(self.config);
        let connection = self.config.v8_connection();
        let user = connection
            .user
            .as_deref()
            .filter(|user| !user.trim().is_empty());
        if user.is_none() {
            return Err(AppError::environment(BASE_CREDENTIALS));
        }
        let help = rac_call(
            self.context,
            self.config,
            self.runner,
            &rac::infobase_help(admin.rac()),
            "rac help infobase",
            None,
        )?;
        if !["--infobase-user=", "--infobase-pwd=", "--denied-parameter="]
            .iter()
            .all(|key| help.contains(key))
        {
            return Err(AppError::environment(
                "this rac version cannot authenticate the infobase user level for sessions deny or allow; use a version with --infobase-user and --infobase-pwd",
            ));
        }
        let target = InfobaseTarget {
            cluster: admin.cluster(),
            id: base,
            cluster_auth,
            infobase_auth: Credentials {
                user,
                password: connection.password.as_deref(),
            },
        };
        let read = |after_update: bool| {
            let command = rac::infobase_info(admin.rac(), admin.address(), &target);
            let mut policy = if after_update {
                self.context.cleanup_policy()
            } else {
                self.context.process_policy(
                    InterruptionSafetyClass::GracefulThenKill,
                    Some(super::TIMEOUT),
                )
            };
            policy.timeout = Some(super::TIMEOUT);
            let result = self.runner.run_with_policy(&command, &policy)?;
            if result.outcome().is_err() {
                // Properties are allowed to contain an existing permission code.
                let message = format!("rac infobase info exited with code {}", result.exit_code);
                return Err(if cluster_auth.user.is_none() {
                    AppError::environment(format!(
                        "{message}; if this server requires authentication, {CLUSTER_CREDENTIALS}"
                    ))
                } else {
                    AppError::Platform(message)
                });
            }
            rac::lock_info(&result.stdout, base).ok_or_else(|| {
                AppError::InvalidOutput(
                    "rac did not report the infobase maintenance state".to_owned(),
                )
            })
        };
        let ((observed, changed), warnings) = collecting_deferrals(|deferrals| {
            let mut update = |change: LockUpdate<'_>| {
                let command = rac::infobase_update(admin.rac(), admin.address(), &target, change);
                // Killing the client does not cancel a dispatched server update.
                let policy = self
                    .context
                    .process_policy(InterruptionSafetyClass::CriticalNonAbortable, None);
                let result = self.runner.run_with_policy(&command, &policy)?;
                deferrals.note_outcome(
                    "rac infobase update",
                    &result.outcome(),
                    result.interruption,
                );
                // RAC errors can echo either the old or the new permission code.
                if result.outcome().is_ok() {
                    return Ok(());
                }
                let message = format!("rac infobase update exited with code {}", result.exit_code);
                Err(if cluster_auth.user.is_none() {
                    AppError::environment(format!(
                        "{message}; if this server requires authentication, {CLUSTER_CREDENTIALS}"
                    ))
                } else {
                    AppError::Platform(message)
                })
            };
            let local = self.config.local_dir();
            let directory = local.path().join("maintenance");
            let path = directory.join(format!("{}-{base}.json", admin.cluster()));
            let _guard = lock_maintenance_operation(&path)?;
            ensure_no_pending_restore(&path.with_extension("restore-pending"))?;
            let before = read(false)?;
            let mut existing = Intent::read(&path)?;
            if let Some(intent) = &existing {
                if intent.require_owner_code
                    && !owner_code
                        .as_deref()
                        .is_some_and(|code| field_hash(&intent.token, code) == intent.code_hash)
                {
                    return Err(foreign_lock());
                }
            }
            let codes = match &existing {
                Some(intent) => intent.codes(owner_code.as_deref())?,
                None => Codes::default(),
            };
            if has_foreign_settings(&before)
                && !existing.as_ref().is_some_and(|intent| intent.owns(&before))
            {
                return Err(if existing.is_some() {
                    changed_lock()
                } else {
                    foreign_lock()
                });
            }
            Ok(match operation {
                Request::Deny { code, .. } if before.sessions_denied => {
                    if code
                        .or(owner_code.as_deref())
                        .or(codes.generated.as_deref())
                        .unwrap_or_default()
                        != before.code
                    {
                        return Err(foreign_lock());
                    }
                    (before, false)
                }
                Request::Allow if !before.sessions_denied => {
                    if let Some(intent) = &existing {
                        if !intent.allowing || !intent.matches_original(&before, &codes) {
                            return Err(AppError::environment("an earlier maintenance update has an unconfirmed outcome; inspect the cluster before retrying sessions allow"));
                        }
                        intent.finish(&path)?;
                    }
                    (before, false)
                }
                Request::Deny {
                    message,
                    code,
                    jobs,
                } => {
                    // The state must survive an uncertain result of the next platform request.
                    if let Some(intent) = existing.take_if(|intent| {
                        intent.allowing && intent.matches_original(&before, &codes)
                    }) {
                        intent.finish(&path)?;
                    }
                    let message = message.unwrap_or_default();
                    let supplied_code = code.or(owner_code.as_deref());
                    if !before.code.is_empty()
                        && supplied_code
                            .is_some_and(|value| value.is_empty() || value == before.code)
                    {
                        return Err(AppError::Validation(
                            "use a non-empty temporary code distinct from the existing permission code"
                                .to_owned(),
                        ));
                    }
                    let codes = if existing.is_some() {
                        codes
                    } else {
                        Codes {
                            original: before.code.clone(),
                            generated: (supplied_code.is_none() && !before.code.is_empty())
                                .then(|| Uuid::new_v4().simple().to_string()),
                        }
                    };
                    let code = supplied_code
                        .or(codes.generated.as_deref())
                        .unwrap_or_default();
                    check_rac_code(code)?;
                    check_rac_code(&codes.original)?;
                    for (option, value) in [("--message", message), ("--code", code)] {
                        if value.chars().any(char::is_control)
                            || value.contains('"')
                            || value != value.trim()
                        {
                            return Err(AppError::Validation(format!(
                            "{option} must be a single line without enclosing spaces or double quotes, so rac output can be verified"
                        )));
                        }
                    }
                    let changed_jobs = jobs && !before.jobs_denied;
                    let intent = if let Some(previous) = existing {
                        if previous.allowing
                            || previous.require_owner_code != owner_code.is_some()
                            || !previous.matches_original(&before, &codes)
                            || previous.changed_jobs != changed_jobs
                            || previous.message_hash != field_hash(&previous.token, message)
                            || previous.code_hash != field_hash(&previous.token, code)
                        {
                            return Err(AppError::environment("a prior maintenance update has an unconfirmed outcome; retry with its original settings or inspect the cluster state"));
                        }
                        previous
                    } else {
                        local.prepare().map_err(state_error)?;
                        std::fs::create_dir_all(&directory).map_err(state_error)?;
                        let token = Uuid::new_v4().to_string();
                        let recovery_code = (!codes.original.is_empty())
                            .then(|| RecoveryCode::save(&codes, &token, owner_code.as_deref()))
                            .transpose()?;
                        let intent = Intent {
                            message_hash: field_hash(&token, message),
                            code_hash: field_hash(&token, code),
                            token,
                            changed_jobs,
                            previous_jobs: before.jobs_denied,
                            allowing: false,
                            require_owner_code: owner_code.is_some(),
                            recovery_code,
                        };
                        if let Err(error) = intent.stage(&path) {
                            if let Some(code) = &intent.recovery_code {
                                let _ = code.remove(&intent.token);
                            }
                            return Err(error);
                        }
                        intent
                    };
                    let current = read(false)?;
                    if !intent.matches_original(&current, &codes) {
                        return Err(changed_lock());
                    }
                    update(LockUpdate {
                        sessions_denied: true,
                        jobs_denied: intent.changed_jobs.then_some(true),
                        marker: &intent.token,
                        message,
                        permission_code: code,
                    })?;
                    let after = read(true)?;
                    if !intent.owns(&after) {
                        return Err(AppError::Platform(
                            "the cluster did not confirm the intended maintenance lock".to_owned(),
                        ));
                    }
                    (after, true)
                }
                Request::Allow => {
                    let mut intent = existing
                        .filter(|intent| intent.owns(&before))
                        .ok_or_else(foreign_lock)?;
                    check_rac_code(&codes.original)?;
                    intent.prepare_allow(&path)?;
                    if !intent.owns(&read(false)?) {
                        return Err(changed_lock());
                    }
                    update(LockUpdate {
                        sessions_denied: false,
                        jobs_denied: intent.changed_jobs.then_some(intent.previous_jobs),
                        marker: "",
                        message: "",
                        permission_code: &codes.original,
                    })?;
                    let after = read(true)?;
                    if !intent.matches_original(&after, &codes) {
                        return Err(AppError::Platform(
                            "the cluster did not confirm restoration of the maintenance state"
                                .to_owned(),
                        ));
                    }
                    intent.finish(&path)?;
                    (after, true)
                }
                Request::List | Request::Terminate { .. } => {
                    unreachable!("not a maintenance operation")
                }
            })
        })?;
        Ok(SessionsLockResult {
            infobase: name(self.config),
            managed_ras: self.managed_ras(),
            sessions_denied: observed.sessions_denied,
            jobs_denied: observed.jobs_denied,
            changed,
            warnings,
        })
    }
}
