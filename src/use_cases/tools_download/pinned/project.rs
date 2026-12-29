use std::fs;
use std::io::{ErrorKind, Write};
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
        verify_release: true,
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
    let (input, source, asset) = if let Some(path) = &dep.path {
        let path = config_path.parent().unwrap_or(Path::new(".")).join(path);
        (
            PinnedToolArtifact {
                path,
                sha256: dep
                    .sha256
                    .as_ref()
                    .expect("validated local pin")
                    .to_ascii_lowercase(),
            },
            ToolSource::LocalPin,
            None,
        )
    } else {
        let result = super::execute(context, req)?;
        (
            result.artifact,
            if result.reused {
                ToolSource::Cache
            } else {
                ToolSource::Release
            },
            Some(result.asset),
        )
    };
    let bytes = read_cache_file(&input.path, MAX_ARTIFACT_BYTES)?;
    verify_pin(&dep.name, &input.sha256, &bytes)?;
    directory.check()?;
    let target = directory.path.join(&dep.name);
    let io = |error: std::io::Error| {
        AppError::Runtime(format!("cannot restore '{}': {error}", target.display()))
    };
    match fs::symlink_metadata(&target) {
        Ok(_) => {
            if read_cache_file(&target, MAX_ARTIFACT_BYTES)? != bytes {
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
            sha256: input.sha256,
        },
    })
}
