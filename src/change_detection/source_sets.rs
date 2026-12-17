use std::path::{Path, PathBuf};

use crate::config::model::{AppConfig, SourceFormat, SourceSetConfig};
use crate::domain::source_set::{connection_memory_key, designer_copy_dir, SourceSetContext};

/// Builds the list of [`SourceSetContext`] instances for the given config.
///
/// - `DESIGNER` format: one context per source-set, rooted at project base path + `ss.path`.
/// - `EDT` format (Wave 2): two contexts per source-set — the original EDT path
///   and a generated Designer copy under `workPath/designer/<name>/`.
pub struct SourceSetsService<'a> {
    config: &'a AppConfig,
}

impl<'a> SourceSetsService<'a> {
    pub fn new(config: &'a AppConfig) -> Self {
        Self { config }
    }

    /// Return all Designer-format contexts that should be scanned and built.
    ///
    /// In `DESIGNER` mode this is simply each source-set resolved against the project base path.
    /// In `EDT` mode this returns the generated Designer copies: under the memory of the
    /// selected base (`workPath/infobases/<base>/designer/<name>`), because the copy and its
    /// version file describe the exchange with that base; a base the runner cannot remember
    /// and external artifacts keep `workPath/designer/<name>`.
    pub fn designer_contexts(&self) -> Vec<SourceSetContext> {
        let base_path = absolutize_path(&self.config.base_path);
        let work_path = absolutize_path(&self.config.work_path);
        let project =
            (self.config.format == SourceFormat::Designer).then(|| source_identity(&base_path));
        let memory = self.base_memory();

        self.config
            .source_sets
            .iter()
            .map(|ss| {
                let memory = memory.as_ref().filter(|_| !ss.purpose.is_external());
                let path = match self.config.format {
                    SourceFormat::Designer => ss.root_in(&base_path),
                    SourceFormat::Edt => designer_copy_dir(
                        &work_path,
                        memory.map(|memory| memory.key.as_str()),
                        &ss.name,
                    ),
                };
                let identity = source_identity(&ss.root_in(&base_path));
                self.designer_context(ss, path, memory, &identity, project.as_deref())
            })
            .collect()
    }

    /// Bind a prepared full publication to its known future canonical root.
    /// The caller retains and validates the publication's directories; all base
    /// and source identity is frozen before handing the stage to the caller.
    pub(crate) fn designer_context_for_published_root(
        &self,
        name: &str,
        canonical_root: &Path,
    ) -> Option<SourceSetContext> {
        let source_set = self
            .config
            .source_sets
            .iter()
            .find(|set| set.name == name)?;
        let base_path = absolutize_path(&self.config.base_path);
        let memory = self.base_memory();
        let project =
            (self.config.format == SourceFormat::Designer).then(|| source_identity(&base_path));
        Some(self.designer_context(
            source_set,
            source_set.root_in(&base_path),
            memory.as_ref(),
            &crate::support::path::snapshot_path_identity(canonical_root),
            project.as_deref(),
        ))
    }

    fn designer_context(
        &self,
        source_set: &SourceSetConfig,
        path: PathBuf,
        memory: Option<&BaseMemory>,
        source_identity: &str,
        project_identity: Option<&str>,
    ) -> SourceSetContext {
        let project_root =
            !source_set.purpose.is_external() && project_identity == Some(source_identity);
        let context = SourceSetContext::new(
            &source_set.name,
            path,
            format!("designer-{}", source_set.name),
        )
        .with_purpose(source_set.purpose)
        .with_local_path(&self.config.local_path);
        let context = if project_root {
            context.with_project_root_designer()
        } else {
            context
        };
        if source_set.purpose.is_external() {
            return context;
        }
        // An unrecognized address must never share memory.
        let Some(memory) = memory else {
            return context.without_memory();
        };
        let identity = format!(
            "{}; source={}; purpose={}; set={}",
            memory.address,
            source_identity,
            source_set.purpose.as_str(),
            source_set.name
        );
        context.with_infobase_memory(&self.local_path(), &memory.key, identity)
    }

    /// Context of a tool extension's sources: its hashes live under the memory of the
    /// selected base, like a source set's (`hashes/tools/<name>.redb`).
    pub fn tool_extension_context(&self, extension: &str, root: PathBuf) -> SourceSetContext {
        let context = SourceSetContext::new(
            format!("tool:{extension}"),
            root.clone(),
            format!("tool-{extension}-source"),
        )
        .with_local_path(&self.config.local_path);
        let Some(memory) = self.base_memory() else {
            return context.without_memory();
        };
        let identity = format!(
            "{}; source={}; tool-extension={extension}",
            memory.address,
            source_identity(&root),
        );
        context.with_tool_extension_memory(&self.local_path(), &memory.key, extension, identity)
    }

    /// Каталог памяти выбранной базы `localPath/infobases/<ключ>`; `None`, если адрес базы не
    /// распознан и помнить её нельзя.
    pub fn base_memory_dir(&self) -> Option<PathBuf> {
        let local_path = self.local_path();
        self.base_memory()
            .map(|memory| crate::domain::source_set::infobase_memory_dir(&local_path, &memory.key))
    }

    fn local_path(&self) -> PathBuf {
        absolutize_path(&self.config.local_path)
    }

    /// Where the selected base is remembered: a declared base under its name, a base named
    /// by a connection string under a key derived from its address without credentials.
    /// `None` when the address is not recognized and so cannot be compared.
    fn base_memory(&self) -> Option<BaseMemory> {
        let base_path = absolutize_path(&self.config.base_path);
        let address = self.config.infobase_memory_address(&base_path)?;
        let key = match self.config.infobase_name.as_deref() {
            Some(name) => name.to_owned(),
            None => connection_memory_key(&address),
        };
        Some(BaseMemory { key, address })
    }

    /// Return EDT source-set contexts (only meaningful in `EDT` format).
    pub fn edt_contexts(&self) -> Vec<SourceSetContext> {
        if self.config.format != SourceFormat::Edt {
            return vec![];
        }
        let base_path = absolutize_path(&self.config.base_path);
        self.config
            .source_sets
            .iter()
            .map(|ss| {
                SourceSetContext::new(&ss.name, ss.root_in(&base_path), format!("edt-{}", ss.name))
                    .with_purpose(ss.purpose)
                    .with_local_path(&self.config.local_path)
            })
            .collect()
    }
}

/// Каталог памяти выбранной базы и её адрес без учётных данных.
struct BaseMemory {
    key: String,
    address: String,
}

/// Канонический каталог исходников в привязке памяти: точное представление ОС.
fn source_identity(root: &Path) -> String {
    use crate::support::path::{nearest_existing_canonical_path, snapshot_path_identity};
    let canonical = nearest_existing_canonical_path(root).unwrap_or_else(|_| root.to_path_buf());
    snapshot_path_identity(&canonical)
}

/// Пути проекта приходят из загрузчика абсолютными; относительный — только у настроек,
/// собранных в коде, и тогда он считается от рабочего каталога процесса.
fn absolutize_path(path: &Path) -> PathBuf {
    crate::support::path::absolute_from_current_dir(path)
        .expect("project paths are absolute after loading, or the current directory is readable")
}

#[cfg(test)]
mod tests {
    use super::SourceSetsService;
    use crate::config::model::{
        AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose, TestsConfig, ToolsConfig,
    };
    use std::path::{Path, PathBuf};

    /// Проект с одним набором `main` в `src` и рабочим каталогом `work_path`.
    fn single_set_config(format: SourceFormat, work_path: &str) -> AppConfig {
        AppConfig {
            local_path: PathBuf::from("/tmp/project/.local"),
            base_path: PathBuf::from("."),
            work_path: PathBuf::from(work_path),
            format,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: crate::config::model::InfobaseConfig::file("File=/tmp/ib"),
            infobases: Default::default(),
            infobase_name: Some("main".to_owned()),
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: PathBuf::from("src"),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        }
    }

    #[test]
    fn designer_contexts_absolutize_relative_base_path() {
        let config = single_set_config(SourceFormat::Designer, "target/tmp-work");

        let service = SourceSetsService::new(&config);
        let contexts = service.designer_contexts();

        assert_eq!(contexts.len(), 1);
        assert!(contexts[0].path().is_absolute());
        assert!(contexts[0].path().ends_with(Path::new("src")));
    }

    /// Снимок Конфигуратора набора EDT описывает обмен с базой и лежит под её памятью.
    #[test]
    fn an_edt_designer_copy_lies_under_the_base_memory() {
        let config = single_set_config(SourceFormat::Edt, "target/tmp-work");

        let service = SourceSetsService::new(&config);
        let contexts = service.designer_contexts();

        assert_eq!(contexts.len(), 1);
        assert!(contexts[0]
            .path()
            .ends_with(Path::new("target/tmp-work/infobases/main/designer/main")));
        let mut other = config;
        other.infobase_name = Some("qa".into());
        let qa = SourceSetsService::new(&other).designer_contexts();
        assert!(qa[0]
            .path()
            .ends_with(Path::new("target/tmp-work/infobases/qa/designer/main")));
        assert_ne!(contexts[0].path(), qa[0].path());
    }

    /// Готовит в корне контекста модуль и служебный дочерний `build`, запоминает снимок и
    /// правит оба файла: изменение видно только в модуле.
    fn assert_root_named_like_a_service_dir_is_analyzed(config: &AppConfig) {
        use crate::change_detection::analyzer::{
            analyze_context, rescan_and_commit_full, AnalysisOutcome, ChangeKind,
        };
        let context = SourceSetsService::new(config).designer_contexts().remove(0);
        let root = context.path().to_path_buf();
        assert_eq!(root.file_name(), Some(std::ffi::OsStr::new("build")));
        let module = root.join("Module.bsl");
        let generated = root.join("build").join("Generated.bsl");
        std::fs::create_dir_all(generated.parent().expect("parent")).expect("set root");
        std::fs::write(&module, "Процедура А() КонецПроцедуры").expect("module");
        std::fs::write(&generated, "generated").expect("generated");
        rescan_and_commit_full(&context, &config.work_path).expect("snapshot");
        assert!(matches!(
            analyze_context(&context, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));

        std::fs::write(&module, "Процедура А() Возврат; КонецПроцедуры").expect("edit");
        std::fs::write(&generated, "regenerated").expect("regenerate");

        let Ok(AnalysisOutcome::Changes { changes, .. }) =
            analyze_context(&context, &config.work_path, &mut || false).outcome
        else {
            panic!("the edited module in the set root must be a change");
        };
        let changed: Vec<_> = changes
            .into_iter()
            .map(|change| (change.path, change.kind))
            .collect();
        assert_eq!(changed, [(module, ChangeKind::Modified)]);
    }

    /// Набор, чей каталог называется как служебный (`build`), анализируется: служебные
    /// каталоги пропускаются только внутри набора.
    #[test]
    fn a_source_set_rooted_at_a_service_named_directory_is_analyzed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = single_set_config(SourceFormat::Designer, "unused");
        config.base_path = dir.path().to_path_buf();
        config.work_path = dir.path().join("work");
        config.local_path = dir.path().join(".local");
        config.source_sets[0].path = PathBuf::from("build");

        assert_root_named_like_a_service_dir_is_analyzed(&config);
    }

    /// Порождённая копия набора EDT `workPath/infobases/<база>/designer/build` анализируется так же.
    #[test]
    fn a_generated_designer_copy_named_build_is_analyzed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = single_set_config(SourceFormat::Edt, "unused");
        config.base_path = dir.path().to_path_buf();
        config.work_path = dir.path().join("work");
        config.local_path = dir.path().join(".local");
        config.source_sets[0].name = "build".to_owned();
        let generated_root = SourceSetsService::new(&config).designer_contexts()[0]
            .path()
            .to_path_buf();
        assert_eq!(
            generated_root,
            config.work_path.join("infobases/main/designer/build")
        );

        assert_root_named_like_a_service_dir_is_analyzed(&config);
    }

    /// Память о базе лежит под `localPath`, общий кеш — под `workPath`; у каждого логического
    /// контекста набора своё хранилище: у набора EDT контекстов два, и хранилища у них разные.
    #[test]
    fn analysis_state_lies_under_the_local_path_and_the_cache_under_the_work_path() {
        let config = single_set_config(SourceFormat::Edt, "/tmp/work");
        let service = SourceSetsService::new(&config);

        let storages: Vec<PathBuf> = service
            .designer_contexts()
            .into_iter()
            .chain(service.edt_contexts())
            .filter_map(|context| context.storage_path(&config.work_path))
            .collect();

        let storage_root = config.work_path.join("hash-storages");
        assert_eq!(
            storages,
            [
                crate::support::path::absolute_from_current_dir(&config.local_path)
                    .expect("absolute")
                    .join("infobases")
                    .join("main")
                    .join("hashes")
                    .join("main.redb"),
                storage_root.join("edt-main.redb"),
            ]
        );
    }
    #[test]
    fn base_snapshots_remain_separate_and_reject_a_retargeted_base() {
        use crate::change_detection::analyzer::{
            analyze_context, rescan_and_commit_full, AnalysisOutcome, ChangeDetectionError,
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = single_set_config(SourceFormat::Designer, "unused");
        config.base_path = dir.path().to_path_buf();
        config.work_path = dir.path().join("work");
        config.local_path = dir.path().join(".local");
        std::fs::create_dir(dir.path().join("src")).expect("source");
        std::fs::write(dir.path().join("src/module.bsl"), "source").expect("write");
        config.infobase.connection = format!("File={}", dir.path().join("ib").display());
        let original_address = config
            .infobase_memory_address(dir.path())
            .expect("file address");
        let a = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        rescan_and_commit_full(&a, &config.work_path).expect("snapshot A");
        config.infobase_name = Some("B".to_owned());
        config.infobase.connection = "File=/tmp/B".to_owned();
        let b = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert!(matches!(
            analyze_context(&b, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::Changes { .. })
        ));
        rescan_and_commit_full(&b, &config.work_path).expect("snapshot B");
        assert!(matches!(
            analyze_context(&a, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
        config.infobase_name = Some("main".to_owned());
        let foreign = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        let error = analyze_context(&foreign, &config.work_path, &mut || false)
            .outcome
            .expect_err("retargeted base");
        assert!(
            matches!(error, ChangeDetectionError::ForeignMemory { .. }),
            "{error}"
        );
        // Выходы с глобальными ключами вызова дописывает сценарий: здесь их не из чего собрать.
        assert!(error.to_string().contains("belongs to"));
        assert!(!error.to_string().contains("--force"));
        assert!(error.to_string().contains(&original_address));
        rescan_and_commit_full(&foreign, &config.work_path).expect("explicit rebuild");
        assert!(matches!(
            analyze_context(&foreign, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
        config.source_sets[0].path = PathBuf::from("moved");
        std::fs::rename(dir.path().join("src"), dir.path().join("moved")).expect("move source");
        let moved = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert!(analyze_context(&moved, &config.work_path, &mut || false)
            .outcome
            .is_err());
    }

    /// База, названная строкой соединения, помнится по строке: память лежит под
    /// `workPath/infobases/` в каталоге с ключом из адреса без учётных данных, не
    /// пересекается с памятью объявленных баз, и следующий анализ продолжает с неё.
    /// Отсутствующий снимок — не ошибка, а пустой набор пропускается.
    #[test]
    fn an_ad_hoc_base_is_remembered_by_its_address_and_empty_sources_skip() {
        use crate::change_detection::analyzer::{analyze_context, commit_success, AnalysisOutcome};
        use crate::domain::source_set::connection_memory_key;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = single_set_config(SourceFormat::Designer, "unused");
        config.base_path = dir.path().to_path_buf();
        config.work_path = dir.path().join("work");
        config.local_path = dir.path().join(".local");
        config.infobase_name = None;
        std::fs::create_dir(dir.path().join("src")).expect("source");
        let context = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert!(matches!(
            analyze_context(&context, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
        let address = config
            .infobase_memory_address(dir.path())
            .expect("a recognized address");
        let key = connection_memory_key(&address);
        assert!(!crate::config::model::is_infobase_name(&key));
        assert_eq!(
            context.storage_path(&config.work_path),
            Some(
                config
                    .local_path
                    .join("infobases")
                    .join(&key)
                    .join("hashes/main.redb")
            )
        );

        std::fs::write(dir.path().join("src/module.bsl"), "source").expect("write");
        let Ok(AnalysisOutcome::Changes { prepared, .. }) =
            analyze_context(&context, &config.work_path, &mut || false).outcome
        else {
            panic!("the first analysis sees existing files as added");
        };
        commit_success(&context, &config.work_path, &prepared).expect("remembered");

        config.infobase.connection = "File=/tmp/ib;Usr=alice;Pwd=secret".to_owned();
        let again = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_eq!(
            again.storage_path(&config.work_path),
            context.storage_path(&config.work_path)
        );
        assert!(matches!(
            analyze_context(&again, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
        let bases: Vec<_> = std::fs::read_dir(config.local_path.join("infobases"))
            .expect("bases")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(bases, [std::ffi::OsString::from(&key)]);

        config.infobase.connection = "File=/tmp/other-ib".to_owned();
        let other = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_ne!(
            other.storage_path(&config.work_path),
            context.storage_path(&config.work_path)
        );
        assert!(matches!(
            analyze_context(&other, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::Changes { .. })
        ));
    }

    /// Хеши исходников расширения-инструмента лежат под памятью базы рядом с хешами
    /// наборов, но в своём подкаталоге: набор с тем же именем файла с ними не делит.
    #[test]
    fn tool_extension_memory_lies_under_the_base_apart_from_source_sets() {
        let mut config = single_set_config(SourceFormat::Designer, "/tmp/work");
        let dir = tempfile::tempdir().expect("workspace");
        config.base_path = dir.path().to_owned();
        config.local_path = dir.path().join(".local");
        config.work_path = dir.path().join("work");
        config.infobase.connection = format!("File={}", dir.path().join("ib").display());
        let address = config
            .infobase_memory_address(dir.path())
            .expect("file address");
        config.source_sets[0].name = "client_mcp".to_owned();
        let service = SourceSetsService::new(&config);
        let tool = service.tool_extension_context("client_mcp", dir.path().join("tool"));
        let set = service.designer_contexts().remove(0);
        assert_eq!(
            tool.storage_path(&config.work_path),
            Some(
                config
                    .local_path
                    .join("infobases/main/hashes/tools/client_mcp.redb")
            )
        );
        assert_ne!(
            tool.storage_path(&config.work_path),
            set.storage_path(&config.work_path)
        );
        assert!(tool.storage_identity().expect("bound").contains(&address));
        assert_eq!(tool.version_file_copy_dir(), None);
        assert_eq!(tool.generation_file(), None);
        config.infobase_name = Some("other".to_owned());
        let other = SourceSetsService::new(&config)
            .tool_extension_context("client_mcp", dir.path().join("tool"));
        assert_ne!(
            other.storage_path(&config.work_path),
            tool.storage_path(&config.work_path)
        );
    }

    /// Исходники расширения-инструмента, которые `tools download client-mcp --sources` кладёт в
    /// `workPath/tools`, разбираются как раньше, хотя `workPath` прячет себя от git
    /// через `.gitignore`. Проверка использует тот же отбор, что и для остальных исходников.
    /// (`INV.USE-CASES.DOWNLOADED-TOOLS-LIVE-IN-THE-WORK-PATH`).
    #[test]
    fn tool_sources_under_the_work_path_are_analyzed_like_any_other() {
        use crate::change_detection::analyzer::{analyze_context, commit_success, AnalysisOutcome};
        let dir = tempfile::tempdir().expect("tempdir");
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .expect("git")
        };
        git(&["init", "-q"]);
        let mut config = single_set_config(SourceFormat::Designer, "unused");
        config.base_path = dir.path().to_path_buf();
        config.work_path = dir.path().join(".build").join("v8-runner");
        config.local_path = dir.path().join(".local");
        crate::support::local_dir::prepare_work_dir(&config.work_path).expect("workPath");
        let root = config
            .work_path
            .join("tools/onec-client-mcp-devkit/exts/client-mcp");
        std::fs::create_dir_all(root.join("src/CommonModules/Tool")).expect("tool sources");
        std::fs::write(root.join("src/CommonModules/Tool/Module.bsl"), "a").expect("module");
        let ignored = git(&["check-ignore", "-q", root.to_str().expect("utf-8")]);
        assert!(ignored.status.success(), "workPath hides the tool from git");

        let context =
            SourceSetsService::new(&config).tool_extension_context("client_mcp", root.clone());
        assert!(crate::change_detection::runner_dirs::runner_dirs_inside(
            &root,
            crate::change_detection::runner_dirs::RunnerDirs::of(&config)
        )
        .is_empty());
        let Ok(AnalysisOutcome::Changes { changes, prepared }) =
            analyze_context(&context, &config.work_path, &mut || false).outcome
        else {
            panic!("the first analysis sees the tool sources");
        };
        assert_eq!(changes.len(), 1);
        commit_success(&context, &config.work_path, &prepared).expect("remembered");
        assert!(matches!(
            analyze_context(&context, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::NoChanges)
        ));
        std::fs::write(root.join("src/CommonModules/Tool/Module.bsl"), "b").expect("edit");
        assert!(matches!(
            analyze_context(&context, &config.work_path, &mut || false).outcome,
            Ok(AnalysisOutcome::Changes { .. })
        ));
    }

    /// Строка, чей адрес раннер не распознаёт, сравнить не с чем: памяти у неё нет.
    #[test]
    fn an_unrecognized_address_keeps_no_memory() {
        let mut config = single_set_config(SourceFormat::Designer, "/tmp/work");
        config.infobase_name = None;
        config.infobase.connection = "Something=else".to_owned();
        let context = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_eq!(context.storage_path(&config.work_path), None);
    }

    #[test]
    fn edt_and_external_memory_is_shared_but_designer_identity_ignores_credentials() {
        let mut config = single_set_config(SourceFormat::Edt, "/tmp/work");
        let edt = SourceSetsService::new(&config).edt_contexts().remove(0);
        let designer = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        config.infobase.connection = "File=/tmp/ib;Usr=alice;Pwd=secret".to_owned();
        let with_credentials = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_eq!(
            designer.storage_identity(),
            with_credentials.storage_identity()
        );
        config.infobase_name = Some("other".to_owned());
        let other_edt = SourceSetsService::new(&config).edt_contexts().remove(0);
        assert_eq!(
            edt.storage_path(&config.work_path),
            other_edt.storage_path(&config.work_path)
        );
        config.source_sets[0].purpose = SourceSetPurpose::ExternalReports;
        let external = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert!(external.storage_identity().is_none());
        assert!(external.persists_snapshot());
    }
    #[test]
    fn standalone_snapshot_uses_gate_address_without_secrets_or_transport_settings() {
        let mut config = single_set_config(SourceFormat::Designer, "/tmp/work");
        config.infobase.connection.clear();
        config.infobase.standalone =
            Some(serde_yaml::from_str("gate: 'HOST:1543'\n").expect("standalone"));
        let before = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert!(before.persists_snapshot());
        assert!(before
            .storage_identity()
            .expect("identity")
            .contains("standalone:host:1543"));
        config.infobase.user = Some("alice".to_owned());
        config.infobase.password = Some("secret".to_owned());
        let after = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_eq!(before.storage_identity(), after.storage_identity());
        config
            .infobase
            .standalone
            .as_mut()
            .expect("standalone")
            .gate = Some("host:1544".to_owned());
        let moved = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_ne!(before.storage_identity(), moved.storage_identity());
    }

    /// Автономный сервер помнится по SSH-шлюзу и тогда, когда рядом объявлена строка
    /// прямого шлюза: память, записанная до строки, её появление переживает. Без шлюза
    /// сервер помнится по строке прямого шлюза — без учётных данных и с именами без учёта
    /// регистра, как база в кластере.
    #[test]
    fn a_standalone_server_is_remembered_by_its_gate_and_without_it_by_the_direct_gate() {
        let identity = |connection: &str, standalone: &str| {
            let mut config = single_set_config(SourceFormat::Designer, "/tmp/work");
            config.infobase.connection = connection.to_owned();
            config.infobase.standalone =
                Some(serde_yaml::from_str(standalone).expect("standalone"));
            SourceSetsService::new(&config)
                .designer_contexts()
                .remove(0)
                .storage_identity()
                .expect("identity")
                .to_owned()
        };
        let gate_only = identity("", "gate: 'HOST:1543'\n");
        let both = identity("Srvr=srv:1541;Ref=demo", "gate: 'HOST:1543'\n");
        assert_eq!(gate_only, both);
        let direct = identity("Srvr=SRV:1541;Ref=Demo", "{}");
        assert!(
            direct.contains("standalone:server:srv:1541\\demo"),
            "{direct}"
        );
        assert_ne!(direct, both);
        assert_eq!(direct, identity("Srvr=srv:1541;Ref=demo;Usr=a;Pwd=b", "{}"));
    }
    #[cfg(unix)]
    #[test]
    fn distinct_non_utf8_source_roots_have_distinct_bindings() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = single_set_config(SourceFormat::Designer, "unused");
        config.base_path = dir.path().to_path_buf();
        config.work_path = dir.path().join("work");
        config.local_path = dir.path().join(".local");
        config.source_sets[0].path = PathBuf::from(std::ffi::OsString::from_vec(vec![0xfe]));
        let original = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        config.source_sets[0].path = PathBuf::from(std::ffi::OsString::from_vec(vec![0xff]));
        let other = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_ne!(original.storage_identity(), other.storage_identity());
    }

    #[test]
    fn canonical_source_names_are_not_case_folded_for_memory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut config = single_set_config(SourceFormat::Designer, "unused");
        config.base_path = dir.path().to_path_buf();
        config.source_sets[0].path = PathBuf::from("source");
        let original = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        config.source_sets[0].path = PathBuf::from("SOURCE");
        let other = SourceSetsService::new(&config)
            .designer_contexts()
            .remove(0);
        assert_ne!(original.storage_identity(), other.storage_identity());
    }
}
