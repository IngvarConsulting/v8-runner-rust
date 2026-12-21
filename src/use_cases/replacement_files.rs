//! Файлы в каталоге до замены. О восстановимости пользовательских правок раннер не судит.
use std::path::Path;

use walkdir::WalkDir;

use crate::domain::dump::{DumpLosses, NAMED_LOSS_LIMIT};
use crate::support::error::AppError;
use crate::use_cases::context::ExecutionContext;

pub(super) fn files_in(
    context: &ExecutionContext,
    target: &Path,
    regenerated: &[&str],
    deadline: Option<std::time::Instant>,
) -> Result<Option<DumpLosses>, AppError> {
    let check = || {
        if let Some(error) = crate::use_cases::interruption::pending_interruption_error(
            context,
            "while counting files in the destination",
        ) {
            return Err(error);
        }
        Ok(deadline.is_some_and(|end| std::time::Instant::now() >= end))
    };
    if check()? {
        return Ok(None);
    }
    match target.try_exists() {
        Ok(true) => {}
        Ok(false) => {
            check()?;
            return Ok(None);
        }
        Err(error) => {
            return Err(AppError::Runtime(format!(
                "cannot inspect '{}': {error}",
                target.display()
            )))
        }
    }
    let entries = WalkDir::new(target)
        .min_depth(1)
        .follow_links(false)
        .sort_by_file_name();
    count_files(entries, regenerated, check)
}

fn count_files(
    entries: impl IntoIterator<Item = walkdir::Result<walkdir::DirEntry>>,
    regenerated: &[&str],
    mut stopped: impl FnMut() -> Result<bool, AppError>,
) -> Result<Option<DumpLosses>, AppError> {
    let mut report = DumpLosses {
        count: 0,
        named: Vec::new(),
    };
    for entry in entries {
        if stopped()? {
            return Ok(None);
        }
        let entry = entry.map_err(|error| {
            AppError::Runtime(format!("cannot count files in the destination: {error}"))
        })?;
        if entry.file_type().is_dir()
            || (entry.depth() == 1
                && regenerated
                    .iter()
                    .any(|name| entry.file_name() == std::ffi::OsStr::new(name)))
        {
            continue;
        }
        if report.named.len() < NAMED_LOSS_LIMIT {
            report.named.push(entry.into_path());
        }
        report.count += 1;
    }
    Ok((!stopped()? && report.count != 0).then_some(report))
}

pub(super) fn describe(report: &DumpLosses) -> String {
    let mut names = report
        .named
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if report.count > report.named.len() {
        names.push_str(&format!(", and {} more", report.count - report.named.len()));
    }
    format!("{} file(s) in the destination ({names})", report.count)
}

pub(super) fn discard_note(target: &Path, report: &DumpLosses) -> String {
    format!(
        "discarded on request in '{}': {}",
        target.display(),
        describe(report)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::use_cases::context::CommandName;
    use crate::use_cases::version_file::VERSION_FILE_NAME;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn without_git_only_the_first_names_are_kept_but_every_loss_is_counted() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path();
        fs::write(target.join(VERSION_FILE_NAME), "regenerated").expect("version file");
        let nested = target.join("Catalogs");
        fs::create_dir(&nested).expect("nested");
        fs::write(nested.join(VERSION_FILE_NAME), "mine").expect("nested version file");
        let mut expected = vec![nested.join(VERSION_FILE_NAME)];
        for i in (0..22).rev() {
            fs::write(target.join(format!("Module{i:02}.bsl")), "mine").expect("module");
        }
        expected.extend((0..19).map(|i| target.join(format!("Module{i:02}.bsl"))));

        let report = files_in(
            &ExecutionContext::cli(CommandName::Dump),
            target,
            &[VERSION_FILE_NAME],
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(report.count, 23);
        assert_eq!(report.named, expected);
        assert!(describe(&report).contains("and 3 more"));
    }

    #[test]
    fn an_unreadable_entry_after_the_sample_is_not_counted_as_a_file() {
        let dir = tempdir().unwrap();
        for i in 0..NAMED_LOSS_LIMIT {
            fs::write(dir.path().join(i.to_string()), "file").unwrap();
        }
        let entries = WalkDir::new(dir.path())
            .min_depth(1)
            .into_iter()
            .chain(WalkDir::new(dir.path().join("missing")));
        assert!(count_files(entries, &[], || Ok(false)).is_err());
    }

    #[test]
    fn cancelled_pull_loss_check_returns_no_report() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("mine.xml"), "mine").unwrap();
        let context = ExecutionContext::cli(CommandName::Dump);
        context.cancellation().cancel();
        assert!(files_in(&context, dir.path(), &[], None)
            .unwrap_err()
            .cancellation()
            .is_some());
    }

    #[test]
    fn cancellation_after_the_last_named_loss_discards_the_partial_count() {
        let dir = tempdir().expect("tempdir");
        for i in 0..=NAMED_LOSS_LIMIT {
            fs::write(dir.path().join(format!("{i}.xml")), "mine").expect("write");
        }
        let mut seen = 0;
        let losses = count_files(WalkDir::new(dir.path()).min_depth(1), &[], || {
            seen += 1;
            Ok(seen > NAMED_LOSS_LIMIT)
        })
        .unwrap();
        assert!(losses.is_none());
        assert_eq!(seen, NAMED_LOSS_LIMIT + 1);
    }
}
