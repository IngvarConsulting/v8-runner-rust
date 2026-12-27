//! The planner and the platform must agree on both the names and the bytes.
//! A private directory stays alive through the call. The SFTP sink sends the
//! checked buffer directly and needs no second, local tree.
use super::*;
use crate::change_detection::scanner;
use crate::support::{fs::open_regular_file_without_following_leaf, path::is_safe_path_segment};
use crate::use_cases::{interruption::pending_interruption_error, source_changes};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
};
use tempfile::TempDir;

pub(crate) struct LoadInputs {
    directory: TempDir,
    partial: Option<Vec<PathBuf>>,
}

impl LoadInputs {
    pub(crate) fn root(&self) -> &Path {
        self.directory.path()
    }

    pub(crate) fn partial_paths(&self) -> Option<&[PathBuf]> {
        self.partial.as_deref()
    }

    pub(super) fn selected(
        execution: &ExecutionContext,
        config: &AppConfig,
        source: &SourceSetContext,
        paths: Option<&[PathBuf]>,
    ) -> Result<Self, AppError> {
        let files = files_for_load(execution, source, paths)?;
        let result = Self::prepare(execution, config, source, paths, &files)
            .inspect_err(|_| source_changes::invalidate_selection(execution, source))?;
        source_changes::check_selected_root(execution, source)?;
        Ok(result)
    }

    pub(crate) fn prepare(
        execution: &ExecutionContext,
        config: &AppConfig,
        source: &SourceSetContext,
        paths: Option<&[PathBuf]>,
        files: &BTreeMap<String, String>,
    ) -> Result<Self, AppError> {
        let stage = config.work_path.join("stage");
        fs::create_dir_all(&stage).map_err(staging_error)?;
        let directory = tempfile::Builder::new()
            .prefix("load-")
            .tempdir_in(&stage)
            .map_err(staging_error)?;
        let version = Version {
            execution,
            source,
            files,
        };
        version.deliver(paths, |name, xml| {
            let path = directory.path().join(name);
            let parent = path.parent().ok_or_else(|| missing(source))?;
            fs::create_dir_all(parent).map_err(staging_error)?;
            let mut output = File::create_new(path).map_err(staging_error)?;
            if let Some(bytes) = xml {
                output.write_all(bytes).map_err(staging_error)?;
                Ok(bytes.len() as u64)
            } else {
                version.copy(name, output)
            }
        })?;
        let partial = paths
            .map(|paths| {
                paths
                    .iter()
                    .map(|path| {
                        let relative = path
                            .strip_prefix(source.path())
                            .map_err(|_| missing(source))?;
                        Ok(directory.path().join(relative))
                    })
                    .collect::<Result<Vec<_>, AppError>>()
            })
            .transpose()?;
        Ok(Self { directory, partial })
    }
}

fn files_for_load(
    execution: &ExecutionContext,
    source: &SourceSetContext,
    paths: Option<&[PathBuf]>,
) -> Result<std::sync::Arc<BTreeMap<String, String>>, AppError> {
    source_changes::check_selected_root(execution, source)?;
    if let Some(paths) = paths {
        let selected =
            source_changes::partial_files(execution, source).ok_or_else(|| missing(source))?;
        // Loading the root requires the sources of all declared objects. A
        // watch only selected touched paths and their potential owners.
        if paths.iter().any(|p| {
            p.strip_prefix(source.path()).is_ok_and(|rel| {
                rel.as_os_str()
                    .eq_ignore_ascii_case(partial_load::CONFIGURATION_XML)
            })
        }) {
            let complete = source_changes::selected_files(execution, source)?
                .ok_or_else(|| missing(source))?;
            if !std::sync::Arc::ptr_eq(&selected, &complete)
                && !selected
                    .iter()
                    .all(|(name, hash)| complete.get(name) == Some(hash))
            {
                return Err(missing(source));
            }
            return Ok(complete);
        }
        Some(selected)
    } else {
        source_changes::selected_files(execution, source)?
    }
    .ok_or_else(|| missing(source))
}

/// SFTP sends the same buffer whose hash was checked. The returned list
/// determines the --partial argument, without another lookup in the checkout.
pub(super) fn send_selected(
    execution: &ExecutionContext,
    source: &SourceSetContext,
    paths: Option<&[PathBuf]>,
    mut send: impl FnMut(&str, &[u8]) -> Result<(), AppError>,
) -> Result<Option<Vec<PathBuf>>, AppError> {
    let files = files_for_load(execution, source, paths)?;
    let version = Version {
        execution,
        source,
        files: &files,
    };
    let paths = paths
        .map(|paths| {
            partial_load::with_module_descriptors(paths, source, &files)
                .ok_or_else(|| missing(source))
        })
        .transpose()
        .inspect_err(|_| source_changes::invalidate_selection(execution, source))?;
    version
        .deliver(paths.as_deref(), |name, xml| {
            if let Some(bytes) = xml {
                send(name, bytes)?;
                Ok(bytes.len() as u64)
            } else {
                let mut data = Vec::new();
                version.copy(name, &mut data)?;
                send(name, &data)?;
                Ok(data.len() as u64)
            }
        })
        .inspect_err(|_| source_changes::invalidate_selection(execution, source))?;
    source_changes::check_selected_root(execution, source)?;
    Ok(paths)
}

struct Version<'a> {
    execution: &'a ExecutionContext,
    source: &'a SourceSetContext,
    files: &'a BTreeMap<String, String>,
}

impl Version<'_> {
    fn deliver(
        &self,
        paths: Option<&[PathBuf]>,
        mut send: impl FnMut(&str, Option<&[u8]>) -> Result<u64, AppError>,
    ) -> Result<(), AppError> {
        let _timer = crate::support::timing::detail("sources.stage");
        let started = Instant::now();
        let mut count = 0u64;
        let mut bytes = 0u64;
        let mut validated_send = |name: &str, xml: Option<&[u8]>| {
            if !self.files.contains_key(name)
                || !name
                    .split('/')
                    .all(|part| is_safe_path_segment(part) && !part.ends_with(['.', ' ']))
            {
                return Err(missing(self.source));
            }
            bytes += send(name, xml)?;
            count += 1;
            Ok(())
        };
        if let Some(paths) = paths {
            self.deliver_partial(paths, validated_send)?;
        } else {
            for name in self.files.keys() {
                validated_send(name, None)?;
            }
        }
        debug!(
            files = count,
            bytes,
            partial = paths.is_some(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "verified load inputs"
        );
        Ok(())
    }

    fn deliver_partial(
        &self,
        paths: &[PathBuf],
        mut validated_send: impl FnMut(&str, Option<&[u8]>) -> Result<(), AppError>,
    ) -> Result<(), AppError> {
        let relative = |path: &Path| {
            path.strip_prefix(self.source.path())
                .ok()
                .and_then(Path::to_str)
                .map(|s| s.replace('\\', "/"))
                .ok_or_else(|| missing(self.source))
        };
        let mut selected = paths
            .iter()
            .map(|path| relative(path))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if let Some(configuration) = partial_load::selected_configuration(self.files) {
            let mut xml = Vec::new();
            self.copy(configuration, &mut xml)?;
            if selected.remove(configuration) {
                let text = std::str::from_utf8(&xml).map_err(|_| missing(self.source))?;
                let dependencies =
                    partial_load::root_dependencies(self.source.path(), text, self.files)
                        .map_err(staging_error)?;
                for path in dependencies {
                    selected.insert(relative(&path)?);
                }
            }
            validated_send(configuration, Some(&xml))?;
        }
        for name in selected {
            validated_send(&name, None)?;
        }
        Ok(())
    }

    fn copy(&self, name: &str, sink: impl Write) -> Result<u64, AppError> {
        let expected = self.files.get(name).ok_or_else(|| missing(self.source))?;
        let root = self.source.path();
        let path = root.join(name);
        let mut parent = root.to_owned();
        for part in name
            .rsplit_once('/')
            .into_iter()
            .flat_map(|(ancestors, _)| ancestors.split('/'))
        {
            parent.push(part);
            let metadata = fs::symlink_metadata(&parent).map_err(staging_error)?;
            if !metadata.is_dir() || crate::support::path::is_indirect_entry(&metadata) {
                return Err(missing(self.source));
            }
        }
        let file = open_regular_file_without_following_leaf(OpenOptions::new().read(true), &path)
            .map_err(staging_error)?;
        if path.canonicalize().map_err(staging_error)?
            != root.canonicalize().map_err(staging_error)?.join(name)
            || crate::support::path::open_file_identity(&file).map_err(staging_error)?
                != crate::support::path::filesystem_object_identity(&path).map_err(staging_error)?
        {
            return Err(missing(self.source));
        }
        let length = file.metadata().map_err(staging_error)?.len();
        let check = || pending_interruption_error(self.execution, "during source transfer");
        let result = scanner::hash_reader(Copying { file, sink }, length, &path, &mut || {
            check().is_some()
        });
        if let Some(error) = check() {
            return Err(error);
        }
        match result {
            Ok(Some(hash)) if &hash == expected => Ok(length),
            Err(scanner::ScanError::Read { source, .. }) => Err(staging_error(source)),
            _ => Err(missing(self.source)),
        }
    }
}

fn missing(source: &SourceSetContext) -> AppError {
    AppError::SourceLoadNotStarted(format!(
        "source-set '{}' no longer matches the selected version",
        source.name()
    ))
}

fn staging_error(error: io::Error) -> AppError {
    AppError::SourceLoadNotStarted(format!("cannot prepare the selected load inputs: {error}"))
}

struct Copying<W> {
    file: File,
    sink: W,
}

impl<W: Write> Read for Copying<W> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read(buffer)?;
        self.sink.write_all(&buffer[..count])?;
        Ok(count)
    }
}
