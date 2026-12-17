//! Single-use handoff between the existing push and launch commands.
//! Both callers hold the workspace and file-base locks. Only the ID leaves the runner.
pub(crate) mod scope;
use super::{
    agent_session::GenerationRecord,
    build_project::confirm_current_sources,
    context::ExecutionContext,
    exchange_guard, infobase_owner,
    interruption::pending_interruption_error,
    result::{UseCaseError, UseCaseErrorKind},
    source_inventory::SourceSetInventory,
};
use crate::{
    config::model::{AppConfig, SourceFormat},
    domain::{
        build::{BuildMode, BuildResult},
        capability::{Operation, Provider},
        source_set::SourceSetContext,
        status::GenerationAfter,
    },
    support::{
        error::AppError,
        path::{filesystem_object_identity, snapshot_path_identity},
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn refuse() -> AppError {
    AppError::Refused(Box::new(UseCaseError::new(
        UseCaseErrorKind::NonFastForward,
        "cannot confirm this update for launch; compare the target again",
    )))
}

fn now() -> Result<u64, AppError> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| refuse())?
        .as_secs())
}

fn path(work: &Path, id: &str) -> Result<PathBuf, AppError> {
    let key = id.strip_prefix("r_").ok_or_else(refuse)?;
    if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(refuse());
    }
    Ok(work.join(format!("launch-{key}.json")))
}

#[derive(Deserialize, Serialize)]
struct Ticket {
    issued: u64,
    binding: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    application: Option<String>,
}

impl Ticket {
    fn valid(&self, time: u64) -> bool {
        time.checked_sub(self.issued).is_some_and(|age| age < 300)
    }
}

pub(crate) struct Target {
    set: SourceSetContext,
    record: GenerationRecord,
    identity: String,
}

pub(crate) fn agent_scope(config: &AppConfig) -> bool {
    if !config.v8_connection().has_single_file_launch_target()
        || config.format != SourceFormat::Designer
        || config.infobase_name.is_none()
        || infobase_owner::file_infobase_dir(config).is_none()
        || config.infobase.standalone.is_some()
        || !config.tools.designer_agent.live_enabled()
        || !matches!(
            config.tools.designer_agent.mode(),
            Ok(crate::config::model::DesignerAgentMode::Managed { .. })
        )
        || config.selected_provider(Operation::Build) != Provider::Agent
    {
        return false;
    }
    let inventory = SourceSetInventory::new(config);
    matches!(inventory.designer_contexts(), [set] if exchange_guard::extension_of(config, set).is_none())
}

impl Target {
    pub(crate) fn check(config: &AppConfig, requested: Option<&str>) -> Result<Self, AppError> {
        Self::check_bound(config, requested, None)
    }

    pub(crate) fn check_bound(
        config: &AppConfig,
        requested: Option<&str>,
        scope: Option<&scope::PushScope>,
    ) -> Result<Self, AppError> {
        use crate::domain::build::ScopeReason;
        let db = infobase_owner::file_infobase_dir(config).ok_or_else(refuse)?;
        if let Some(scope) = scope {
            scope.check_database()?;
            scope.reason(ScopeReason::Owner)
        }
        let owners = infobase_owner::holders(config)
            .and_then(|h| h.owners)
            .ok_or_else(refuse)?;
        if super::tool_extension::client_mcp_extension(config).is_some()
            || !matches!(owners.as_slice(), [holder] if holder.this_copy)
            || !config.v8_connection().has_single_file_launch_target()
            || config.format != SourceFormat::Designer
            || (!agent_scope(config)
                && config.selected_provider(Operation::Build) != Provider::Ibcmd)
            || config.infobase_name.is_none()
        {
            return Err(refuse());
        }
        let inventory = SourceSetInventory::new(config);
        let [set] = inventory.designer_contexts() else {
            return Err(refuse());
        };
        if requested.is_some_and(|name| name != set.name())
            || exchange_guard::extension_of(config, set).is_some()
            || exchange_guard::copied_from(config).is_some()
            || exchange_guard::new_owner_since(config).is_some()
        {
            return Err(refuse());
        }
        if let Some(scope) = scope {
            scope.reason(ScopeReason::Generation)
        }
        let record = exchange_guard::recorded_generation(set).ok_or_else(refuse)?;
        if record.tool != config.selected_provider(Operation::Build)
            || record.merge_pending()
            || record.after == GenerationAfter::FailedBuild
            || record.token.is_empty()
            || set.storage_identity().is_none()
        {
            return Err(refuse());
        }
        let object = |p: &Path| {
            filesystem_object_identity(p)
                .ok()
                .filter(|i| i.reliable())
                .ok_or_else(refuse)
        };
        let identity = digest(&(
            snapshot_path_identity(&config.base_path),
            object(&config.base_path)?,
            object(set.path())?,
            set.name(),
            set.storage_identity(),
            &config.infobase_name,
            object(&db.join("1Cv8.1CD"))?,
            owners[0].since,
        ))?;
        Ok(Self {
            set: set.clone(),
            record,
            identity,
        })
    }

    fn binding(
        &self,
        id: &str,
        issued: u64,
        application: Option<&str>,
    ) -> Result<String, AppError> {
        digest(&(id, issued, application, &self.identity, &self.record))
    }

    fn confirm(
        &self,
        ctx: &ExecutionContext,
        config: &AppConfig,
    ) -> Result<Option<Box<super::agent_session::AppliedSession>>, AppError> {
        if let Some(error) =
            pending_interruption_error(ctx, "before confirming the applied configuration")
        {
            return Err(error);
        }
        if !self.record.applied {
            return Err(refuse());
        }
        if self.record.tool == Provider::Agent {
            return super::agent_session::applied_session(ctx, config, &self.record.token)?
                .map(Some)
                .ok_or_else(refuse);
        }
        let confirmed = confirm_current_sources(ctx, config, &self.set, &self.record)?;
        if let Some(error) =
            pending_interruption_error(ctx, "after confirming the applied configuration")
        {
            return Err(error);
        }
        if !confirmed {
            return Err(refuse());
        }
        Ok(None)
    }

    pub(crate) fn issue(
        &self,
        ctx: &ExecutionContext,
        config: &AppConfig,
        result: &BuildResult,
        reserved: Option<Box<super::agent_session::AppliedSession>>,
    ) -> Result<String, AppError> {
        if ctx.push_scope.as_ref().is_some_and(|s| s.warned()) {
            return Err(refuse());
        }
        let [step] = result.steps.as_slice() else {
            return Err(refuse());
        };
        if !result.ok
            || !step.ok
            || step.source_set != self.set.name()
            || (!step.applied && step.mode != BuildMode::Skipped)
        {
            return Err(refuse());
        }
        let updated = Self::check(config, Some(self.set.name()))?;
        if let Some(error) = pending_interruption_error(ctx, "before preparing the launch receipt")
        {
            return Err(error);
        }
        if updated.identity != self.identity
            || !confirms_step(&self.record, &updated.record, step.applied)
        {
            return Err(refuse());
        }
        let id = format!("r_{}", uuid::Uuid::new_v4().simple());
        let session = if !step.applied {
            // A skipped push has no post-apply read of its own.
            updated.confirm(ctx, config)?
        } else if updated.record.tool == Provider::Agent {
            let mut held = reserved.ok_or_else(refuse)?;
            if !held.confirm(&updated.record.token)? {
                return Err(refuse());
            }
            Some(held)
        } else {
            None
        };
        if let Some(scope) = &ctx.push_scope {
            scope.check_database()?;
        }
        let application = session.as_ref().map(|s| s.id.clone());
        let issued = now()?;
        let ticket = Ticket {
            binding: updated.binding(&id, issued, application.as_deref())?,
            application,
            issued,
        };
        let bytes = serde_json::to_vec(&ticket).map_err(|_| refuse())?;
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path(&config.work_path, &id)?)
            .map_err(|_| refuse())?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| refuse())?;
        Ok(id)
    }
}

// An ordinary push may succeed with a warning after a failed ledger update.
// The prior successful record is not evidence of this application.
fn confirms_step(before: &GenerationRecord, after: &GenerationRecord, applied: bool) -> bool {
    after.applied
        && if applied {
            after.after == GenerationAfter::Build && before != after
        } else {
            before == after
        }
}

fn digest(value: &impl Serialize) -> Result<String, AppError> {
    let bytes = serde_json::to_vec(value).map_err(|_| refuse())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

pub(crate) fn consume(
    ctx: &ExecutionContext,
    config: &AppConfig,
    id: &str,
) -> Result<Option<Box<super::agent_session::AppliedSession>>, AppError> {
    let file = path(&config.work_path, id)?;
    let bytes = fs::read(&file).map_err(|_| refuse())?;
    // Only a successful unlink can admit this attempt, including in competing processes.
    fs::remove_file(file).map_err(|_| refuse())?;
    let ticket: Ticket = serde_json::from_slice(&bytes).map_err(|_| refuse())?;
    if !ticket.valid(now()?) {
        return Err(refuse());
    }
    let target = Target::check(config, None)?;
    if ticket.binding != target.binding(id, ticket.issued, ticket.application.as_deref())?
        || ticket.application.is_some() != (target.record.tool == Provider::Agent)
    {
        return Err(refuse());
    }
    let session = target
        .confirm(&ctx.before_launch(), config)
        .map_err(super::interruption::launch_check_error)?;
    if ticket.application.as_ref() != session.as_ref().map(|s| &s.id) {
        return Err(refuse());
    }
    if !ticket.valid(now()?) {
        return Err(refuse());
    }
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_build_record_cannot_confirm_another_application() {
        let mut before = GenerationRecord {
            token: "a".repeat(40),
            tool: Provider::Ibcmd,
            after: GenerationAfter::Build,
            merge_baseline: None,
            applied: true,
            recorded_at: "previous".to_owned(),
            identity: "main".to_owned(),
        };
        assert!(!confirms_step(&before, &before, true));
        assert!(confirms_step(&before, &before, false));
        let mut after = before.clone();
        after.recorded_at = "current".to_owned();
        assert!(confirms_step(&before, &after, true));
        assert!(!confirms_step(&before, &after, false));
        before.applied = false;
        assert!(confirms_step(&before, &after, true));
        assert!(!confirms_step(&after, &before, true));
    }

    #[test]
    fn expires_at_five_minutes_and_never_accepts_a_path() {
        let ticket = Ticket {
            issued: 10,
            binding: String::new(),
            application: None,
        };
        assert!(!ticket.valid(9));
        assert!(ticket.valid(309));
        assert!(!ticket.valid(310));
        assert!(path(Path::new("."), "r_../another").is_err());
    }
}
