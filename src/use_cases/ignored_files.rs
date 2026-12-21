//! Что не должно попадать в гит проекта: шаблоны, которые `init` и `clone` пишут в
//! `.gitignore` — местный слой конфига и замок выгрузки.
//!
//! Опись версий (`ConfigDumpInfo.xml`) раннер в каталоги наборов не кладёт (#646): она живёт
//! в его памяти ([`crate::use_cases::version_file`]), и игнорировать её в проекте незачем.

use std::path::{Path, PathBuf};

use crate::support::error::AppError;

/// Местный слой конфига: адреса баз и пути этой машины.
pub(crate) const LOCAL_CONFIG_FILE_NAME: &str = "v8project.local.yaml";

const GITIGNORE_FILE_NAME: &str = ".gitignore";

/// Шаблоны без якоря действуют и для вложенного конфига, и рядом с наборами.
const IGNORED_PATTERNS: &[&str] = &[LOCAL_CONFIG_FILE_NAME, ".dump-*.lock*"];

/// `init` и `clone` дополняют только файл в каталоге проекта.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectGitignore {
    path: PathBuf,
}

impl ProjectGitignore {
    pub(crate) fn locate(project_dir: &Path) -> Self {
        Self {
            path: project_dir.join(GITIGNORE_FILE_NAME),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Дописывает недостающие шаблоны проекта: [`Self::planned_content`] и запись.
    pub(crate) fn ensure(&self) -> Result<(), AppError> {
        let Some(content) = self.planned_content()? else {
            return Ok(());
        };
        std::fs::write(&self.path, content).map_err(|error| {
            AppError::Runtime(format!(
                "failed to write gitignore file '{}': {error}",
                self.path.display()
            ))
        })
    }

    /// Содержимое `.gitignore` с недостающими шаблонами; `None` — дописывать нечего.
    /// Файл только читается: записать — дело вызывающего, когда все отказы позади.
    ///
    /// Учитываются только явные строки проекта. После исключения с `!`
    /// записываем правила заново, не пытаясь вычислять действие чужих масок.
    pub(crate) fn planned_content(&self) -> Result<Option<String>, AppError> {
        let existing = match std::fs::read_to_string(&self.path) {
            Ok(content) => Some(content),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(AppError::Runtime(format!(
                    "failed to read gitignore file '{}': {error}",
                    self.path.display()
                )))
            }
        };
        let text = existing.as_deref().unwrap_or_default();

        let missing: Vec<_> = IGNORED_PATTERNS
            .iter()
            .copied()
            .filter(|pattern| {
                !text
                    .lines()
                    .rev()
                    .take_while(|line| !line.starts_with('!'))
                    .any(|line| line.strip_prefix("**/").unwrap_or(line) == *pattern)
            })
            .collect();
        if missing.is_empty() {
            return Ok(None);
        }

        let mut content = existing.unwrap_or_default();
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        for pattern in missing {
            content.push_str(pattern);
            content.push('\n');
        }
        Ok(Some(content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    /// Опись версий в игнор не пишется: в каталоги наборов раннер её не кладёт (#646).
    const ALL_PATTERNS: &str = "v8project.local.yaml\n.dump-*.lock*\n";

    #[test]
    fn writes_every_pattern_into_a_new_gitignore() {
        let dir = tempdir().expect("tempdir");
        let gitignore = ProjectGitignore::locate(dir.path());
        assert_eq!(gitignore.path(), dir.path().join(".gitignore"));

        gitignore.ensure().expect("gitignore");

        assert_eq!(
            fs::read_to_string(gitignore.path()).expect("read"),
            ALL_PATTERNS
        );
    }

    #[test]
    fn a_second_run_adds_nothing() {
        let dir = tempdir().expect("tempdir");
        let gitignore = ProjectGitignore::locate(dir.path());

        gitignore.ensure().expect("first");
        gitignore.ensure().expect("second");

        assert_eq!(
            fs::read_to_string(gitignore.path()).expect("read"),
            ALL_PATTERNS
        );
    }

    #[test]
    fn only_the_missing_patterns_are_appended() {
        let dir = tempdir().expect("tempdir");
        let gitignore = ProjectGitignore::locate(dir.path());
        fs::write(
            gitignore.path(),
            "# local\n**/v8project.local.yaml\n/ConfigDumpInfo.xml",
        )
        .expect("seed");

        gitignore.ensure().expect("gitignore");

        assert_eq!(
            fs::read_to_string(gitignore.path()).expect("read"),
            "# local\n**/v8project.local.yaml\n/ConfigDumpInfo.xml\n.dump-*.lock*\n"
        );
    }

    /// Конфиг во вложенном каталоге, наборы — в `src/…`: шаблоны пишутся в
    /// `.gitignore` каталога проекта, иначе до наборов они не дотягиваются.
    #[test]
    fn a_nested_config_ignores_the_lock_from_the_project_dir() {
        let dir = tempdir().expect("tempdir");
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).expect("config dir");

        let gitignore = ProjectGitignore::locate(dir.path());
        assert_eq!(gitignore.path(), dir.path().join(".gitignore"));
        gitignore.ensure().expect("gitignore");

        assert_eq!(
            fs::read_to_string(dir.path().join(".gitignore")).expect("read"),
            ALL_PATTERNS
        );
        assert!(!config_dir.join(".gitignore").exists());
    }

    #[test]
    fn leading_spaces_do_not_hide_a_missing_local_config_pattern() {
        let dir = tempdir().unwrap();
        let file = ProjectGitignore::locate(dir.path());
        let previous = "  v8project.local.yaml\n";
        fs::write(file.path(), previous).unwrap();
        file.ensure().unwrap();
        assert_eq!(
            fs::read_to_string(file.path()).unwrap(),
            format!("{previous}{ALL_PATTERNS}")
        );
        assert!(file.planned_content().unwrap().is_none());
    }

    #[test]
    fn exclusions_do_not_override_appended_patterns() {
        let dir = tempdir().unwrap();
        let file = ProjectGitignore::locate(dir.path());
        let previous = "v8project.local.yaml\n!config/v8project.local.yaml\n";
        fs::write(file.path(), previous).unwrap();
        file.ensure().unwrap();
        assert_eq!(
            fs::read_to_string(file.path()).unwrap(),
            format!("{previous}{ALL_PATTERNS}")
        );
        assert!(file.planned_content().unwrap().is_none());
    }

    /// Проект — подкаталог чужого репозитория (монорепо, `git init` в домашнем
    /// каталоге): корневой `.gitignore` репозитория не трогается, шаблоны ложатся
    /// в `.gitignore` проекта и покрывают его наборы.
    #[test]
    fn a_project_inside_a_larger_repository_keeps_the_root_gitignore_untouched() {
        let dir = tempdir().expect("tempdir");
        let root_gitignore = dir.path().join(".gitignore");
        fs::write(&root_gitignore, "target/\n").expect("root gitignore");
        let project_dir = dir.path().join("apps").join("erp");
        fs::create_dir_all(&project_dir).expect("project dir");

        let gitignore = ProjectGitignore::locate(&project_dir);
        assert_eq!(gitignore.path(), project_dir.join(".gitignore"));
        gitignore.ensure().expect("gitignore");

        assert_eq!(
            fs::read_to_string(&root_gitignore).expect("root"),
            "target/\n"
        );
        assert_eq!(
            fs::read_to_string(project_dir.join(".gitignore")).expect("project"),
            ALL_PATTERNS
        );
    }

    #[test]
    fn an_enclosing_gitignore_does_not_replace_project_patterns() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join(".gitignore"), ".dump-*.lock*\n").expect("root");
        let project_dir = dir.path().join("erp");
        fs::create_dir_all(&project_dir).expect("project dir");

        ProjectGitignore::locate(&project_dir)
            .ensure()
            .expect("gitignore");

        assert_eq!(
            fs::read_to_string(project_dir.join(".gitignore")).expect("project"),
            ALL_PATTERNS
        );
    }

    /// Якорный шаблон покрывает только корень: наборам в `src/…` нужен шаблон без
    /// якоря.
    #[test]
    fn an_anchored_pattern_does_not_count_for_source_sets() {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join(".gitignore"),
            "/v8project.local.yaml\n/.dump-*.lock*\n",
        )
        .expect("seed");

        ProjectGitignore::locate(dir.path())
            .ensure()
            .expect("gitignore");

        assert_eq!(
            fs::read_to_string(dir.path().join(".gitignore")).expect("read"),
            "/v8project.local.yaml\n/.dump-*.lock*\nv8project.local.yaml\n.dump-*.lock*\n"
        );
    }

    /// Игнор одной машины с репозиторием не уезжает: генератор всё равно пишет
    /// шаблон в `.gitignore`, иначе коллега закоммитит местный слой.
    #[test]
    fn a_pattern_in_info_exclude_is_still_written() {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join(".git/info")).unwrap();
        fs::write(
            dir.path().join(".git").join("info").join("exclude"),
            "v8project.local.yaml\nConfigDumpInfo.xml\n.dump-*.lock*\n",
        )
        .expect("exclude");

        let gitignore = ProjectGitignore::locate(dir.path());
        gitignore.ensure().expect("gitignore");

        assert_eq!(
            fs::read_to_string(gitignore.path()).expect("read"),
            ALL_PATTERNS
        );
    }

    #[test]
    fn a_broad_mask_does_not_replace_the_explicit_lock_pattern() {
        let dir = tempdir().expect("tempdir");
        fs::write(
            dir.path().join(".gitignore"),
            "v8project.local.yaml\nConfigDumpInfo.xml\n*.lock\n",
        )
        .expect("seed");

        ProjectGitignore::locate(dir.path())
            .ensure()
            .expect("gitignore");

        assert_eq!(
            fs::read_to_string(dir.path().join(".gitignore")).expect("read"),
            "v8project.local.yaml\nConfigDumpInfo.xml\n*.lock\n.dump-*.lock*\n"
        );
    }
}
