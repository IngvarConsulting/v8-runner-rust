//! The cluster marks the lock. Local state records the previous scheduled-jobs setting so
//! allow can recover after a cancelled or interrupted deny.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;
use uuid::Uuid;

use super::{
    checked_output, cluster_auth, name, rac_call, Backend, Endpoint, Request, BASE_CREDENTIALS,
    CLUSTER_CREDENTIALS,
};
use crate::domain::sessions::SessionsLockResult;
use crate::platform::rac::{self, Credentials, InfobaseTarget, LockInfo, LockUpdate};
use crate::support::error::AppError;
use crate::use_cases::context::InterruptionSafetyClass;
use crate::use_cases::interruption::collecting_deferrals;

pub(crate) fn maintenance_code(context: &super::ExecutionContext) -> Option<std::ffi::OsString> {
    use crate::use_cases::context::{CommandName, ExecutionTransport};
    if context.transport() == ExecutionTransport::Cli
        && matches!(
            context.command(),
            CommandName::SessionsDeny
                | CommandName::SessionsAllow
                | CommandName::InfobaseConfigurationExport
                | CommandName::InfobaseDump
                | CommandName::InfobaseRestore
        )
    {
        std::env::var_os(crate::platform::secrets::MAINTENANCE_CODE_ENV)
    } else {
        None
    }
}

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
    if connection
        .user
        .as_deref()
        .is_none_or(|user| user.trim().is_empty())
    {
        return Err(AppError::environment(BASE_CREDENTIALS));
    }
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
    if !path.try_exists().map_err(state_error)? {
        return Err(foreign_lock());
    }
    let guard = lock_maintenance_operation(&path)?;
    let intent = Intent::read(&path)?
        .filter(|intent| !intent.allowing && intent.window.automated())
        .ok_or_else(foreign_lock)?;
    if field_hash(intent.window.token(), code) != intent.code_hash {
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
    if !intent.owns(&lock) {
        return Err(foreign_lock());
    }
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

    pub(crate) fn clear_restore_marker(&self, warnings: &mut Vec<String>) {
        if remove_intent(&self.pending).is_err() {
            warnings.push("Could not clear the restore recovery record. Verify the maintenance window before allowing sessions.".to_owned());
        }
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
    let mut warnings = Vec::new();
    transfer.clear_restore_marker(&mut warnings);
    assert!(warnings.is_empty());
    assert!(ensure_no_pending_restore(&pending).is_ok());
    std::fs::create_dir(&pending).unwrap();
    transfer.clear_restore_marker(&mut warnings);
    assert_eq!(warnings.len(), 1);
    assert!(ensure_no_pending_restore(&pending).is_err());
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

// A pre-transfer reader requires the top-level "token" field. It must
// reject new windows before it can ignore the pending restore marker.
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
enum Window {
    Local {
        #[serde(alias = "token")]
        local_token: String,
    },
    Automated {
        owner_token: String,
    },
}

impl Window {
    fn token(&self) -> &str {
        match self {
            Self::Local { local_token } => local_token,
            Self::Automated { owner_token } => owner_token,
        }
    }

    fn automated(&self) -> bool {
        matches!(self, Self::Automated { .. })
    }
}

#[derive(Deserialize, Serialize)]
struct Intent {
    #[serde(flatten)]
    window: Window,
    changed_jobs: bool,
    previous_jobs: bool,
    message_hash: String,
    code_hash: String,
    allowing: bool,
}

impl Intent {
    fn owns(&self, lock: &LockInfo) -> bool {
        lock.sessions_denied
            && lock.marker == self.window.token()
            && !lock.scheduled
            && field_hash(self.window.token(), &lock.message) == self.message_hash
            && field_hash(self.window.token(), &lock.code) == self.code_hash
            && lock.jobs_denied == (self.previous_jobs || self.changed_jobs)
    }

    fn read(path: &Path) -> Result<Option<Self>, AppError> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes)
                .ok()
                .filter(|saved| Uuid::parse_str(saved.window.token()).is_ok())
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

#[test]
fn legacy_readers_cannot_open_a_transfer_window() {
    // The previous allow requires this field before checking ownership.
    #[derive(Deserialize)]
    struct Legacy {
        token: String,
    }
    let token = Uuid::new_v4().to_string();
    let legacy = serde_json::json!({
        "token": token, "previous_jobs": true, "changed_jobs": false,
        "allowing": false, "message_hash": "", "code_hash": ""
    });
    assert_eq!(
        serde_json::from_value::<Legacy>(legacy.clone())
            .unwrap()
            .token,
        token
    );
    let mut malformed = legacy.clone();
    malformed["token"] = serde_json::json!({"owner_token": token});
    assert!(serde_json::from_value::<Intent>(malformed).is_err());
    let mut intent: Intent = serde_json::from_value(legacy).unwrap();
    assert!(!intent.window.automated());
    assert_eq!(intent.window.token(), token);
    for window in [
        Window::Local {
            local_token: token.clone(),
        },
        Window::Automated {
            owner_token: token.clone(),
        },
    ] {
        intent.window = window;
        let mut saved = serde_json::to_value(&intent).unwrap();
        assert!(serde_json::from_value::<Legacy>(saved.clone()).is_err());
        let decoded: Intent = serde_json::from_value(saved.clone()).unwrap();
        assert!(decoded.window == intent.window);
        saved["token"] = serde_json::json!(token);
        assert!(serde_json::from_value::<Intent>(saved).is_err());
    }
}

fn field_hash(token: &str, value: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(token);
    hash.update(value);
    format!("{:x}", hash.finalize())
}

fn has_foreign_settings(lock: &LockInfo) -> bool {
    lock.sessions_denied
        || lock.scheduled
        || !lock.marker.is_empty()
        || !lock.message.is_empty()
        || !lock.code.is_empty()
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

impl Backend<'_> {
    pub(super) fn change_lock(
        &self,
        operation: Request<'_>,
    ) -> Result<SessionsLockResult, AppError> {
        let owner_code = maintenance_code(self.context)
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
            let local = self.config.local_dir();
            let directory = local.path().join("maintenance");
            let path = directory.join(format!("{}-{base}.json", admin.cluster()));
            local.prepare().map_err(state_error)?;
            let _guard = lock_maintenance_operation(&path)?;
            ensure_no_pending_restore(&path.with_extension("restore-pending"))?;
            let before = read(false)?;
            let mut update = |change: LockUpdate<'_>| {
                // On allow RAC can echo the code being removed.
                let code = Some(if change.sessions_denied {
                    change.permission_code
                } else {
                    before.code.as_str()
                });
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
                let hint = cluster_auth.user.is_none().then_some(CLUSTER_CREDENTIALS);
                checked_output(self.config, result, "rac infobase update", hint, code)
            };
            let mut existing = Intent::read(&path)?;
            if let Some(intent) = &existing {
                if intent.window.automated() != owner_code.is_some()
                    || owner_code.as_deref().is_some_and(|code| {
                        field_hash(intent.window.token(), code) != intent.code_hash
                    })
                {
                    return Err(foreign_lock());
                }
            }
            let owned = existing.as_ref().filter(|intent| intent.owns(&before));
            if before.sessions_denied && owned.is_none() {
                return Err(foreign_lock());
            }
            Ok(match operation {
                Request::Deny { code, .. } if before.sessions_denied => {
                    if code.is_some_and(|supplied| supplied != before.code) {
                        return Err(foreign_lock());
                    }
                    (before, false)
                }
                Request::Allow if !before.sessions_denied && before.marker.is_empty() => {
                    if existing.as_ref().is_some_and(|intent| {
                        intent.allowing && intent.previous_jobs == before.jobs_denied
                    }) {
                        remove_intent(&path)?;
                    } else if existing.is_some() {
                        return Err(AppError::environment("an earlier maintenance update has an unconfirmed outcome; inspect the cluster before retrying sessions allow"));
                    }
                    (before, false)
                }
                Request::Deny {
                    message,
                    code,
                    jobs,
                } => {
                    if has_foreign_settings(&before) {
                        return Err(foreign_lock());
                    }
                    // The state must survive an uncertain result of the next platform request.
                    if existing.as_ref().is_some_and(|intent| {
                        intent.allowing && intent.previous_jobs == before.jobs_denied
                    }) {
                        remove_intent(&path)?;
                        existing = None;
                    }
                    let token = existing.as_ref().map_or_else(
                        || Uuid::new_v4().to_string(),
                        |intent| intent.window.token().to_owned(),
                    );
                    let message = message.unwrap_or_default();
                    let code = code.or(owner_code.as_deref()).unwrap_or_default();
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
                    let intent = Intent {
                        message_hash: field_hash(&token, message),
                        code_hash: field_hash(&token, code),
                        window: if owner_code.is_some() {
                            Window::Automated { owner_token: token }
                        } else {
                            Window::Local { local_token: token }
                        },
                        changed_jobs: jobs && !before.jobs_denied,
                        previous_jobs: before.jobs_denied,
                        allowing: false,
                    };
                    if let Some(previous) = existing {
                        if previous.allowing
                            || previous.window != intent.window
                            || previous.previous_jobs != intent.previous_jobs
                            || previous.changed_jobs != intent.changed_jobs
                            || previous.message_hash != intent.message_hash
                            || previous.code_hash != intent.code_hash
                        {
                            return Err(AppError::environment("a prior maintenance update has an unconfirmed outcome; retry with its original settings or inspect the cluster state"));
                        }
                    } else {
                        intent.stage(&path)?;
                    }
                    let current = read(false)?;
                    if has_foreign_settings(&current) || current.jobs_denied != before.jobs_denied {
                        return Err(foreign_lock());
                    }
                    update(LockUpdate {
                        sessions_denied: true,
                        jobs_denied: intent.changed_jobs.then_some(true),
                        marker: intent.window.token(),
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
                    intent.prepare_allow(&path)?;
                    update(LockUpdate {
                        sessions_denied: false,
                        jobs_denied: intent.changed_jobs.then_some(intent.previous_jobs),
                        marker: "",
                        message: "",
                        permission_code: "",
                    })?;
                    let after = read(true)?;
                    if has_foreign_settings(&after)
                        || after.jobs_denied
                            != if intent.changed_jobs {
                                intent.previous_jobs
                            } else {
                                before.jobs_denied
                            }
                    {
                        return Err(AppError::Platform(
                            "the cluster did not confirm restoration of the maintenance state"
                                .to_owned(),
                        ));
                    }
                    remove_intent(&path)?;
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
