//! Explicit operations on the main configuration. The object list never means "all".
pub(crate) enum Action<'a> {
    Bind {
        replace: bool,
        rebind: bool,
    },
    Unbind {
        force: bool,
    },
    Lock(&'a [String]),
    Unlock(&'a [String]),
    Commit {
        objects: &'a [String],
        comment: &'a str,
    },
}

impl<'a> Action<'a> {
    pub fn objects(&self) -> Option<&'a [String]> {
        match self {
            Self::Bind { .. } | Self::Unbind { .. } => None,
            Self::Lock(names) | Self::Unlock(names) | Self::Commit { objects: names, .. } => {
                Some(names)
            }
        }
    }
}
