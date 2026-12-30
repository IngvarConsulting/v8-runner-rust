use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Cursor, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use tracing::debug;
use zip::ZipArchive;

use super::context::ExecutionInterruption;
use super::interruption::deferred_interruption_warning_for_command;
use crate::config::loader::LOCAL_CONFIG_FILE_NAME;
use crate::config::model::AppConfig;
use crate::domain::capability::Provider;
use crate::domain::tools_download::{
    ToolDownloadDestination, ToolDownloadTarget, ToolExtensionInstallMode, ToolReleaseChannel,
    ToolsDownloadResult,
};
use crate::platform::download;
use crate::support::error::AppError;
use crate::support::fs::{
    ensure_dir, publish_file_atomically, remove_path_if_exists, replace_dir_atomically,
};
use crate::support::path::{
    filesystem_object_identity, is_indirect_entry, open_file_identity, PublicationTarget,
};
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::request::{SingleToolRequest, ToolsDownloadRequest};
use crate::use_cases::result::UseCaseError;

pub(crate) mod pinned;
// Entry point for the quality plan adapter.
#[allow(unused_imports)]
pub(crate) use pinned::project::check_project_tool;

const LOCAL_CONFIG_SCHEMA_MODEL_LINE: &str = "# yaml-language-server: $schema=https://raw.githubusercontent.com/IngvarConsulting/v8-runner-rust/master/docs/schemas/v8project.local.schema.json";

const YAXUNIT_REPO: &str = "bia-technologies/yaxunit";
const VANESSA_REPO: &str = "Pr-Mex/vanessa-automation-single";
const CLIENT_MCP_REPO: &str = "1c-neurofish/onec-client-mcp-devkit";

const YAXUNIT_SOURCE_PREFIX: &str = "exts/yaxunit/";
const CLIENT_MCP_SOURCE_PREFIX: &str = "exts/client-mcp/";
const DOWNLOAD_MARKER_FILE: &str = ".v8-runner-tools-download.json";

pub enum DownloadResult {
    Single(ToolsDownloadResult),
    Project(crate::domain::tools_download::ProjectToolsResult),
}

pub fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &ToolsDownloadRequest,
) -> (Result<DownloadResult, UseCaseError>, Vec<String>) {
    match request {
        ToolsDownloadRequest::Project {
            config_path,
            offline,
            update,
        } => (
            pinned::project::execute(context, config, config_path, *offline, *update)
                .map(DownloadResult::Project)
                .map_err(UseCaseError::from),
            Vec::new(),
        ),
        ToolsDownloadRequest::Single(request) => {
            let (result, warnings) = download_single(context, config, request);
            (result.map(DownloadResult::Single), warnings)
        }
    }
}

fn download_single(
    context: &ExecutionContext,
    config: &AppConfig,
    request: &SingleToolRequest,
) -> (Result<ToolsDownloadResult, UseCaseError>, Vec<String>) {
    let mut install = Installation {
        context,
        warnings: Vec::new(),
        deferred: None,
    };
    let result = tools_download(&mut install, config, request).map_err(UseCaseError::from);
    (result, install.finish())
}

// Одна установка публикует инструмент и затем может записать настройки.
// Сигнал остаётся выставленным на обеих фазах, сообщаем о нём один раз.
struct Installation<'a> {
    context: &'a ExecutionContext,
    warnings: Vec<String>,
    deferred: Option<ExecutionInterruption>,
}

impl Installation<'_> {
    fn publish(
        &mut self,
        target: &DownloadPath<'_>,
        stage: &DownloadPath<'_>,
        marker: Option<&DownloadPath<'_>>,
        replace: impl FnOnce() -> io::Result<Option<String>>,
    ) -> Result<(), AppError> {
        target.check()?;
        stage.check()?;
        let created = match marker {
            Some(marker) => marker.prepare_marker(target.path, &mut self.warnings)?,
            None => None,
        };
        let phase = self
            .context
            .run_no_process_critical_phase(|| {
                if let Some(marker) = created.as_ref().or(marker) {
                    marker.check()?;
                }
                stage.check()?;
                target.check()?;
                replace().map_err(|error| {
                    AppError::Runtime(format!(
                        "failed to publish download '{}': {error}",
                        target.path.display()
                    ))
                })
            })
            .inspect_err(|_| {
                if let Some(marker) = created {
                    marker.cleanup(&mut self.warnings);
                }
            })?;
        self.warnings.extend(phase.value);
        self.deferred = self.deferred.or(phase.deferred_interruption);
        Ok(())
    }

    fn finish(mut self) -> Vec<String> {
        if let Some(signal) = self.deferred {
            self.warnings
                .push(deferred_interruption_warning_for_command(
                    "tool publication completed",
                    self.context.command(),
                    signal,
                ));
        }
        self.warnings
    }
}

struct DownloadPath<'a> {
    path: &'a Path,
    expected: PublicationTarget,
}

impl<'a> DownloadPath<'a> {
    fn observe(path: &'a Path) -> Result<Self, AppError> {
        let expected = PublicationTarget::observe(path).map_err(|error| {
            AppError::Runtime(format!("failed to inspect '{}': {error}", path.display()))
        })?;
        Ok(Self { path, expected })
    }

    fn check(&self) -> Result<(), AppError> {
        let path = self.path.display();
        match self.expected.matches(self.path) {
            Ok(true) => Ok(()),
            Ok(false) => Err(AppError::Validation(format!(
                "download target changed before publication: {path}"
            ))),
            Err(error) => Err(AppError::Runtime(format!(
                "failed to recheck download target '{path}': {error}"
            ))),
        }
    }

    fn cleanup(&self, warnings: &mut Vec<String>) {
        if let Err(error) = self.check().and_then(|()| {
            remove_path_if_exists(self.path).map_err(io_error("failed to remove temporary entry"))
        }) {
            warnings.push(format!(
                "download cleanup skipped or incomplete for '{}': {error}",
                self.path.display()
            ));
        }
    }

    fn write_new(
        path: &'a Path,
        bytes: &[u8],
        warnings: &mut Vec<String>,
    ) -> Result<Self, AppError> {
        let mut file =
            File::create_new(path).map_err(io_error("failed to create download file"))?;
        let entry = Self::observe(path)?;
        if open_file_identity(&file).map_err(io_error("failed to inspect open download file"))?
            != filesystem_object_identity(path)
                .map_err(io_error("failed to inspect download file"))?
        {
            return Err(AppError::Validation(format!(
                "new download file was replaced, leaving '{}' untouched",
                path.display()
            )));
        }
        file.write_all(bytes)
            .map_err(io_error("failed to write download file"))
            .inspect_err(|_| entry.cleanup(warnings))?;
        Ok(entry)
    }

    /// Чужую или существовавшую до загрузки метку нельзя удалять при откате.
    fn prepare_marker(
        &self,
        target: &Path,
        warnings: &mut Vec<String>,
    ) -> Result<Option<Self>, AppError> {
        self.check()?;
        match fs::symlink_metadata(self.path) {
            Ok(meta) if meta.is_file() && !is_indirect_entry(&meta) => return Ok(None),
            Ok(_) => {
                return Err(AppError::Validation(format!(
                    "download marker is not a regular file: {}",
                    self.path.display()
                )))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("failed to inspect download marker")(error)),
        }
        if let Some(parent) = self.path.parent() {
            ensure_dir(parent).map_err(io_error("failed to create download marker parent"))?;
        }
        self.check()?;
        let contents = format!(
            "{{\n  \"tool\": \"v8-runner\",\n  \"target\": \"{}\"\n}}\n",
            target.display()
        );
        Self::write_new(self.path, contents.as_bytes(), warnings).map(Some)
    }
}

fn tools_download(
    install: &mut Installation<'_>,
    config: &AppConfig,
    request: &SingleToolRequest,
) -> Result<ToolsDownloadResult, AppError> {
    let started = Instant::now();
    let config_path = request.config_path.clone();
    let config_dir = config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let local_config_path = config_dir.join(LOCAL_CONFIG_FILE_NAME);
    // Загрузки — пересчитываемый кеш: их место в `workPath`, а не в дереве проекта
    // (`INV.USE-CASES.DOWNLOADED-TOOLS-LIVE-IN-THE-WORK-PATH`). Прежний `build/tools` не трогается.
    let tools_dir = tools_dir(config);

    ensure_dir(&tools_dir).map_err(|error| {
        AppError::Runtime(format!(
            "failed to create tools directory '{}': {error}",
            tools_dir.display()
        ))
    })?;

    let settings = match request.target {
        ToolDownloadTarget::Yaxunit
            if request.extensions == ToolExtensionInstallMode::Artifacts =>
        {
            None
        }
        ToolDownloadTarget::Yaxunit => Some(&config_path),
        ToolDownloadTarget::VanessaAutomationSingle | ToolDownloadTarget::ClientMcp => {
            Some(&local_config_path)
        }
    }
    .map(|path| DownloadPath::observe(path))
    .transpose()?;
    let destinations = match request.target {
        ToolDownloadTarget::Yaxunit => download_yaxunit(
            install,
            config,
            &tools_dir,
            request.extensions,
            request.force,
            &config_path,
        )?,
        ToolDownloadTarget::VanessaAutomationSingle => {
            download_vanessa(install, &tools_dir, request.release, request.force)?
        }
        ToolDownloadTarget::ClientMcp => download_client_mcp(
            install,
            config,
            &tools_dir,
            request.extensions,
            request.force,
        )?,
    };

    if let Some(expected) = settings {
        expected.check()?;
        let path = expected.path;
        let rendered = match request.target {
            ToolDownloadTarget::Yaxunit => render_yaxunit_source_set(path)?,
            ToolDownloadTarget::VanessaAutomationSingle => {
                Some(render_vanessa_local_overlay(path, &destinations)?)
            }
            ToolDownloadTarget::ClientMcp => Some(render_client_mcp_local_overlay(
                path,
                &destinations,
                request.extensions,
            )?),
        };
        if let Some(text) = rendered {
            publish_bytes(install, text.as_bytes(), &expected, None)?;
        }
    }

    Ok(ToolsDownloadResult {
        ok: true,
        tool: target_label(request.target).to_owned(),
        mode: download_mode_label(request.target, request.extensions).to_owned(),
        destinations,
        config_path,
        local_config_path,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// Каталог загрузок `tools download`: `workPath/tools`.
fn tools_dir(config: &AppConfig) -> PathBuf {
    config.work_path.join("tools")
}

fn download_yaxunit(
    install: &mut Installation<'_>,
    config: &AppConfig,
    tools_dir: &Path,
    mode: ToolExtensionInstallMode,
    force: bool,
    config_path: &Path,
) -> Result<Vec<ToolDownloadDestination>, AppError> {
    if mode == ToolExtensionInstallMode::Sources {
        validate_yaxunit_source_set_config(config_path)?;
    }
    let release = fetch_latest_release(install.context, YAXUNIT_REPO)?;
    match mode {
        ToolExtensionInstallMode::Sources => {
            let path = config.base_path.join("tests");
            // Метка говорит, что набор проекта `tests` — раннера: это долгоживущее состояние
            // рабочей копии, и место ей под `localPath`. Метка прежних версий в
            // `<basePath>/build` признаётся, но не пишется и не удаляется
            // (`INV.USE-CASES.DOWNLOADED-TOOLS-LIVE-IN-THE-WORK-PATH`).
            let marker_name = format!(".tests{DOWNLOAD_MARKER_FILE}");
            let marker = SourceMarker {
                path: config.local_path.join("tools").join(&marker_name),
                legacy: Some(config.base_path.join("build").join(&marker_name)),
            };
            download_source_subdir(
                install,
                &config.local_dir(),
                &release,
                YAXUNIT_SOURCE_PREFIX,
                &path,
                &marker,
                force,
            )?;
            Ok(vec![destination(
                "yaxunit",
                &release,
                path,
                "source-set tests",
            )])
        }
        ToolExtensionInstallMode::Artifacts => {
            let asset = release.required_asset("YAxUnit", ".cfe")?;
            let path = tools_dir.join(&asset.name);
            download_asset_file(install, asset, &path, force)?;
            Ok(vec![destination("yaxunit", &release, path, "artifact")])
        }
    }
}

fn download_vanessa(
    install: &mut Installation<'_>,
    tools_dir: &Path,
    channel: ToolReleaseChannel,
    force: bool,
) -> Result<Vec<ToolDownloadDestination>, AppError> {
    let release = match channel {
        ToolReleaseChannel::Latest => fetch_latest_release(install.context, VANESSA_REPO)?,
        ToolReleaseChannel::NewestIncludingPrerelease => {
            fetch_newest_release_including_prerelease(install.context, VANESSA_REPO)?
        }
    };
    let asset = release.required_asset("vanessa-automation-single", ".zip")?;
    let path = tools_dir.join("vanessa-automation-single.epf");
    download_single_file_from_zip(
        install,
        asset,
        "vanessa-automation-single.epf",
        &path,
        force,
    )?;
    Ok(vec![destination(
        "vanessa-automation-single",
        &release,
        path,
        "tools.va.epf_path",
    )])
}

fn download_client_mcp(
    install: &mut Installation<'_>,
    config: &AppConfig,
    tools_dir: &Path,
    mode: ToolExtensionInstallMode,
    force: bool,
) -> Result<Vec<ToolDownloadDestination>, AppError> {
    if mode == ToolExtensionInstallMode::Artifacts
        && config.push_provider_with_tool_extension() != Some(Provider::Designer)
    {
        return Err(AppError::Validation(
            "`tools download client-mcp` needs the Designer as the push provider because client_mcp.cfe is registered as a tool extension artifact; use `tools download client-mcp --sources` when providers.push names another executor"
                .to_owned(),
        ));
    }

    let release = fetch_latest_release(install.context, CLIENT_MCP_REPO)?;
    match mode {
        ToolExtensionInstallMode::Sources => {
            let path = tools_dir
                .join("onec-client-mcp-devkit")
                .join("exts")
                .join("client-mcp");
            let marker = SourceMarker {
                path: source_download_marker_path(&path),
                legacy: None,
            };
            download_source_subdir(
                install,
                &config.local_dir(),
                &release,
                CLIENT_MCP_SOURCE_PREFIX,
                &path,
                &marker,
                force,
            )?;
            Ok(vec![destination(
                "onec-client-mcp-devkit",
                &release,
                path,
                "tools.client_mcp.extension.source",
            )])
        }
        ToolExtensionInstallMode::Artifacts => {
            let asset = release.required_asset("client_mcp", ".cfe")?;
            let path = tools_dir.join(&asset.name);
            download_asset_file(install, asset, &path, force)?;
            Ok(vec![destination(
                "onec-client-mcp-devkit",
                &release,
                path,
                "tools.client_mcp.extension.artifact",
            )])
        }
    }
}

/// A transfer carries no overall budget: what bounds it is silence on the socket.
///
/// Bytes on a network stream are a real liveness signal, unlike a 1C platform process that
/// legitimately says nothing for minutes, so the download client ends a stalled transfer on
/// its own read-idle timeout. A wall-clock budget here would only cut healthy transfers of
/// large archives short. See DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE.
const TRANSFER_IS_BOUNDED_BY_SILENCE: Option<Duration> = None;

fn fetch_latest_release(context: &ExecutionContext, repo: &str) -> Result<GitHubRelease, AppError> {
    let base = release_base_url();
    let url = format!("{base}/repos/{repo}/releases/latest");
    debug!(repo, url = %url, "fetching latest tool release");
    let cancellation = context.cancellation();
    // Отказ загрузки — отказ выполнения, её отмена — отмена: различает их `From`.
    let text = download::get_text(&url, TRANSFER_IS_BOUNDED_BY_SILENCE, &cancellation).map_err(
        |error| {
            AppError::from(error).with_context(format!("failed to fetch latest release {repo}"))
        },
    )?;
    serde_json::from_str::<GitHubRelease>(&text).map_err(|error| {
        AppError::Runtime(format!("failed to parse latest release {repo}: {error}"))
    })
}

/// Сколько выпусков просить за страницу: больше GitHub не отдаёт.
const RELEASES_PER_PAGE: usize = 100;

/// Предел страниц списка выпусков — защита от сервера, который отдаёт полные страницы
/// без конца; у реальных репозиториев инструментов выпусков на порядки меньше.
const RELEASES_MAX_PAGES: usize = 50;

/// Выпуск с наибольшей версией среди всех опубликованных выпусков, pre-release тоже.
///
/// `releases/latest` pre-release не отдаёт никогда, поэтому по явной просьбе взять
/// pre-release выбор идёт по списку выпусков со всех его страниц (#160): черновики
/// пропускаются, теги сравниваются как версии — покомпонентно числами, а не строками.
/// Тег, который не читается как версия, в выборе не участвует.
fn fetch_newest_release_including_prerelease(
    context: &ExecutionContext,
    repo: &str,
) -> Result<GitHubRelease, AppError> {
    let base = release_base_url();
    let cancellation = context.cancellation();
    let mut releases = Vec::new();
    let mut complete = false;
    for page in 1..=RELEASES_MAX_PAGES {
        let url = format!("{base}/repos/{repo}/releases?per_page={RELEASES_PER_PAGE}&page={page}");
        debug!(repo, url = %url, "fetching tool release list page");
        let text = download::get_text(&url, TRANSFER_IS_BOUNDED_BY_SILENCE, &cancellation)
            .map_err(|error| {
                AppError::from(error).with_context(format!("failed to fetch releases of {repo}"))
            })?;
        let batch = serde_json::from_str::<Vec<GitHubRelease>>(&text).map_err(|error| {
            AppError::Runtime(format!("failed to parse releases of {repo}: {error}"))
        })?;
        let last_page = batch.len() < RELEASES_PER_PAGE;
        releases.extend(batch);
        if last_page {
            complete = true;
            break;
        }
    }
    // Выбор из неполного списка мог бы молча пропустить наибольшую версию.
    if !complete {
        return Err(AppError::Runtime(format!(
            "release list of {repo} did not end within {RELEASES_MAX_PAGES} pages of \
             {RELEASES_PER_PAGE} releases; the newest release cannot be chosen"
        )));
    }
    select_newest_release(releases).ok_or_else(|| {
        AppError::Runtime(format!(
            "repository {repo} has no published release with a numeric version tag"
        ))
    })
}

/// Наибольший по версии опубликованный выпуск, pre-release тоже; черновики пропускаются,
/// флаг latest не учитывается. При равных версиях берётся первый в выдаче.
fn select_newest_release(releases: Vec<GitHubRelease>) -> Option<GitHubRelease> {
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            ReleaseVersion::parse(&release.tag_name).map(|version| (version, release))
        })
        .reduce(|best, candidate| {
            if candidate.0 > best.0 {
                candidate
            } else {
                best
            }
        })
        .map(|(_, release)| release)
}

/// Версия выпуска: компоненты тега через точку, сравниваются покомпонентно как числа.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ReleaseVersion(Vec<u64>);

impl ReleaseVersion {
    /// Каждый компонент — неотрицательное целое; ведущая `v` допустима. `1.2.043.42`
    /// читается как `[1, 2, 43, 42]` и больше `1.2.043.9`.
    fn parse(tag: &str) -> Option<Self> {
        let tag = tag.trim();
        let digits = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
        digits
            .split('.')
            .map(|component| {
                // Цифры проверяются вручную: `parse::<u64>()` принимает ведущий `+`.
                if component.is_empty() || !component.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                component.parse::<u64>().ok()
            })
            .collect::<Option<Vec<_>>>()
            .map(Self)
    }
}

fn release_base_url() -> String {
    std::env::var("V8TR_GITHUB_API_BASE_URL")
        .unwrap_or_else(|_| "https://api.github.com".to_owned())
        .trim_end_matches('/')
        .to_owned()
}

fn download_asset_file(
    install: &mut Installation<'_>,
    asset: &GitHubAsset,
    target_path: &Path,
    force: bool,
) -> Result<(), AppError> {
    let expected = DownloadPath::observe(target_path)?;
    let marker_path = file_download_marker_path(target_path);
    let marker = DownloadPath::observe(&marker_path)?;
    if !should_download_file(target_path, force)? {
        return Ok(());
    }
    debug!(
        asset = %asset.name,
        url = %asset.browser_download_url,
        path = %target_path.display(),
        "downloading tool asset"
    );
    let cancellation = install.context.cancellation();
    let bytes = download::get_bytes(
        &asset.browser_download_url,
        TRANSFER_IS_BOUNDED_BY_SILENCE,
        &cancellation,
    )
    .map_err(|error| {
        AppError::from(error).with_context(format!("failed to download asset '{}'", asset.name))
    })?;
    if verify_asset_digest(&asset.name, asset.digest.as_deref(), &bytes)?
        == DigestVerdict::NotPublished
    {
        tracing::warn!(
            asset = %asset.name,
            "release publishes no checksum for this asset; integrity is unverified"
        );
    }
    publish_file_bytes_with_marker(install, &bytes, &expected, &marker, force)
}

fn download_single_file_from_zip(
    install: &mut Installation<'_>,
    asset: &GitHubAsset,
    file_name: &str,
    target_path: &Path,
    force: bool,
) -> Result<(), AppError> {
    let expected = DownloadPath::observe(target_path)?;
    let marker_path = file_download_marker_path(target_path);
    let marker = DownloadPath::observe(&marker_path)?;
    if !should_download_file(target_path, force)? {
        return Ok(());
    }
    debug!(
        asset = %asset.name,
        url = %asset.browser_download_url,
        file_name,
        path = %target_path.display(),
        "downloading tool archive asset"
    );
    let cancellation = install.context.cancellation();
    let bytes = download::get_bytes(
        &asset.browser_download_url,
        TRANSFER_IS_BOUNDED_BY_SILENCE,
        &cancellation,
    )
    .map_err(|error| {
        AppError::from(error).with_context(format!("failed to download asset '{}'", asset.name))
    })?;
    if verify_asset_digest(&asset.name, asset.digest.as_deref(), &bytes)?
        == DigestVerdict::NotPublished
    {
        tracing::warn!(
            asset = %asset.name,
            "release publishes no checksum for this asset; integrity is unverified"
        );
    }
    let file = find_file_in_zip(&bytes, file_name)?;
    publish_file_bytes_with_marker(install, &file, &expected, &marker, force)
}

/// Метка управляемого каталога исходников: где её писать и где признать метку прежних версий.
struct SourceMarker {
    path: PathBuf,
    legacy: Option<PathBuf>,
}

impl SourceMarker {
    /// Каталог уже помечен раннером: новой меткой или прежней.
    fn exists(&self) -> bool {
        self.path.exists() || self.legacy.as_deref().is_some_and(Path::exists)
    }
}

fn download_source_subdir(
    install: &mut Installation<'_>,
    local: &crate::support::local_dir::LocalDir,
    release: &GitHubRelease,
    source_prefix: &str,
    target_path: &Path,
    marker: &SourceMarker,
    force: bool,
) -> Result<(), AppError> {
    let marker_path = marker.path.as_path();
    let expected = DownloadPath::observe(target_path)?;
    let expected_marker = DownloadPath::observe(marker_path)?;
    if !should_download_source_dir(target_path, marker, force)? {
        return Ok(());
    }
    let archive_url = source_archive_url(release);
    debug!(
        tag = %release.tag_name,
        url = %archive_url,
        source_prefix,
        path = %target_path.display(),
        "downloading tool source archive"
    );
    let cancellation = install.context.cancellation();
    let bytes = download::get_bytes(&archive_url, TRANSFER_IS_BOUNDED_BY_SILENCE, &cancellation)
        .map_err(|error| {
            AppError::from(error)
                .with_context(format!("failed to download source archive '{archive_url}'"))
        })?;
    expected.check()?;
    if let Some(parent) = target_path.parent() {
        ensure_dir(parent).map_err(io_error("failed to create target parent dir"))?;
    }
    let staged = target_path.with_extension(format!("download-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&staged).map_err(io_error("failed to create staged source dir"))?;
    let stage = DownloadPath::observe(&staged)?;
    let mut publish = || {
        extract_zip_subdir(&bytes, source_prefix, &staged)?;
        expected.check()?;
        if !should_download_source_dir(target_path, marker, force)? {
            return Err(AppError::Validation(format!(
                "download target already exists: {}",
                target_path.display()
            )));
        }
        // Метка под `localPath` — первый писатель в него: каталог заводится со своим `.gitignore`.
        expected_marker.check()?;
        local.prepare_for(marker_path).map_err(io_error(
            "failed to prepare localPath for the download marker",
        ))?;
        install.publish(&expected, &stage, Some(&expected_marker), || {
            replace_dir_atomically(
                &staged,
                target_path,
                &uuid::Uuid::new_v4().to_string(),
                "tools-download",
                ".tools-download-backup",
            )
            .map(|outcome| outcome.cleanup_warning)
        })
    };
    publish().inspect_err(|_| stage.cleanup(&mut install.warnings))
}

fn find_file_in_zip(bytes: &[u8], file_name: &str) -> Result<Vec<u8>, AppError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| AppError::Runtime(format!("failed to read zip archive: {error}")))?;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|error| AppError::Runtime(format!("failed to read zip entry: {error}")))?;
        if !file.is_file() {
            continue;
        }
        let Some(name) = Path::new(file.name())
            .file_name()
            .and_then(|name| name.to_str())
        else {
            continue;
        };
        if name == file_name {
            let mut bytes = Vec::new();
            io::copy(&mut file, &mut bytes).map_err(|error| {
                AppError::Runtime(format!("failed to extract zip entry: {error}"))
            })?;
            return Ok(bytes);
        }
    }
    Err(AppError::Runtime(format!(
        "zip archive does not contain {file_name}"
    )))
}

fn extract_zip_subdir(
    bytes: &[u8],
    source_prefix: &str,
    target_path: &Path,
) -> Result<(), AppError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| AppError::Runtime(format!("failed to read zip archive: {error}")))?;
    let mut extracted = false;
    for index in 0..archive.len() {
        let mut file = archive
            .by_index(index)
            .map_err(|error| AppError::Runtime(format!("failed to read zip entry: {error}")))?;
        let Some(relative) = zip_relative_path(file.name(), source_prefix) else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = target_path.join(relative);
        if file.is_dir() {
            ensure_dir(&target).map_err(io_error("failed to create extracted dir"))?;
        } else {
            if let Some(parent) = target.parent() {
                ensure_dir(parent).map_err(io_error("failed to create extracted parent dir"))?;
            }
            let mut output =
                File::create(&target).map_err(io_error("failed to create extracted file"))?;
            io::copy(&mut file, &mut output).map_err(io_error("failed to extract zip file"))?;
            extracted = true;
        }
    }
    if !extracted {
        return Err(AppError::Runtime(format!(
            "source archive does not contain {source_prefix}"
        )));
    }
    Ok(())
}

fn zip_relative_path(name: &str, source_prefix: &str) -> Option<PathBuf> {
    let mut parts = name.splitn(2, '/');
    let _root = parts.next()?;
    let inner = parts.next().unwrap_or_default();
    let relative = inner.strip_prefix(source_prefix)?;
    if relative.contains('\\') {
        return None;
    }
    let mut safe = PathBuf::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(value) => safe.push(value),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(safe)
}

fn publish_bytes(
    install: &mut Installation<'_>,
    bytes: &[u8],
    target: &DownloadPath<'_>,
    marker: Option<&DownloadPath<'_>>,
) -> Result<(), AppError> {
    target.check()?;
    if let Some(parent) = target.path.parent() {
        ensure_dir(parent).map_err(io_error("failed to create target parent dir"))?;
    }
    let staged = target
        .path
        .with_extension(format!("download-{}", uuid::Uuid::new_v4()));
    let stage = DownloadPath::write_new(&staged, bytes, &mut install.warnings)?;
    install
        .publish(target, &stage, marker, || {
            publish_file_atomically(&staged, target.path)
        })
        .inspect_err(|_| stage.cleanup(&mut install.warnings))
}

fn publish_file_bytes_with_marker(
    install: &mut Installation<'_>,
    bytes: &[u8],
    target: &DownloadPath<'_>,
    marker: &DownloadPath<'_>,
    force: bool,
) -> Result<(), AppError> {
    target.check()?;
    if !should_download_file(target.path, force)? {
        return Err(AppError::Validation(format!(
            "download target already exists: {}",
            target.path.display()
        )));
    }
    publish_bytes(install, bytes, target, Some(marker))
}

fn should_download_file(path: &Path, force: bool) -> Result<bool, AppError> {
    if path.exists() && path.is_dir() {
        return Err(AppError::Validation(format!(
            "download target is a directory: {}",
            path.display()
        )));
    }
    if !path.exists() {
        return Ok(true);
    }
    if force && !file_download_marker_path(path).exists() {
        return Err(AppError::Validation(format!(
            "download target already exists and is not managed by v8-runner: {}",
            path.display()
        )));
    }
    Ok(force)
}

fn should_download_source_dir(
    path: &Path,
    marker: &SourceMarker,
    force: bool,
) -> Result<bool, AppError> {
    if !path.exists() {
        return Ok(true);
    }
    if !path.is_dir() {
        return Err(AppError::Validation(format!(
            "download target is not a directory: {}",
            path.display()
        )));
    }
    if !marker.exists() {
        return Err(AppError::Validation(format!(
            "download target already exists and is not managed by v8-runner: {}",
            path.display()
        )));
    }
    Ok(force)
}

fn source_download_marker_path(path: &Path) -> PathBuf {
    sidecar_download_marker_path(path)
}

fn file_download_marker_path(path: &Path) -> PathBuf {
    sidecar_download_marker_path(path)
}

fn sidecar_download_marker_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_owned());
    parent.join(format!(".{name}{DOWNLOAD_MARKER_FILE}"))
}

fn relative_path(root: &Path, path: &Path) -> String {
    // Оба пути сводятся к одному виду: каталог конфига и `workPath` могут прийти один как
    // написан, другой раскрытым по ссылкам (на macOS `/var` — это `/private/var`).
    let root = &resolved_path(root);
    let path = &resolved_path(path);
    if let Some(relative) = path
        .strip_prefix(root)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
    {
        return relative.display().to_string();
    }

    let root_components = normalized_components(root);
    let path_components = normalized_components(path);
    let common_len = root_components
        .iter()
        .zip(path_components.iter())
        .take_while(|(left, right)| left == right)
        .count();

    let mut relative = PathBuf::new();
    for _ in common_len..root_components.len() {
        relative.push("..");
    }
    for component in &path_components[common_len..] {
        relative.push(component);
    }

    if relative.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        relative.display().to_string()
    }
}

/// Путь с разрешёнными ссылками по ближайшему существующему предку и без префикса `\?\`.
fn resolved_path(path: &Path) -> PathBuf {
    let normal = crate::support::path::lexically_normal_absolute(path);
    crate::support::path::normalize_windows_verbatim_path(
        &crate::support::path::nearest_existing_canonical_path(&normal).unwrap_or(normal),
    )
}

fn normalized_components(path: &Path) -> Vec<OsString> {
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => components.push(prefix.as_os_str().to_os_string()),
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => match components.last() {
                Some(last) if last != ".." => {
                    components.pop();
                }
                _ => components.push(OsString::from("..")),
            },
            Component::Normal(part) => components.push(part.to_os_string()),
        }
    }
    components
}

fn render_yaxunit_source_set(config_path: &Path) -> Result<Option<String>, AppError> {
    let content = fs::read_to_string(config_path).map_err(io_error("failed to read config"))?;
    let root: serde_yaml::Value = serde_yaml::from_str(&content)
        .map_err(|error| AppError::Runtime(format!("failed to parse config YAML: {error}")))?;
    let mapping = root
        .as_mapping()
        .ok_or_else(|| AppError::Validation("expected a YAML mapping at config root".to_owned()))?;
    let key = serde_yaml::Value::String("source-set".to_owned());
    let source_sets = mapping
        .get(&key)
        .and_then(serde_yaml::Value::as_sequence)
        .ok_or_else(|| AppError::Validation("config must contain source-set list".to_owned()))?;
    if source_sets
        .iter()
        .any(|item| yaml_field_eq(item, "name", "tests"))
    {
        return Ok(None);
    }

    let rendered = insert_yaxunit_source_set_text(&content)?;
    Ok(Some(rendered))
}

fn validate_yaxunit_source_set_config(config_path: &Path) -> Result<(), AppError> {
    let content = fs::read_to_string(config_path).map_err(io_error("failed to read config"))?;
    let root: serde_yaml::Value = serde_yaml::from_str(&content)
        .map_err(|error| AppError::Runtime(format!("failed to parse config YAML: {error}")))?;
    let mapping = root
        .as_mapping()
        .ok_or_else(|| AppError::Validation("expected a YAML mapping at config root".to_owned()))?;
    let source_sets = mapping
        .get(serde_yaml::Value::String("source-set".to_owned()))
        .and_then(serde_yaml::Value::as_sequence)
        .ok_or_else(|| AppError::Validation("config must contain source-set list".to_owned()))?;
    for source_set in source_sets
        .iter()
        .filter(|item| yaml_field_eq(item, "name", "tests"))
    {
        let is_expected = yaml_field_eq(source_set, "type", "EXTENSION")
            && yaml_field_eq(source_set, "path", "tests");
        if !is_expected {
            return Err(AppError::Validation(
                "source-set 'tests' already exists but does not match tools download contract: expected type=EXTENSION and path=tests"
                    .to_owned(),
            ));
        }
    }
    Ok(())
}

fn insert_yaxunit_source_set_text(content: &str) -> Result<String, AppError> {
    let source_set_start = content
        .lines()
        .position(|line| line.trim_end() == "source-set:")
        .ok_or_else(|| {
            AppError::Validation(
                "config source-set list must use block style before tools download can update it"
                    .to_owned(),
            )
        })?;

    let mut insertion_offset = content.len();
    let mut offset = 0usize;
    for (index, line) in content.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += line.len();
        if index <= source_set_start {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let is_top_level = line
            .chars()
            .next()
            .is_some_and(|first| !first.is_whitespace());
        if is_top_level {
            insertion_offset = line_start;
            break;
        }
    }

    let mut rendered = String::with_capacity(content.len() + 64);
    rendered.push_str(&content[..insertion_offset]);
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered.push_str("  - name: tests\n    type: EXTENSION\n    path: tests\n");
    rendered.push_str(&content[insertion_offset..]);
    Ok(rendered)
}

fn render_vanessa_local_overlay(
    path: &Path,
    destinations: &[ToolDownloadDestination],
) -> Result<String, AppError> {
    let mut root = read_local_overlay(path)?;
    let vanessa_path = destinations
        .iter()
        .find(|destination| destination.tool == "vanessa-automation-single")
        .ok_or_else(|| AppError::Runtime("missing Vanessa download destination".to_owned()))?
        .path
        .clone();
    let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let vanessa_path = relative_path(config_dir, &vanessa_path);

    let root_mapping = root.as_mapping_mut().ok_or_else(|| {
        AppError::Validation("expected a YAML mapping at local config root".to_owned())
    })?;
    let tools = ensure_mapping(root_mapping, "tools")?;
    let va = ensure_mapping(tools, "va")?;
    va.insert(
        serde_yaml::Value::String("epf_path".to_owned()),
        serde_yaml::Value::String(vanessa_path),
    );
    render_local_overlay(root)
}

fn render_client_mcp_local_overlay(
    path: &Path,
    destinations: &[ToolDownloadDestination],
    mode: ToolExtensionInstallMode,
) -> Result<String, AppError> {
    let mut root = read_local_overlay(path)?;
    let client_path = destinations
        .iter()
        .find(|destination| destination.tool == "onec-client-mcp-devkit")
        .ok_or_else(|| AppError::Runtime("missing client MCP download destination".to_owned()))?
        .path
        .clone();
    let config_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let client_path = relative_path(config_dir, &client_path);

    let root_mapping = root.as_mapping_mut().ok_or_else(|| {
        AppError::Validation("expected a YAML mapping at local config root".to_owned())
    })?;
    let tools = ensure_mapping(root_mapping, "tools")?;
    let client_mcp = ensure_mapping(tools, "client_mcp")?;
    let mut extension = serde_yaml::Mapping::new();
    extension.insert(
        serde_yaml::Value::String("name".to_owned()),
        serde_yaml::Value::String("client_mcp".to_owned()),
    );
    match mode {
        ToolExtensionInstallMode::Sources => {
            let mut source = serde_yaml::Mapping::new();
            source.insert(
                serde_yaml::Value::String("path".to_owned()),
                serde_yaml::Value::String(client_path.clone()),
            );
            source.insert(
                serde_yaml::Value::String("format".to_owned()),
                serde_yaml::Value::String("EDT".to_owned()),
            );
            extension.insert(
                serde_yaml::Value::String("source".to_owned()),
                serde_yaml::Value::Mapping(source),
            );
        }
        ToolExtensionInstallMode::Artifacts => {
            let mut artifact = serde_yaml::Mapping::new();
            artifact.insert(
                serde_yaml::Value::String("path".to_owned()),
                serde_yaml::Value::String(client_path),
            );
            extension.insert(
                serde_yaml::Value::String("artifact".to_owned()),
                serde_yaml::Value::Mapping(artifact),
            );
        }
    }
    client_mcp.insert(
        serde_yaml::Value::String("extension".to_owned()),
        serde_yaml::Value::Mapping(extension),
    );

    render_local_overlay(root)
}

fn read_local_overlay(path: &Path) -> Result<serde_yaml::Value, AppError> {
    let mut root = if path.exists() {
        let content = fs::read_to_string(path).map_err(io_error("failed to read local config"))?;
        serde_yaml::from_str::<serde_yaml::Value>(&content).map_err(|error| {
            AppError::Runtime(format!("failed to parse local config YAML: {error}"))
        })?
    } else {
        serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
    };
    if root.is_null() {
        root = serde_yaml::Value::Mapping(serde_yaml::Mapping::new());
    }
    Ok(root)
}

fn render_local_overlay(root: serde_yaml::Value) -> Result<String, AppError> {
    let mut rendered = serde_yaml::to_string(&root).map_err(|error| {
        AppError::Runtime(format!("failed to render local config YAML: {error}"))
    })?;
    rendered = with_local_schema_modeline(&rendered);
    Ok(rendered)
}

fn ensure_mapping<'a>(
    parent: &'a mut serde_yaml::Mapping,
    key: &str,
) -> Result<&'a mut serde_yaml::Mapping, AppError> {
    let key_value = serde_yaml::Value::String(key.to_owned());
    if !parent.contains_key(&key_value) {
        parent.insert(
            key_value.clone(),
            serde_yaml::Value::Mapping(serde_yaml::Mapping::new()),
        );
    }
    parent
        .get_mut(&key_value)
        .and_then(serde_yaml::Value::as_mapping_mut)
        .ok_or_else(|| {
            AppError::Validation(format!("local config field '{key}' must be a mapping"))
        })
}

fn yaml_field_eq(value: &serde_yaml::Value, field: &str, expected: &str) -> bool {
    value
        .as_mapping()
        .and_then(|mapping| mapping.get(serde_yaml::Value::String(field.to_owned())))
        .and_then(serde_yaml::Value::as_str)
        == Some(expected)
}

fn with_local_schema_modeline(content: &str) -> String {
    let content = content
        .lines()
        .filter(|line| {
            !line
                .trim_start()
                .starts_with("# yaml-language-server: $schema=")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut rendered = format!("{LOCAL_CONFIG_SCHEMA_MODEL_LINE}\n{content}");
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered
}

fn destination(
    tool: &str,
    release: &GitHubRelease,
    path: PathBuf,
    config: &str,
) -> ToolDownloadDestination {
    ToolDownloadDestination {
        tool: tool.to_owned(),
        tag: release.tag_name.clone(),
        source: release.html_url.clone(),
        path,
        config: config.to_owned(),
    }
}

fn mode_label(mode: ToolExtensionInstallMode) -> &'static str {
    match mode {
        ToolExtensionInstallMode::Sources => "sources",
        ToolExtensionInstallMode::Artifacts => "artifacts",
    }
}

fn download_mode_label(target: ToolDownloadTarget, mode: ToolExtensionInstallMode) -> &'static str {
    match target {
        ToolDownloadTarget::VanessaAutomationSingle => "epf",
        ToolDownloadTarget::Yaxunit | ToolDownloadTarget::ClientMcp => mode_label(mode),
    }
}

fn target_label(target: ToolDownloadTarget) -> &'static str {
    match target {
        ToolDownloadTarget::Yaxunit => "yaxunit",
        ToolDownloadTarget::VanessaAutomationSingle => "vanessa",
        ToolDownloadTarget::ClientMcp => "client-mcp",
    }
}

fn source_archive_url(release: &GitHubRelease) -> String {
    let Some(rest) = release
        .zipball_url
        .strip_prefix("https://api.github.com/repos/")
    else {
        return release.zipball_url.clone();
    };
    let Some((repo, tag)) = rest.split_once("/zipball/") else {
        return release.zipball_url.clone();
    };
    format!("https://codeload.github.com/{repo}/zip/refs/tags/{tag}")
}

fn io_error(context: &'static str) -> impl FnOnce(io::Error) -> AppError {
    move |error| AppError::Runtime(format!("{context}: {error}"))
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    assets: Vec<GitHubAsset>,
    zipball_url: String,
    /// Черновик: публичный API их не отдаёт, но если отдал — это не выпуск.
    #[serde(default)]
    draft: bool,
}

impl GitHubRelease {
    fn required_asset(
        &self,
        name_contains: &str,
        extension: &str,
    ) -> Result<&GitHubAsset, AppError> {
        self.assets
            .iter()
            .find(|asset| asset.name.contains(name_contains) && asset.name.ends_with(extension))
            .ok_or_else(|| {
                AppError::Runtime(format!(
                    "release '{}' does not contain asset matching '*{}*{}'",
                    self.tag_name, name_contains, extension
                ))
            })
    }
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    #[serde(default)]
    id: Option<u64>,
    name: String,
    browser_download_url: String,
    /// Контрольная сумма ассета, как её публикует GitHub: `sha256:<hex>`. Поля может не
    /// быть у старого выпуска — тогда сверять нечего, и об этом говорят прямо, а не
    /// выдают отсутствие проверки за успешную.
    #[serde(default)]
    digest: Option<String>,
}

/// Итог сверки скачанного с опубликованной суммой.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DigestVerdict {
    /// Сумма опубликована и совпала.
    Matched,
    /// Суммы у выпуска нет: неизвестность названа отдельно, а не сведена к совпадению.
    NotPublished,
}

/// Сверяет скачанное с суммой, опубликованной рядом с ассетом.
///
/// Расширение `.cfe` после загрузки попадает в информационную базу как исполняемый код
/// 1С, поэтому подмена содержимого по пути — не абстракция. Формат суммы задаёт GitHub:
/// `sha256:<hex>`; незнакомый алгоритм — отказ, а не пропуск.
fn verify_asset_digest(
    name: &str,
    digest: Option<&str>,
    bytes: &[u8],
) -> Result<DigestVerdict, AppError> {
    let Some(digest) = digest else {
        return Ok(DigestVerdict::NotPublished);
    };
    verify_asset_sha256(name, digest, &sha256(bytes))
}

fn verify_asset_sha256(name: &str, digest: &str, actual: &str) -> Result<DigestVerdict, AppError> {
    let algorithm_len = "sha256:".len();
    let expected = digest
        .get(..algorithm_len)
        .filter(|prefix| prefix.eq_ignore_ascii_case("sha256:"))
        .map(|_| &digest[algorithm_len..]);
    let Some(expected) = expected else {
        return Err(AppError::Runtime(format!(
            "asset '{name}' carries a digest in an unsupported form: {digest}"
        )));
    };
    if actual.eq_ignore_ascii_case(expected.trim()) {
        Ok(DigestVerdict::Matched)
    } else {
        Err(AppError::Runtime(format!(
            "asset '{name}' does not match its published sha256: expected {expected}, got {actual}"
        )))
    }
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::{verify_asset_digest, DigestVerdict};
    #[test]
    fn a_standalone_file_reports_deferred_cancellation_without_a_settings_write() {
        use crate::use_cases::context::{CommandName, ExecutionContext};
        let token = tokio_util::sync::CancellationToken::new();
        let context =
            ExecutionContext::cli(CommandName::ToolsDownload).with_cancellation(token.clone());
        let mut install = super::Installation {
            context: &context,
            warnings: vec![],
            deferred: None,
        };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tool.cfe");
        std::fs::write(&path, b"old").unwrap();
        let expected = super::DownloadPath::observe(&path).unwrap();
        let staged = root.path().join("staged");
        std::fs::write(&staged, b"new").unwrap();
        install
            .publish(
                &expected,
                &super::DownloadPath::observe(&staged).unwrap(),
                None,
                || {
                    token.cancel();
                    super::publish_file_atomically(&staged, &path)
                },
            )
            .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"new");
        let warnings = install.finish();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("tools download"), "{warnings:?}");
    }

    #[test]
    fn installation_reports_cleanup_and_deferred_cancellation_once() {
        use crate::use_cases::context::{CommandName, ExecutionContext};
        let token = tokio_util::sync::CancellationToken::new();
        let context =
            ExecutionContext::cli(CommandName::ToolsDownload).with_cancellation(token.clone());
        let mut install = super::Installation {
            context: &context,
            warnings: vec![],
            deferred: None,
        };
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("tests");
        let expected = super::DownloadPath::observe(&dir).unwrap();
        install
            .publish(
                &expected,
                &super::DownloadPath::observe(root.path()).unwrap(),
                None,
                || {
                    std::fs::create_dir(&dir)?;
                    token.cancel();
                    Ok(Some("directory cleanup failed".to_owned()))
                },
            )
            .unwrap();
        let config = root.path().join("v8project.yaml");
        let expected = super::DownloadPath::observe(&config).unwrap();
        super::publish_bytes(&mut install, b"updated", &expected, None).unwrap();
        assert_eq!(std::fs::read(config).unwrap(), b"updated");
        let warnings = install.finish();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(warnings[0], "directory cleanup failed");
        assert!(warnings[1].contains("tools download"), "{warnings:?}");
    }

    #[test]
    fn a_replaced_yaml_is_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("v8project.yaml");
        std::fs::write(&path, "old").unwrap();
        let expected = super::DownloadPath::observe(&path).unwrap();
        std::fs::rename(&path, root.path().join("previous")).unwrap();
        std::fs::write(&path, "new").unwrap();
        assert!(expected.check().is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "new");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_replaced_download_parent_preserves_foreign_stages_and_markers() {
        use crate::use_cases::context::{CommandName, ExecutionContext};
        use std::fs;

        for redirect in [false, true] {
            for directory in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let parent = root.path().join("tools");
                let saved = root.path().join("saved");
                let foreign = root.path().join("foreign");
                fs::create_dir(&parent).unwrap();
                let path = parent.join("missing");
                let target = super::DownloadPath::observe(&path).unwrap();
                let marker_path = super::sidecar_download_marker_path(&path);
                let marker = super::DownloadPath::observe(&marker_path).unwrap();
                let staged = parent.join("stage");
                let write_stage = |bytes: &[u8]| {
                    if directory {
                        fs::create_dir(&staged).unwrap();
                        fs::write(staged.join("data"), bytes).unwrap();
                    } else {
                        fs::write(&staged, bytes).unwrap();
                    }
                };
                write_stage(b"ours");
                let stage = super::DownloadPath::observe(&staged).unwrap();
                let context = ExecutionContext::cli(CommandName::ToolsDownload);
                let mut install = super::Installation {
                    context: &context,
                    warnings: vec![],
                    deferred: None,
                };

                let result = install.publish(&target, &stage, Some(&marker), || {
                    assert!(marker_path.is_file());
                    fs::rename(&parent, &saved)?;
                    if redirect {
                        fs::create_dir(&foreign)?;
                        #[cfg(unix)]
                        std::os::unix::fs::symlink(&foreign, &parent)?;
                        #[cfg(windows)]
                        junction::create(&foreign, &parent)?;
                    } else {
                        fs::create_dir(&parent)?;
                    }
                    write_stage(b"foreign");
                    fs::write(&marker_path, b"foreign")?;
                    Err(std::io::Error::other("publication failed"))
                });
                assert!(result.is_err());
                assert!(!path.exists());
                assert!(target.check().is_err());
                assert!(install
                    .publish(&target, &stage, Some(&marker), || {
                        panic!("a changed parent must stop publication")
                    })
                    .is_err());
                stage.cleanup(&mut install.warnings);
                let data = if directory {
                    staged.join("data")
                } else {
                    staged.clone()
                };
                assert_eq!(fs::read(data).unwrap(), b"foreign");
                assert_eq!(fs::read(&marker_path).unwrap(), b"foreign");
                let warnings = install.finish();
                assert_eq!(warnings.len(), 2, "{warnings:?}");
                for skipped in [&marker_path, &staged] {
                    assert!(warnings
                        .iter()
                        .any(|warning| warning.contains(&skipped.display().to_string())));
                }
            }
        }
    }

    #[test]
    fn a_download_allows_new_parents_and_cleans_only_its_own_entries() {
        use crate::use_cases::context::{CommandName, ExecutionContext};
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("missing").join("tools");
        let path = parent.join("tool");
        let target = super::DownloadPath::observe(&path).unwrap();
        let marker_path = super::sidecar_download_marker_path(&path);
        let marker = super::DownloadPath::observe(&marker_path).unwrap();
        fs::create_dir_all(&parent).unwrap();
        let staged = parent.join("stage");
        let context = ExecutionContext::cli(CommandName::ToolsDownload);
        let mut install = super::Installation {
            context: &context,
            warnings: vec![],
            deferred: None,
        };
        let stage =
            super::DownloadPath::write_new(&staged, b"stage", &mut install.warnings).unwrap();
        let result = install.publish(&target, &stage, Some(&marker), || {
            assert!(marker_path.is_file());
            Err(std::io::Error::other("publication failed"))
        });
        assert!(result.is_err());
        stage.cleanup(&mut install.warnings);
        assert!(!marker_path.exists());
        assert!(!staged.exists());
        assert!(install.warnings.is_empty());
        super::publish_bytes(&mut install, b"ready", &target, Some(&marker)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ready");
        assert!(marker_path.is_file());
    }

    /// Отмена загрузки — отмена, а не отказ выполнения: род `cancelled`, и оборванной работы
    /// она не оставляет — файлы ложатся на место только после загрузки (#308).
    #[test]
    fn a_cancelled_download_is_a_cancellation() {
        use crate::support::error::CancelledAt;
        use crate::use_cases::context::{CommandName, ExecutionContext};
        use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};

        let cancellation = tokio_util::sync::CancellationToken::new();
        cancellation.cancel();
        let context =
            ExecutionContext::cli(CommandName::ToolsDownload).with_cancellation(cancellation);

        let error = super::fetch_latest_release(&context, "IngvarConsulting/v8-runner-rust")
            .expect_err("the download was cancelled");

        assert_eq!(error.cancellation(), Some(CancelledAt::Boundary), "{error}");
        assert_eq!(
            UseCaseError::from(error).kind(),
            UseCaseErrorKind::Cancelled(CancelledAt::Boundary)
        );
    }

    /// Расширение после загрузки попадает в информационную базу как исполняемый код 1С,
    /// поэтому сумма, опубликованная рядом с ассетом, сверяется. Её отсутствие названо
    /// отдельным значением, а не сведено к совпадению.
    #[test]
    fn a_published_checksum_is_verified_and_its_absence_is_named() {
        // sha256("v8-runner") — посчитан этим же кодом и закреплён здесь.
        let payload = b"v8-runner";
        let matched =
            verify_asset_digest("x.cfe", None, payload).expect("no digest is not a failure");
        assert_eq!(matched, DigestVerdict::NotPublished);

        let actual = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(payload);
            format!("{:x}", hasher.finalize())
        };
        assert_eq!(
            verify_asset_digest("x.cfe", Some(&format!("sha256:{actual}")), payload)
                .expect("matching digest"),
            DigestVerdict::Matched
        );
        assert_eq!(
            verify_asset_digest(
                "x.cfe",
                Some(&format!("SHA256:{}", actual.to_uppercase())),
                payload
            )
            .expect("case does not matter"),
            DigestVerdict::Matched
        );

        let mismatch = verify_asset_digest("x.cfe", Some("sha256:00"), payload)
            .expect_err("a mismatched asset must be refused");
        assert!(
            mismatch.to_string().contains("does not match"),
            "{mismatch}"
        );

        let unknown = verify_asset_digest("x.cfe", Some("md5:00"), payload)
            .expect_err("an unknown algorithm is a refusal, not a skip");
        assert!(
            unknown.to_string().contains("unsupported form"),
            "{unknown}"
        );
    }

    use super::*;

    #[test]
    fn zip_relative_path_accepts_safe_source_entry() {
        assert_eq!(
            zip_relative_path(
                "bia-technologies-yaxunit/exts/yaxunit/src/Configuration/Configuration.mdo",
                YAXUNIT_SOURCE_PREFIX,
            ),
            Some(PathBuf::from("src/Configuration/Configuration.mdo"))
        );
    }

    #[test]
    fn zip_relative_path_rejects_absolute_and_parent_entries() {
        assert_eq!(
            zip_relative_path("repo/exts/yaxunit//tmp/pwned", YAXUNIT_SOURCE_PREFIX),
            None
        );
        assert_eq!(
            zip_relative_path("repo/exts/yaxunit/../pwned", YAXUNIT_SOURCE_PREFIX),
            None
        );
        assert_eq!(
            zip_relative_path("repo/exts/yaxunit/C:\\temp\\pwned", YAXUNIT_SOURCE_PREFIX,),
            None
        );
    }

    #[test]
    fn source_archive_url_uses_codeload_for_github_zipball() {
        let release = GitHubRelease {
            tag_name: "25.12".to_owned(),
            html_url: "https://github.com/bia-technologies/yaxunit/releases/tag/25.12".to_owned(),
            assets: Vec::new(),
            zipball_url: "https://api.github.com/repos/bia-technologies/yaxunit/zipball/25.12"
                .to_owned(),
            draft: false,
        };

        assert_eq!(
            source_archive_url(&release),
            "https://codeload.github.com/bia-technologies/yaxunit/zip/refs/tags/25.12"
        );
    }

    #[test]
    fn source_archive_url_keeps_test_or_custom_urls() {
        let release = GitHubRelease {
            tag_name: "test".to_owned(),
            html_url: "https://example.invalid/test".to_owned(),
            assets: Vec::new(),
            zipball_url: "http://127.0.0.1:1234/archive.zip".to_owned(),
            draft: false,
        };

        assert_eq!(
            source_archive_url(&release),
            "http://127.0.0.1:1234/archive.zip"
        );
    }

    /// Опубликован выпуск или лежит черновиком.
    #[derive(Clone, Copy)]
    enum Publication {
        Published,
        Draft,
    }

    fn release(tag: &str, publication: Publication) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.to_owned(),
            html_url: format!("https://example.invalid/{tag}"),
            assets: Vec::new(),
            zipball_url: String::new(),
            draft: matches!(publication, Publication::Draft),
        }
    }

    fn version(tag: &str) -> Option<ReleaseVersion> {
        ReleaseVersion::parse(tag)
    }

    /// Версии сравниваются числами покомпонентно, а не строками (#160).
    #[test]
    fn release_versions_compare_numerically_by_component() {
        assert_eq!(
            version("1.2.043.42"),
            Some(ReleaseVersion(vec![1, 2, 43, 42]))
        );
        assert_eq!(version("v0.6.4"), Some(ReleaseVersion(vec![0, 6, 4])));
        assert!(version("1.2.043.42") > version("1.2.043.9"));
        assert_eq!(version("1.2.043.42-rc1"), None);
        assert_eq!(version("nightly"), None);
        assert_eq!(version("1..2"), None);
        assert_eq!(version("+1.2"), None);

        let picked = select_newest_release(vec![
            release("1.2.043.9", Publication::Published),
            release("1.2.045.1", Publication::Draft),
            release("nightly", Publication::Published),
            release("1.2.043.42", Publication::Published),
            release("1.2.043.1", Publication::Published),
        ])
        .expect("a published release is present");
        assert_eq!(picked.tag_name, "1.2.043.42");
        assert!(select_newest_release(vec![release("2.0.0", Publication::Draft)]).is_none());

        // Равные версии: берётся первый в выдаче.
        let first = select_newest_release(vec![
            release("v1.0", Publication::Published),
            release("1.0", Publication::Published),
        ])
        .expect("a published release is present");
        assert_eq!(first.tag_name, "v1.0");
    }
}
