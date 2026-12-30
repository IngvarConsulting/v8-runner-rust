use super::{workspace::digest, Action, Input};
use super::{Duration, ExecutionContext, InterruptionSafetyClass};
use crate::platform::quality_check::{execute, Exit};
use crate::use_cases::context::CommandName;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tool {
    path: Option<PathBuf>,
    receipt: Option<PathBuf>,
    version: String,
    version_args: Option<Vec<String>>,
}

pub(super) struct Ready {
    pub path: PathBuf,
    hash: [u8; 32],
}
impl Ready {
    pub fn unchanged(&self, context: &ExecutionContext) -> bool {
        digest(&self.path, None, context).is_ok_and(|h| h == self.hash)
    }
}

pub(super) fn dependencies(action: &Action) -> BTreeSet<&str> {
    let mut names: BTreeSet<_> = action.requires.iter().map(String::as_str).collect();
    if action.tool != "runner" {
        names.insert(&action.tool);
    }
    names
}

#[derive(Deserialize)]
struct Receipt {
    ok: bool,
    command: String,
    data: Download,
}
#[derive(Deserialize)]
struct Download {
    tag: String,
    artifact: Artifact,
}
#[derive(Deserialize)]
struct Artifact {
    path: PathBuf,
    sha256: String,
}

impl Tool {
    fn resolve(&self, root: &Path) -> Result<(PathBuf, Option<String>), String> {
        match (&self.path, &self.receipt) {
            (Some(path), None) => Ok((root.join(path), None)),
            (None, Some(file)) => {
                let receipt: Receipt = fs::read(root.join(file))
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .ok_or("invalid tools download receipt")?;
                if !receipt.ok || receipt.command != CommandName::ToolsDownload.as_str() {
                    return Err("invalid download result".into());
                }
                if receipt.data.tag != self.version {
                    return Err(format!("found {}", receipt.data.tag));
                }
                let a = receipt.data.artifact;
                Ok((root.join(a.path), Some(a.sha256)))
            }
            _ => Err("choose path or receipt".into()),
        }
    }

    fn probe(
        &self,
        root: &Path,
        executable: bool,
        context: &ExecutionContext,
    ) -> Result<Ready, String> {
        if self.version.trim().is_empty() {
            return Err("missing version".into());
        }
        let (path, expected) = self.resolve(root)?;
        self.validate(
            path,
            expected,
            root,
            executable || self.path.is_some() || self.version_args.is_some(),
            context,
        )
    }
    fn validate(
        &self,
        path: PathBuf,
        expected: Option<String>,
        root: &Path,
        probe: bool,
        context: &ExecutionContext,
    ) -> Result<Ready, String> {
        let hash = digest(&path, None, context).map_err(|_| "file unavailable")?;
        if let Some(expected) = expected {
            let actual: String = hash.iter().map(|b| format!("{b:02x}")).collect();
            if !expected.eq_ignore_ascii_case(&actual) {
                return Err("artifact checksum mismatch".into());
            }
        }
        if probe {
            let args = self
                .version_args
                .clone()
                .unwrap_or_else(|| vec!["--version".into()]);
            match execute(
                &path,
                args,
                root,
                &context.process_policy(
                    InterruptionSafetyClass::GracefulThenKill,
                    Some(Duration::from_secs(10)),
                ),
                &[0],
                &[],
            ) {
                Exit::Success(output) => {
                    let found = output.trim();
                    if found.lines().count() != 1
                        || (found != self.version
                            && found.split_whitespace().last() != Some(self.version.as_str()))
                    {
                        return Err(format!(
                            "found {}",
                            found.chars().take(128).collect::<String>()
                        ));
                    }
                }
                Exit::Failure(message) => return Err(message),
                _ => return Err("probe interrupted".into()),
            }
        }
        Ok(Ready { path, hash })
    }
}

pub(super) fn id(name: &str) -> String {
    if super::model::identifier(name) && !name.starts_with("encoded-") {
        return format!("tool.{name}");
    }
    use std::fmt::Write;
    let mut key = String::from("tool.encoded-");
    for byte in name.bytes() {
        write!(&mut key, "{byte:02x}").expect("string write");
    }
    key
}

pub(super) fn check(
    input: &Input,
    name: &str,
    root: &Path,
    config_path: Option<&Path>,
    context: &ExecutionContext,
) -> Result<Ready, String> {
    let Some(tool) = input.tools.get(name) else {
        return project(input, name, root, config_path, context);
    };
    if tool.path.is_none() && tool.receipt.is_none() {
        return project(input, name, root, config_path, context);
    }
    let source = tool
        .path
        .as_ref()
        .or(tool.receipt.as_ref())
        .and_then(|p| p.file_name())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let executable = input.actions.values().any(|a| a.tool == name);
    tool.probe(root,executable,context).map_err(|why|{
        let version=&tool.version;
        format!("{name}: expected {version} ({source}), {why}. Check the local path or refresh tools download.")
    })
}

// Read one installed dependency. Only the explicit tools command may install or repair it.
fn project(
    input: &Input,
    name: &str,
    root: &Path,
    config_path: Option<&Path>,
    context: &ExecutionContext,
) -> Result<Ready, String> {
    use crate::config::{loader::load_config_for_vanessa_download, model::InfobaseSelector};
    use crate::use_cases::tools_download::check_project_tool;
    let path = root.join(config_path.unwrap_or_else(|| Path::new("v8project.yaml")));
    let loaded =
        load_config_for_vanessa_download(path.to_str(), None, &InfobaseSelector::from_flag(None))
            .map_err(|_| format!("{name}: check tools.dependencies in the project configuration"))?;
    let config = loaded.config;
    let dep = config
        .tools
        .dependencies
        .iter()
        .find(|dep| dep.name == name)
        .ok_or_else(|| format!("{name}: not configured in tools.dependencies"))?;
    let version = &dep.tag;
    let installed=check_project_tool(context,&config,&path,name).map_err(|_|format!("{name}: expected {version} from tools.dependencies; check the pin and run tools download project"))?;
    let default = Tool {
        version: installed.tag.clone(),
        path: None,
        receipt: None,
        version_args: None,
    };
    let tool = input.tools.get(name).unwrap_or(&default);
    let source = format!("{:?}", installed.source);
    if tool.version != installed.tag {
        return Err(format!(
            "{name}: expected {}, found {} ({source}); check tools.dependencies",
            tool.version, installed.tag
        ));
    }
    let probe = input.actions.values().any(|a| a.tool == name) || tool.version_args.is_some();
    tool.validate(
        installed.artifact.path,
        Some(installed.artifact.sha256),
        root,
        probe,
        context,
    )
    .map_err(|why| {
        format!("{name}: expected {version} ({source}), {why}. Check tools.dependencies")
    })
}
