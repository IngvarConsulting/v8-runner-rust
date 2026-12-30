mod support;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use support::command_data::{assert_data_matches_its_command_form, assert_matches_envelope};
use support::{temp_workspace, v8_runner_command};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

/// Прежний глобальный `builder` в тестовых конфигах: `DESIGNER` — Конфигуратор первым,
/// `IBCMD` — `ibcmd` всюду, где у операции есть развилка.
fn providers_yaml(builder: &str) -> &'static str {
    match builder {
        "IBCMD" => "providers:\n  init: ibcmd\n  build: ibcmd\n  dump: ibcmd\n  infobase.configuration.export: ibcmd\n",
        "AGENT" => "providers:\n  push: agent\n",
        "DEFAULT" => "",
        _ => support::DESIGNER_LEADS,
    }
}

fn write_minimal_config(root: &Path) -> PathBuf {
    write_minimal_config_with_builder(root, "DESIGNER")
}

fn write_minimal_config_with_builder(root: &Path, builder: &str) -> PathBuf {
    let base_path = root.join("project");
    let work_path = root.join("work");
    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(base_path.join("configuration")).expect("configuration");
    fs::create_dir_all(&work_path).expect("work");
    let config_path = root.join("v8project.yaml");
    fs::write(
        &config_path,
        format!(
            "# yaml-language-server: $schema=./docs/schemas/v8project.schema.json\nworkPath: '{}'\nformat: DESIGNER\n{}infobase:\n  connection: 'File=/tmp/ib'\nsource-set:\n  - name: configuration\n    type: CONFIGURATION\n    path: project/configuration\ntools:\n  edt_cli:\n    path: /tmp/edt\n",
            work_path.display(),
            providers_yaml(builder),
        ),
    )
    .expect("config");
    config_path
}

fn write_config_with_pending_va(root: &Path) -> PathBuf {
    let config_path = write_minimal_config(root);
    let mut config = fs::read_to_string(&config_path).expect("config");
    config.push_str(
        "tests:\n  va:\n    params_path: missing/params.json\n    profile: smoke\n    profiles:\n      smoke:\n        feature_path: missing/features\n",
    );
    fs::write(&config_path, config).expect("pending va config");
    config_path
}

struct FixtureServer {
    address: std::net::SocketAddr,
    shutdown: Arc<AtomicBool>,
    connections: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl FixtureServer {
    fn start(root: &Path) -> (Self, u16) {
        Self::start_with_mode(Some(root.to_path_buf()), Duration::ZERO)
    }

    fn start_with_mode(root: Option<PathBuf>, response_delay: Duration) -> (Self, u16) {
        Self::start_with_hook(root, response_delay, |_| {})
    }

    fn start_with_hook(
        root: Option<PathBuf>,
        response_delay: Duration,
        hook: impl Fn(&str) + Send + 'static,
    ) -> (Self, u16) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture server");
        let address = listener.local_addr().expect("fixture server address");
        listener
            .set_nonblocking(true)
            .expect("fixture server nonblocking");
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = shutdown.clone();
        let connections = Arc::new(AtomicUsize::new(0));
        let thread_connections = Arc::clone(&connections);
        let thread = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        thread_connections.fetch_add(1, Ordering::Relaxed);
                        if stream.set_nonblocking(false).is_err() {
                            continue;
                        }
                        if !response_delay.is_zero() {
                            thread::sleep(response_delay);
                            if let Err(error) =
                                write_http_response(&mut stream, "200 OK", &[], b"{}")
                            {
                                eprintln!("sleeping fixture response failed: {error}");
                            }
                        } else if let Some(root) = root.as_deref() {
                            if let Err(error) = serve_fixture_request(&mut stream, root, &hook) {
                                eprintln!("fixture response failed: {error}");
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        (
            Self {
                address,
                shutdown,
                connections,
                thread: Some(thread),
            },
            address.port(),
        )
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_fixture_request(
    stream: &mut TcpStream,
    root: &Path,
    hook: &impl Fn(&str),
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut request = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        request.extend_from_slice(&chunk[..read]);
        if request.len() > 16 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "fixture HTTP request headers exceed 16 KiB",
            ));
        }
    }
    if request.is_empty() {
        return Ok(());
    }
    let request = String::from_utf8_lossy(&request);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    hook(path);
    for (prefix, status) in [
        ("/redirect302/", "302 Found"),
        ("/redirect/", "301 Moved Permanently"),
    ] {
        if let Some(suffix) = path.strip_prefix(prefix) {
            let location = format!("/{suffix}");
            return write_http_response(stream, status, &[("Location", location.as_str())], &[]);
        }
    }
    let (relative, query) = path.split_once('?').unwrap_or((path, ""));
    let mut file_path = root.join(relative.trim_start_matches('/'));
    // Список выпусков (`.../releases?per_page=..&page=N`) лежит страницами в каталоге
    // `releases` рядом с `latest`: страница N — файл `page-N.json`.
    if file_path.is_dir() {
        let page = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("page="))
            .unwrap_or("1");
        file_path = file_path.join(format!("page-{page}.json"));
    }
    match fs::read(file_path) {
        Ok(body) => write_http_response(stream, "200 OK", &[], &body),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_http_response(stream, "404 Not Found", &[], b"not found")
        }
        Err(error) => Err(error),
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n",
        body.len()
    )?;
    for (name, value) in headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(stream, "Connection: close\r\n\r\n")?;
    stream.write_all(body)
}

fn write_http_fixture(root: &Path, port: u16) {
    write_http_fixture_with_redirect_prefix(root, port, "");
}

fn write_http_fixture_with_redirects(root: &Path, port: u16, redirects: bool) {
    let prefix = if redirects { "/redirect" } else { "" };
    write_http_fixture_with_redirect_prefix(root, port, prefix);
}

fn write_http_fixture_with_redirect_prefix(root: &Path, port: u16, prefix: &str) {
    let api = root.join("repos");
    write_release(
        &api.join("bia-technologies")
            .join("yaxunit")
            .join("releases"),
        "25.12",
        &format!("http://127.0.0.1:{port}{prefix}/archives/yaxunit.zip"),
        &[(
            "YAxUnit-25.12.cfe",
            &format!("http://127.0.0.1:{port}{prefix}/assets/YAxUnit-25.12.cfe"),
        )],
    );
    write_release(
        &api.join("Pr-Mex")
            .join("vanessa-automation-single")
            .join("releases"),
        "1.2.043.1",
        &format!("http://127.0.0.1:{port}{prefix}/archives/vanessa-source.zip"),
        &[(
            "vanessa-automation-single.1.2.043.1.zip",
            &format!(
                "http://127.0.0.1:{port}{prefix}/assets/vanessa-automation-single.1.2.043.1.zip"
            ),
        )],
    );
    write_release(
        &api.join("1c-neurofish")
            .join("onec-client-mcp-devkit")
            .join("releases"),
        "v0.6.4",
        &format!("http://127.0.0.1:{port}{prefix}/archives/client-mcp.zip"),
        &[(
            "client_mcp.cfe",
            &format!("http://127.0.0.1:{port}{prefix}/assets/client_mcp.cfe"),
        )],
    );

    fs::create_dir_all(root.join("assets")).expect("assets");
    fs::write(root.join("assets").join("YAxUnit-25.12.cfe"), "yaxunit cfe").expect("yax asset");
    fs::write(root.join("assets").join("client_mcp.cfe"), "client cfe").expect("client asset");
    make_zip(
        &root
            .join("assets")
            .join("vanessa-automation-single.1.2.043.1.zip"),
        &[("vanessa-automation-single.epf", "va epf")],
    );

    fs::create_dir_all(root.join("archives")).expect("archives");
    make_zip(
        &root.join("archives").join("yaxunit.zip"),
        &[(
            "bia-technologies-yaxunit/exts/yaxunit/src/Configuration/Configuration.mdo",
            "yaxunit source",
        )],
    );
    make_zip(
        &root.join("archives").join("client-mcp.zip"),
        &[(
            "1c-neurofish-onec-client-mcp-devkit/exts/client-mcp/src/Configuration/Configuration.mdo",
            "client source",
        )],
    );
    make_zip(
        &root.join("archives").join("vanessa-source.zip"),
        &[("unused/readme.txt", "unused")],
    );
}

/// Пишет выпуск как `releases/latest` и как единственный выпуск списка `releases`.
fn write_release(path: &Path, tag: &str, zipball_url: &str, assets: &[(&str, &str)]) {
    fs::create_dir_all(path).expect("release dir");
    let release = release_json(tag, Channel::Stable, zipball_url, assets);
    fs::write(path.join("latest"), &release).expect("release json");
    write_release_page(path, 1, std::slice::from_ref(&release));
}

/// Как выпуск помечен в списке GitHub.
#[derive(Clone, Copy)]
enum Channel {
    Stable,
    PreRelease,
    Draft,
}

fn release_json(tag: &str, channel: Channel, zipball_url: &str, assets: &[(&str, &str)]) -> String {
    let prerelease = matches!(channel, Channel::PreRelease);
    let draft = matches!(channel, Channel::Draft);
    let assets_json = assets
        .iter()
        .map(|(name, url)| format!(r#"{{"name":"{name}","browser_download_url":"{url}"}}"#))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"tag_name":"{tag}","html_url":"https://example.invalid/{tag}","zipball_url":"{zipball_url}","prerelease":{prerelease},"draft":{draft},"assets":[{assets_json}]}}"#
    )
}

fn write_release_page(path: &Path, page: usize, releases: &[String]) {
    fs::create_dir_all(path).expect("release dir");
    fs::write(
        path.join(format!("page-{page}.json")),
        format!("[{}]", releases.join(",")),
    )
    .expect("release page json");
}

fn make_zip(path: &Path, entries: &[(&str, &str)]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("zip parent");
    }
    let mut zip = ZipWriter::new(fs::File::create(path).expect("create ZIP fixture"));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for &(name, value) in entries {
        zip.start_file(name, options)
            .expect("start ZIP fixture entry");
        zip.write_all(value.as_bytes())
            .expect("write ZIP fixture entry");
    }
    zip.finish().expect("finish ZIP fixture");
}

fn assert_vanessa_download_without_running_infobase(local_yaml: Option<&str>, extra_args: &[&str]) {
    let dir = temp_workspace();
    let config_path = dir.path().join("v8project.yaml");
    let local_path = dir.path().join("v8project.local.yaml");
    let project_yaml = "format: DESIGNER\nworkPath: work\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: src/configuration\n";
    fs::write(&config_path, project_yaml).expect("project config");
    if let Some(local_yaml) = local_yaml {
        fs::write(&local_path, local_yaml).expect("local config");
    }
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .arg("--config")
        .arg(&config_path)
        .args(extra_args)
        .args(["--json-message", "tools", "download", "vanessa"])
        .output()
        .expect("download Vanessa");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let response: Value = serde_json::from_slice(&output.stdout).expect("JSON response");
    assert_eq!(response["data"]["destinations"][0]["tag"], "1.2.043.1");
    let epf_path = Path::new("work")
        .join("tools")
        .join("vanessa-automation-single.epf");
    assert_eq!(
        fs::read(dir.path().join(&epf_path)).expect("downloaded EPF"),
        b"va epf"
    );
    let actual: serde_yaml::Value =
        serde_yaml::from_slice(&fs::read(local_path).expect("local config")).expect("local YAML");
    let mut expected: serde_yaml::Value =
        serde_yaml::from_str(local_yaml.unwrap_or("{}")).expect("initial local YAML");
    expected["tools"]["va"]["epf_path"] = serde_yaml::to_value(epf_path).expect("EPF YAML path");
    assert_eq!(actual, expected);
    assert_eq!(
        fs::read_to_string(config_path).expect("project config"),
        project_yaml
    );
    assert!(
        !dir.path().join(".local").exists(),
        "managed service state must be absent"
    );
}

#[test]
fn tools_download_vanessa_without_an_origin() {
    assert_vanessa_download_without_running_infobase(None, &[]);
}

#[test]
fn tools_download_vanessa_with_a_stopped_managed_cluster() {
    let local_yaml = "infobases:\n  origin:\n    cluster:\n      managed:\n        name: toolsbootstrap\n    dbms:\n      managed: {}\n      name: toolsbootstrap\n      locale: ru_RU\ntools:\n  edt_cli:\n    path: pending-edt\n";
    assert_vanessa_download_without_running_infobase(Some(local_yaml), &[]);
    assert_vanessa_download_without_running_infobase(Some(local_yaml), &["--infobase", "origin"]);
}

#[test]
fn tools_download_vanessa_validates_declared_and_explicit_infobases() {
    let dir = temp_workspace();
    let config_path = dir.path().join("v8project.yaml");
    fs::write(&config_path, "format: DESIGNER\n").expect("project config");
    let local_path = dir.path().join("v8project.local.yaml");
    let malformed = "infobases:\n  origin:\n    connection: 'ws=https://example.invalid/base'\n";
    let cases: &[(&str, &[&str], &str)] = &[
        (malformed, &[], "web-client address"),
        (
            "infobases:\n  other:\n    connection: 'ws=https://example.invalid/base'\n",
            &[],
            "web-client address",
        ),
        (
            "{}",
            &["--infobase", "missing"],
            "infobase 'missing' is not declared",
        ),
        (
            "{}",
            &["--infobase", "ws=https://example.invalid/base"],
            "web-client address",
        ),
    ];
    for &(local_yaml, args, expected_message) in cases {
        fs::write(&local_path, local_yaml).expect("local config");
        let output = v8_runner_command()
            .env("V8TR_GITHUB_API_BASE_URL", "http://127.0.0.1:0")
            .arg("--config")
            .arg(&config_path)
            .args(args)
            .args(["--json-message", "tools", "download", "vanessa"])
            .output()
            .expect("run Vanessa download command");
        assert_eq!(output.status.code(), Some(2));
        let response: Value = serde_json::from_slice(&output.stdout).expect("JSON response");
        assert_eq!(response["error"]["code"], "invalid_argument");
        assert!(
            response["error"]["message"]
                .as_str()
                .expect("error message")
                .contains(expected_message),
            "{response}"
        );
        assert_eq!(
            fs::read_to_string(&local_path).expect("local config"),
            local_yaml
        );
    }
}

#[test]
fn tools_download_sources_writes_source_set_and_local_tool_settings() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "tools",
            "download",
            "yaxunit",
            "--sources",
        ])
        .output()
        .expect("run command");
    let repeat = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "yaxunit",
            "--sources",
        ])
        .output()
        .expect("run command again");
    let client_mcp = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "client-mcp",
            "--sources",
        ])
        .output()
        .expect("run client-mcp command");
    let vanessa = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "vanessa",
        ])
        .output()
        .expect("run vanessa command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        repeat.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        repeat.status.code(),
        String::from_utf8_lossy(&repeat.stdout),
        String::from_utf8_lossy(&repeat.stderr)
    );
    assert!(
        client_mcp.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        client_mcp.status.code(),
        String::from_utf8_lossy(&client_mcp.stdout),
        String::from_utf8_lossy(&client_mcp.stderr)
    );
    assert!(
        vanessa.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        vanessa.status.code(),
        String::from_utf8_lossy(&vanessa.stdout),
        String::from_utf8_lossy(&vanessa.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["command"], "tools download");
    assert_eq!(payload["data"]["tool"], "yaxunit");
    assert_eq!(payload["data"]["mode"], "sources");

    let config = fs::read_to_string(&config_path).expect("config");
    assert!(config.starts_with("# yaml-language-server:"));
    assert!(config.contains("name: tests"));
    assert!(config.contains("type: EXTENSION"));
    assert!(config.contains("path: tests"));
    assert!(dir
        .path()
        .join("tests/src/Configuration/Configuration.mdo")
        .exists());
    assert!(!dir
        .path()
        .join("tests/.v8-runner-tools-download.json")
        .exists());
    assert!(!dir
        .path()
        .join(".tests.v8-runner-tools-download.json")
        .exists());
    assert!(dir
        .path()
        .join(".local/tools/.tests.v8-runner-tools-download.json")
        .exists());
    assert!(dir.path().join(".local/.gitignore").is_file());
    assert!(
        !dir.path().join("build").exists(),
        "no build/ in the project"
    );
    assert!(dir
        .path()
        .join("work/tools/vanessa-automation-single.epf")
        .exists());
    assert!(dir
        .path()
        .join(
            "work/tools/onec-client-mcp-devkit/exts/client-mcp/src/Configuration/Configuration.mdo"
        )
        .exists());
    assert!(!dir
        .path()
        .join("work/tools/onec-client-mcp-devkit/exts/client-mcp/.v8-runner-tools-download.json")
        .exists());
    assert!(dir
        .path()
        .join("work/tools/onec-client-mcp-devkit/exts/.client-mcp.v8-runner-tools-download.json")
        .exists());

    let local = fs::read_to_string(dir.path().join("v8project.local.yaml")).expect("local");
    let local: serde_yaml::Value = serde_yaml::from_str(&local).expect("local YAML");
    let tools = Path::new("work").join("tools");
    assert_eq!(
        local["tools"]["va"]["epf_path"].as_str(),
        tools.join("vanessa-automation-single.epf").to_str()
    );
    let source = &local["tools"]["client_mcp"]["extension"]["source"];
    assert_eq!(
        source["path"].as_str(),
        tools
            .join("onec-client-mcp-devkit")
            .join("exts")
            .join("client-mcp")
            .to_str()
    );
    assert_eq!(source["format"].as_str(), Some("EDT"));
}

#[test]
fn tools_download_sources_rejects_legacy_tests_markers_outside_build() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    fs::create_dir_all(dir.path().join("tests")).expect("tests");
    fs::write(
        dir.path().join(".tests.v8-runner-tools-download.json"),
        "{}\n",
    )
    .expect("legacy root marker");
    fs::write(
        dir.path().join("tests/.v8-runner-tools-download.json"),
        "{}\n",
    )
    .expect("legacy nested marker");

    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "yaxunit",
            "--sources",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(combined.contains("download target already exists and is not managed by v8-runner"));
    assert!(!dir
        .path()
        .join(".local/tools/.tests.v8-runner-tools-download.json")
        .exists());
    assert!(!dir.path().join("build").exists());
}

/// Метка прежних версий в `build/` признаётся: уже скачанный `tests` повтор без `--force`
/// оставляет как есть и не отказывает, а `--force` пишет новую метку под `localPath`, не трогая
/// старую (`INV.USE-CASES.DOWNLOADED-TOOLS-LIVE-IN-THE-WORK-PATH`).
#[test]
fn tools_download_sources_recognizes_the_legacy_tests_marker_in_build() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let user_file = dir.path().join("tests/custom.feature");
    fs::create_dir_all(user_file.parent().expect("tests parent")).expect("tests dir");
    fs::write(&user_file, "downloaded earlier").expect("tests file");
    let legacy = dir
        .path()
        .join("build/.tests.v8-runner-tools-download.json");
    fs::create_dir_all(legacy.parent().expect("build")).expect("build");
    fs::write(
        &legacy, "{}
",
    )
    .expect("legacy marker");

    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);
    let run = |force: bool| {
        let mut command = v8_runner_command();
        command
            .env(
                "V8TR_GITHUB_API_BASE_URL",
                format!("http://127.0.0.1:{port}"),
            )
            .args([
                "--config",
                &config_path.display().to_string(),
                "tools",
                "download",
                "yaxunit",
                "--sources",
            ]);
        if force {
            command.arg("--force");
        }
        command.output().expect("run command")
    };

    let repeat = run(false);
    assert!(
        repeat.status.success(),
        "stdout={}
stderr={}",
        String::from_utf8_lossy(&repeat.stdout),
        String::from_utf8_lossy(&repeat.stderr)
    );
    assert_eq!(
        fs::read_to_string(&user_file).expect("kept"),
        "downloaded earlier"
    );

    let forced = run(true);
    assert!(
        forced.status.success(),
        "stdout={}
stderr={}",
        String::from_utf8_lossy(&forced.stdout),
        String::from_utf8_lossy(&forced.stderr)
    );
    assert!(dir
        .path()
        .join(".local/tools/.tests.v8-runner-tools-download.json")
        .is_file());
    assert!(legacy.is_file(), "the legacy marker is left alone");
}

#[test]
fn tools_download_repairs_pending_vanessa_configuration() {
    let dir = temp_workspace();
    let config_path = write_config_with_pending_va(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "vanessa",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let local = fs::read_to_string(dir.path().join("v8project.local.yaml")).expect("local");
    let local: serde_yaml::Value = serde_yaml::from_str(&local).expect("local YAML");
    assert_eq!(
        local["tools"]["va"]["epf_path"].as_str(),
        Path::new("work")
            .join("tools")
            .join("vanessa-automation-single.epf")
            .to_str()
    );
}

/// Выпуски Vanessa для выбора (#160): флаг latest (файл `latest`) стоит на 1.2.043.1; в
/// списке есть большие обычные выпуски, pre-release и черновик. Первая страница полная,
/// поэтому вторая тоже читается; на ней — наибольший pre-release 1.2.045.7, обычный
/// 1.2.043.42 (числом больше 1.2.043.9) и черновик 1.2.046.1.
fn write_vanessa_release_list(server_root: &Path, port: u16) {
    let releases_dir = server_root
        .join("repos")
        .join("Pr-Mex")
        .join("vanessa-automation-single")
        .join("releases");
    let vanessa_release = |tag: &str, channel: Channel| {
        let name = format!("vanessa-automation-single.{tag}.zip");
        let url = format!("http://127.0.0.1:{port}/assets/{name}");
        make_zip(
            &server_root.join("assets").join(&name),
            &[("vanessa-automation-single.epf", &format!("va epf {tag}"))],
        );
        release_json(
            tag,
            channel,
            &format!("http://127.0.0.1:{port}/archives/vanessa-source.zip"),
            &[(name.as_str(), url.as_str())],
        )
    };
    let mut first_page = vec![
        vanessa_release("1.2.043.1", Channel::Stable),
        vanessa_release("1.2.043.9", Channel::Stable),
        vanessa_release("1.2.044.1", Channel::PreRelease),
    ];
    first_page.extend((0..97).map(|minor| {
        release_json(
            &format!("1.1.{minor}"),
            Channel::Stable,
            "http://127.0.0.1:1/unused.zip",
            &[],
        )
    }));
    write_release_page(&releases_dir, 1, &first_page);
    write_release_page(
        &releases_dir,
        2,
        &[
            vanessa_release("1.2.046.1", Channel::Draft),
            vanessa_release("1.2.045.7", Channel::PreRelease),
            vanessa_release("1.2.043.42", Channel::Stable),
        ],
    );
}

/// Скачивает Vanessa с поддельного API и возвращает выбранный тег и содержимое EPF.
fn download_vanessa_from_release_list(extra_args: &[&str]) -> (String, String) {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);
    write_vanessa_release_list(&server_root, port);

    let config = config_path.display().to_string();
    let mut args = vec![
        "--config",
        config.as_str(),
        "--json-message",
        "tools",
        "download",
        "vanessa",
    ];
    args.extend_from_slice(extra_args);
    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args(&args)
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json envelope");
    let tag = payload["data"]["destinations"][0]["tag"]
        .as_str()
        .unwrap_or_else(|| panic!("destination tag in {payload}"))
        .to_owned();
    let epf = fs::read_to_string(dir.path().join("work/tools/vanessa-automation-single.epf"))
        .expect("downloaded epf");
    (tag, epf)
}

/// Без ключа берётся выпуск `releases/latest`, хотя в списке есть и большие обычные
/// выпуски, и pre-release (#160).
#[test]
fn tools_download_vanessa_takes_the_latest_release_without_prerelease_flag() {
    let (tag, epf) = download_vanessa_from_release_list(&[]);
    assert_eq!(tag, "1.2.043.1");
    assert_eq!(epf, "va epf 1.2.043.1");
}

/// С `--prerelease` берётся наибольшая версия с учётом pre-release, со всех страниц
/// списка; черновик пропускается (#160).
#[test]
fn tools_download_vanessa_prerelease_takes_the_highest_version_including_prerelease() {
    let (tag, epf) = download_vanessa_from_release_list(&["--prerelease"]);
    assert_eq!(tag, "1.2.045.7");
    assert_eq!(epf, "va epf 1.2.045.7");
}

/// `--prerelease` есть только у Vanessa: у другого инструмента ключ отвергается разбором
/// аргументов, и ничего не скачивается.
#[test]
fn tools_download_rejects_prerelease_for_other_tools() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let output = v8_runner_command()
        .env("V8TR_GITHUB_API_BASE_URL", "http://127.0.0.1:1")
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "tools",
            "download",
            "yaxunit",
            "--prerelease",
        ])
        .output()
        .expect("run command");

    // Ключ объявлен только у `vanessa`, поэтому отказ даёт разбор аргументов.
    assert_eq!(
        output.status.code(),
        Some(2),
        "yaxunit must reject --prerelease"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unexpected argument"), "{stderr}");
    assert!(!dir.path().join("work/tools").exists());
}

#[test]
fn tools_download_follows_latest_release_and_asset_redirects() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture_with_redirects(&server_root, port, true);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}/redirect"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "client-mcp",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.path().join("work/tools/client_mcp.cfe").exists());
    let local = fs::read_to_string(dir.path().join("v8project.local.yaml")).expect("local");
    assert!(local.contains("artifact:"));
    assert!(local.contains("client_mcp.cfe"));
}

/// Живая сверка формы `tools download`: загрузка идёт с поддельного сервера в этом же
/// процессе, поэтому сеть для неё не нужна.
#[test]
fn tools_download_answers_in_the_form_declared_for_it() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "tools",
            "download",
            "client-mcp",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json envelope");
    assert_eq!(payload["command"], "tools download", "{payload}");
    assert_data_matches_its_command_form(&payload, "`tools download client-mcp`");
}

fn pinned_sha256(contents: &[u8]) -> String {
    format!("{:x}", Sha256::digest(contents))
}

fn write_pinned_release(
    server_root: &Path,
    port: u16,
    repository: &str,
    tag: &str,
    asset_name: &str,
    asset_id: u64,
    digest: &str,
) {
    let tags = server_root
        .join("repos")
        .join(repository)
        .join("releases")
        .join("tags");
    fs::create_dir_all(&tags).expect("create exact release fixture");
    fs::write(
        tags.join(tag),
        json!({
            "tag_name": tag,
            "html_url": format!("https://example.invalid/{tag}"),
            "zipball_url": format!("http://127.0.0.1:{port}/unused"),
            "draft": false,
            "prerelease": false,
            "assets": [{
                "id": asset_id,
                "name": asset_name,
                "browser_download_url": format!("http://127.0.0.1:{port}/assets/{asset_name}"),
                "digest": format!("sha256:{digest}"),
            }],
        })
        .to_string(),
    )
    .expect("write exact release fixture");
}

fn pinned_download_command(
    project: &Path,
    cache: &Path,
    port: u16,
    tool: &str,
    tag: &str,
    digest: &str,
) -> std::process::Command {
    let mut command = v8_runner_command();
    command
        .current_dir(project)
        .env_remove("V8TR_CONFIG")
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .arg("--workdir")
        .arg(cache)
        .args([
            "--json-message",
            "tools",
            "download",
            tool,
            "--cache-only",
            "--tag",
            tag,
            "--sha256",
            digest,
        ]);
    command
}

fn pinned_download_receipt(output: &std::process::Output) -> Value {
    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).expect("JSON receipt");
    assert_eq!(receipt["ok"], true, "{receipt}");
    assert_eq!(receipt["command"], "tools download", "{receipt}");
    assert_eq!(receipt["data"]["mode"], "cache-only", "{receipt}");
    assert_data_matches_its_command_form(&receipt, "`tools download --cache-only`");
    receipt["data"].clone()
}

fn receipt_artifact_path(receipt: &Value, cache: &Path) -> PathBuf {
    let path = PathBuf::from(
        receipt["artifact"]["path"]
            .as_str()
            .expect("artifact path in receipt"),
    );
    assert!(path.is_absolute(), "{receipt}");
    assert!(
        path.canonicalize()
            .expect("published artifact")
            .starts_with(cache.canonicalize().expect("cache root")),
        "{receipt}"
    );
    path
}

fn assert_pinned_download_failure(output: &std::process::Output, reason: Option<&str>) {
    assert_eq!(output.status.code(), Some(3));
    let envelope: Value = serde_json::from_slice(&output.stdout).expect("JSON failure envelope");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["command"], "tools download");
    assert_eq!(envelope["error"]["code"], "runtime_failure");
    let actual = envelope["error"].get("download_reason");
    assert_eq!(actual, reason.map(Value::from).as_ref());
    assert_matches_envelope(&envelope, "pinned download failure");
}

#[test]
fn tools_download_cache_only_reports_proven_failure_reasons() {
    let dir = temp_workspace();
    let server_root = dir.path().join("server");
    let cache = dir.path().join("cache");
    let tag = "25.04";
    let name = "YAxUnit-25.04.cfe";
    let contents = b"pinned older YAxUnit CFE";
    let digest = pinned_sha256(contents);
    let (server, port) = FixtureServer::start(&server_root);
    let command = || pinned_download_command(dir.path(), &cache, port, "yaxunit", tag, &digest);
    let run = || command().output().expect("pinned download outcome");

    assert_pinned_download_failure(&run(), Some("release_not_found"));
    let redirected = command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}/redirect"),
        )
        .output()
        .expect("redirected release lookup");
    assert_pinned_download_failure(&redirected, Some("download_unavailable"));

    write_pinned_release(
        &server_root,
        port,
        "bia-technologies/yaxunit",
        tag,
        "Smoke-25.04.cfe",
        1,
        &digest,
    );
    assert_pinned_download_failure(&run(), Some("asset_not_found"));
    write_pinned_release(
        &server_root,
        port,
        "bia-technologies/yaxunit",
        tag,
        name,
        2,
        &digest,
    );
    assert_pinned_download_failure(&run(), Some("download_unavailable"));

    let release_path = server_root
        .join("repos/bia-technologies/yaxunit/releases/tags")
        .join(tag);
    let mut release: Value = serde_json::from_slice(&fs::read(&release_path).unwrap()).unwrap();
    let mut asset = release["assets"][0].clone();
    asset.as_object_mut().unwrap().remove("digest");
    release["assets"] = json!([asset.clone(), asset.clone()]);
    fs::write(&release_path, release.to_string()).unwrap();
    assert_pinned_download_failure(&run(), None);
    release["draft"] = json!(true);
    release["assets"] = json!([asset]);
    fs::write(&release_path, release.to_string()).unwrap();
    assert_pinned_download_failure(&run(), None);
    release["draft"] = json!(false);
    fs::write(&release_path, release.to_string()).unwrap();

    let asset_dir = server_root.join("assets");
    fs::create_dir(&asset_dir).unwrap();
    fs::write(asset_dir.join(name), b"wrong CFE").unwrap();
    assert_pinned_download_failure(&run(), Some("checksum_mismatch"));
    fs::write(asset_dir.join(name), contents).unwrap();
    let downloaded = pinned_download_receipt(&run());
    assert_eq!(downloaded["reused"], false);
    drop(server);
    let offline = pinned_download_command(
        dir.path(),
        &dir.path().join("offline"),
        port,
        "yaxunit",
        tag,
        &digest,
    )
    .output()
    .expect("pinned download with no server");
    assert_pinned_download_failure(&offline, Some("download_unavailable"));
    let reused = pinned_download_receipt(&run());
    assert_eq!(reused["reused"], true);
    assert_eq!(reused["artifact"], downloaded["artifact"]);

    let cached = receipt_artifact_path(&reused, &cache);
    fs::write(&cached, b"corrupted cached CFE").unwrap();
    assert_pinned_download_failure(&run(), Some("checksum_mismatch"));
    fs::remove_file(cached).unwrap();
    assert_pinned_download_failure(&run(), None);
}

#[test]
fn tools_download_cache_only_verifies_and_reuses_pinned_yaxunit_without_project() {
    let dir = temp_workspace();
    let project = dir.path().join("project");
    let cache = dir.path().join("external cache");
    let server_root = dir.path().join("server");
    fs::create_dir_all(&project).expect("project directory");
    fs::create_dir_all(server_root.join("assets")).expect("assets directory");
    let config = project.join("v8project.yaml");
    let local = project.join("v8project.local.yaml");
    let malformed_yaml = b"not: [valid";
    fs::write(&config, malformed_yaml).expect("malformed project YAML");
    fs::write(&local, malformed_yaml).expect("malformed local YAML");

    let tag = "25.12";
    let asset_name = "YAxUnit-25.12.cfe";
    let contents = b"pinned YAxUnit CFE";
    let digest = pinned_sha256(contents);
    fs::write(server_root.join("assets").join(asset_name), contents).expect("fixture CFE");
    let (server, port) = FixtureServer::start(&server_root);
    write_pinned_release(
        &server_root,
        port,
        "bia-technologies/yaxunit",
        tag,
        asset_name,
        334915768,
        &digest,
    );

    let command = || pinned_download_command(&project, &cache, port, "yaxunit", tag, &digest);
    let spawn = || {
        command()
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("start concurrent pinned YAxUnit download")
    };
    let [left, right] = [spawn(), spawn()].map(|child| {
        pinned_download_receipt(&child.wait_with_output().expect("pinned YAxUnit download"))
    });
    let (first, concurrent) = if left["reused"].as_bool() == Some(false) {
        (left, right)
    } else {
        (right, left)
    };
    assert_eq!(concurrent["reused"], true);
    assert_eq!(concurrent["asset"], first["asset"]);
    assert_eq!(concurrent["artifact"], first["artifact"]);
    assert_eq!(first["tool"], "yaxunit");
    assert_eq!(first["tag"], tag);
    assert_eq!(
        first["asset"],
        json!({"id": 334915768, "name": asset_name, "sha256": digest}),
    );
    assert_eq!(first["artifact"]["sha256"], digest);
    assert_eq!(first["reused"], false);
    let artifact = receipt_artifact_path(&first, &cache);
    assert_eq!(fs::read(&artifact).expect("pinned CFE"), contents);

    drop(server);
    let repeated = pinned_download_receipt(&command().output().expect("offline YAxUnit reuse"));
    assert_eq!(repeated["reused"], true);
    assert_eq!(repeated["asset"], first["asset"]);
    assert_eq!(repeated["artifact"], first["artifact"]);
    assert_eq!(fs::read(config).expect("project YAML"), malformed_yaml);
    assert_eq!(fs::read(local).expect("local YAML"), malformed_yaml);
    assert_eq!(fs::read_dir(&project).expect("project contents").count(), 2);
}

#[test]
fn tools_download_cache_only_verifies_vanessa_zip_before_extracting_and_reuses_its_epf() {
    let dir = temp_workspace();
    let cache = dir.path().join("external cache");
    let server_root = dir.path().join("server");
    let tag = "1.2.043.1";
    let asset_name = "vanessa-automation-single.1.2.043.1.zip";
    let zip_path = server_root.join("assets").join(asset_name);
    let epf = b"pinned Vanessa EPF";
    make_zip(
        &zip_path,
        &[
            ("unrelated/readme.txt", "this file is not a cache artifact"),
            (
                "distribution/vanessa-automation-single.epf",
                "pinned Vanessa EPF",
            ),
        ],
    );
    let zip_contents = fs::read(&zip_path).expect("fixture ZIP");
    let zip_digest = pinned_sha256(&zip_contents);
    let (server, port) = FixtureServer::start(&server_root);
    write_pinned_release(
        &server_root,
        port,
        "Pr-Mex/vanessa-automation-single",
        tag,
        asset_name,
        352154683,
        &zip_digest,
    );

    let run = |digest: &str| {
        pinned_download_command(dir.path(), &cache, port, "vanessa", tag, digest)
            .output()
            .expect("pinned Vanessa download")
    };
    let first = pinned_download_receipt(&run(&zip_digest));
    assert_eq!(first["tool"], "vanessa");
    assert_eq!(first["tag"], tag);
    assert_eq!(
        first["asset"],
        json!({"id": 352154683, "name": asset_name, "sha256": zip_digest}),
    );
    assert_eq!(first["artifact"]["sha256"], pinned_sha256(epf));
    assert_eq!(first["reused"], false);
    let artifact = receipt_artifact_path(&first, &cache);
    assert_eq!(fs::read(&artifact).expect("pinned Vanessa EPF"), epf);

    let other_digest = pinned_sha256(b"a different expected ZIP");
    write_pinned_release(
        &server_root,
        port,
        "Pr-Mex/vanessa-automation-single",
        tag,
        asset_name,
        352154684,
        &other_digest,
    );
    fs::write(&zip_path, b"corrupted transport payload that is not a ZIP").expect("bad payload");
    let mismatch = run(&other_digest);
    assert!(!mismatch.status.success());
    let failure = format!(
        "{}\n{}",
        String::from_utf8_lossy(&mismatch.stdout),
        String::from_utf8_lossy(&mismatch.stderr),
    )
    .to_ascii_lowercase();
    assert!(
        failure.contains("sha256") || failure.contains("sha-256"),
        "digest must fail before opening the invalid ZIP: {failure}"
    );

    drop(server);
    let repeated = pinned_download_receipt(&run(&zip_digest));
    assert_eq!(repeated["reused"], true);
    assert_eq!(repeated["asset"], first["asset"]);
    assert_eq!(repeated["artifact"], first["artifact"]);
    assert_eq!(fs::read(&artifact).expect("pinned EPF after bad pin"), epf);
    assert!(
        !run(&other_digest).status.success(),
        "failed pin must not become an offline cache hit"
    );

    let cached_zip = walkdir::WalkDir::new(&cache)
        .into_iter()
        .map(|entry| entry.expect("cache entry"))
        .filter(|entry| entry.file_type().is_file())
        .find(|entry| fs::read(entry.path()).expect("cached file") == zip_contents)
        .expect("the same pinned archive is retained for offline validation");
    fs::write(cached_zip.path(), b"tampered Vanessa archive").expect("tampered archive");
    assert!(
        !run(&zip_digest).status.success(),
        "an archive altered after download must never count as a verified cache hit"
    );
    fs::write(cached_zip.path(), zip_contents).expect("restore test archive");
    fs::write(&artifact, b"tampered Vanessa EPF").expect("tampered EPF");
    assert!(
        !run(&zip_digest).status.success(),
        "an EPF altered after extraction must never count as a verified cache hit"
    );
}

#[test]
fn tools_download_offline_checks_the_exact_pin_without_any_network_requests() {
    for (tool, repo, tag, name) in [
        (
            "client-mcp",
            "1c-neurofish/onec-client-mcp-devkit",
            "v0.6.4",
            "client_mcp.cfe",
        ),
        (
            "yaxunit",
            "bia-technologies/yaxunit",
            "25.12",
            "YAxUnit-25.12.cfe",
        ),
        (
            "vanessa",
            "Pr-Mex/vanessa-automation-single",
            "1.2.043.1",
            "vanessa-automation-single.1.2.043.1.zip",
        ),
    ] {
        let dir = temp_workspace();
        let cache = dir.path().join("external cache");
        let root = dir.path().join("server");
        let asset = root.join("assets").join(name);
        fs::create_dir_all(root.join("assets")).expect("assets");
        let contents = "expected tool bytes";
        if tool == "vanessa" {
            make_zip(&asset, &[("vanessa-automation-single.epf", contents)]);
        } else {
            fs::write(&asset, contents).expect("fixture CFE");
        }
        let digest = pinned_sha256(&fs::read(&asset).expect("asset"));
        let (server, port) = FixtureServer::start(&root);
        write_pinned_release(&root, port, repo, tag, name, 123, &digest);
        let connections = || server.connections.load(Ordering::Relaxed);
        let offline = |version: &str, sha: &str| {
            let before = connections();
            let output = pinned_download_command(dir.path(), &cache, port, tool, version, sha)
                .arg("--offline")
                .output()
                .expect("offline verification");
            assert_eq!(connections(), before, "{tool} contacted the network");
            output
        };
        assert_pinned_download_failure(&offline(tag, &digest), None);
        let fetch = |sha: &str| {
            pinned_download_command(dir.path(), &cache, port, tool, tag, sha)
                .output()
                .expect("online download")
        };
        let first = pinned_download_receipt(&fetch(&digest));
        assert_eq!(connections(), 2, "only exact release and asset for {tool}");
        assert_eq!(first["tool"], tool);
        assert_eq!(first["tag"], tag);
        assert_eq!(first["reused"], false);
        assert_eq!(first["asset"]["sha256"], digest);
        assert_eq!(
            first["artifact"]["sha256"],
            pinned_sha256(contents.as_bytes())
        );
        let artifact = receipt_artifact_path(&first, &cache);
        for _ in 0..2 {
            let hit = pinned_download_receipt(&offline(tag, &digest));
            assert_eq!(hit["reused"], true);
            for key in ["tool", "tag", "asset", "artifact"] {
                assert_eq!(hit[key], first[key]);
            }
            assert_eq!(
                fs::read(&artifact).expect("unchanged artifact"),
                contents.as_bytes()
            );
        }
        assert_pinned_download_failure(&offline("another-version", &digest), None);
        let wrong = pinned_sha256(b"wrong");
        assert_pinned_download_failure(&offline(tag, &wrong), None);
        assert_pinned_download_failure(&fetch(&wrong), Some("checksum_mismatch"));
        let entries = fs::read_dir(cache.join("tools/pinned-v1"))
            .expect("cache entries")
            .map(|entry| {
                entry
                    .expect("entry")
                    .path()
                    .canonicalize()
                    .expect("cache path")
            })
            .filter(|path| path.is_dir())
            .collect::<Vec<_>>();
        assert_eq!(
            entries,
            vec![artifact
                .parent()
                .expect("pin directory")
                .canonicalize()
                .expect("pin path")],
            "a failed pin must leave only the successful entry"
        );
        assert_pinned_download_failure(&offline(tag, &wrong), None);
        let private_bytes = "private-artifact-marker-27";
        fs::write(&artifact, private_bytes).expect("corrupt artifact");
        let failure = offline(tag, &digest);
        for stream in [&failure.stdout, &failure.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains(private_bytes));
        }
        if tool == "vanessa" {
            assert_pinned_download_failure(&failure, None);
            fs::write(&artifact, contents).expect("restore EPF");
            fs::write(artifact.with_file_name("published.zip"), b"tampered").expect("corrupt ZIP");
            assert_pinned_download_failure(&offline(tag, &digest), Some("checksum_mismatch"));
        } else {
            assert_pinned_download_failure(&failure, Some("checksum_mismatch"));
        }
    }
}

#[test]
fn tools_download_offline_requires_cache_only_tag_and_sha_before_network() {
    let dir = temp_workspace();
    let (server, port) = FixtureServer::start(dir.path());
    let digest = pinned_sha256(b"fixture");
    for tool in ["yaxunit", "vanessa", "client-mcp"] {
        let cache = dir.path().join("cache");
        let full = vec!["--cache-only", "--tag", "v1", "--sha256", &digest];
        for (workdir, args) in [
            (None, full.clone()),
            (Some(Path::new("relative")), full),
            (
                Some(cache.as_path()),
                vec!["--tag", "v1", "--sha256", &digest],
            ),
            (Some(cache.as_path()), vec!["--cache-only", "--tag", "v1"]),
            (
                Some(cache.as_path()),
                vec!["--cache-only", "--sha256", &digest],
            ),
            (Some(cache.as_path()), vec![]),
        ] {
            let mut command = v8_runner_command();
            if let Some(path) = workdir {
                command.arg("--workdir").arg(path);
            }
            let output = command
                .current_dir(dir.path())
                .env_remove("V8TR_CONFIG")
                .env(
                    "V8TR_GITHUB_API_BASE_URL",
                    format!("http://127.0.0.1:{port}"),
                )
                .args(["--json-message", "tools", "download", tool, "--offline"])
                .args(&args)
                .output()
                .expect("invalid offline options");
            assert!(!output.status.success(), "{tool} {args:?}");
            assert_eq!(server.connections.load(Ordering::Relaxed), 0);
        }
    }
}

#[test]
fn tools_download_cache_only_rejects_missing_or_invalid_pin_before_creating_cache() {
    let dir = temp_workspace();
    let cache = dir.path().join("unused cache");
    let (server, port) = FixtureServer::start(&dir.path().join("empty server"));
    for pin_args in [
        vec!["--tag", "25.12"],
        vec![
            "--sha256",
            "0000000000000000000000000000000000000000000000000000000000000000",
        ],
        vec!["--tag", "25.12", "--sha256", "not-a-digest"],
    ] {
        let output = v8_runner_command()
            .current_dir(dir.path())
            .env_remove("V8TR_CONFIG")
            .env(
                "V8TR_GITHUB_API_BASE_URL",
                format!("http://127.0.0.1:{port}"),
            )
            .arg("--workdir")
            .arg(&cache)
            .args([
                "--json-message",
                "tools",
                "download",
                "yaxunit",
                "--cache-only",
            ])
            .args(&pin_args)
            .output()
            .expect("invalid pinned download");
        assert!(!output.status.success(), "{pin_args:?}");
        assert!(!cache.exists(), "{pin_args:?} created a cache");
    }
    assert_eq!(server.connections.load(Ordering::Relaxed), 0);
}

#[cfg(unix)]
#[test]
fn tools_download_cache_only_refuses_a_dangling_native_lock_symlink_before_network() {
    let dir = temp_workspace();
    let cache = dir.path().join("external cache");
    let pinned_cache = cache.join("tools").join("pinned-v1");
    fs::create_dir_all(&pinned_cache).expect("prepare cache");
    let tag = "25.12";
    let contents = b"pinned YAxUnit CFE";
    let digest = pinned_sha256(contents);
    let key = pinned_sha256(format!("yaxunit\0{tag}\0{digest}").as_bytes());
    let native_lock = pinned_cache.join(format!("{key}.lock"));
    let outside = dir.path().join("must-not-be-created");
    std::os::unix::fs::symlink(&outside, &native_lock).expect("place dangling lock symlink");

    let server_root = dir.path().join("server");
    let assets = server_root.join("assets");
    let asset_name = "YAxUnit-25.12.cfe";
    fs::create_dir_all(&assets).expect("assets directory");
    fs::write(assets.join(asset_name), contents).expect("fixture CFE");
    let (server, port) = FixtureServer::start(&server_root);
    write_pinned_release(
        &server_root,
        port,
        "bia-technologies/yaxunit",
        tag,
        asset_name,
        334915768,
        &digest,
    );

    let output = pinned_download_command(dir.path(), &cache, port, "yaxunit", tag, &digest)
        .output()
        .expect("pinned download with a dangling native lock");
    assert!(
        !output.status.success(),
        "cache must refuse the lock symlink: {}",
        String::from_utf8_lossy(&output.stdout),
    );
    assert_eq!(server.connections.load(Ordering::Relaxed), 0);
    assert_eq!(fs::read_link(&native_lock).expect("lock symlink"), outside);
    assert_eq!(
        fs::symlink_metadata(&outside)
            .expect_err("external target must stay absent")
            .kind(),
        std::io::ErrorKind::NotFound,
    );
}

#[test]
fn tools_download_follows_302_redirects() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture_with_redirect_prefix(&server_root, port, "/redirect302");

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}/redirect302"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "client-mcp",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.path().join("work/tools/client_mcp.cfe").exists());
}

#[test]
fn tools_download_artifacts_keeps_yaxunit_out_of_source_sets() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "yaxunit",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let config = fs::read_to_string(&config_path).expect("config");
    assert!(!config.contains("name: tests"));
    assert!(dir.path().join("work/tools/YAxUnit-25.12.cfe").exists());
    assert!(!dir.path().join("v8project.local.yaml").exists());
}

#[test]
fn tools_download_artifacts_handles_large_assets_without_pipe_deadlock() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);
    fs::write(
        server_root.join("assets").join("YAxUnit-25.12.cfe"),
        vec![b'x'; 8 * 1024 * 1024],
    )
    .expect("large yax asset");

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "yaxunit",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::metadata(dir.path().join("work/tools/YAxUnit-25.12.cfe"))
            .expect("large asset")
            .len(),
        8 * 1024 * 1024
    );
}

#[test]
fn tools_download_sources_refuses_to_replace_unmanaged_tests_dir() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let user_file = dir.path().join("tests/custom.feature");
    fs::create_dir_all(user_file.parent().expect("tests parent")).expect("tests dir");
    fs::write(&user_file, "user content").expect("user test");

    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "yaxunit",
            "--sources",
            "--force",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(&user_file).expect("user file"),
        "user content"
    );
}

#[test]
fn tools_download_artifacts_requires_designer_builder() {
    let dir = temp_workspace();
    let config_path = write_minimal_config_with_builder(dir.path(), "IBCMD");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "client-mcp",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(combined.contains("needs the Designer as the push provider"));
}

#[test]
fn tools_download_force_refuses_to_replace_unmanaged_tool_file() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let user_file = dir.path().join("work/tools/vanessa-automation-single.epf");
    fs::create_dir_all(user_file.parent().expect("tools parent")).expect("tools dir");
    fs::write(&user_file, "user epf").expect("user epf");

    let server_root = dir.path().join("server");
    let (_server, port) = FixtureServer::start(&server_root);
    write_http_fixture(&server_root, port);

    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "vanessa",
            "--force",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(&user_file).expect("user file"),
        "user epf"
    );
}

/// DEC.2026-09-20.A-COMMAND-HAS-NO-DEADLINE, at the command boundary.
///
/// Раньше `execution_timeout: 200` обрывал эту загрузку на 200-й миллисекунде. Теперь
/// медленное зеркало дожидаются: обрывает загрузку только тишина в сокете, а отвечающий
/// с задержкой сервер тишиной не является. Провал приходит по содержимому ответа, а не
/// по часам.
#[test]
fn a_slow_mirror_is_waited_for_instead_of_being_cut_off_by_a_command_budget() {
    const RESPONSE_DELAY: Duration = Duration::from_secs(2);

    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let (_server, port) = FixtureServer::start_with_mode(None, RESPONSE_DELAY);

    let started = std::time::Instant::now();
    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "yaxunit",
        ])
        .output()
        .expect("run command");
    let elapsed = started.elapsed();

    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elapsed >= RESPONSE_DELAY,
        "the slow response must be waited for, not cut short; elapsed={elapsed:?}"
    );
    assert!(!output.status.success(), "{combined}");
    assert!(
        !combined.contains("timed out"),
        "the failure must come from the response, not from a clock: {combined}"
    );
}

#[test]
fn tools_download_sources_rejects_conflicting_tests_source_set() {
    let dir = temp_workspace();
    let config_path = write_minimal_config(dir.path());
    let mut config = fs::read_to_string(&config_path).expect("config");
    config = config.replace(
        "tools:\n",
        "  - name: tests\n    type: CONFIGURATION\n    path: custom-tests\ntools:\n",
    );
    fs::write(&config_path, config).expect("config");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "tools",
            "download",
            "yaxunit",
            "--sources",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(combined.contains("source-set 'tests' already exists"));
    assert!(!dir.path().join("tests").exists());
}

/// `client_mcp.cfe` регистрируется расширением-инструментом, а его ставит только
/// Конфигуратор: без ключа `providers.push` агент из цепочки `push` при таком расширении
/// выпадает, и скачивание артефакта проходит; ключ, назначивший агента, — отказ.
#[test]
fn tools_download_client_mcp_artifact_follows_the_push_chain_shaped_by_the_tool_extension() {
    for (builder, accepted) in [("DEFAULT", true), ("AGENT", false)] {
        let dir = temp_workspace();
        let config_path = write_minimal_config_with_builder(dir.path(), builder);
        let server_root = dir.path().join("server");
        let (_server, port) = FixtureServer::start(&server_root);
        write_http_fixture(&server_root, port);

        let output = v8_runner_command()
            .env(
                "V8TR_GITHUB_API_BASE_URL",
                format!("http://127.0.0.1:{port}"),
            )
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "tools",
                "download",
                "client-mcp",
            ])
            .output()
            .expect("run client-mcp command");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.success(), accepted, "{builder}: {stdout}");
        if !accepted {
            assert!(
                stdout.contains("needs the Designer as the push provider"),
                "{builder}: {stdout}"
            );
        }
    }
}

fn assert_late_target_preserved(asset: &'static str, user_path: &str, marker: &str, args: &[&str]) {
    let dir = temp_workspace();
    let config = write_minimal_config(dir.path());
    let server_root = dir.path().join("server");
    let user_file = dir.path().join(user_path);
    let late_file = user_file.clone();
    let (_server, port) =
        FixtureServer::start_with_hook(Some(server_root.clone()), Duration::ZERO, move |path| {
            if path == asset {
                fs::create_dir_all(late_file.parent().unwrap()).expect("create user directory");
                fs::write(&late_file, "user content").expect("create user file");
            }
        });
    write_http_fixture(&server_root, port);
    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .arg("--config")
        .arg(config)
        .args(["tools", "download", "yaxunit", "--force"])
        .args(args)
        .output()
        .expect("run command");
    assert!(
        !output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(
        fs::read_to_string(user_file).expect("preserved file"),
        "user content"
    );
    assert!(!dir.path().join(marker).exists());
}

#[test]
fn tools_download_force_preserves_late_file() {
    assert_late_target_preserved(
        "/assets/YAxUnit-25.12.cfe",
        "work/tools/YAxUnit-25.12.cfe",
        "work/tools/.YAxUnit-25.12.cfe.v8-runner-tools-download.json",
        &[],
    );
}

#[test]
fn tools_download_force_preserves_late_directory() {
    assert_late_target_preserved(
        "/archives/yaxunit.zip",
        "tests/custom.feature",
        ".local/tools/.tests.v8-runner-tools-download.json",
        &["--sources"],
    );
}

#[test]
fn tools_download_preserves_project_replaced_during_transfer() {
    let dir = temp_workspace();
    let config = write_minimal_config(dir.path());
    let replacement = fs::read_to_string(&config).unwrap() + "\n# another project\n";
    let contents = replacement.clone();
    let path = config.clone();
    let server_root = dir.path().join("server");
    let (_server, port) =
        FixtureServer::start_with_hook(Some(server_root.clone()), Duration::ZERO, move |asset| {
            if asset == "/archives/yaxunit.zip" {
                fs::rename(&path, path.with_extension("old")).unwrap();
                fs::write(&path, &contents).unwrap();
            }
        });
    write_http_fixture(&server_root, port);
    let output = v8_runner_command()
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .arg("--config")
        .arg(&config)
        .args(["tools", "download", "yaxunit", "--sources"])
        .output()
        .unwrap();
    assert_eq!(fs::read_to_string(config).unwrap(), replacement);
    assert!(!output.status.success());
}

fn project_tools(root: &Path, port: u16, offline: bool) -> Value {
    project_options(root, port, offline, false)
}
fn project_options(root: &Path, port: u16, offline: bool, update: bool) -> Value {
    let mut cmd = v8_runner_command();
    cmd.current_dir(root)
        .env_remove("V8TR_CONFIG")
        .env(
            "V8TR_GITHUB_API_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        )
        .args(["--json-message", "tools", "download", "project"]);
    if update {
        cmd.arg("--update");
    }
    if offline {
        cmd.arg("--offline");
    }
    let out = cmd.output().unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(value["ok"], out.status.success(), "{value}");
    if out.status.success() {
        assert_data_matches_its_command_form(&value, "tools download project");
    }
    value
}

#[test]
fn project_restores_verified_releases_without_network() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let (server, port) = FixtureServer::start(root);
    let analyzer = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "bsl-analyzer-windows-amd64.exe",
        ("linux", "x86_64") => "bsl-analyzer-linux-amd64",
        ("macos", "aarch64") => "bsl-analyzer-darwin-arm64",
        _ => return,
    };
    let mut yaml = fs::read_to_string(&config).unwrap();
    yaml.push_str("  dependencies:\n");
    fs::create_dir_all(root.join("assets")).unwrap();
    for (tool, repo, name, file) in [
        (
            "yaxunit",
            "bia-technologies/yaxunit",
            "YAxUnit-v1.cfe",
            "suite.cfe",
        ),
        (
            "vanessa",
            "Pr-Mex/vanessa-automation-single",
            "vanessa-automation-single.v1.zip",
            "va.epf",
        ),
        (
            "bsl-analyzer",
            "itrous/bsl-analyzer",
            analyzer,
            "analyzer.exe",
        ),
        (
            "bsl-language-server",
            "1c-syntax/bsl-language-server",
            "bsl-language-server-1-exec.jar",
            "server.jar",
        ),
    ] {
        yaml.push_str(&format!("    - {{tool: {tool}, tag: v1, name: {file}}}\n"));
        let path = root.join("assets").join(name);
        if tool == "vanessa" {
            make_zip(&path, &[("vanessa-automation-single.epf", tool)]);
        } else {
            fs::write(&path, tool).unwrap();
        }
        write_pinned_release(
            root,
            port,
            repo,
            "v1",
            name,
            42,
            &pinned_sha256(&fs::read(&path).unwrap()),
        );
        if tool == "yaxunit" {
            let meta = root.join("repos").join(repo).join("releases/tags/v1");
            let mut release: Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
            release["assets"][0]["digest"] = Value::Null;
            fs::write(meta, release.to_string()).unwrap();
        }
    }
    fs::write(&config, yaml).unwrap();
    let miss = project_tools(root, port, true);
    assert!(miss["error"].to_string().contains("yaxunit v1"), "{miss}");
    assert_eq!(server.connections.load(Ordering::SeqCst), 0);
    let first = project_tools(root, port, false);
    assert_eq!(first["ok"], true, "{first}");
    let calls = server.connections.load(Ordering::SeqCst);
    for file in ["suite.cfe", "va.epf", "analyzer.exe", "server.jar"] {
        fs::remove_file(root.join("work/tools").join(file)).unwrap();
    }
    let again = project_tools(root, port, true);
    assert_eq!(again["ok"], true, "{again}");
    for i in 0..4 {
        let item = &again["data"]["tools"][i];
        assert_eq!(item["tag"], "v1");
        assert_eq!(item["source"], "cache");
        assert_eq!(first["data"]["tools"][i]["source"], "release");
        let bytes = fs::read(item["artifact"]["path"].as_str().unwrap()).unwrap();
        assert_eq!(item["artifact"]["sha256"], pinned_sha256(&bytes));
        assert_eq!(bytes, item["tool"].as_str().unwrap().as_bytes());
    }
    let target = root.join("work/tools/suite.cfe");
    fs::write(&target, "mine").unwrap();
    assert_eq!(project_tools(root, port, true)["ok"], false);
    assert_eq!(fs::read(target).unwrap(), b"mine");
    assert_eq!(server.connections.load(Ordering::SeqCst), calls);
}

#[test]
fn project_reuses_a_release_after_pinning_its_digest() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let base = fs::read_to_string(&config).unwrap();
    let (server, port) = FixtureServer::start(root);
    let name = "vanessa-automation-single.v1.zip";
    let path = root.join("assets").join(name);
    let publish = |contents: &str| {
        make_zip(&path, &[("vanessa-automation-single.epf", contents)]);
        let digest = pinned_sha256(&fs::read(&path).unwrap());
        write_pinned_release(
            root,
            port,
            "Pr-Mex/vanessa-automation-single",
            "v1",
            name,
            42,
            &digest,
        );
        digest
    };
    let configure = |pin: &str| {
        let yaml = format!(
            "{base}  dependencies:\n    - tool: vanessa\n      tag: v1\n      name: va.epf\n{pin}"
        );
        fs::write(&config, yaml).unwrap();
    };
    let digest = publish("first");
    configure("");
    assert_eq!(project_tools(root, port, false)["ok"], true);
    let target = root.join("work/tools/va.epf");
    fs::remove_file(&target).unwrap();
    configure(&format!("      sha256: '{}'\n", digest.to_uppercase()));
    for offline in [true, false] {
        let response = project_tools(root, port, offline);
        let item = &response["data"]["tools"][0];
        assert_eq!(item["source"], "cache", "{response}");
        assert_eq!(item["asset"]["sha256"], digest);
        assert_eq!(fs::read(&target).unwrap(), b"first");
        fs::remove_file(&target).unwrap();
    }
    // Project reuse must neither populate nor change the strict cache-only key.
    let strict = pinned_download_command(root, &root.join("work"), port, "vanessa", "v1", &digest)
        .arg("--offline")
        .output()
        .unwrap();
    assert_pinned_download_failure(&strict, None);
    let other = publish("second");
    configure(&format!("      sha256: '{other}'\n"));
    assert_eq!(project_tools(root, port, true)["ok"], false);
    assert!(!target.exists());
    assert_eq!(server.connections.load(Ordering::SeqCst), 2);
    assert_eq!(
        project_tools(root, port, false)["data"]["tools"][0]["source"],
        "release"
    );
    assert_eq!(fs::read(&target).unwrap(), b"second");
    assert_eq!(project_tools(root, port, true)["ok"], true);
    assert_eq!(server.connections.load(Ordering::SeqCst), 4);
}

#[test]
fn project_checks_local_version_pin_and_rejects_unsafe_names() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let base = fs::read_to_string(&config).unwrap();
    let (server, port) = FixtureServer::start(root);
    fs::write(root.join("local.jar"), "jar").unwrap();
    let pin = pinned_sha256(b"jar");
    for (name, digest, ok) in [
        ("../bad", &pin[..], false),
        (".va.epf.v8-runner-tools-download.json", &pin, false),
        ("server.jar", "", false),
        ("server.jar", &pinned_sha256(b"other"), false),
        ("server.jar", &pin, true),
    ] {
        let sha = if digest.is_empty() {
            String::new()
        } else {
            format!(", sha256: '{digest}'")
        };
        fs::write(&config,format!("{base}  dependencies:\n    - {{tool: bsl-language-server, tag: v1, path: local.jar, name: {name}{sha}}}\n")).unwrap();
        let value = project_tools(root, port, false);
        assert_eq!(value["ok"], ok, "{value}");
        if ok {
            assert_eq!(value["data"]["tools"][0]["source"], "local-pin");
        }
    }
    assert_eq!(server.connections.load(Ordering::SeqCst), 0);
}

#[test]
fn project_rejects_a_wrong_published_checksum() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let (server, port) = FixtureServer::start(root);
    fs::write(
        &config,
        format!(
            "{}  dependencies:\n    - {{tool: yaxunit, tag: v1, name: unit.cfe}}\n",
            fs::read_to_string(&config).unwrap()
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/YAxUnit-v1.cfe"), "bad").unwrap();
    write_pinned_release(
        root,
        port,
        "bia-technologies/yaxunit",
        "v1",
        "YAxUnit-v1.cfe",
        1,
        &pinned_sha256(b"good"),
    );
    let failed = project_tools(root, port, false);
    assert!(
        failed["error"].to_string().contains("published sha256"),
        "{failed}"
    );
    let pinned = fs::read_to_string(&config).unwrap().replace(
        "name: unit.cfe",
        &format!("name: unit.cfe, sha256: '{}'", pinned_sha256(b"bad")),
    );
    fs::write(&config, pinned).unwrap();
    assert_eq!(project_tools(root, port, false)["ok"], false);
    assert_eq!(server.connections.load(Ordering::SeqCst), 4);
    assert!(!root.join("work/tools/unit.cfe").exists());
}

// Windows prevents renaming a directory containing the active pin lock.
#[cfg(unix)]
#[test]
fn project_rejects_tools_directory_replaced_during_download() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let tools = root.join("work/tools");
    let (_server, port) =
        FixtureServer::start_with_hook(Some(root.to_owned()), Duration::ZERO, move |path| {
            if path == "/assets/YAxUnit-v1.cfe" {
                fs::rename(&tools, tools.with_file_name("original")).unwrap();
                fs::create_dir_all(tools.join("pinned-v1")).unwrap();
            }
        });
    fs::write(
        &config,
        format!(
            "{}  dependencies:\n    - {{tool: yaxunit, tag: v1, name: unit.cfe}}\n",
            fs::read_to_string(&config).unwrap()
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/YAxUnit-v1.cfe"), "good").unwrap();
    write_pinned_release(
        root,
        port,
        "bia-technologies/yaxunit",
        "v1",
        "YAxUnit-v1.cfe",
        1,
        &pinned_sha256(b"good"),
    );
    let error = project_tools(root, port, false);
    assert_eq!(error["ok"], false, "{error}");
    assert!(root.join("work/original").is_dir());
    assert_eq!(
        fs::read_dir(root.join("work/tools/pinned-v1"))
            .unwrap()
            .count(),
        0
    );
    assert!(!root.join("work/tools/unit.cfe").exists());
}

#[test]
fn project_updates_only_the_unchanged_owned_file_offline() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let base = fs::read_to_string(&config).unwrap();
    let (server, port) = FixtureServer::start(root);
    let target = root.join("work/tools/unit.cfe");
    let set = |v: &str| {
        fs::write(root.join("input"), v).unwrap();
        fs::write(&config,format!("{base}  dependencies:\n    - {{tool: yaxunit, tag: {v}, name: unit.cfe, path: input, sha256: '{}'}}\n",pinned_sha256(v.as_bytes()))).unwrap();
    };
    let update = || project_options(root, port, true, true);
    set("v1");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let marker = target.with_file_name(".unit.cfe.project.v8-runner-tools-download.json");
    fs::write(&marker, "[]").unwrap();
    assert_eq!(update()["ok"], false);
    assert_eq!(fs::read(&marker).unwrap(), b"[]");
    fs::remove_file(&marker).unwrap();
    assert_eq!(project_tools(root, port, true)["ok"], true);
    set("v2");
    assert_eq!(project_tools(root, port, true)["ok"], false);
    assert_eq!(fs::read(&target).unwrap(), b"v1");
    #[cfg(windows)]
    {
        // Force Windows to reject replacement after the new marker was published.
        use std::os::windows::fs::OpenOptionsExt;
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&target)
            .unwrap();
        let previous = fs::read(&marker).unwrap();
        assert_eq!(update()["ok"], false);
        assert_ne!(fs::read(&marker).unwrap(), previous);
        assert_eq!(fs::read(&target).unwrap(), b"v1");
    }
    let answer = update();
    assert_eq!(answer["data"]["tools"][0]["tag"], "v2", "{answer}");
    assert_eq!(fs::read(&target).unwrap(), b"v2");
    assert_eq!(update()["ok"], true);
    set("v3");
    fs::write(&target, "manual").unwrap();
    assert_eq!(update()["ok"], false);
    assert_eq!(fs::read(&target).unwrap(), b"manual");
    fs::rename(&target, target.with_extension("saved")).unwrap();
    fs::write(&target, "v2").unwrap();
    assert_eq!(update()["ok"], false);
    assert_eq!(fs::read(&target).unwrap(), b"v2");
    assert_eq!(server.connections.load(Ordering::SeqCst), 0);
}

#[test]
fn project_shares_a_release_but_not_working_files() {
    let dir = temp_workspace();
    let root = dir.path();
    let (server, port) = FixtureServer::start(root);
    let hash = pinned_sha256(b"good");
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/YAxUnit-v1.cfe"), "good").unwrap();
    write_pinned_release(
        root,
        port,
        "bia-technologies/yaxunit",
        "v1",
        "YAxUnit-v1.cfe",
        1,
        &hash,
    );
    let cache = root.join("shared");
    let projects:Vec<_>=(0..10).map(|i|{
        let project=root.join(i.to_string());
        let cfg=write_minimal_config(&project);
        let pin=if i==0{format!(", sha256: '{hash}'")}else{String::new()};
        fs::write(&cfg,format!("{}  cache_root: '{}'\n  dependencies:\n    - {{tool: yaxunit, tag: v1, name: unit.cfe{pin}}}\n",fs::read_to_string(&cfg).unwrap(),cache.display())).unwrap();
        project
    }).collect();
    std::thread::scope(|scope| {
        for project in &projects[..4] {
            scope.spawn(move || {
                let r = project_tools(project, port, false);
                assert_eq!(r["ok"], true, "{r}");
            });
        }
    });
    fs::write(projects[0].join("work/tools/unit.cfe"), "manual").unwrap();
    for project in &projects[1..] {
        assert_eq!(project_tools(project, port, true)["ok"], true);
        assert_eq!(
            fs::read(project.join("work/tools/unit.cfe")).unwrap(),
            b"good"
        );
        assert!(!project.join("work/tools/pinned-v1").exists());
    }
    let entry = fs::read_dir(cache.join("tools/pinned-v1"))
        .unwrap()
        .flatten()
        .find(|e| e.path().is_dir())
        .unwrap()
        .path();
    let mut bytes = vec![7; 1024 * 1024 + 1];
    let mut meta: Value =
        serde_json::from_slice(&fs::read(entry.join("asset.json")).unwrap()).unwrap();
    meta["sha256"] = Value::String(pinned_sha256(&bytes));
    fs::write(entry.join("asset.json"), meta.to_string()).unwrap();
    *bytes.last_mut().unwrap() = 8;
    fs::write(entry.join("YAxUnit.cfe"), bytes).unwrap();
    let target = projects[1].join("work/tools/unit.cfe");
    fs::remove_file(&target).unwrap();
    assert_eq!(project_tools(&projects[1], port, true)["ok"], false);
    assert!(!target.exists());
    assert_eq!(server.connections.load(Ordering::SeqCst), 2);
}

#[test]
fn project_detects_in_place_edits_during_download() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let target = root.join("work/tools/unit.cfe");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, "good").unwrap();
    let edited = target.clone();
    let (_server, port) =
        FixtureServer::start_with_hook(Some(root.to_owned()), Duration::ZERO, move |path| {
            if path == "/assets/YAxUnit-v1.cfe" {
                fs::write(&edited, "edit").unwrap();
            }
        });
    fs::write(
        &config,
        format!(
            "{}  dependencies:\n    - {{tool: yaxunit, tag: v1, name: unit.cfe}}\n",
            fs::read_to_string(&config).unwrap()
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/YAxUnit-v1.cfe"), "good").unwrap();
    write_pinned_release(
        root,
        port,
        "bia-technologies/yaxunit",
        "v1",
        "YAxUnit-v1.cfe",
        1,
        &pinned_sha256(b"good"),
    );
    assert_eq!(project_tools(root, port, false)["ok"], false);
    assert_eq!(fs::read(target).unwrap(), b"edit");
}

#[test]
fn project_publishes_in_order_and_resumes_after_a_bad_third_pin() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let base = fs::read_to_string(&config).unwrap();
    let (server, port) = FixtureServer::start(root);
    fs::create_dir_all(root.join("assets")).unwrap();
    for id in 1..=4 {
        let tag = format!("v{id}");
        let name = format!("YAxUnit-{tag}.cfe");
        fs::write(root.join("assets").join(&name), tag.as_bytes()).unwrap();
        write_pinned_release(
            root,
            port,
            "bia-technologies/yaxunit",
            &tag,
            &name,
            id,
            &pinned_sha256(tag.as_bytes()),
        );
    }
    let set = |broken: bool| {
        let mut yaml = format!("{base}  dependencies:\n");
        for id in 1..=5 {
            let tag = if id == 5 { 1 } else { id };
            let pin = if id == 3 && broken {
                format!(", sha256: '{}'", pinned_sha256(b"wrong"))
            } else {
                String::new()
            };
            yaml.push_str(&format!(
                "    - {{tool: yaxunit, tag: v{tag}, name: file{id}.cfe{pin}}}\n"
            ));
        }
        fs::write(&config, yaml).unwrap();
    };
    set(true);
    let result = project_tools(root, port, false);
    assert_eq!(result["ok"], false, "{result}");
    assert!(
        result["error"].to_string().contains("yaxunit v3"),
        "{result}"
    );
    let folder = root.join("work/tools");
    for id in 1..=5 {
        assert_eq!(folder.join(format!("file{id}.cfe")).exists(), id < 3);
    }
    set(false);
    let resumed = project_tools(root, port, false);
    assert_eq!(resumed["ok"], true, "{resumed}");
    let requests = server.connections.load(Ordering::SeqCst);
    let offline = project_tools(root, port, true);
    assert_eq!(offline["ok"], true);
    for result in [&resumed, &offline] {
        let tools = result["data"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
        for (i, item) in tools.iter().enumerate() {
            let file = format!("file{}.cfe", i + 1);
            assert!(item["artifact"]["path"].as_str().unwrap().ends_with(&file));
            assert_eq!(item["tag"], format!("v{}", 1 + i % 4));
        }
        assert_eq!(tools[4]["source"], "cache");
    }
    assert_eq!(server.connections.load(Ordering::SeqCst), requests);
}

#[test]
fn project_does_not_fetch_repeated_dependencies_twice() {
    let dir = temp_workspace();
    let root = dir.path();
    let config = write_minimal_config(root);
    let (server, port) = FixtureServer::start(root);
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/YAxUnit-v1.cfe"), "one").unwrap();
    write_pinned_release(
        root,
        port,
        "bia-technologies/yaxunit",
        "v1",
        "YAxUnit-v1.cfe",
        1,
        &pinned_sha256(b"one"),
    );
    fs::write(&config,format!("{}  dependencies:\n    - {{tool: yaxunit, tag: v1, name: a}}\n    - {{tool: yaxunit, tag: v1, name: b}}\n",fs::read_to_string(&config).unwrap())).unwrap();
    let result = project_tools(root, port, false);
    assert_eq!(result["data"]["tools"][0]["source"], "release", "{result}");
    assert_eq!(result["data"]["tools"][1]["source"], "cache");
    assert_eq!(server.connections.load(Ordering::SeqCst), 2);
}
