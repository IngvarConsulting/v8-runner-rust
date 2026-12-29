use super::{interruption_pending, ExecutionContext};
use crate::support::fs::{
    is_plain_filesystem_entry, lock_named_system_file, open_regular_file_without_following_leaf,
};
use crate::support::path::normalize_windows_verbatim_path;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub(super) struct Workspace {
    _lock: File,
    pub dir: PathBuf,
}

impl Workspace {
    pub fn claim(output: &Path, id: &str) -> io::Result<Self> {
        fs::create_dir_all(output)?;
        if !is_plain_filesystem_entry(&fs::symlink_metadata(output)?) {
            return Err(io::Error::other("workspace is a link"));
        }
        // Keep the inode between runs. Never truncate, unlink or reclaim a live lock.
        let lock = lock_named_system_file(&output.join(".quality.lock"))?;
        let dir = normalize_windows_verbatim_path(&output.canonicalize()?).join(id);
        fs::create_dir(&dir)?;
        Ok(Self { _lock: lock, dir })
    }
}

pub(super) fn digest(
    path: &Path,
    target: Option<&Path>,
    context: &ExecutionContext,
) -> io::Result<[u8; 32]> {
    let mut file = open_regular_file_without_following_leaf(OpenOptions::new().read(true), path)?;
    let mut dest = target.map(File::create_new).transpose()?;
    let mut hash = Sha256::new();
    let mut buf = [0; 32768];
    loop {
        if interruption_pending(context) {
            return Err(io::Error::other("cancelled"));
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        if let Some(out) = &mut dest {
            out.write_all(&buf[..n])?
        }
    }
    Ok(hash.finalize().into())
}

type Tree = BTreeMap<PathBuf, Option<[u8; 32]>>;

fn scan(root: &Path, copy: Option<&Path>, context: &ExecutionContext) -> io::Result<Tree> {
    let mut tree = Tree::new();
    for entry in walkdir::WalkDir::new(root).follow_root_links(false) {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(path)?;
        if !is_plain_filesystem_entry(&meta) || interruption_pending(context) {
            return Err(io::Error::other("link or cancellation"));
        }
        let name = path.strip_prefix(root).map_err(io::Error::other)?;
        let dest = copy.map(|d| d.join(name));
        let hash = if meta.is_dir() {
            if let Some(to) = dest {
                fs::create_dir(to)?
            }
            None
        } else if meta.is_file() && !name.as_os_str().is_empty() {
            Some(digest(path, dest.as_deref(), context)?)
        } else {
            return Err(io::Error::other("expected regular source tree"));
        };
        tree.insert(name.to_owned(), hash);
    }
    Ok(tree)
}

pub(super) struct Snapshot {
    path: PathBuf,
    manifest: Tree,
}
impl Snapshot {
    pub fn capture(source: &Path, dir: &Path, context: &ExecutionContext) -> io::Result<Self> {
        if dir.canonicalize()?.starts_with(source.canonicalize()?) {
            return Err(io::Error::other("workspace inside sources"));
        }
        let path = dir.join("snapshot");
        let manifest = scan(source, None, context)?;
        if scan(source, Some(&path), context)? != manifest
            || scan(source, None, context)? != manifest
        {
            return Err(io::Error::other("sources changed during copy"));
        }
        Ok(Self { path, manifest })
    }

    // Each consumer sees the same bytes, even if an earlier tool writes into its copy.
    pub fn materialize(&self, dir: &Path, context: &ExecutionContext) -> io::Result<()> {
        if scan(&self.path, Some(dir), context)? != self.manifest {
            return Err(io::Error::other("snapshot changed"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_views_do_not_share_writes() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let src = dir.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a"), "one").unwrap();
        let c = ExecutionContext::cli(super::super::CommandName::QualityRun);
        let s = Snapshot::capture(&src, dir, &c).unwrap();
        s.materialize(&dir.join("a"), &c).unwrap();
        fs::write(dir.join("a/a"), "new").unwrap();
        s.materialize(&dir.join("b"), &c).unwrap();
        assert_eq!(fs::read(dir.join("b/a")).unwrap(), b"one");
        fs::write(s.path.join("a"), "other").unwrap();
        assert!(s.materialize(&dir.join("c"), &c).is_err());
    }
}
