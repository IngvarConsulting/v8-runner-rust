//! The cluster marks the lock. Local state records the original settings before RAC changes
//! them, so a separate process can restore them after an interrupted command.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;
use uuid::Uuid;

use super::{
    cluster_auth, name, Backend, Endpoint, Request, BASE_CREDENTIALS, CLUSTER_CREDENTIALS,
};
use crate::domain::sessions::SessionsLockResult;
use crate::platform::rac::{self, Credentials, InfobaseTarget, LockInfo, LockUpdate};
use crate::support::error::AppError;
use crate::use_cases::context::InterruptionSafetyClass;
use crate::use_cases::interruption::collecting_deferrals;

mod recovery_code;
use recovery_code::{Codes, RecoveryCode};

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
    let target = backend.maintenance_target(admin, base)?;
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
    let lock = rac::lock_info(&result.stdout, &target).ok_or_else(foreign_lock)?;
    if !intent.owns(&lock) {
        return Err(foreign_lock());
    }
    check_rac_code(&intent.codes(Some(code))?.original)?;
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
    // Neither earlier reader can recognize a window requiring code restoration.
    Protected {
        recovery_token: String,
        automated: bool,
        recovery: RecoveryCode,
    },
}

#[test]
fn only_the_matching_automatic_attempt_is_cleared_after_a_refused_deny() {
    let target = InfobaseTarget {
        cluster: "cluster",
        id: "base",
        cluster_auth: Credentials::default(),
        auth: rac::MaintenanceAuth::Infobase(Credentials::default()),
    };
    let mut lock = rac::lock_info("infobase : base\nsessions-deny : off\nscheduled-jobs-deny : off\ndenied-parameter : \"\"\ndenied-message : \"\"\npermission-code : \"\"\n", &target).unwrap();
    let intent = Intent {
        window: Window::Local {
            local_token: "token".into(),
        },
        changed_jobs: true,
        previous_jobs: false,
        allowing: false,
        message_hash: field_hash("token", ""),
        code_hash: field_hash("token", "current"),
    };
    let codes = Codes::default();
    assert!(intent.restored(&lock, &codes, Some("current")));
    assert!(!intent.restored(&lock, &codes, None));
    assert!(!intent.restored(&lock, &codes, Some("other")));
    lock.jobs_denied = true;
    assert!(!intent.restored(&lock, &codes, Some("current")));
}

impl Window {
    fn token(&self) -> &str {
        match self {
            Self::Local { local_token } => local_token,
            Self::Automated { owner_token } => owner_token,
            Self::Protected { recovery_token, .. } => recovery_token,
        }
    }

    fn automated(&self) -> bool {
        matches!(
            self,
            Self::Automated { .. }
                | Self::Protected {
                    automated: true,
                    ..
                }
        )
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

    fn restored(&self, lock: &LockInfo, codes: &Codes, expected: Option<&str>) -> bool {
        // Manual deny retries reuse their original arguments. An automatic attempt
        // uses a new random code, so discard its intent once RAC confirms no change.
        let ours =
            expected.is_some_and(|code| field_hash(self.window.token(), code) == self.code_hash);
        (self.allowing || ours) && self.matches_original(lock, codes)
    }

    fn matches_original(&self, lock: &LockInfo, codes: &Codes) -> bool {
        !has_foreign_settings(lock)
            && lock.jobs_denied == self.previous_jobs
            && lock.code == codes.original
    }

    fn codes(&self, owner: Option<&str>) -> Result<Codes, AppError> {
        match &self.window {
            Window::Protected {
                recovery,
                recovery_token,
                ..
            } => recovery.load(recovery_token, owner),
            _ => Ok(Codes::default()),
        }
    }

    fn inactive(&self) -> bool {
        matches!(
            self.window,
            Window::Protected {
                recovery: RecoveryCode::Account { active: false, .. },
                ..
            }
        )
    }

    // An inactive local record is safe to discard after a crash. It either
    // precedes dispatch or follows confirmation of the entire original state.
    fn finish(mut self, path: &Path) -> Result<(), AppError> {
        if let Window::Protected {
            recovery: RecoveryCode::Account { active: true, .. },
            ..
        } = self.window
        {
            self.set_active(path, false)?;
        }
        if let Window::Protected {
            recovery: recovery @ RecoveryCode::Account { .. },
            recovery_token,
            ..
        } = &self.window
        {
            recovery.remove_local(recovery_token)?;
        }
        remove_intent(path)
    }

    fn set_active(&mut self, path: &Path, value: bool) -> Result<(), AppError> {
        let Window::Protected {
            recovery: RecoveryCode::Account { active, .. },
            ..
        } = &mut self.window
        else {
            unreachable!()
        };
        *active = value;
        self.replace(path)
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

    fn stage(&mut self, path: &Path, codes: &Codes) -> Result<(), AppError> {
        crate::support::fs::create_file_once(path, |file| {
            serde_json::to_writer(file, self).map_err(io::Error::other)
        })
        .map_err(state_error)?
        .then_some(())
        .ok_or_else(|| {
            AppError::Runtime("another command is preparing the maintenance lock".to_owned())
        })?;
        if let Window::Protected {
            recovery: recovery @ RecoveryCode::Account { .. },
            recovery_token,
            ..
        } = &self.window
        {
            recovery.store_local(recovery_token, codes)?;
            self.set_active(path, true)?;
        }
        Ok(())
    }

    fn prepare_allow(&mut self, path: &Path) -> Result<(), AppError> {
        self.allowing = true;
        self.replace(path)
    }

    fn replace(&self, path: &Path) -> Result<(), AppError> {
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

#[test]
fn recovery_requires_the_new_reader_and_the_same_owner() {
    let token = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().simple().to_string();
    let codes = Codes {
        original: "previous".to_owned(),
        generated: None,
    };
    let encrypted = RecoveryCode::prepare(&codes, &token, Some(&owner)).unwrap();
    assert!(matches!(encrypted, RecoveryCode::Encrypted(_)));
    assert!(encrypted.load(&token, None).is_err());
    assert!(encrypted.load(&token, Some("wrong")).is_err());
    assert!(encrypted.load("other", Some(&owner)).is_err());
    assert!(encrypted.load(&token, Some(&owner)).unwrap().original == codes.original);
    for (automated, recovery) in [
        (true, encrypted),
        (
            false,
            RecoveryCode::Account {
                active: true,
                binding: String::new(),
                checksum: String::new(),
            },
        ),
    ] {
        let intent = Intent {
            window: Window::Protected {
                recovery_token: token.clone(),
                automated,
                recovery,
            },
            previous_jobs: true,
            changed_jobs: false,
            message_hash: String::new(),
            code_hash: String::new(),
            allowing: false,
        };
        let saved = serde_json::to_value(&intent).unwrap();
        // Each old reader requires at least one of these three keys.
        for key in ["token", "owner_token", "local_token"] {
            assert!(saved.get(key).is_none());
            let mut mixed = saved.clone();
            mixed[key] = serde_json::json!(token);
            assert!(serde_json::from_value::<Intent>(mixed).is_err());
        }
        assert!(
            serde_json::from_value::<Intent>(saved.clone())
                .unwrap()
                .window
                == intent.window
        );
        let mut broken = saved;
        broken.as_object_mut().unwrap().remove("recovery");
        assert!(serde_json::from_value::<Intent>(broken).is_err());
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
    fn maintenance_target<'a>(
        &'a self,
        admin: &'a super::ClusterAdmin,
        base: &'a str,
    ) -> Result<InfobaseTarget<'a>, AppError> {
        let credentials = Credentials {
            user: self
                .config
                .infobase
                .user
                .as_deref()
                .filter(|user| !user.trim().is_empty()),
            password: self.config.infobase.password.as_deref(),
        };
        let policy = self.context.process_policy(
            InterruptionSafetyClass::GracefulThenKill,
            Some(super::TIMEOUT),
        );
        let auth = rac::maintenance_auth(self.runner, admin.rac(), &policy, credentials)?
            .ok_or_else(|| AppError::environment("RAC must support infobase authentication or versioned cluster maintenance on 8.5.4"))?;
        if matches!(auth, rac::MaintenanceAuth::Infobase(_)) && credentials.user.is_none() {
            return Err(AppError::environment(BASE_CREDENTIALS));
        }
        Ok(InfobaseTarget {
            cluster: admin.cluster(),
            id: base,
            cluster_auth: cluster_auth(self.config),
            auth,
        })
    }

    pub(super) fn change_lock(
        &self,
        operation: Request<'_>,
        expected_code: Option<&str>,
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
        let target = self.maintenance_target(admin, base)?;
        let cluster_auth = target.cluster_auth;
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
            rac::lock_info(&result.stdout, &target).ok_or_else(|| {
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
            // An automatic allow must never lift another window of this same working copy.
            if expected_code.is_some_and(|code| before.sessions_denied && code != before.code) {
                return Err(foreign_lock());
            }
            let mut update = |current: &LockInfo, change: LockUpdate<'_>| {
                let command =
                    rac::infobase_update(admin.rac(), admin.address(), &target, current, change);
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
            let mut existing = Intent::read(&path)?;
            if let Some(intent) = existing.take_if(|intent| intent.inactive()) {
                // A stale preparation record must never erase a live window's secret.
                if before.sessions_denied || before.marker == intent.window.token() {
                    return Err(foreign_lock());
                }
                intent.finish(&path)?;
            }
            if let Some(intent) = &existing {
                if intent.window.automated() != owner_code.is_some()
                    || owner_code.as_deref().is_some_and(|code| {
                        field_hash(intent.window.token(), code) != intent.code_hash
                    })
                {
                    return Err(foreign_lock());
                }
            }
            let mut codes = match &existing {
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
            if let Some(completed) =
                existing.take_if(|intent| intent.restored(&before, &codes, expected_code))
            {
                completed.finish(&path)?;
            }
            Ok(match operation {
                Request::Deny { code, .. } if before.sessions_denied => {
                    if code.is_some_and(|supplied| supplied != before.code) {
                        return Err(foreign_lock());
                    }
                    (before, false)
                }
                Request::Allow if !before.sessions_denied && before.marker.is_empty() => {
                    if existing.is_some() {
                        return Err(AppError::environment("an earlier maintenance update has an unconfirmed outcome; inspect the cluster before retrying sessions allow"));
                    }
                    (before, false)
                }
                Request::Deny {
                    message,
                    code,
                    jobs,
                } => {
                    let message = message.unwrap_or_default();
                    let supplied = code.or(owner_code.as_deref());
                    if !before.code.is_empty()
                        && supplied.is_some_and(|value| value.is_empty() || value == before.code)
                    {
                        return Err(AppError::Validation("use a non-empty temporary code distinct from the existing permission code".to_owned()));
                    }
                    if existing.is_none() {
                        codes = Codes {
                            original: before.code.clone(),
                            generated: (supplied.is_none() && !before.code.is_empty())
                                .then(|| Uuid::new_v4().simple().to_string()),
                        };
                    }
                    let code = supplied.or(codes.generated.as_deref()).unwrap_or_default();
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
                    let fresh = existing.is_none();
                    let intent = if let Some(previous) = existing {
                        if previous.allowing
                            || !previous.matches_original(&before, &codes)
                            || previous.changed_jobs != changed_jobs
                            || previous.message_hash != field_hash(previous.window.token(), message)
                            || previous.code_hash != field_hash(previous.window.token(), code)
                        {
                            return Err(AppError::environment("a prior maintenance update has an unconfirmed outcome; retry with its original settings or inspect the cluster state"));
                        }
                        previous
                    } else {
                        let token = Uuid::new_v4().to_string();
                        let mut intent = Intent {
                            message_hash: field_hash(&token, message),
                            code_hash: field_hash(&token, code),
                            window: if !codes.original.is_empty() {
                                Window::Protected {
                                    recovery: RecoveryCode::prepare(
                                        &codes,
                                        &token,
                                        owner_code.as_deref(),
                                    )?,
                                    recovery_token: token,
                                    automated: owner_code.is_some(),
                                }
                            } else if owner_code.is_some() {
                                Window::Automated { owner_token: token }
                            } else {
                                Window::Local { local_token: token }
                            },
                            changed_jobs,
                            previous_jobs: before.jobs_denied,
                            allowing: false,
                        };
                        intent.stage(&path, &codes)?;
                        intent
                    };
                    let current = match read(false) {
                        Ok(lock) if intent.matches_original(&lock, &codes) => lock,
                        result => {
                            // A retry may already have sent the first update.
                            if fresh {
                                intent.finish(&path)?;
                            }
                            return Err(result.err().unwrap_or_else(changed_lock));
                        }
                    };
                    if let Err(error) = update(
                        &current,
                        LockUpdate {
                            sessions_denied: true,
                            jobs_denied: intent.changed_jobs.then_some(true),
                            marker: intent.window.token(),
                            message,
                            permission_code: code,
                        },
                    ) {
                        use crate::platform::process::ProcessError;
                        // With CriticalNonAbortable an in-flight cancellation is deferred.
                        let unsent = error.cancellation()
                            == Some(crate::support::error::CancelledAt::Boundary)
                            || matches!(
                                error,
                                AppError::PlatformProcess(
                                    ProcessError::SpawnFailed { .. }
                                        | ProcessError::UnexpressiblePath { .. }
                                )
                            );
                        if fresh && unsent {
                            intent.finish(&path)?;
                        }
                        return Err(error);
                    }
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
                    let current = read(false)?;
                    if !intent.owns(&current) {
                        return Err(changed_lock());
                    }
                    update(
                        &current,
                        LockUpdate {
                            sessions_denied: false,
                            jobs_denied: intent.changed_jobs.then_some(intent.previous_jobs),
                            marker: "",
                            message: "",
                            permission_code: &codes.original,
                        },
                    )?;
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
