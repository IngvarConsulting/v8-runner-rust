use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use super::{
    cache_directory, check_cancellation, read_cache_file, verify_pin, PinnedToolRequest,
    MAX_ARTIFACT_BYTES,
};
use crate::config::model::{AppConfig, ToolDependency};
use crate::domain::tools_download::{
    InstalledTool, PinnedToolArtifact, ProjectToolsResult, ToolSource,
};
use crate::support::error::AppError;
use crate::support::path::normalize_windows_verbatim_path;
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::interruption::SafePoint;

pub(crate) fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    config_path: &Path,
    offline: bool,
) -> Result<ProjectToolsResult, AppError> {
    let dependencies = &config.tools.dependencies;
    if dependencies.is_empty() {
        return Err(AppError::Validation("tools.dependencies is empty".into()));
    }
    let mut names = std::collections::HashSet::new();
    for dep in dependencies {
        let name = &dep.name;
        if name.is_empty()
            || name.ends_with(['.', ' '])
            || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
            || name.chars().any(char::is_control)
            || name.eq_ignore_ascii_case("pinned-v1")
            || name
                .to_ascii_lowercase()
                .ends_with(super::super::DOWNLOAD_MARKER_FILE)
            || !names.insert(name.to_lowercase())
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
        super::validate(&request(dep, &config.work_path, offline))?;
    }
    let cache = cache_directory(&config.work_path)?;
    let directory = cache.parent().expect("cache is under tools");
    let expected = super::super::DownloadPath::observe(directory)?;
    let mut tools = Vec::new();
    for dep in dependencies {
        let req = request(dep, &config.work_path, offline);
        let result = install(context, dep, &req, config_path, &expected)
            .map_err(|e| e.with_context(format!("{} {}", req.tool.as_str(), dep.tag)))?;
        tools.push(result);
    }
    Ok(ProjectToolsResult { tools })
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

fn install(
    context: &ExecutionContext,
    dep: &ToolDependency,
    req: &PinnedToolRequest<'_>,
    config_path: &Path,
    directory: &super::super::DownloadPath<'_>,
) -> Result<InstalledTool, AppError> {
    check_cancellation(context, SafePoint::Command)?;
    let (bytes, sha256, source, asset) = if let Some(path) = &dep.path {
        let path = config_path.parent().unwrap_or(Path::new(".")).join(path);
        let digest = dep
            .sha256
            .as_ref()
            .expect("validated local pin")
            .to_ascii_lowercase();
        let bytes = read_cache_file(&path, MAX_ARTIFACT_BYTES)?;
        verify_pin(&dep.name, &digest, &bytes)?;
        (bytes, digest, ToolSource::LocalPin, None)
    } else {
        let (result, bytes) = super::resolve(context, req)?;
        let source = if result.reused {
            ToolSource::Cache
        } else {
            ToolSource::Release
        };
        (bytes, result.artifact.sha256, source, Some(result.asset))
    };
    directory.check()?;
    let target = directory.path.join(&dep.name);
    let io = |error: std::io::Error| {
        AppError::Runtime(format!("cannot restore '{}': {error}", target.display()))
    };
    match fs::symlink_metadata(&target) {
        Ok(_) => {
            if !same_contents(&target, &bytes)? {
                return Err(AppError::Runtime(format!(
                    "refusing to replace '{}'",
                    target.display()
                )));
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let mut stage = tempfile::NamedTempFile::new_in(directory.path).map_err(io)?;
            let stage_path = stage.path().to_owned();
            let expected_stage = super::super::DownloadPath::observe(&stage_path)?;
            stage.write_all(&bytes).map_err(io)?;
            #[cfg(unix)]
            if matches!(req.tool, super::PinnedTool::BslAnalyzer) {
                use std::os::unix::fs::PermissionsExt;
                stage
                    .as_file()
                    .set_permissions(fs::Permissions::from_mode(0o755))
                    .map_err(io)?;
            }
            check_cancellation(context, SafePoint::Before("tool restoration"))?;
            if let Err(error) = directory.check().and_then(|()| expected_stage.check()) {
                stage.disable_cleanup(true);
                return Err(error);
            }
            stage.persist_noclobber(&target).map_err(|e| io(e.error))?;
        }
        Err(e) => return Err(io(e)),
    }
    Ok(InstalledTool {
        tool: dep.tool,
        tag: dep.tag.clone(),
        source,
        asset,
        artifact: PinnedToolArtifact {
            path: normalize_windows_verbatim_path(&target),
            sha256,
        },
    })
}

// Compare the installed file without allocating a second artifact-sized buffer.
fn same_contents(path: &Path, bytes: &[u8]) -> Result<bool, AppError> {
    let io = |error| super::cache_io(path, &error);
    let mut file =
        super::open_regular_file_without_following_leaf(fs::OpenOptions::new().read(true), path)
            .map_err(io)?;
    let mut buffer = [0u8; 32 * 1024];
    let mut remaining = bytes;
    loop {
        let n = file.read(&mut buffer).map_err(io)?;
        if n == 0 {
            return Ok(remaining.is_empty());
        }
        let Some(rest) = remaining.strip_prefix(&buffer[..n]) else {
            return Ok(false);
        };
        remaining = rest;
    }
}
