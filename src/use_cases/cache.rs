//! Explicit maintenance of the current user's 1C profile, independent of workPath.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::context::ExecutionContext;
use super::interruption::{SafePoint, SafePointCancel};
use super::result::{UseCaseError, UseCaseErrorKind, UseCaseFailure, UseCaseResult};
use crate::support::path::{is_indirect_entry, open_file_identity, FilesystemObjectIdentity};

#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct Directory {
    pub path: PathBuf,
    pub bytes: u64,
    pub removed: bool,
}

#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct Problem {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Default, serde::Serialize, schemars::JsonSchema)]
pub struct Report {
    pub dry_run: bool,
    pub directories: Vec<Directory>,
    pub errors: Vec<Problem>,
    pub duration_ms: u64,
}

impl Report {
    fn failed(&mut self, path: &Path, error: impl ToString) {
        self.errors.push(Problem {
            path: path.to_owned(),
            reason: error.to_string(),
        });
    }

    fn entries(&mut self, path: &Path) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        match fs::read_dir(path) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => paths.push(entry.path()),
                        Err(e) => self.failed(path, e),
                    }
                }
            }
            Err(e) => self.failed(path, e),
        }
        paths.sort_unstable();
        paths
    }

    fn direct(&mut self, path: &Path) -> Option<fs::Metadata> {
        match fs::symlink_metadata(path) {
            Ok(meta) if is_indirect_entry(&meta) => {
                self.failed(path, "link or reparse point skipped")
            }
            Ok(meta) => return Some(meta),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => self.failed(path, e),
        }
        None
    }

    fn directory(&mut self, path: &Path) -> Option<fs::File> {
        match crate::support::path::open_direct_entry(path, true, "1C cache") {
            Ok(file) => Some(file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                self.failed(path, e);
                None
            }
        }
    }

    // Keep each parent open while processing its children. Never recursively
    // remove a tree: it may contain settings, links or files still in use.
    fn clean_directory(&mut self, context: &ExecutionContext, root: &Path) {
        enum Step {
            Visit(PathBuf),
            Finish(PathBuf, fs::File, usize),
        }
        let mut stack = vec![Step::Visit(root.to_owned())];
        let mut bytes = 0;
        let mut removed = false;
        let mut preserved = 0;
        while let Some(step) = stack.pop() {
            if SafePointCancel::noticed(context, SafePoint::Command).is_some() {
                break;
            }
            let path = match step {
                Step::Finish(path, guard, before) => {
                    drop(guard);
                    // Do not try to remove a directory with a known retained child.
                    // Any other failure, including a newly created child, is reported.
                    if !self.dry_run && before == preserved + self.errors.len() {
                        match fs::remove_dir(&path) {
                            Ok(()) => removed = path == root,
                            Err(e) => self.failed(&path, e),
                        }
                    }
                    continue;
                }
                Step::Visit(path) => path,
            };
            let Some(meta) = self.direct(&path) else {
                continue;
            };
            if meta.is_dir() {
                if let Some(guard) = self.directory(&path) {
                    let before = preserved + self.errors.len();
                    let children = self.entries(&path);
                    stack.push(Step::Finish(path, guard, before));
                    stack.extend(children.into_iter().rev().map(Step::Visit));
                }
            } else if path == root || !meta.is_file() {
                self.failed(&path, "expected a cache directory or regular file");
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pfl"))
            {
                preserved += 1;
            } else if self.dry_run {
                bytes += meta.len();
            } else {
                match fs::remove_file(&path) {
                    Ok(()) => bytes += meta.len(),
                    Err(e) => self.failed(&path, e),
                }
            }
        }
        self.directories.push(Directory {
            path: root.to_owned(),
            bytes,
            removed,
        });
    }

    fn scan_profile(
        &mut self,
        context: &ExecutionContext,
        profile: &Path,
        previous: &mut Option<FilesystemObjectIdentity>,
    ) {
        let root = profile.join("1C").join("1cv8");
        if root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        {
            self.failed(profile, "profile path contains ..");
            return;
        }
        let mut guards = Vec::new();
        for path in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let Some(guard) = self.directory(path) else {
                return;
            };
            if path == root {
                match open_file_identity(&guard) {
                    Ok(id) if previous.as_ref() == Some(&id) => return,
                    Ok(id) => *previous = Some(id),
                    Err(e) => {
                        self.failed(path, e);
                        return;
                    }
                }
            }
            guards.push(guard);
        }
        for base in self.entries(&root) {
            if SafePointCancel::noticed(context, SafePoint::Command).is_some() {
                break;
            }
            if !is_uuid(&base) {
                continue;
            }
            let Some(_base) = self.directory(&base) else {
                continue;
            };
            for entry in self.entries(&base) {
                if is_cache(&entry) {
                    self.clean_directory(context, &entry);
                } else if is_uuid(&entry) {
                    let Some(_user) = self.directory(&entry) else {
                        continue;
                    };
                    for nested in self.entries(&entry) {
                        if is_cache(&nested) {
                            self.clean_directory(context, &nested);
                        }
                    }
                }
            }
        }
    }
}

fn is_uuid(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.len() == 36 && uuid::Uuid::try_parse(name).is_ok())
}

fn is_cache(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    [
        "Config",
        "ConfigSave",
        "SICache",
        "cgf-cache",
        "gen-cache",
        "vrs-cache",
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
}

pub(crate) fn execute(context: &ExecutionContext, apply: bool) -> UseCaseResult<Report> {
    let started = Instant::now();
    let mut report = Report {
        dry_run: !apply,
        ..Report::default()
    };
    if !cfg!(windows) {
        return Err(UseCaseFailure::with_payload(
            UseCaseError::new(
                UseCaseErrorKind::Validation,
                "cache clean requires a Windows profile",
            ),
            report,
        ));
    }
    let [local, roaming] = crate::support::machine::account::windows_profile_roots();
    let mut previous = None;
    for (key, profile) in [("Local", local), ("Roaming", roaming)] {
        if let Some(root) = profile {
            report.scan_profile(context, &root, &mut previous);
        } else {
            report.failed(Path::new(key), "missing absolute profile path");
        }
    }
    report.duration_ms = started.elapsed().as_millis() as u64;
    if let Some(cancel) = SafePointCancel::noticed(context, SafePoint::Command) {
        Err(UseCaseFailure::with_payload(cancel.into_error(), report))
    } else if !report.errors.is_empty() {
        Err(UseCaseFailure::with_payload(
            UseCaseError::new(
                UseCaseErrorKind::Runtime,
                "cache clean finished with errors",
            ),
            report,
        ))
    } else {
        Ok(report)
    }
}
