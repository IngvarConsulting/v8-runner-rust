//! Optional authorization for one bounded push. No path supplied by the caller
//! is ever opened. Pin the route, but let ibcmd open the database exclusively.
use super::{
    AppConfig, AppError, GenerationRecord, Operation, Provider, SourceSetInventory, Target,
};
use crate::{
    config::{
        loader,
        model::{InfobaseSelector, SourceFormat},
    },
    domain::build::{ScopeOutcome, ScopeReason as Reason},
    support::path::{normalize_windows_verbatim_path, open_file_identity, resolve_from},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    object: [String; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    path: String,
    object: [String; 2],
    sha256: String,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Skip,
    ApplyPending,
    Partial,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    phase: String,
    version: u32,
    primary: Layer,
    local: Layer,
    workspace: Entry,
    work: Entry,
    memory: Entry,
    source: Entry,
    database: Entry,
    database_file: Entry,
    provider: String,
    allowed: Vec<Action>,
    max_files: usize,
}

fn refused() -> AppError {
    AppError::SourceLoadNotStarted("Protected push scope was not confirmed".into())
}

#[derive(Default)]
struct Pins {
    files: Vec<File>,
    parents: std::collections::HashMap<PathBuf, File>,
}

impl Pins {
    fn pin(
        &mut self,
        path: &Path,
        expected: &str,
        object: &[String; 2],
        directory: bool,
        writable: bool,
    ) -> Option<File> {
        if !path.is_absolute() || path.as_os_str() != Path::new(expected).as_os_str() {
            return None;
        }
        // Open from the volume down, without following reparse points. The
        // Windows handles deny deletion, YAML handles also deny writers.
        let parents: Vec<_> = path.ancestors().skip(1).collect();
        for parent in parents.into_iter().rev() {
            if !self.parents.contains_key(parent) {
                self.parents.insert(
                    parent.to_owned(),
                    loader::open_bound_entry(parent, true, true).ok()?,
                );
            }
        }
        Self::checked(path, object, directory, writable)
    }

    fn checked(path: &Path, object: &[String; 2], directory: bool, writable: bool) -> Option<File> {
        let file = loader::open_bound_entry(path, directory, writable).ok()?;
        let id = open_file_identity(&file).ok()?;
        if !id.reliable() || normalize_windows_verbatim_path(&path.canonicalize().ok()?) != path {
            return None;
        }
        #[cfg(windows)]
        {
            let crate::support::path::FilesystemObjectIdentity::Windows {
                volume_serial,
                file_index,
            } = id;
            if object != &[volume_serial.to_string(), file_index.to_string()] {
                return None;
            }
        }
        #[cfg(not(windows))]
        let _ = object;
        Some(file)
    }

    fn layer(&mut self, path: &Path, layer: &Layer) -> Option<String> {
        let mut file = self.pin(path, &layer.path, &layer.object, false, false)?;
        let mut bytes = String::new();
        file.read_to_string(&mut bytes).ok()?;
        if format!("{:x}", Sha256::digest(bytes.as_bytes())) != layer.sha256 {
            return None;
        }
        self.files.push(file);
        Some(bytes)
    }

    fn directory(&mut self, path: &Path, entry: &Entry) -> Option<()> {
        let file = self.pin(path, &entry.path, &entry.object, true, true)?;
        self.files.push(file);
        Some(())
    }
}

struct Binding {
    identity: String,
    record: GenerationRecord,
    binary: Option<PathBuf>,
    applying: Option<String>,
}

pub(crate) struct PushScope {
    _pins: Pins,
    database_file: PathBuf,
    database_object: [String; 2],
    allowed: Vec<Action>,
    max_files: usize,
    // Shared only by clones of this command. Bind the target once, then select
    // its executable once. Never hold the lock across a filesystem check.
    binding: Mutex<Option<Binding>>,
    status: Arc<Mutex<ScopeOutcome>>,
    late_warning: std::sync::atomic::AtomicBool,
}

impl std::fmt::Debug for PushScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PushScope")
    }
}

impl PushScope {
    pub(crate) fn load(
        bytes: &[u8],
        config_path: Option<&str>,
        workdir: Option<&str>,
        status: Arc<Mutex<ScopeOutcome>>,
    ) -> Result<(Self, loader::LoadedConfig), Reason> {
        if !cfg!(windows) || !bytes.ends_with(b"\n") {
            return Err(Reason::Unsupported);
        }
        // Serde also accepts positional arrays for structs and singleton
        // objects for enum variants. Check JSON kinds without losing duplicate
        // keys in the strict typed parse of the original frame.
        let frame: Frame = serde_json::from_slice(bytes).map_err(|_| Reason::Unsupported)?;
        let json: serde_json::Value =
            serde_json::from_slice(bytes).map_err(|_| Reason::Unsupported)?;
        let fields = json.as_object().ok_or(Reason::Unsupported)?;
        if fields
            .iter()
            .any(|(key, value)| key != "allowed" && value.is_array())
            || !json["allowed"]
                .as_array()
                .is_some_and(|actions| actions.iter().all(serde_json::Value::is_string))
        {
            return Err(Reason::Unsupported);
        }
        if frame.phase != "push_scope"
            || frame.version != 1
            || frame.allowed.is_empty()
            || frame
                .allowed
                .iter()
                .enumerate()
                .any(|(i, a)| frame.allowed[..i].contains(a))
            || frame.allowed.contains(&Action::Partial) != (frame.max_files > 0)
        {
            return Err(Reason::Unsupported);
        }
        if frame.provider != "ibcmd" {
            return Err(Reason::Provider);
        }
        let path = std::path::absolute(config_path.unwrap_or(loader::DEFAULT_CONFIG_FILE_NAME))
            .map_err(|_| Reason::ConfigChanged)?;
        let local = path.with_file_name(loader::LOCAL_CONFIG_FILE_NAME);
        let mut pins = Pins::default();
        let primary = pins
            .layer(&path, &frame.primary)
            .ok_or(Reason::ConfigChanged)?;
        let overlay = pins
            .layer(&local, &frame.local)
            .ok_or(Reason::ConfigChanged)?;
        let loaded = loader::load_bound_config(
            &path,
            &primary,
            &overlay,
            workdir,
            &InfobaseSelector::from_flag(Some("origin")),
        )
        .map_err(|_| Reason::ConfigChanged)?;
        if !loaded.warnings.is_empty() {
            return Err(Reason::Warning);
        }
        let c = &loaded.config;
        if c.default_provider(Operation::Build) != Some(Provider::Ibcmd) {
            return Err(Reason::Provider);
        }
        let inventory = SourceSetInventory::new(c);
        let [source] = inventory.designer_contexts() else {
            return Err(Reason::TargetChanged);
        };
        if source.name() != "main"
            || c.format != SourceFormat::Designer
            || c.infobase_name.as_deref() != Some("origin")
            || c.infobase.standalone.is_some()
            || !c.v8_connection().has_single_file_launch_target()
        {
            return Err(Reason::TargetChanged);
        }
        let connection = c.v8_connection();
        let db = resolve_from(
            &c.base_path,
            Path::new(connection.file_path().ok_or(Reason::TargetChanged)?),
        );
        for (path, entry) in [
            (&*c.base_path, &frame.workspace),
            (&*c.work_path, &frame.work),
            (&*c.local_path, &frame.memory),
            (source.path(), &frame.source),
            (db.as_path(), &frame.database),
        ] {
            pins.directory(path, entry).ok_or(Reason::TargetChanged)?;
        }
        let database_file = db.join("1Cv8.1CD");
        let expected = frame.database_file;
        // The parent directory stays pinned. Drop this handle before running 1C.
        pins.pin(
            &database_file,
            &expected.path,
            &expected.object,
            false,
            true,
        )
        .ok_or(Reason::TargetChanged)?;
        Ok((
            Self {
                _pins: pins,
                database_file,
                database_object: expected.object,
                allowed: frame.allowed,
                max_files: frame.max_files,
                binding: Mutex::default(),
                status,
                late_warning: false.into(),
            },
            loaded,
        ))
    }

    fn outcome(&self) -> std::sync::MutexGuard<'_, ScopeOutcome> {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn reason(&self, reason: Reason) {
        let mut outcome = self.outcome();
        if outcome.before_write() {
            *outcome = ScopeOutcome::no_write(reason);
        }
    }

    pub(crate) fn bind(&self, target: &Target) -> Result<(), AppError> {
        self.reason(Reason::Generation);
        if target.record.merge_baseline.is_some() {
            return Err(refused());
        }
        let mut binding = self.binding.lock().map_err(|_| refused())?;
        if binding.is_some() {
            return Err(refused());
        }
        *binding = Some(Binding {
            identity: target.identity.clone(),
            record: target.record.clone(),
            binary: None,
            applying: None,
        });
        Ok(())
    }

    fn verify(&self, config: &AppConfig) -> Result<GenerationRecord, AppError> {
        self.check_database()?;
        let current = Target::check(config, Some("main")).map_err(|_| refused())?;
        let binding = self.binding.lock().map_err(|_| refused())?;
        let bound = binding.as_ref().ok_or_else(refused)?;
        if bound.identity != current.identity || bound.record != current.record {
            return Err(refused());
        }
        Ok(current.record)
    }

    pub(crate) fn check_database(&self) -> Result<(), AppError> {
        if Pins::checked(&self.database_file, &self.database_object, false, true).is_none() {
            self.reason(Reason::TargetChanged);
            return Err(self.refusal());
        }
        Ok(())
    }

    fn refusal(&self) -> AppError {
        if self.outcome().before_write() {
            refused()
        } else {
            super::refuse()
        }
    }

    pub(crate) fn prepare_imported(
        &self,
        context: &super::ExecutionContext,
        generation: Result<Option<String>, AppError>,
    ) -> Result<(), AppError> {
        let generation = generation?;
        // A cancelled generation read may return no token without dispatching.
        if let Some(error) = super::pending_interruption_error(context, "before ibcmd apply") {
            return Err(error);
        }
        self.expect_apply(generation.ok_or_else(super::refuse)?)
    }

    // Import changes the main configuration generation. Apply must preserve it.
    fn expect_apply(&self, token: String) -> Result<(), AppError> {
        let mut binding = self.binding.lock().map_err(|_| self.refusal())?;
        let bound = binding.as_mut().ok_or_else(|| self.refusal())?;
        if bound.applying.is_some() || token.is_empty() {
            return Err(self.refusal());
        }
        bound.applying = Some(token);
        Ok(())
    }

    pub(crate) fn check_read(&self, token: Option<&str>) -> Result<(), AppError> {
        self.check_database()?;
        let binding = self.binding.lock().map_err(|_| self.refusal())?;
        if let Some(expected) = binding.as_ref().and_then(|b| b.applying.as_deref()) {
            if token != Some(expected) {
                return Err(self.refusal());
            }
        }
        Ok(())
    }

    pub(crate) fn select(
        &self,
        utilities: &crate::platform::utilities::PlatformUtilities,
        selected: &crate::use_cases::provider_selection::SelectedProvider,
    ) -> Result<(), AppError> {
        self.reason(Reason::Provider);
        let location = selected
            .location
            .as_ref()
            .filter(|_| selected.provider == Provider::Ibcmd)
            .ok_or_else(refused)?;
        if utilities.format_mismatch(location).is_some() {
            self.reason(Reason::Warning);
            return Err(refused());
        }
        {
            let mut binding = self.binding.lock().map_err(|_| refused())?;
            let bound = binding.as_mut().ok_or_else(refused)?;
            if bound.binary.is_some() {
                return Err(refused());
            }
            bound.binary = Some(location.path.clone());
        }
        self.reason(Reason::Generation);
        Ok(())
    }

    /// One resolved executable for generation, import and confirmation. A
    /// scoped push never disconnects an existing agent on behalf of ibcmd.
    pub(crate) fn binary(&self) -> Result<PathBuf, AppError> {
        self.binding
            .lock()
            .map_err(|_| refused())?
            .as_ref()
            .and_then(|bound| bound.binary.clone())
            .ok_or_else(refused)
    }

    fn require_detached(&self, c: &AppConfig) -> Result<(), AppError> {
        use crate::use_cases::infobase_lock::{settle_live_agents, LiveAgents};
        settle_live_agents(c, "push", LiveAgents::RequireDetached)
            .map(|_| ())
            .map_err(|_| {
                self.reason(Reason::Warning);
                refused()
            })
    }

    pub(crate) fn before_skip(
        &self,
        c: &AppConfig,
        pending: Option<&GenerationRecord>,
    ) -> Result<(), AppError> {
        self.require_detached(c)?;
        let actual = self.verify(c)?;
        let action = match pending {
            Some(record) if !record.applied && &actual == record => Action::ApplyPending,
            None if actual.applied => Action::Skip,
            _ => return Err(refused()),
        };
        if !self.allowed.contains(&action) {
            self.reason(Reason::Mode);
            return Err(refused());
        }
        Ok(())
    }

    pub(crate) fn before_import(
        &self,
        c: &AppConfig,
        paths: Option<&[PathBuf]>,
        notice: bool,
    ) -> Result<(), AppError> {
        if notice {
            self.reason(Reason::Warning);
            return Err(refused());
        }
        if !self.allowed.contains(&Action::Partial)
            || !paths.is_some_and(|p| (1..=self.max_files).contains(&p.len()))
        {
            self.reason(Reason::Mode);
            return Err(refused());
        }
        self.require_detached(c)?;
        // Applying the partial import also publishes an earlier pending load.
        if !self.verify(c)?.applied && !self.allowed.contains(&Action::ApplyPending) {
            self.reason(Reason::Mode);
            return Err(refused());
        }
        Ok(())
    }

    pub(crate) fn recheck_pending(&self, c: &AppConfig) -> Result<(), AppError> {
        self.require_detached(c)?;
        let record = self.verify(c)?;
        if record.applied || !self.allowed.contains(&Action::ApplyPending) {
            return Err(refused());
        }
        self.expect_apply(record.token)
    }

    /// Generation reads may already have dispatched work. Only the result of
    /// the mutating call can prove that its process never started.
    pub(crate) fn note_mutation(&self, error: Option<&AppError>) {
        use crate::{platform::process::ProcessError, support::error::CancelledAt};
        match error {
            Some(e) if e.cancellation() == Some(CancelledAt::Boundary) => {
                self.reason(Reason::Cancelled);
            }
            Some(e)
                if e.file_access_was_refused()
                    || matches!(
                        e,
                        AppError::SourceLoadNotStarted(_)
                            | AppError::PlatformProcess(ProcessError::SpawnFailed { .. })
                    ) =>
            {
                self.reason(Reason::Provider);
            }
            _ => *self.outcome() = ScopeOutcome::UNKNOWN,
        }
    }
    pub(crate) fn applied(&self) {
        *self.outcome() = ScopeOutcome::APPLIED
    }
    pub(crate) fn warn(&self) {
        self.late_warning
            .store(true, std::sync::atomic::Ordering::Release)
    }
    pub(crate) fn warned(&self) -> bool {
        self.late_warning.load(std::sync::atomic::Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::use_cases::{
        context::{CommandName, ExecutionContext},
        interruption::interruption_before_safe_point,
    };

    #[test]
    fn cancellation_before_apply_preserves_the_effect_of_an_earlier_import() {
        let context = ExecutionContext::cli(CommandName::Build);
        context.work().mark_work_given(); // generation read
        context.cancellation().cancel();
        let cancelled = interruption_before_safe_point(&context, "ibcmd apply").unwrap();
        let scope = PushScope {
            _pins: Pins::default(),
            database_file: PathBuf::new(),
            database_object: Default::default(),
            allowed: vec![Action::ApplyPending],
            max_files: 0,
            binding: Mutex::default(),
            status: Arc::new(Mutex::new(ScopeOutcome::no_write(Reason::Generation))),
            late_warning: false.into(),
        };
        scope.note_mutation(Some(&cancelled));
        assert_eq!(*scope.outcome(), ScopeOutcome::no_write(Reason::Cancelled));
        scope.note_mutation(None); // import completed, apply has not started
        let deferred = scope.prepare_imported(&context, Ok(None)).unwrap_err();
        assert_eq!(deferred.cancellation(), cancelled.cancellation());
        scope.note_mutation(Some(&deferred));
        assert_eq!(*scope.outcome(), ScopeOutcome::UNKNOWN);
    }
}
