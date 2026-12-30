//! Fetch a caller-selected release asset into a cache independent of the project.
use std::fs::{self, OpenOptions};
use std::io::{self, Cursor, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use url::Url;
use zip::ZipArchive;

use super::{
    release_base_url, sha256, verify_asset_sha256, GitHubAsset, GitHubRelease,
    TRANSFER_IS_BOUNDED_BY_SILENCE, VANESSA_REPO, YAXUNIT_REPO,
};
use crate::domain::tools_download::{
    DownloadReason, PinnedDownloadMode, PinnedTool, PinnedToolArtifact, PinnedToolAsset,
    PinnedToolsDownloadResult,
};
use crate::platform::download::{self, DownloadError};
use crate::support::error::AppError;
use crate::support::fs::{
    is_plain_filesystem_entry, open_regular_file_without_following_leaf, publish_new_dir,
    try_acquire_advisory_lock, AdvisoryLockGuard,
};
use crate::support::path::normalize_windows_verbatim_path;
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::interruption::{SafePoint, SafePointCancel};
use crate::use_cases::result::UseCaseError;

pub(crate) mod project;

const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_RECEIPT_BYTES: u64 = 64 * 1024;
const RECEIPT_FILE: &str = "asset.json";
const VANESSA_ARCHIVE: &str = "published.zip";

impl PinnedTool {
    const fn repo(self) -> &'static str {
        match self {
            Self::Vanessa => VANESSA_REPO,
            Self::Yaxunit => YAXUNIT_REPO,
            Self::ClientMcp => super::CLIENT_MCP_REPO,
            Self::BslLanguageServer => "1c-syntax/bsl-language-server",
            Self::BslAnalyzer => "itrous/bsl-analyzer",
        }
    }

    fn asset_name(self, tag: &str) -> String {
        match self {
            Self::Vanessa => format!("vanessa-automation-single.{tag}.zip"),
            Self::Yaxunit => format!("YAxUnit-{tag}.cfe"),
            Self::ClientMcp => self.artifact_name().to_owned(),
            Self::BslLanguageServer => format!(
                "bsl-language-server-{}-exec.jar",
                tag.trim_start_matches('v')
            ),
            Self::BslAnalyzer => match (std::env::consts::OS, std::env::consts::ARCH) {
                ("windows", "x86_64") => "bsl-analyzer-windows-amd64.exe",
                ("linux", "x86_64") => "bsl-analyzer-linux-amd64",
                ("macos", "aarch64") => "bsl-analyzer-darwin-arm64",
                _ => "",
            }
            .to_owned(),
        }
    }

    const fn artifact_name(self) -> &'static str {
        match self {
            Self::Vanessa => "vanessa-automation-single.epf",
            Self::Yaxunit => "YAxUnit.cfe",
            Self::ClientMcp => "client_mcp.cfe",
            Self::BslLanguageServer => "bsl-language-server.jar",
            Self::BslAnalyzer => "bsl-analyzer",
        }
    }
}

pub(crate) struct PinnedToolRequest<'a> {
    pub tool: PinnedTool,
    pub tag: &'a str,
    pub sha256: Option<&'a str>,
    pub project: bool,
    pub offline: bool,
    pub workdir: &'a Path,
}

pub(crate) fn execute(
    context: &ExecutionContext,
    request: &PinnedToolRequest<'_>,
) -> Result<PinnedToolsDownloadResult, AppError> {
    resolve(context, request, None, false)
}

struct VerifiedArtifact {
    asset: PinnedToolAsset,
    sha256: String,
    bytes: Vec<u8>,
}

// A cache hit streams directly to a private stage while the pin is locked.
fn resolve(
    context: &ExecutionContext,
    request: &PinnedToolRequest<'_>,
    stage: Option<&mut fs::File>,
    inspect: bool,
) -> Result<PinnedToolsDownloadResult, AppError> {
    validate(request)?;
    check_cancellation(context, SafePoint::Command)?;
    let digest = request.sha256.map(str::to_ascii_lowercase);
    let asset_name = request.tool.asset_name(request.tag);
    if asset_name.is_empty() {
        return Err(AppError::Validation(
            "no BSL Analyzer release asset for this platform".into(),
        ));
    }
    let cache = cache_directory(request.workdir, !inspect)?;
    let release = format!("release:{asset_name}");
    let key =
        |pin: &str| sha256(format!("{}\0{}\0{pin}", request.tool.as_str(), request.tag).as_bytes());
    let primary = key(digest.as_deref().unwrap_or(&release));
    let mut target = cache.join(&primary);
    // Published entries are immutable. Read-only probes never create lock files.
    let lock = |key: &str| {
        (!inspect)
            .then(|| lock_pin(context, &cache.join(format!("{key}.lock"))))
            .transpose()
    };
    let _lock = lock(&primary)?;
    let result = |dir: &Path, verified: VerifiedArtifact, reused| PinnedToolsDownloadResult {
        mode: PinnedDownloadMode::CacheOnly,
        tool: request.tool,
        tag: request.tag.to_owned(),
        asset: verified.asset,
        artifact: PinnedToolArtifact {
            path: normalize_windows_verbatim_path(&dir.join(request.tool.artifact_name())),
            sha256: verified.sha256,
        },
        reused,
    };
    if let Some(receipt) = cached_receipt(&target, &asset_name)? {
        if digest.as_deref().is_some_and(|pin| receipt.sha256 != pin) {
            return Err(invalid_cache_entry(&target.join(RECEIPT_FILE)));
        }
        let verified = verified_cache_hit(context, request.tool, &target, receipt, stage)?;
        return Ok(result(&target, verified, true));
    }
    let _automatic_lock;
    // Only project installs can acquire two locks, always exact pin before tag.
    if let (true, Some(pin)) = (request.project, digest.as_deref()) {
        let automatic = key(&release);
        let dir = cache.join(&automatic);
        _automatic_lock = lock(&automatic)?;
        if let Some(receipt) = cached_receipt(&dir, &asset_name)? {
            if receipt.sha256 == pin {
                let verified = verified_cache_hit(context, request.tool, &dir, receipt, stage)?;
                return Ok(result(&dir, verified, true));
            }
        } else {
            // A first project download also serves tag-only consumers. Keep
            // both locks through publication. Strict cache-only pins stay exact.
            target = dir;
        }
    }
    if request.offline {
        return Err(AppError::Runtime(
            "pinned tool is missing from the offline cache".to_owned(),
        ));
    }
    let verified = fetch_and_publish(
        context,
        request,
        &cache,
        &target,
        &asset_name,
        digest.as_deref(),
    )?;
    if let Some(out) = stage {
        write_artifact(out, &verified.bytes)?;
    }
    Ok(result(&target, verified, false))
}

fn validate(request: &PinnedToolRequest<'_>) -> Result<(), AppError> {
    if !request.workdir.is_absolute() {
        return Err(AppError::Validation(
            "--cache-only requires an absolute --workdir".to_owned(),
        ));
    }
    if request
        .sha256
        .is_some_and(|d| d.len() != 64 || !d.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(AppError::Validation(
            "--sha256 must contain exactly 64 hexadecimal digits".to_owned(),
        ));
    }
    // Keep the same single-component tag contract for all pinned downloads.
    if request.tag.is_empty()
        || matches!(request.tag, "." | "..")
        || request.tag.contains(['/', '\\'])
        || request.tag.chars().any(char::is_whitespace)
        || request.tag.chars().any(char::is_control)
    {
        return Err(AppError::Validation(
            "--tag must be a nonempty release tag usable in an asset name".to_owned(),
        ));
    }
    Ok(())
}

fn cache_directory(workdir: &Path, create: bool) -> Result<PathBuf, AppError> {
    if create {
        fs::create_dir_all(workdir).map_err(|error| cache_io(workdir, &error))?;
    }
    let root = workdir
        .canonicalize()
        .map_err(|error| cache_io(workdir, &error))?;
    let tools = root.join("tools");
    checked_directory(&tools, create)?;
    let cache = tools.join("pinned-v1");
    checked_directory(&cache, create)?;
    Ok(cache)
}
fn checked_directory(directory: &Path, create: bool) -> Result<(), AppError> {
    if create {
        match fs::create_dir(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(cache_io(directory, &error)),
        }
    }
    let metadata = fs::symlink_metadata(directory).map_err(|error| cache_io(directory, &error))?;
    if !metadata.is_dir() || !is_plain_filesystem_entry(&metadata) {
        return Err(invalid_cache_entry(directory));
    }
    Ok(())
}

fn lock_pin(context: &ExecutionContext, path: &Path) -> Result<AdvisoryLockGuard, AppError> {
    let mut pending_since = None;
    loop {
        check_cancellation(
            context,
            SafePoint::Named("while waiting for the pinned tool cache"),
        )?;
        match try_acquire_advisory_lock(path) {
            Ok(guard) => return Ok(guard),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                // Windows may report a lock pending removal as busy. A real holder
                // releases the name via the same advisory lock mechanism.
                if crate::support::fs::is_system_lock_pending_removal(&error) {
                    let since = pending_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= Duration::from_secs(30) {
                        return Err(cache_io(path, &error));
                    }
                } else {
                    pending_since = None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(cache_io(path, &error)),
        }
    }
}

fn fetch_and_publish(
    context: &ExecutionContext,
    request: &PinnedToolRequest<'_>,
    cache: &Path,
    target: &Path,
    asset_name: &str,
    digest: Option<&str>,
) -> Result<VerifiedArtifact, AppError> {
    let expected_cache = super::DownloadPath::observe(cache)?;
    let release = fetch_exact_release(context, request.tool.repo(), request.tag)?;
    let asset = select_asset(&release, asset_name)?;
    let id = asset
        .id
        .filter(|id| *id != 0)
        .ok_or_else(|| AppError::Runtime(format!("release asset '{asset_name}' has no ID")))?;
    let bytes = download::get_bytes(
        &asset.browser_download_url,
        TRANSFER_IS_BOUNDED_BY_SILENCE,
        &context.cancellation(),
    )
    .map_err(|error| classify_download_error(error, DownloadStage::Asset))?;
    if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err(AppError::Runtime("tool exceeds size limit".into()));
    }
    let actual = sha256(&bytes);
    if request.project {
        if let Some(published) = asset.digest.as_deref() {
            verify_asset_sha256(asset_name, published, &actual)?;
        }
    }
    if let Some(pin) = digest {
        verify_pin_digest(asset_name, pin, &actual)?;
    }
    let digest = actual;
    check_cancellation(context, SafePoint::Before("tool extraction"))?;

    expected_cache.check()?;
    let stage = tempfile::Builder::new()
        .prefix(".pinned-tool-")
        .tempdir_in(cache)
        .map_err(|error| cache_io(cache, &error))?;
    let receipt = PinnedToolAsset {
        id,
        name: asset_name.to_owned(),
        sha256: digest.to_owned(),
    };
    let (artifact_sha256, artifact_bytes) = match request.tool {
        PinnedTool::Vanessa => {
            let epf = extract_vanessa_epf(context, &bytes)?;
            write_stage_file(stage.path(), VANESSA_ARCHIVE, &bytes)?;
            write_stage_file(stage.path(), request.tool.artifact_name(), &epf)?;
            (sha256(&epf), epf)
        }
        PinnedTool::Yaxunit
        | PinnedTool::ClientMcp
        | PinnedTool::BslAnalyzer
        | PinnedTool::BslLanguageServer => {
            write_stage_file(stage.path(), request.tool.artifact_name(), &bytes)?;
            (digest, bytes)
        }
    };
    let receipt_json = serde_json::to_vec(&receipt).map_err(|error| {
        AppError::Runtime(format!("cannot encode pinned asset receipt: {error}"))
    })?;
    write_stage_file(stage.path(), RECEIPT_FILE, &receipt_json)?;
    check_cancellation(context, SafePoint::Before("pinned cache publication"))?;
    expected_cache.check()?;
    publish_new_dir(stage.path(), target).map_err(|error| cache_io(target, &error))?;
    let _ = stage.keep();
    Ok(VerifiedArtifact {
        asset: receipt,
        sha256: artifact_sha256,
        bytes: artifact_bytes,
    })
}

fn fetch_exact_release(
    context: &ExecutionContext,
    repository: &str,
    tag: &str,
) -> Result<GitHubRelease, AppError> {
    let mut url = Url::parse(&format!(
        "{}/repos/{repository}/releases/tags",
        release_base_url()
    ))
    .map_err(|error| AppError::Runtime(format!("invalid GitHub API URL: {error}")))?;
    url.path_segments_mut()
        .map_err(|()| {
            AppError::Runtime("GitHub API URL does not support path segments".to_owned())
        })?
        .push(tag);
    let text = download::get_text(
        url.as_str(),
        TRANSFER_IS_BOUNDED_BY_SILENCE,
        &context.cancellation(),
    )
    .map_err(|error| classify_download_error(error, DownloadStage::ReleaseLookup))?;
    let release = serde_json::from_str::<GitHubRelease>(&text).map_err(|error| {
        AppError::Runtime(format!("invalid GitHub release for {repository}: {error}"))
    })?;
    if release.tag_name != tag || release.draft {
        return Err(AppError::Runtime(format!(
            "GitHub did not return the published release '{tag}' for {repository}"
        )));
    }
    Ok(release)
}

fn select_asset<'a>(release: &'a GitHubRelease, name: &str) -> Result<&'a GitHubAsset, AppError> {
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    match (matches.next(), matches.next()) {
        (Some(asset), None) => Ok(asset),
        (None, _) => Err(download_failure(
            DownloadReason::AssetNotFound,
            format!("release '{}' has no asset named '{name}'", release.tag_name),
        )),
        (Some(_), Some(_)) => Err(AppError::Runtime(format!(
            "release '{}' does not contain exactly one asset named '{name}'",
            release.tag_name
        ))),
    }
}

enum DownloadStage {
    ReleaseLookup,
    Asset,
}

fn classify_download_error(error: DownloadError, stage: DownloadStage) -> AppError {
    let reason = match error {
        DownloadError::Status {
            status: StatusCode::NOT_FOUND,
            redirected: false,
            ..
        } if matches!(stage, DownloadStage::ReleaseLookup) => DownloadReason::ReleaseNotFound,
        DownloadError::Client(_)
        | DownloadError::Request { .. }
        | DownloadError::Status { .. }
        | DownloadError::Read { .. }
        | DownloadError::TimedOut { .. } => DownloadReason::DownloadUnavailable,
        // The existing conversion owns all other outcomes, including interruption.
        other => return other.into(),
    };
    download_failure(reason, error.to_string())
}

fn download_failure(reason: DownloadReason, message: impl Into<String>) -> AppError {
    AppError::Refused(Box::new(UseCaseError::download_failure(reason, message)))
}

fn cached_receipt(target: &Path, name: &str) -> Result<Option<PinnedToolAsset>, AppError> {
    match fs::symlink_metadata(target) {
        Ok(metadata) if is_plain_filesystem_entry(&metadata) && metadata.is_dir() => {}
        Ok(_) => return Err(invalid_cache_entry(target)),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(cache_io(target, &error)),
    }
    let receipt_path = target.join(RECEIPT_FILE);
    let receipt = serde_json::from_slice::<PinnedToolAsset>(&read_cache_file(
        &receipt_path,
        MAX_RECEIPT_BYTES,
    )?)
    .map_err(|_| invalid_cache_entry(&receipt_path))?;
    if receipt.id == 0 || receipt.name != name {
        return Err(invalid_cache_entry(&receipt_path));
    }
    Ok(Some(receipt))
}

fn verified_cache_hit(
    context: &ExecutionContext,
    tool: PinnedTool,
    target: &Path,
    receipt: PinnedToolAsset,
    stage: Option<&mut fs::File>,
) -> Result<VerifiedArtifact, AppError> {
    let name = &receipt.name;
    let digest = receipt.sha256.as_str();
    let artifact = target.join(tool.artifact_name());
    let mut artifact_bytes = Vec::new();
    let artifact_sha256 = match tool {
        PinnedTool::Vanessa => {
            artifact_bytes = read_cache_file(&artifact, MAX_ARTIFACT_BYTES)?;
            let archive = read_cache_file(&target.join(VANESSA_ARCHIVE), MAX_ARTIFACT_BYTES)?;
            verify_pin(name, digest, &archive)?;
            let extracted = extract_vanessa_epf(context, &archive)?;
            if extracted != artifact_bytes {
                return Err(invalid_cache_entry(&artifact));
            }
            if let Some(out) = stage {
                write_artifact(out, &artifact_bytes)?;
            }
            sha256(&artifact_bytes)
        }
        PinnedTool::Yaxunit
        | PinnedTool::ClientMcp
        | PinnedTool::BslAnalyzer
        | PinnedTool::BslLanguageServer => {
            verify_pin_digest(name, digest, &stream_file(context, &artifact, stage, true)?)?;
            digest.to_owned()
        }
    };
    check_cancellation(context, SafePoint::Command)?;
    Ok(VerifiedArtifact {
        asset: receipt,
        sha256: artifact_sha256,
        bytes: artifact_bytes,
    })
}

fn extract_vanessa_epf(context: &ExecutionContext, bytes: &[u8]) -> Result<Vec<u8>, AppError> {
    let mut zip = ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| AppError::Runtime(format!("invalid Vanessa Automation ZIP: {error}")))?;
    let name = PinnedTool::Vanessa.artifact_name();
    let mut epf = None;
    for index in 0..zip.len() {
        check_cancellation(
            context,
            SafePoint::Named("while extracting Vanessa Automation"),
        )?;
        let file = zip.by_index(index).map_err(|error| {
            AppError::Runtime(format!("invalid Vanessa Automation ZIP entry: {error}"))
        })?;
        if !file.is_file()
            || Path::new(file.name())
                .file_name()
                .and_then(|name| name.to_str())
                != Some(name)
        {
            continue;
        }
        if epf.is_some() || file.size() > MAX_ARTIFACT_BYTES {
            return Err(AppError::Runtime(format!(
                "ambiguous or oversized '{name}' in Vanessa Automation ZIP"
            )));
        }
        epf = Some(read_bounded(file, MAX_ARTIFACT_BYTES).map_err(|error| {
            AppError::Runtime(format!(
                "cannot extract '{name}' from Vanessa Automation ZIP: {error}"
            ))
        })?);
    }
    epf.ok_or_else(|| {
        AppError::Runtime(format!("Vanessa Automation ZIP does not contain '{name}'"))
    })
}

fn verify_pin(name: &str, digest: &str, bytes: &[u8]) -> Result<(), AppError> {
    verify_pin_digest(name, digest, &sha256(bytes))
}

fn verify_pin_digest(name: &str, digest: &str, actual: &str) -> Result<(), AppError> {
    // validate() has accepted 64 hex digits and we supply the algorithm, so
    // digest verification can fail here only when the bytes differ.
    verify_asset_sha256(name, &format!("sha256:{digest}"), actual)
        .map(|_| ())
        .map_err(|error| match error {
            AppError::Runtime(message) => {
                download_failure(DownloadReason::ChecksumMismatch, message)
            }
            other => other,
        })
        .map_err(|error| error.with_context("SHA-256 verification against the requested pin"))
}

fn check_cancellation(context: &ExecutionContext, point: SafePoint<'_>) -> Result<(), AppError> {
    SafePointCancel::noticed(context, point).map_or(Ok(()), |cancel| Err(cancel.into_error()))
}

fn write_artifact(out: &mut fs::File, bytes: &[u8]) -> Result<(), AppError> {
    std::io::Write::write_all(out, bytes)
        .map_err(|e| AppError::Runtime(format!("cannot stage tool: {e}")))
}

fn stream_file(
    context: &ExecutionContext,
    path: &Path,
    mut stage: Option<&mut fs::File>,
    cache: bool,
) -> Result<String, AppError> {
    use sha2::{Digest, Sha256};
    let io = |e: io::Error| {
        if cache {
            cache_io(path, &e)
        } else {
            AppError::Runtime(format!("cannot read tool '{}': {e}", path.display()))
        }
    };
    let mut file = open_regular_file_without_following_leaf(OpenOptions::new().read(true), path)
        .map_err(io)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 256 * 1024];
    let mut remaining = MAX_ARTIFACT_BYTES;
    loop {
        check_cancellation(context, SafePoint::Command)?;
        let n = file.read(&mut buffer).map_err(io)?;
        if n == 0 {
            break;
        }
        remaining = remaining.checked_sub(n as u64).ok_or_else(|| {
            io(io::Error::new(
                ErrorKind::InvalidData,
                "file exceeds size limit",
            ))
        })?;
        hash.update(&buffer[..n]);
        if let Some(out) = stage.as_deref_mut() {
            write_artifact(out, &buffer[..n])?;
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn read_cache_file(path: &Path, limit: u64) -> Result<Vec<u8>, AppError> {
    let file = open_regular_file_without_following_leaf(OpenOptions::new().read(true), path)
        .map_err(|error| cache_io(path, &error))?;
    read_bounded(file, limit).map_err(|error| cache_io(path, &error))
}

fn read_bounded(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bytes)
}

fn write_stage_file(directory: &Path, file_name: &str, bytes: &[u8]) -> Result<(), AppError> {
    let path = directory.join(file_name);
    fs::write(&path, bytes).map_err(|error| cache_io(&path, &error))
}

fn cache_io(path: &Path, error: &io::Error) -> AppError {
    AppError::Runtime(format!("pinned tool cache '{}': {error}", path.display()))
}

fn invalid_cache_entry(path: &Path) -> AppError {
    AppError::Runtime(format!(
        "invalid pinned tool cache entry '{}'",
        path.display()
    ))
}
