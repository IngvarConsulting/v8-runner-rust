use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use super::{check_cancellation, stream_file, PinnedToolRequest};
use crate::config::model::{AppConfig, ToolDependency};
use crate::domain::tools_download::{
    InstalledTool, PinnedToolArtifact, ProjectToolsResult, ToolSource,
};
use crate::support::error::AppError;
use crate::support::path::normalize_windows_verbatim_path;
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::interruption::SafePoint;

use super::super::DownloadPath;
use crate::support::path::{
    filesystem_object_identity, open_file_identity, FilesystemObjectIdentity,
};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

fn validate(dep: &ToolDependency, req: &PinnedToolRequest<'_>) -> Result<(), AppError> {
    let name = &dep.name;
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || name.eq_ignore_ascii_case("pinned-v1")
        || name
            .to_ascii_lowercase()
            .ends_with(super::super::DOWNLOAD_MARKER_FILE)
    {
        return Err(AppError::Validation(format!(
            "invalid or duplicate tool file name '{name}'"
        )));
    }
    if dep.path.is_some() && dep.sha256.is_none() {
        return Err(AppError::Validation(format!(
            "local tool '{name}' requires sha256"
        )));
    }

    super::validate(req)
}

fn cache_root(config: &AppConfig) -> Result<&Path, AppError> {
    let root = config
        .tools
        .cache_root
        .as_deref()
        .unwrap_or(&config.work_path);
    if !root.is_absolute() {
        return Err(AppError::Validation(
            "tools.cache_root must be absolute".into(),
        ));
    }
    Ok(root)
}

pub(crate) fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    config_path: &Path,
    offline: bool,
    update: bool,
) -> Result<ProjectToolsResult, AppError> {
    let dependencies = &config.tools.dependencies;
    if dependencies.is_empty() {
        return Err(AppError::Validation("tools.dependencies is empty".into()));
    }
    let root = cache_root(config)?;
    let mut names = std::collections::HashSet::new();
    for dep in dependencies {
        validate(dep, &request(dep, root, offline))?;
        if !names.insert(dep.name.to_lowercase()) {
            return Err(AppError::Validation(format!(
                "invalid or duplicate tool file name '{}'",
                dep.name
            )));
        }
    }
    let directory = config.work_path.join("tools");
    fs::create_dir_all(&config.work_path).map_err(io)?;
    super::checked_directory(&directory, true)?;
    let expected = DownloadPath::observe(&directory)?;
    let mut tools = Vec::new();
    // Only independent releases can be prepared ahead. A local input may
    // itself be the previous result; repeated pins must preserve source order.
    const WIDTH: usize = 4;
    let mut pending = dependencies.as_slice();
    while !pending.is_empty() {
        check_cancellation(context, SafePoint::Command)?;
        let mut count = 1;
        if !offline && pending[0].path.is_none() {
            while count < WIDTH && count < pending.len() {
                let next = &pending[count];
                if next.path.is_some()
                    || pending[..count].iter().any(|d| {
                        super::PinnedTool::from(d.tool).as_str()
                            == super::PinnedTool::from(next.tool).as_str()
                            && d.tag == next.tag
                    })
                {
                    break;
                }
                count += 1;
            }
        }
        let (batch, rest) = pending.split_at(count);
        pending = rest;
        let failure = |dep: &ToolDependency, e: AppError| {
            e.with_context(format!(
                "{} {}",
                super::PinnedTool::from(dep.tool).as_str(),
                dep.tag
            ))
        };
        if count == 1 {
            let dep = &batch[0];
            tools.push(
                install(
                    context,
                    dep,
                    &request(dep, root, offline),
                    config_path,
                    &expected,
                    Some(update),
                )
                .map_err(|e| failure(dep, e))?,
            );
            continue;
        }
        let token = context.cancellation().child_token();
        let worker = context.clone().with_cancellation(token.clone());
        let worker = &worker;
        let dir = &expected;
        std::thread::scope(|scope| -> Result<(), AppError> {
            let mut jobs = Vec::new();
            for dep in batch {
                let job = std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        prepare(
                            worker,
                            dep,
                            &request(dep, root, false),
                            config_path,
                            dir,
                            Some(update),
                        )
                    })
                    .map_err(|e| {
                        token.cancel();
                        io(e)
                    })?;
                jobs.push((dep, job));
            }
            for (dep, job) in jobs {
                let result = job
                    .join()
                    .map_err(|_| AppError::Runtime("tool preparation failed".into()))
                    .and_then(|r| r)
                    .and_then(|ready| publish(context, dep, dir, ready));
                match result {
                    Ok(tool) => tools.push(tool),
                    Err(e) => {
                        token.cancel();
                        return Err(failure(dep, e));
                    }
                }
            }
            Ok(())
        })?;
    }
    Ok(ProjectToolsResult { tools })
}

// Resolve one selected dependency without preparing the workspace or starting a tool.
#[allow(dead_code)]
pub(crate) fn check_project_tool(
    context: &ExecutionContext,
    config: &AppConfig,
    config_path: &Path,
    name: &str,
) -> Result<InstalledTool, AppError> {
    let mut matches = config
        .tools
        .dependencies
        .iter()
        .filter(|d| d.name.to_lowercase() == name.to_lowercase());
    let dep = matches
        .next()
        .filter(|d| d.name == name && matches.next().is_none())
        .ok_or_else(|| {
            AppError::Validation(format!("missing or ambiguous project tool '{name}'"))
        })?;
    let req = request(dep, cache_root(config)?, true);
    validate(dep, &req)?;
    let directory = config.work_path.join("tools");
    super::checked_directory(&directory, false)?;
    install(
        context,
        dep,
        &req,
        config_path,
        &DownloadPath::observe(&directory)?,
        None,
    )
}

fn request<'a>(dep: &'a ToolDependency, workdir: &'a Path, offline: bool) -> PinnedToolRequest<'a> {
    PinnedToolRequest {
        tool: dep.tool.into(),
        tag: &dep.tag,
        sha256: dep.sha256.as_deref(),
        project: true,
        offline,
        workdir,
    }
}

fn io(e: std::io::Error) -> AppError {
    AppError::Runtime(format!("cannot restore project tool: {e}"))
}

#[derive(Serialize, Deserialize)]
struct Owner {
    name: String,
    tool: String,
    tag: String,
    sha256: String,
    identity: FilesystemObjectIdentity,
}

fn install(
    context: &ExecutionContext,
    dep: &ToolDependency,
    req: &PinnedToolRequest<'_>,
    config_path: &Path,
    directory: &DownloadPath<'_>,
    update: Option<bool>,
) -> Result<InstalledTool, AppError> {
    let ready = prepare(context, dep, req, config_path, directory, update)?;
    publish(context, dep, directory, ready)
}

struct Prepared {
    expected: crate::support::path::PublicationTarget,
    stage: Option<Stage>,
    exists: bool,
    sha256: String,
    source: ToolSource,
    asset: Option<crate::domain::tools_download::PinnedToolAsset>,
}

fn prepare(
    context: &ExecutionContext,
    dep: &ToolDependency,
    req: &PinnedToolRequest<'_>,
    config_path: &Path,
    directory: &DownloadPath<'_>,
    update: Option<bool>,
) -> Result<Prepared, AppError> {
    check_cancellation(context, SafePoint::Command)?;
    directory.check()?;
    let path = directory.path.join(&dep.name);
    let target = DownloadPath::observe(&path)?;
    let exists = match fs::symlink_metadata(&path) {
        Ok(_) => true,
        Err(e) if e.kind() == ErrorKind::NotFound && update.is_some() => false,
        Err(e) => {
            return Err(AppError::Runtime(format!(
                "cannot inspect '{}': {e}",
                path.display()
            )))
        }
    };
    let mut stage = (!exists || update == Some(true))
        .then(|| Stage::new(directory.path))
        .transpose()?;
    let out = stage.as_mut().map(Stage::file);
    let resolved = if let Some(local) = &dep.path {
        let local = config_path.parent().unwrap_or(Path::new(".")).join(local);
        let digest = dep
            .sha256
            .as_ref()
            .expect("validated local pin")
            .to_ascii_lowercase();
        stream_file(context, &local, out, false)
            .and_then(|actual| super::verify_pin_digest(&dep.name, &digest, &actual))
            .map(|()| (digest, ToolSource::LocalPin, None))
    } else {
        super::resolve(context, req, out, update.is_none()).map(|r| {
            (
                r.artifact.sha256,
                if r.reused {
                    ToolSource::Cache
                } else {
                    ToolSource::Release
                },
                Some(r.asset),
            )
        })
    };
    let (sha256, source, asset) = resolved?;
    Ok(Prepared {
        expected: target.expected,
        stage,
        exists,
        sha256,
        source,
        asset,
    })
}

fn publish(
    context: &ExecutionContext,
    dep: &ToolDependency,
    directory: &DownloadPath<'_>,
    ready: Prepared,
) -> Result<InstalledTool, AppError> {
    check_cancellation(context, SafePoint::Command)?;
    let Prepared {
        expected,
        stage,
        exists,
        sha256,
        source,
        asset,
    } = ready;
    let path = directory.path.join(&dep.name);
    let target = DownloadPath {
        path: &path,
        expected,
    };
    let kind = super::PinnedTool::from(dep.tool);
    directory.check()?;
    target.check()?;
    let current = exists
        .then(|| stream_file(context, &path, None, false))
        .transpose()?;
    target.check()?;
    if current.as_ref() != Some(&sha256) {
        let refuse = || AppError::Runtime(format!("refusing to replace '{}'", path.display()));
        let mut stage = stage.ok_or_else(refuse)?;
        let marker_path = directory.path.join(format!(
            ".{}.project{}",
            dep.name,
            super::super::DOWNLOAD_MARKER_FILE
        ));
        let marker = DownloadPath::observe(&marker_path)?;
        let marker_metadata = fs::symlink_metadata(&marker_path);
        let old_missing = marker_metadata.is_err();
        let old: Vec<Owner> = match marker_metadata {
            Ok(_) => serde_json::from_slice(&super::read_cache_file(
                &marker_path,
                super::MAX_RECEIPT_BYTES,
            )?)
            .map_err(|_| refuse())?,
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(io(e)),
        };
        if (!old_missing && old.is_empty())
            || old
                .iter()
                .any(|o| o.name != dep.name || o.tool != kind.as_str())
            || old.len() > 2
        {
            return Err(refuse());
        }
        let tool = kind.as_str();
        let mut owners = vec![Owner {
            name: dep.name.clone(),
            tool: tool.into(),
            tag: dep.tag.clone(),
            sha256: sha256.clone(),
            identity: open_file_identity(stage.file()).map_err(io)?,
        }];
        if let Some(digest) = &current {
            let identity = filesystem_object_identity(&path).map_err(io)?;
            let previous = old
                .into_iter()
                .find(|o| o.tool == tool && o.identity == identity && o.sha256 == *digest)
                .ok_or_else(refuse)?;
            owners.push(previous);
        }
        #[cfg(unix)]
        if matches!(kind, super::PinnedTool::BslAnalyzer) {
            use std::os::unix::fs::PermissionsExt;
            stage
                .file()
                .set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(io)?;
        }
        // The marker describes both sides of the rename. A crash leaves exactly
        // one matching file identity, even if the old and new tags are equal.
        let mut metadata = Stage::new(directory.path)?;
        serde_json::to_writer(metadata.file(), &owners)
            .map_err(|e| AppError::Runtime(e.to_string()))?;
        stage.check()?;
        if stream_file(context, stage.path(), None, false)? != sha256 {
            return Err(AppError::Runtime("staged tool checksum mismatch".into()));
        }
        directory.check()?;
        marker.check()?;
        check_cancellation(context, SafePoint::Before("tool ownership publication"))?;
        metadata.publish(&marker_path, !old_missing)?;
        if let Some(digest) = &current {
            if stream_file(context, &path, None, false)? != *digest {
                return Err(refuse());
            }
        }
        directory.check()?;
        target.check()?;
        check_cancellation(context, SafePoint::Before("tool restoration"))?;
        stage.publish(&path, exists)?;
    }
    Ok(InstalledTool {
        tool: dep.tool,
        tag: dep.tag.clone(),
        source,
        asset,
        artifact: PinnedToolArtifact {
            path: normalize_windows_verbatim_path(&path),
            sha256,
        },
    })
}

// Never unlink a file substituted for the private stage, even on cancellation.
struct Stage {
    temp: Option<NamedTempFile>,
    expected: crate::support::path::PublicationTarget,
}
impl Stage {
    fn new(dir: &Path) -> Result<Self, AppError> {
        let mut temp = NamedTempFile::new_in(dir).map_err(io)?;
        temp.disable_cleanup(true);
        let expected = crate::support::path::PublicationTarget::observe(temp.path()).map_err(io)?;
        let stage = Self {
            temp: Some(temp),
            expected,
        };
        stage.check()?;
        Ok(stage)
    }
    fn path(&self) -> &Path {
        self.temp.as_ref().unwrap().path()
    }
    fn file(&mut self) -> &mut fs::File {
        self.temp.as_mut().unwrap().as_file_mut()
    }
    fn check(&self) -> Result<(), AppError> {
        let temp = self.temp.as_ref().unwrap();
        if !self.expected.matches(temp.path()).map_err(io)?
            || filesystem_object_identity(temp.path()).map_err(io)?
                != open_file_identity(temp.as_file()).map_err(io)?
        {
            return Err(AppError::Runtime(
                "tool stage changed before publication".into(),
            ));
        }
        Ok(())
    }
    fn publish(mut self, path: &Path, replace: bool) -> Result<(), AppError> {
        self.check()?;
        let temp = self.temp.take().unwrap();
        if let Err(e) = if replace {
            temp.persist(path)
        } else {
            temp.persist_noclobber(path)
        } {
            self.temp = Some(e.file);
            return Err(io(e.error));
        }
        Ok(())
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if self.temp.is_some() && self.check().is_ok() {
            if let Some(temp) = &mut self.temp {
                temp.disable_cleanup(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::use_cases::context::CommandName;
    #[test]
    fn probe_checks_only_selected_files_and_never_restores_them() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("configuration")).unwrap();
        let path = root.join("v8project.yaml");
        let hash = super::super::sha256(b"one");
        fs::write(root.join("local"), "one").unwrap();
        fs::write(&path,format!("workPath: '{}'\nformat: DESIGNER\nsource-set:\n  - {{name: configuration, type: CONFIGURATION, path: configuration}}\ntools:\n  dependencies:\n    - {{tool: yaxunit, tag: v1, name: suite.cfe, path: local, sha256: '{hash}'}}\n",root.join("work").display())).unwrap();
        let mut cfg = crate::config::loader::load_config_for_vanessa_download(
            path.to_str(),
            None,
            &Default::default(),
        )
        .unwrap()
        .config;
        let ctx = ExecutionContext::cli(CommandName::ToolsDownload);
        execute(&ctx, &cfg, &path, true, false).unwrap();
        let mut other = cfg.tools.dependencies[0].clone();
        other.name = "unused".into();
        other.path = None;
        cfg.tools.dependencies.push(other);
        let probe = || check_project_tool(&ctx, &cfg, &path, "suite.cfe");
        let target = probe().unwrap().artifact.path;
        fs::write(&target, "two").unwrap();
        assert!(probe().is_err());
        assert_eq!(fs::read(&target).unwrap(), b"two");
        fs::remove_file(&target).unwrap();
        assert!(probe().is_err());
        assert!(!target.exists());
        assert!(!cfg.work_path.join("tools/pinned-v1").exists());
    }

    #[test]
    fn cancellation_while_waiting_for_a_pin_releases_the_private_stage() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pin.lock");
        let ctx = ExecutionContext::cli(CommandName::ToolsDownload);
        let held = super::super::lock_pin(&ctx, &path).unwrap();
        let token = ctx.cancellation();
        let stage = Stage::new(temp.path()).unwrap();
        let staged = stage.path().to_owned();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(25));
                token.cancel();
            });
            assert!(super::super::lock_pin(&ctx, &path).is_err());
            drop(stage);
        });
        assert!(!staged.exists());
        drop(held);
        let fresh = ExecutionContext::cli(CommandName::ToolsDownload);
        assert!(super::super::lock_pin(&fresh, &path).is_ok());
    }

    #[test]
    fn substituted_stage_preserves_other_files() {
        let temp = tempfile::tempdir().unwrap();
        let stage = Stage::new(temp.path()).unwrap();
        let path = stage.path().to_owned();
        fs::rename(&path, temp.path().join("before")).unwrap();
        fs::write(&path, "foreign").unwrap();
        assert!(stage
            .publish(&temp.path().join("destination"), false)
            .is_err());
        assert_eq!(fs::read(path).unwrap(), b"foreign");
    }
}
