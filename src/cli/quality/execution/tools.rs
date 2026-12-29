use super::{workspace::digest, Action, Input};
use super::{Duration, ExecutionContext, InterruptionSafetyClass};
use crate::platform::quality_check::{execute, Exit};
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
                if !receipt.ok || receipt.command != "tools download" {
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
        let hash = digest(&path, None, context).map_err(|_| "file unavailable")?;
        if let Some(expected) = expected {
            let actual: String = hash.iter().map(|b| format!("{b:02x}")).collect();
            if !expected.eq_ignore_ascii_case(&actual) {
                return Err("artifact checksum mismatch".into());
            }
        }
        if executable || self.path.is_some() || self.version_args.is_some() {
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

pub(super) fn check(
    input: &Input,
    name: &str,
    root: &Path,
    context: &ExecutionContext,
) -> Result<Ready, String> {
    let tool = input
        .tools
        .get(name)
        .ok_or_else(|| format!("{name}: missing definition, configure tools.{name}"))?;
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
