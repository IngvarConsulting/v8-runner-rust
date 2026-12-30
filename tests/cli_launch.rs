#![cfg(unix)]

mod support;

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use support::command_data::assert_data_matches_one_of;
use support::{temp_workspace, v8_runner_command, write_shell_script_atomically};

fn write_script(path: &Path) {
    write_shell_script_atomically(path, "sleep 1");
}

fn write_logging_script(path: &Path, args_log: &Path) {
    let staged_log = args_log.with_extension("tmp");
    write_shell_script_atomically(
        path,
        &format!(
            "printf '%s\n' \"$@\" > '{}'\nmv '{}' '{}'\nsleep 1",
            staged_log.display(),
            staged_log.display(),
            args_log.display()
        ),
    );
}

fn write_bounded_logging_script(path: &Path, args_log: &Path) {
    let staged_log = args_log.with_extension("tmp");
    write_shell_script_atomically(
        path,
        &format!(
            "printf '%s\n' \"$@\" > '{}'\nmv '{}' '{}'\nsleep 60",
            staged_log.display(),
            staged_log.display(),
            args_log.display()
        ),
    );
}

fn read_args_log(path: &Path) -> String {
    let mut args = String::new();
    wait_until(&format!("args log '{}'", path.display()), || {
        args = fs::read_to_string(path).unwrap_or_default();
        !args.is_empty()
    });
    args
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    path.exists()
}

/// Готовность фикстуры — наблюдаемый признак, а не отмеренный срок. Отмеренный срок
/// на загруженной машине истекает раньше, чем фикстуру успевают запланировать, и тогда
/// падает ожидание, а не проверяемое поведение.
const CONDITION_DEADLINE: Duration = Duration::from_secs(45);
const CONDITION_POLL_INTERVAL: Duration = Duration::from_millis(20);

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + CONDITION_DEADLINE;
    while Instant::now() < deadline {
        if ready() {
            return;
        }
        thread::sleep(CONDITION_POLL_INTERVAL);
    }
    assert!(ready(), "timed out waiting for {what}");
}

/// Срок, которому истекать не положено: он ограничивает зависание, а не расписывает,
/// за сколько загруженная машина обязана дойти до фикстуры. Берётся с запасом, которого
/// ей не перебить.
const IDLE_WAIT_TIMEOUT_MS: u64 = 60_000;

/// Ожидание, которому положено сработать: его длительность тест платит целиком,
/// поэтому запас меньше. Загруженная машина (несколько десятков счётных процессов,
/// параллельный прогон и `nice -n 20`) публиковала признак готовности до девяти
/// секунд — срок взят с тройным запасом к измеренному худшему случаю.
const EXPIRING_WAIT_TIMEOUT_MS: u64 = 30_000;

/// Клиент обязан пережить этот бюджет с запасом: завершись фикстура сама, ожидание
/// вернуло бы штатный выход, и тест перестал бы проверять таймаут. Кратность названа
/// здесь, чтобы поднятый бюджет не разошёлся с временем жизни клиента молча.
const CLIENT_OUTLIVES_WAIT_SECS: u64 = 4 * EXPIRING_WAIT_TIMEOUT_MS / 1_000;

/// Файл признака создаётся перенаправлением до того, как в него что-то записано,
/// поэтому готовностью считается прочитанное значение, а не существование файла.
fn published_pid(path: &Path) -> Option<String> {
    let pid = fs::read_to_string(path).ok()?;
    let pid = pid.trim().to_owned();
    (!pid.is_empty()).then_some(pid)
}

fn process_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("probe descendant")
        .success()
}

struct FakeHttpRequest {
    method: String,
    session_id: Option<String>,
    body: Option<Value>,
}

#[derive(Default)]
struct FakeMcpRequests {
    initializes: usize,
    tools_lists: usize,
    deletes: usize,
}

struct FakeMcpServer {
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<FakeMcpRequests>>,
}

impl FakeMcpServer {
    fn finish(mut self) -> FakeMcpRequests {
        self.shutdown.store(true, Ordering::Release);
        self.thread
            .take()
            .expect("fake MCP thread")
            .join()
            .expect("fake MCP server exits")
    }
}

impl Drop for FakeMcpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            // finish surfaces server panics; Drop also cleans up during test unwinding.
            let result = thread.join();
            if !thread::panicking() {
                result.expect("fake MCP server exits");
            }
        }
    }
}

#[derive(Clone, Copy)]
enum FakeMcpScenario {
    Normal,
    Unavailable,
    Empty,
    LostInitializeReply,
}

fn start_fake_mcp_server(tools: &[&str]) -> (u16, FakeMcpServer) {
    start_fake_mcp_server_with_scenario(tools, FakeMcpScenario::Normal)
}

fn start_fake_mcp_server_with_scenario(
    tools: &[&str],
    scenario: FakeMcpScenario,
) -> (u16, FakeMcpServer) {
    let tools = tools
        .iter()
        .map(|tool| (*tool).to_owned())
        .collect::<Vec<_>>();
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake MCP server");
    let port = listener.local_addr().expect("fake MCP local addr").port();
    listener
        .set_nonblocking(true)
        .expect("fake MCP nonblocking listener");
    let shutdown = Arc::new(AtomicBool::new(false));
    let thread_shutdown = shutdown.clone();
    let handle = thread::spawn(move || {
        let mut requests = FakeMcpRequests::default();
        let mut session_id = None;
        let mut initialized_notification_seen = false;
        while !thread_shutdown.load(Ordering::Acquire) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("fake MCP accept: {error}"),
            };
            if thread_shutdown.load(Ordering::Acquire) {
                break;
            }
            stream
                .set_nonblocking(false)
                .expect("fake MCP blocking stream");
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .expect("fake MCP write timeout");
            let Some(http_request) = read_http_json_request(&mut stream) else {
                continue;
            };
            if http_request.method == "DELETE" {
                assert!(session_id.is_some(), "DELETE needs an active session");
                assert_eq!(http_request.session_id, session_id);
                let _ = write!(
                    stream,
                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                requests.deletes += 1;
                session_id = None;
                initialized_notification_seen = false;
                continue;
            }
            assert_eq!(http_request.method, "POST");
            let request = http_request.body.expect("json rpc body");
            let method = request["method"].as_str().expect("json rpc method");
            if method != "initialize" {
                assert!(session_id.is_some(), "request needs an active session");
                assert_eq!(http_request.session_id, session_id);
            }
            let result = match method {
                "initialize" => {
                    assert!(http_request.session_id.is_none());
                    requests.initializes += 1;
                    session_id = Some(format!("fake-session-{}", requests.initializes));
                    initialized_notification_seen = false;
                    // A lost reply leaves the client without the session ID needed for DELETE.
                    if requests.initializes == 1
                        && matches!(scenario, FakeMcpScenario::LostInitializeReply)
                    {
                        continue;
                    }
                    json!({
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "serverInfo": { "name": "fake-client-mcp", "version": "1" }
                    })
                }
                "tools/list" => {
                    assert!(
                        initialized_notification_seen,
                        "tools/list must follow this session's initialized notification"
                    );
                    requests.tools_lists += 1;
                    if requests.tools_lists == 1 && matches!(scenario, FakeMcpScenario::Unavailable)
                    {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        continue;
                    }
                    json!({
                        "tools": tools.iter().filter(|_| {
                            requests.tools_lists != 1 || !matches!(scenario, FakeMcpScenario::Empty)
                        }).map(|name| {
                            json!({
                                "name": name,
                                "description": "",
                                "inputSchema": { "type": "object" }
                            })
                        }).collect::<Vec<_>>()
                    })
                }
                "notifications/initialized" => {
                    assert!(!initialized_notification_seen);
                    initialized_notification_seen = true;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                _ => panic!("unexpected fake MCP method: {method}"),
            };
            let body = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": request["id"].clone(),
                "result": result,
            }))
            .expect("response json");
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                session_id.as_deref().expect("response session"),
                body.len()
            )
            .and_then(|_| stream.write_all(&body));
        }
        assert!(requests.initializes > 0, "expected initialize");
        assert!(requests.tools_lists > 0, "expected tools/list");
        requests
    });
    (
        port,
        FakeMcpServer {
            shutdown,
            thread: Some(handle),
        },
    )
}

struct UnresponsiveEndpoint {
    address: std::net::SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl UnresponsiveEndpoint {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind unresponsive endpoint");
        let address = listener
            .local_addr()
            .expect("unresponsive endpoint address");
        listener
            .set_nonblocking(true)
            .expect("unresponsive endpoint nonblocking");
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = shutdown.clone();
        let thread = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            address,
            shutdown,
            thread: Some(thread),
        }
    }

    fn port(&self) -> u16 {
        self.address.port()
    }
}

impl Drop for UnresponsiveEndpoint {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.address);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_http_json_request(stream: &mut TcpStream) -> Option<FakeHttpRequest> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut bytes = Vec::new();
    let mut buffer = [0; 1024];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "fake MCP request deadline");
        stream
            .set_read_timeout(Some(remaining))
            .expect("read timeout");
        let read = stream.read(&mut buffer).expect("read request");
        if read == 0 {
            assert!(bytes.is_empty(), "request closed before body");
            return None;
        }
        bytes.extend_from_slice(&buffer[..read]);
        if let Some((method, session_id, body_start, content_length)) = http_body_bounds(&bytes) {
            if bytes.len() >= body_start + content_length {
                let body = if content_length == 0 {
                    None
                } else {
                    Some(
                        serde_json::from_slice(&bytes[body_start..body_start + content_length])
                            .expect("request json"),
                    )
                };
                return Some(FakeHttpRequest {
                    method,
                    session_id,
                    body,
                });
            }
        }
    }
}

#[test]
#[should_panic(expected = "request closed before body")]
fn fake_mcp_server_rejects_truncated_request_body() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind listener");
    let mut client = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
    let (mut stream, _) = listener.accept().expect("accept");
    client
        .write_all(b"POST /mcp HTTP/1.1\r\nContent-Length: 2\r\n\r\n{")
        .expect("write partial request");
    drop(client);
    let _ = read_http_json_request(&mut stream);
}

fn http_body_bounds(bytes: &[u8]) -> Option<(String, Option<String>, usize, usize)> {
    let header_end = bytes.windows(4).position(|window| window == b"\r\n\r\n")?;
    let headers = String::from_utf8_lossy(&bytes[..header_end]);
    let method = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or_default()
        .to_owned();
    let session_id = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("mcp-session-id"))
        .map(|(_, value)| value.trim().to_owned());
    let content_length = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    Some((method, session_id, header_end + 4, content_length))
}

fn insert_client_mcp_config(path: &Path, body: &str) {
    let config = fs::read_to_string(path).expect("config");
    let updated = if config.contains("tools:\n  client_mcp:\n") {
        config.replace(
            "tools:\n  client_mcp:\n",
            &format!("tools:\n  client_mcp:\n{body}"),
        )
    } else {
        config.replace(
            "tools:\n  platform:",
            &format!("tools:\n  client_mcp:\n{body}  platform:"),
        )
    };
    fs::write(path, updated).expect("config");
}

fn canonical_path_string(path: &Path) -> String {
    fs::canonicalize(path)
        .expect("canonical path")
        .to_string_lossy()
        .into_owned()
}

fn write_config(
    path: &Path,
    _base_path: &Path,
    work_path: &Path,
    platform_path: &Path,
    platform_version: Option<&str>,
) {
    let mut config = format!(
        "workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File=ib'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  platform:\n    path: '{}'\n",
        work_path.display(),
        platform_path.display(),
    );
    if let Some(platform_version) = platform_version {
        config.push_str(&format!("    version: '{}'\n", platform_version));
    }

    fs::write(path, config).expect("config");
}

/// Конфиг с объявленным клиентским адресом: файловая цель, у которой есть оба адреса.
fn write_config_with_web_url(
    path: &Path,
    work_path: &Path,
    platform_path: &Path,
    url: &str,
    extra: &str,
) {
    fs::write(
        path,
        format!(
            "workPath: '{work}'\nformat: DESIGNER\ninfobase:\n  connection: 'File=ib'\n  web:\n    url: '{url}'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  platform:\n    path: '{platform}'\n{extra}",
            work = work_path.display(),
            platform = platform_path.display(),
        ),
    )
    .expect("config");
}

/// Рабочее место с тонким клиентом и объявленным клиентским адресом.
fn setup_web_project(url: &str, extra: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");

    fs::create_dir_all(dir.path().join("project")).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"));
    write_script(&install_dir.join("bin").join("1cv8c"));
    write_config_with_web_url(&config_path, &work_path, &install_dir, url, extra);

    (dir, config_path, install_dir)
}

fn launch_json(config_path: &Path, arguments: &[&str]) -> Value {
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
        ])
        .args(arguments)
        .output()
        .expect("run command");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "no json envelope: {error}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn planned_args(payload: &Value) -> Vec<String> {
    payload["data"]["plan"]["args"]
        .as_array()
        .unwrap_or_else(|| panic!("no planned args: {payload}"))
        .iter()
        .map(|arg| arg.as_str().unwrap_or_default().to_owned())
        .collect()
}

fn setup_project() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    setup_project_with_thin_script("sleep 1")
}

fn setup_project_with_failing_thin_binary() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"));
    write_false_executable(&install_dir.join("bin").join("1cv8c"));
    write_config(&config_path, &base_path, &work_path, &install_dir, None);

    (dir, config_path, install_dir, work_path)
}

/// The argv the runner gives a 1C client for one `/C` value on this host:
/// quotes doubled; a value without an ASCII space framed by the runner, one
/// with a space left for the platform to frame (Windows always frames, but
/// these Unix-only tests never run there).
fn encoded_launch_parameter(value: &str) -> String {
    let escaped = value.replace('"', "\"\"");
    if value.contains(' ') {
        escaped
    } else {
        format!("\"{escaped}\"")
    }
}

fn setup_project_with_thin_script(
    thin_script: &str,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"));
    write_shell_script_atomically(&install_dir.join("bin").join("1cv8c"), thin_script);
    write_config(&config_path, &base_path, &work_path, &install_dir, None);

    (dir, config_path, install_dir, work_path)
}

fn write_false_executable(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    symlink("/usr/bin/false", path).expect("false symlink");
}

fn setup_versioned_project() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let root_path = dir.path().join("platform-root");
    let version = root_path.join("8.3.25.1234");
    let config_path = dir.path().join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&version.join("bin").join("1cv8"));
    write_script(&version.join("bin").join("1cv8c"));
    write_config(
        &config_path,
        &base_path,
        &work_path,
        &root_path,
        Some("8.3.25.1234"),
    );

    (dir, config_path, version, work_path)
}

fn setup_mcp_va_project() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    setup_mcp_va_project_with_work_name("work")
}

fn setup_mcp_va_project_with_work_name(
    work_name: &str,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    setup_mcp_va_project_with_options(work_name, &[])
}

fn setup_mcp_va_project_with_options(
    work_name: &str,
    additional_launch_keys: &[&str],
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join(work_name);
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");
    let args_log = install_dir.join("mcp-va.args.log");
    let va_epf = dir.path().join("va").join("vanessa-automation.epf");
    let va_params = dir.path().join("cfg").join("va-base.json");
    let features_dir = dir.path().join("features").join("smoke");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::create_dir_all(va_epf.parent().expect("va dir")).expect("va dir");
    fs::create_dir_all(va_params.parent().expect("cfg dir")).expect("cfg dir");
    fs::create_dir_all(&features_dir).expect("features");
    fs::write(&va_epf, "epf").expect("epf");
    fs::write(&va_params, "{\n  \"existing\": true\n}\n").expect("params");
    fs::write(features_dir.join("login.feature"), "Feature: Login\n").expect("feature");
    write_script(&install_dir.join("bin").join("1cv8c"));
    write_logging_script(&install_dir.join("bin").join("1cv8"), &args_log);

    let additional_launch_keys_block = if additional_launch_keys.is_empty() {
        String::new()
    } else {
        format!(
            "  enterprise:\n    additional-launch-keys:\n{}",
            additional_launch_keys
                .iter()
                .map(|key| format!("      - '{}'\n", key))
                .collect::<String>()
        )
    };
    let config = format!(
        "workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File=ib'\ntests:\n  va:\n    params_path: '{}'\n    profile: smoke\n    profiles:\n      smoke:\n        feature_path: '{}'\n        features_to_run:\n          - login\n        filter_tags:\n          - '@smoke'\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  client_mcp:\n    port: 9874\n  va:\n    epf_path: '{}'\n  platform:\n    path: '{}'\n{}",
        work_path.display(),
        va_params.display(),
        features_dir.display(),
        va_epf.display(),
        install_dir.display(),
        additional_launch_keys_block,
    );
    fs::write(&config_path, config).expect("config");

    (dir, config_path, install_dir, args_log)
}

#[test]
fn launch_without_sources_previews_only_the_selected_client() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    for source_declaration in ["", "source-set: []\n", "source-set:\n  - name: unavailable\n    type: CONFIGURATION\n    path: missing-edt-project\n"] {
        for mode in ["thin", "thick", "ordinary", "designer", "web", "mcp"] {
            let dir = temp_workspace();
            let work_path = dir.path().join("work");
            let config_path = dir.path().join("v8project.yaml");
            let install_dir = dir.path().join("platform");
            let dispatch_log = dir.path().join("dispatch.log");
            let action_log = dir.path().join("actions.log");
            for executable in ["1cv8", "1cv8c"] {
                write_logging_script(&install_dir.join("bin").join(executable), &dispatch_log);
            }
            let config = format!(
                "workPath: '{}'\nformat: EDT\ninfobase:\n  connection: 'File={tmp}/ib'\n  web:\n    url: http://localhost/demo\n{source_declaration}tools:\n  platform:\n    path: '{}'\n",
                work_path.display(), install_dir.display(),
            );
            fs::write(&config_path, &config).expect("config");
            let output = v8_runner_command()
                .env("V8TR_ACTION_LOG_FILE", &action_log)
                .args([
                    "--config",
                    &config_path.display().to_string(),
                    "--json-message",
                    "launch",
                    mode,
                    "--dry-run",
                ])
                .output()
                .expect("preview without sources");
            assert!(
                output.status.success(),
                "mode={mode}, sources={source_declaration:?}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let payload: Value = serde_json::from_slice(&output.stdout).expect("preview json");
            assert_eq!(payload["ok"], true, "{payload}");
            assert_eq!(payload["data"]["provider_dispatched"], false, "{payload}");
            assert!(payload["data"]["pid"].is_null(), "{payload}");
            assert!(!work_path.exists(), "preview created workPath for {mode}");
            assert!(!dispatch_log.exists(), "preview dispatched {mode}");
            assert!(!action_log.exists(), "preview wrote action log for {mode}");
            assert_eq!(fs::read_to_string(&config_path).unwrap(), config);
        }
    }
}

#[test]
fn launch_without_sources_dispatches_the_client_when_requested() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    for source_declaration in ["", "source-set: []\n"] {
        let dir = temp_workspace();
        let work_path = dir.path().join("work");
        let config_path = dir.path().join("v8project.yaml");
        let install_dir = dir.path().join("platform");
        let dispatch_log = dir.path().join("dispatch.log");
        write_logging_script(&install_dir.join("bin/1cv8c"), &dispatch_log);
        fs::write(&config_path, format!("workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\n{source_declaration}tools:\n  platform:\n    path: '{}'\n", work_path.display(), install_dir.display())).unwrap();
        let output = v8_runner_command()
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "launch",
                "thin",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(payload["ok"], true);
        assert!(payload["data"]["pid"].as_u64().unwrap() > 0);
        assert!(
            wait_for_file(&dispatch_log, Duration::from_secs(5)),
            "client was not dispatched"
        );
        assert!(fs::read_to_string(dispatch_log)
            .unwrap()
            .contains("ENTERPRISE"));
    }
}

#[test]
fn launch_without_sources_does_not_admit_a_source_command() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let dir = temp_workspace();
    let config_path = dir.path().join("v8project.yaml");
    let work_path = dir.path().join("work");
    fs::write(&config_path, format!("workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set: []\n", work_path.display())).unwrap();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "push",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .contains("source-set must contain at least one supported entry"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!work_path.exists());
    fs::write(&config_path, format!("workPath: '{}'\nformat: EDT\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set:\n  - name: unavailable\n    type: CONFIGURATION\n    path: missing-edt-project\n", work_path.display())).unwrap();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "push",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["error"]["kind"], "validation", "{payload}");
    assert!(!work_path.exists());
}

#[test]
fn launch_without_sources_still_validates_client_settings() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    for settings in ["port: 0", "wait_ready_timeout_ms: 0"] {
        let dir = temp_workspace();
        let config_path = dir.path().join("v8project.yaml");
        let work_path = dir.path().join("work");
        fs::write(&config_path, format!("workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'File={tmp}/ib'\nsource-set: []\ntools:\n  client_mcp:\n    {settings}\n", work_path.display())).unwrap();
        let output = v8_runner_command()
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "launch",
                "mcp",
                "--dry-run",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(payload["error"]["kind"], "validation", "{payload}");
        assert!(
            payload["error"]["message"]
                .as_str()
                .unwrap()
                .contains("client_mcp"),
            "{payload}"
        );
        assert!(!work_path.exists());
    }
}

#[test]
fn launch_json_returns_pid_and_selected_binary() {
    let (_dir, config_path, install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    let data = &payload["data"];
    assert_eq!(payload["ok"], true);
    assert_eq!(data["mode"], "thin");
    assert_eq!(
        data["binary"].as_str().expect("binary"),
        canonical_path_string(&install_dir.join("bin").join("1cv8c"))
    );
    assert!(data["pid"].as_u64().expect("pid") > 0);
}

#[test]
fn launch_dry_run_json_returns_a_plan_without_dispatching_the_client() {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");
    let args_log = dir.path().join("thin.args.log");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"));
    write_logging_script(&install_dir.join("bin").join("1cv8c"), &args_log);
    write_config(&config_path, &base_path, &work_path, &install_dir, None);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    let data = &payload["data"];
    assert_eq!(payload["ok"], true);
    assert_eq!(data["mode"], "thin");
    assert_eq!(data["provider_dispatched"], false);
    assert!(data["pid"].is_null());
    assert_eq!(
        data["plan"]["program"].as_str().expect("planned program"),
        canonical_path_string(&install_dir.join("bin").join("1cv8c"))
    );
    let planned: Vec<&str> = data["plan"]["args"]
        .as_array()
        .expect("planned args")
        .iter()
        .map(|arg| arg.as_str().expect("arg"))
        .collect();
    assert_eq!(planned.first(), Some(&"ENTERPRISE"));
    // Интерактивный клиент может показать окно лицензии или входа (#784).
    assert!(!planned.contains(&"/DisableStartupDialogs"));
    assert!(
        !wait_for_file(&args_log, Duration::from_millis(500)),
        "preview must not dispatch the client process"
    );
}

#[test]
fn launch_dry_run_text_masks_credentials_and_says_nothing_was_dispatched() {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"));
    write_script(&install_dir.join("bin").join("1cv8c"));
    write_config(&config_path, &base_path, &work_path, &install_dir, None);
    let config = fs::read_to_string(&config_path).expect("config");
    fs::write(
        &config_path,
        config.replace(
            "infobase:\n  connection: 'File=ib'\n",
            "infobase:\n  connection: 'File=ib'\n  user: Admin\n  password: s3cret\n",
        ),
    )
    .expect("config with credentials");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "launch",
            "thin",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Launch preview completed successfully"));
    assert!(stdout.contains("provider dispatched: false"));
    assert!(stdout.contains("/N Admin"));
    assert!(stdout.contains("/P ***"));
    assert!(!stdout.contains("s3cret"), "{stdout}");
}

/// Превью называет выбранный бинарник и составленную строку аргументов — то же,
/// что ушло бы в запуск. Иначе одобрять план пришлось бы вслепую.
#[test]
fn launch_dry_run_json_names_the_program_and_the_arguments_it_would_run() {
    let (_dir, config_path, install_dir, _work_path) = setup_project();

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["provider_dispatched"], false);

    let program = payload["data"]["plan"]["program"]
        .as_str()
        .expect("preview names the program");
    assert!(
        program.contains(&install_dir.display().to_string()),
        "preview must name the located binary, found {program}"
    );
    let args = payload["data"]["plan"]["args"]
        .as_array()
        .expect("preview names the arguments");
    assert!(
        !args.is_empty(),
        "preview must name the arguments it would pass"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn launch_interactive_thin_client_uses_bundle_from_selected_installation() {
    let (_dir, config_path, install_dir, _work_path) = setup_project();
    let executable = install_dir.join("1cv8c.app/Contents/MacOS/1cv8c");
    write_script(&executable);
    let executable = executable.canonicalize().expect("bundle executable path");

    let preview = launch_json(&config_path, &["launch", "thin", "--dry-run"]);
    assert_eq!(
        preview["data"]["plan"]["program"],
        executable.to_str().unwrap()
    );
    assert_eq!(preview["data"]["provider_dispatched"], false);
    assert!(preview["data"]["pid"].is_null());

    let launched = launch_json(&config_path, &["launch", "thin"]);
    assert_eq!(launched["data"]["binary"], executable.to_str().unwrap());
    assert!(launched["data"]["pid"].as_u64().is_some_and(|pid| pid > 0));
}

#[test]
fn launch_text_includes_binary_pid_and_preserves_platform_logs() {
    let (_dir, config_path, install_dir, work_path) = setup_project();
    let logs_dir = work_path.join("logs").join("platform");
    fs::create_dir_all(&logs_dir).expect("logs dir");
    let stale_log = logs_dir.join("stale.log");
    fs::write(&stale_log, "old log").expect("stale log");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "launch",
            "designer",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Launch completed successfully"));
    assert!(stdout.contains("mode: конфигуратор"));
    assert!(stdout.contains("[status] Launched конфигуратор via"));
    assert!(stdout.contains(
        install_dir
            .join("bin")
            .join("1cv8")
            .to_string_lossy()
            .as_ref()
    ));
    assert!(stdout.contains("pid"));
    assert_eq!(fs::read_to_string(stale_log).unwrap(), "old log");
}

#[test]
fn launch_designer_accepts_positional_mode() {
    let (_dir, config_path, install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "designer",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["mode"], "designer");
    assert_eq!(
        payload["data"]["binary"].as_str().expect("binary"),
        canonical_path_string(&install_dir.join("bin").join("1cv8"))
    );
}

#[test]
fn launch_thick_uses_v8_binary() {
    let (_dir, config_path, install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thick",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(
        payload["data"]["binary"].as_str().expect("binary"),
        canonical_path_string(&install_dir.join("bin").join("1cv8"))
    );
}

#[test]
fn launch_json_exposes_platform_resolution_metadata() {
    let (_dir, config_path, version_dir, _work_path) = setup_versioned_project();
    let canonical_version_dir = fs::canonicalize(&version_dir).expect("canonical version dir");
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(
        payload["data"]["binary"].as_str().expect("binary"),
        canonical_version_dir
            .join("bin")
            .join("1cv8c")
            .to_string_lossy()
    );
    assert_eq!(
        payload["data"]["platform_resolution"]["path"]
            .as_str()
            .expect("resolution path"),
        canonical_version_dir
            .join("bin")
            .join("1cv8c")
            .to_string_lossy()
    );
    assert_eq!(
        payload["data"]["platform_resolution"]["version"],
        "8.3.25.1234"
    );
    assert_eq!(payload["data"]["platform_resolution"]["source"], "explicit");
    assert_eq!(
        payload["data"]["platform_resolution"]["installation_root"]
            .as_str()
            .expect("installation root"),
        canonical_version_dir.to_string_lossy()
    );
}

/// Превью маскировало пароль внутри строки соединения, а отказ настоящего запуска
/// печатал его целиком — в stderr и в журнал действий, который живёт дольше запуска.
/// Читаемым остаётся всё, что не секрет: по отказу должно быть видно, куда шли.
#[test]
fn launch_failure_never_echoes_the_password_inside_the_connection_string() {
    let dir = temp_workspace();
    let base_path = dir.path().join("project");
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");
    let action_log = dir.path().join("actions.log");

    fs::create_dir_all(&base_path).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8"));
    write_false_executable(&install_dir.join("bin").join("1cv8c"));
    write_config(&config_path, &base_path, &work_path, &install_dir, None);
    let config = fs::read_to_string(&config_path).expect("config");
    fs::write(
        &config_path,
        config.replace(
            "connection: 'File=ib'",
            "connection: 'Srvr=\"srv:1541\";Ref=ut;Usr=Admin;Pwd=s3cret'",
        ),
    )
    .expect("config with credentials in the connection string");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "--log-level",
            "debug",
            "launch",
            "thin",
        ])
        .env("V8TR_ACTION_LOG_FILE", &action_log)
        .output()
        .expect("run command");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("exited before startup completed"),
        "{stderr}"
    );
    assert!(!stderr.contains("s3cret"), "{stderr}");
    assert!(stderr.contains("Pwd=***"), "{stderr}");
    assert!(stderr.contains("Ref=ut"), "{stderr}");

    let log = fs::read_to_string(&action_log).expect("action log");
    assert!(!log.contains("s3cret"), "{log}");
    // Без положительного якоря проверка журнала прошла бы и тогда, когда показ
    // команды перестал бы в него попадать вовсе.
    assert!(log.contains("Pwd=***"), "{log}");
}

#[test]
fn launch_fails_when_process_exits_during_startup_probe() {
    let (_dir, config_path, install_dir, _work_path) = setup_project_with_failing_thin_binary();
    let thin = install_dir.join("bin").join("1cv8c");
    let thin_target = fs::read_link(&thin).expect("thin symlink");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "thin",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "status={:?}\nstdout={}\nstderr={}\nsymlink={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        thin_target.display()
    );
    assert_eq!(output.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&output.stderr).contains("exited before startup completed"));
}

#[test]
fn launch_json_failure_returns_error_envelope_and_exit_code() {
    let (_dir, config_path, install_dir, _work_path) = setup_project_with_failing_thin_binary();
    let thin = install_dir.join("bin").join("1cv8c");
    let thin_target = fs::read_link(&thin).expect("thin symlink");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
        ])
        .output()
        .expect("run command");

    assert!(
        !output.status.success(),
        "status={:?}\nstdout={}\nstderr={}\nsymlink={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        thin_target.display()
    );
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stderr.is_empty());
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["command"], "launch");
    assert_eq!(payload["error"]["code"], "platform_failure");
    assert_eq!(payload["error"]["kind"], "platform");
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("exited before startup completed"));
}

#[test]
fn launch_ordinary_supports_typed_keys_and_filters_reserved_raw_duplicates() {
    let (_dir, config_path, install_dir, _work_path) = setup_project();
    let args_log = install_dir.join("ordinary.args.log");
    write_logging_script(&install_dir.join("bin").join("1cv8"), &args_log);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "ordinary",
            "--c",
            "DoWork",
            "--execute",
            "/tmp/tool.epf",
            "--use-privileged-mode",
            "--output",
            "/tmp/user.out.log",
            "--raw-key",
            "/RunModeOrdinaryApplication",
            "--raw-key",
            "/Out",
            "--raw-key",
            "/tmp/ignored.out.log",
            "--raw-key",
            "/WA-",
        ])
        .output()
        .expect("run command");

    assert!(output.status.success());
    let args = read_args_log(&args_log);
    assert!(args.contains("ENTERPRISE"));
    assert!(!args.contains("/DisableStartupDialogs"));
    assert_eq!(args.matches("/RunModeOrdinaryApplication").count(), 1);
    assert!(args.contains("/UsePrivilegedMode"));
    assert!(args.contains("/Execute"));
    assert!(args.contains("/tmp/tool.epf"));
    assert!(args.contains(&format!("/C\n{}\n", encoded_launch_parameter("DoWork"))));
    assert!(args.contains("/WA-"));
    assert!(args.contains("/tmp/user.out.log"));
    assert!(!args.contains("/tmp/ignored.out.log"));
}

#[test]
fn launch_mcp_va_rejects_missing_inputs_before_preparation_or_dispatch() {
    for missing in ["epf", "params", "feature-path", "feature-declaration"] {
        for dry_run in [true, false] {
            let (dir, config_path, install_dir, args_log) = setup_mcp_va_project();
            let work_path = dir.path().join("work");
            fs::remove_dir(&work_path).unwrap();
            write_logging_script(&install_dir.join("bin/1cv8c"), &args_log);
            let mut config = fs::read_to_string(&config_path).unwrap().replace(
                "source-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\n",
                "source-set: []\n",
            );
            match missing {
                "epf" => fs::remove_file(dir.path().join("va/vanessa-automation.epf")).unwrap(),
                "params" => fs::remove_file(dir.path().join("cfg/va-base.json")).unwrap(),
                "feature-path" => fs::remove_dir_all(dir.path().join("features/smoke")).unwrap(),
                "feature-declaration" => {
                    config = config
                        .lines()
                        .filter(|line| !line.contains("feature_path:"))
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                _ => unreachable!(),
            }
            fs::write(&config_path, &config).unwrap();
            let mut command = v8_runner_command();
            command.args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "launch",
                "mcp",
                "va",
            ]);
            if dry_run {
                command.arg("--dry-run");
            }
            let output = command.output().unwrap();
            let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(
                !output.status.success(),
                "{missing}, dry_run={dry_run}: {payload}"
            );
            assert_eq!(payload["error"]["kind"], "validation", "{payload}");
            assert!(!args_log.exists(), "invalid VA inputs dispatched a client");
            assert!(
                !work_path.join("temp/client-mcp").exists(),
                "invalid VA inputs were materialized"
            );
            if dry_run {
                assert!(!work_path.exists(), "invalid VA preview created workPath");
            }

            // The same unrelated VA settings must not block ordinary client use.
            for mode in ["thin", "mcp"] {
                let output = v8_runner_command()
                    .args([
                        "--config",
                        &config_path.display().to_string(),
                        "--json-message",
                        "launch",
                        mode,
                        "--dry-run",
                    ])
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{missing}, {mode}: {}",
                    String::from_utf8_lossy(&output.stdout)
                );
                assert!(!args_log.exists());
                assert!(!work_path.join("temp/client-mcp").exists());
            }
        }
    }
}

#[test]
fn launch_mcp_va_builds_payload_from_configured_port_and_ordinary_mode() {
    let (_dir, config_path, install_dir, args_log) = setup_mcp_va_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "va",
            "--mode",
            "ordinary",
            "--mcp-config",
            "/tmp/mcp conf.json",
            "--raw-key",
            "/WA-",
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
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["mode"], "mcp");
    assert_eq!(
        payload["data"]["binary"].as_str().expect("binary"),
        canonical_path_string(&install_dir.join("bin").join("1cv8"))
    );

    let args = read_args_log(&args_log);
    assert!(args.contains("ENTERPRISE"));
    assert!(args.contains("/DisableStartupDialogs"));
    assert!(args.contains("/RunModeOrdinaryApplication"));
    assert!(args.contains("/Execute"));
    assert!(args.contains("vanessa-automation.epf"));
    assert!(args.contains("/C\nrunMcp=/tmp/mcp conf.json;mcpPort=9874;VAParams="));
    assert!(!args.contains("StartFeaturePlayer"));
    assert!(args.contains("/TESTMANAGER"));
    assert!(args.contains("/WA-"));
    let params_arg = args
        .lines()
        .find(|line| line.contains("VAParams="))
        .expect("VAParams argument");
    let params_path = params_arg
        .split("VAParams=")
        .nth(1)
        .expect("VAParams path")
        .trim_end_matches('"');
    let params = fs::read_to_string(params_path).expect("runtime params");
    let params_json: Value = serde_json::from_str(&params).expect("runtime params JSON");
    assert_eq!(params_json["existing"], true);
    assert!(params_json["WorkspaceRoot"]
        .as_str()
        .expect("WorkspaceRoot")
        .contains(
            config_path
                .parent()
                .expect("config dir")
                .display()
                .to_string()
                .as_str()
        ));
    assert_eq!(params_json["ОстановкаПриВозникновенииОшибки"], false);
    assert_eq!(params_json["СписокФичДляВыполнения"][0], "login");
    assert_eq!(params_json["СписокТеговОтбор"][0], "smoke");
    assert_eq!(
        params_json["ДелатьЛогВыполненияСценариевВТекстовыйФайл"],
        true
    );
    assert_eq!(params_json["ВыводитьВЛогВыполнениеШагов"], true);
    assert_eq!(params_json["ПодробныйЛогВыполненияСценариев"], 1);
    assert_eq!(params_json["ВыгружатьСтатусВыполненияСценариевВФайл"], true);
    assert!(
        params_json["ПутьКФайлуДляВыгрузкиСтатусаВыполненияСценариев"]
            .as_str()
            .expect("status path")
            .ends_with("/va-status.log")
    );
    assert!(params_json["ИмяФайлаЛогВыполненияСценариев"]
        .as_str()
        .expect("text log path")
        .ends_with("/va-text.log"));
    assert_eq!(
        fs::metadata(params_path)
            .expect("params metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let params_dir = Path::new(params_path).parent().expect("params dir");
    assert_eq!(
        fs::metadata(params_dir)
            .expect("params dir metadata")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[test]
fn launch_mcp_va_wait_ready_returns_registered_vanessa_tools() {
    let (dir, config_path, install_dir, args_log) = setup_mcp_va_project();
    let _workspace = support::hold_workspace_lock(&dir.path().join("work"));
    let (port, server) = start_fake_mcp_server_with_scenario(
        &[
            "infobase_info",
            "load_features",
            "open_feature_file",
            "run_scenario",
            "get_test_results",
            "connect_test_client",
        ],
        FakeMcpScenario::Empty,
    );
    // A poll can time out after connecting but before sending any HTTP bytes.
    drop(TcpStream::connect(("127.0.0.1", port)).expect("connect without sending a request"));
    write_bounded_logging_script(&install_dir.join("bin").join("1cv8"), &args_log);
    write_bounded_logging_script(&install_dir.join("bin").join("1cv8c"), &args_log);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "va",
            "--mode",
            "ordinary",
            "--mcp-port",
            &port.to_string(),
            "--wait-ready",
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
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["mode"], "mcp");
    assert_eq!(payload["data"]["mcp_readiness"]["ok"], true);
    assert_eq!(
        payload["data"]["mcp_readiness"]["url"],
        format!("http://127.0.0.1:{port}/mcp")
    );
    let tools = payload["data"]["mcp_readiness"]["tools"]
        .as_array()
        .expect("tools");
    assert!(tools.iter().any(|tool| tool == "load_features"));
    assert!(tools.iter().any(|tool| tool == "run_scenario"));
    assert!(tools.iter().any(|tool| tool == "get_test_results"));
    let requests = server.finish();
    assert_eq!(
        requests.initializes, 1,
        "healthy polling reuses its session"
    );
    assert_eq!(requests.tools_lists, 2);
    assert_eq!(requests.deletes, 1);
}

#[test]
fn launch_mcp_va_wait_ready_fails_when_vanessa_tools_are_missing() {
    let (_dir, config_path, install_dir, args_log) = setup_mcp_va_project();
    insert_client_mcp_config(&config_path, "    wait_ready_timeout_ms: 5000\n");
    let (port, server) = start_fake_mcp_server(&["infobase_info"]);
    write_bounded_logging_script(&install_dir.join("bin").join("1cv8"), &args_log);
    write_bounded_logging_script(&install_dir.join("bin").join("1cv8c"), &args_log);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "va",
            "--mcp-port",
            &port.to_string(),
            "--wait-ready",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["ok"], false);
    assert_eq!(payload["data"]["mcp_readiness"]["ok"], false);
    let missing_tools = payload["data"]["mcp_readiness"]["missing_tools"]
        .as_array()
        .expect("missing tools");
    assert!(missing_tools.iter().any(|tool| tool == "load_features"));
    assert!(missing_tools.iter().any(|tool| tool == "run_scenario"));
    let error_message = payload["error"]["message"].as_str().expect("error message");
    assert!(
        error_message.contains("Vanessa MCP tools were not registered"),
        "unexpected error message: {error_message}; payload={payload}"
    );
    server.finish();
}

#[test]
fn launch_mcp_wait_ready_returns_client_mcp_tools_without_vanessa_requirements() {
    assert_client_mcp_ready(FakeMcpScenario::Normal);
}

#[test]
fn launch_mcp_wait_ready_reinitializes_after_deleted_failed_session() {
    let requests = assert_client_mcp_ready(FakeMcpScenario::Unavailable);
    assert_eq!(requests.initializes, 2);
    assert_eq!(requests.tools_lists, 2);
    assert_eq!(requests.deletes, 2);
}

#[test]
fn launch_mcp_wait_ready_retries_when_initialize_reply_is_lost() {
    let requests = assert_client_mcp_ready(FakeMcpScenario::LostInitializeReply);
    assert_eq!(requests.initializes, 2);
    assert_eq!(requests.tools_lists, 1);
    assert_eq!(requests.deletes, 1, "only the known session can be deleted");
}

fn assert_client_mcp_ready(scenario: FakeMcpScenario) -> FakeMcpRequests {
    let (_dir, config_path, _install_dir, work_path) = setup_project();
    let _workspace = support::hold_workspace_lock(&work_path);
    insert_client_mcp_config(&config_path, "    wait_ready_timeout_ms: 5000\n");
    let (port, server) =
        start_fake_mcp_server_with_scenario(&["infobase_info", "query_info"], scenario);

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "--mcp-port",
            &port.to_string(),
            "--wait-ready",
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
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["mode"], "mcp");
    // Клиент, запущенный с ручкой ради ожидания готовности, — работа команды.
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert_eq!(payload["data"]["mcp_readiness"]["ok"], true);
    assert_eq!(
        payload["data"]["mcp_readiness"]["url"],
        format!("http://127.0.0.1:{port}/mcp")
    );
    assert_eq!(
        payload["data"]["mcp_readiness"]["missing_tools"]
            .as_array()
            .expect("missing tools")
            .len(),
        0
    );
    let tools = payload["data"]["mcp_readiness"]["tools"]
        .as_array()
        .expect("tools");
    assert!(tools.iter().any(|tool| tool == "infobase_info"));
    assert!(tools.iter().any(|tool| tool == "query_info"));
    server.finish()
}

#[test]
fn launch_mcp_wait_ready_fails_when_endpoint_never_starts() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    insert_client_mcp_config(&config_path, "    wait_ready_timeout_ms: 500\n");
    let endpoint = UnresponsiveEndpoint::start();
    let port = endpoint.port();

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "--mcp-port",
            &port.to_string(),
            "--wait-ready",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["data"]["ok"], false);
    // Клиент стартовал и снят после неудачного ожидания: работу он получил.
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert_eq!(payload["data"]["mcp_readiness"]["ok"], false);
    assert_eq!(
        payload["data"]["mcp_readiness"]["url"],
        format!("http://127.0.0.1:{port}/mcp")
    );
    assert!(payload["error"]["message"]
        .as_str()
        .expect("error message")
        .contains("MCP endpoint did not become ready"));
}

#[test]
fn launch_mcp_wait_ready_text_failure_is_not_rendered_as_success() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    insert_client_mcp_config(&config_path, "    wait_ready_timeout_ms: 500\n");
    let endpoint = UnresponsiveEndpoint::start();
    let port = endpoint.port();

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--no-color",
            "launch",
            "mcp",
            "--mcp-port",
            &port.to_string(),
            "--wait-ready",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(3));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Launch failed"));
    assert!(!stdout.contains("Launch completed successfully"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("runtime error"));
}

#[test]
fn launch_mcp_wait_ready_terminates_process_on_readiness_failure() {
    let marker = temp_workspace();
    let started = marker.path().join("started");
    let terminated = marker.path().join("terminated");
    // Признак `terminated` пишет ловушка, а мягкого выхода раннер ждёт недолго (250 мс в
    // `ManagedSpawnResult::terminate`), затем снимает группу SIGKILL. Ловушку нельзя
    // держать за `sleep` переднего плана: оболочка откладывает её до конца команды, а
    // `sleep`, уже разветвлённый, но не дошедший до `exec`, принимает групповой SIGTERM
    // унаследованным обработчиком оболочки и теряет его на `exec` (dash и bash до 5.2 —
    // в том числе /bin/sh macOS). Ловушка тогда ждёт целую секунду сна, SIGKILL приходит
    // раньше, и признака нет. Встроенный `wait` перехваченный сигнал по POSIX прерывает
    // сразу. Ловушка ставится до признака старта: появившийся `started` значит, что она
    // уже ждёт.
    let script = format!(
        "trap 'printf terminated > \"{}\"; exit 0' TERM INT\nprintf started > '{}'\nwhile true; do sleep 1 & wait $!; done",
        terminated.display(),
        started.display()
    );
    let (_dir, config_path, _install_dir, _work_path) = setup_project_with_thin_script(&script);
    insert_client_mcp_config(
        &config_path,
        &format!("    wait_ready_timeout_ms: {EXPIRING_WAIT_TIMEOUT_MS}\n"),
    );
    let endpoint = UnresponsiveEndpoint::start();
    let port = endpoint.port();

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "--mcp-port",
            &port.to_string(),
            "--wait-ready",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json failure payload");
    assert!(payload["error"]["message"]
        .as_str()
        .expect("error message")
        .contains("MCP endpoint did not become ready"));
    wait_until("the launch process to start", || started.exists());
    wait_until(
        "the wait-ready failure to terminate the launched client process",
        || terminated.exists(),
    );
}

#[test]
fn launch_mcp_wait_ready_uses_configured_wait_timeout() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    // Настроенный срок мал, а границей проверки служит пятиминутное умолчание: взявшая
    // умолчание регрессия выходит за границу, а загруженной машине этой границы не перебить.
    insert_client_mcp_config(&config_path, "    wait_ready_timeout_ms: 500\n");
    let endpoint = UnresponsiveEndpoint::start();
    let port = endpoint.port();

    let started = Instant::now();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "--mcp-port",
            &port.to_string(),
            "--wait-ready",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json failure payload");
    assert!(payload["error"]["message"]
        .as_str()
        .expect("error message")
        .contains("MCP endpoint did not become ready"));
    assert!(
        started.elapsed() < Duration::from_millis(IDLE_WAIT_TIMEOUT_MS) / 2,
        "wait-ready must use tools.client_mcp.wait_ready_timeout_ms, not the five-minute default; elapsed={:?}",
        started.elapsed()
    );
}

#[test]
fn thin_application_parameter_wait_preserves_values_without_execute() {
    for value in [
        "",
        "\"\"",
        "Обновить базу \"точно\"",
        "--execute=ignored",
        "$(touch NEVER)",
    ] {
        let (_dir, config_path, _install_dir, work_path) =
            setup_project_with_thin_script("printf '%s\\n' \"$@\" >&2\nexit 7");
        let stderr = work_path.join("runtime.stderr");
        let output = v8_runner_command()
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "launch",
                "thin",
                &format!("--c={value}"),
                "--output",
                &work_path.join("runtime.out").display().to_string(),
                "--stderr-output",
                &stderr.display().to_string(),
                "--wait-for-exit",
                "--wait-timeout-ms",
                &IDLE_WAIT_TIMEOUT_MS.to_string(),
            ])
            .output()
            .expect("launch");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
        assert!(payload["data"].get("external_epf_wait").is_none());
        let wait = &payload["data"]["client_wait"];
        assert_eq!(wait["exit_code"], 7);
        assert_eq!(wait["timed_out"], false);
        assert_eq!(wait["pid"], payload["data"]["pid"]);
        assert!(wait.get("execute_path").is_none());
        let actual = fs::read_to_string(stderr).expect("argv");
        // This stub observes argv; the 1C decoding is proven by the platform
        // model test and the live measurement.
        let expected = encoded_launch_parameter(value);
        assert!(actual.contains(&format!("/C\n{expected}\n")), "{actual:?}");
        assert!(!actual.contains("/Execute\n"));
    }
}

#[test]
fn thin_external_epf_wait_returns_structured_exit_and_artifacts() {
    let (_dir, config_path, _install_dir, work_path) =
        setup_project_with_thin_script("printf client-stderr >&2\nexit 7");
    let epf = work_path.join("runtime-check.epf");
    let output = work_path.join("runtime.out");
    let stderr = work_path.join("runtime.stderr");
    fs::write(&epf, "epf").expect("epf");

    let command_output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            "--c=Обновить базу",
            "--execute",
            &epf.display().to_string(),
            "--output",
            &output.display().to_string(),
            "--stderr-output",
            &stderr.display().to_string(),
            "--wait-for-exit",
            "--wait-timeout-ms",
            &IDLE_WAIT_TIMEOUT_MS.to_string(),
        ])
        .output()
        .expect("run command");

    assert!(
        command_output.status.success(),
        "status={:?}\\nstdout={}\\nstderr={}",
        command_output.status.code(),
        String::from_utf8_lossy(&command_output.stdout),
        String::from_utf8_lossy(&command_output.stderr)
    );
    let payload: Value = serde_json::from_slice(&command_output.stdout).expect("json");
    // Клиент, которого ждали до выхода, — работа команды, каким бы ни был код выхода.
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert!(payload["data"].get("client_wait").is_none());
    let wait = &payload["data"]["external_epf_wait"];
    assert!(wait["pid"].as_u64().is_some());
    assert_eq!(wait["execute_path"], epf.display().to_string());
    assert_eq!(wait["exit_code"], 7);
    assert_eq!(wait["timed_out"], false);
    assert_eq!(wait["output_path"], output.display().to_string());
    assert_eq!(wait["stderr_path"], stderr.display().to_string());
    assert_eq!(
        fs::read_to_string(stderr).expect("captured stderr"),
        "client-stderr"
    );
}

#[test]
fn thin_external_epf_wait_timeout_terminates_client_group() {
    thin_external_epf_wait_timeout_terminates_client_group_case(true);
}

#[test]
fn thin_application_parameter_wait_timeout_terminates_client_group() {
    thin_external_epf_wait_timeout_terminates_client_group_case(false);
}

fn thin_external_epf_wait_timeout_terminates_client_group_case(with_epf: bool) {
    let marker = temp_workspace();
    let descendant_pid = marker.path().join("descendant.pid");
    let script = format!(
        "sleep {CLIENT_OUTLIVES_WAIT_SECS} &\nprintf '%s' $! > '{}'\nwait",
        descendant_pid.display()
    );
    let (_dir, config_path, _install_dir, work_path) = setup_project_with_thin_script(&script);
    let epf = work_path.join("runtime-check.epf");
    let output = work_path.join("runtime.out");
    let stderr = work_path.join("runtime.stderr");
    fs::write(&epf, "epf").expect("epf");

    let command = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            if with_epf { "--execute" } else { "--c" },
            &epf.display().to_string(),
            "--output",
            &output.display().to_string(),
            "--stderr-output",
            &stderr.display().to_string(),
            "--wait-for-exit",
            "--wait-timeout-ms",
            &EXPIRING_WAIT_TIMEOUT_MS.to_string(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn command");

    // Потомка называет сама фикстура, и после срабатывания таймаута её уже убили:
    // признак читается, пока клиент жив, и ожиданием, а не отмеренным сроком.
    wait_until("client fixture to publish its descendant pid", || {
        published_pid(&descendant_pid).is_some()
    });
    let pid = published_pid(&descendant_pid).expect("descendant pid");

    let command_output = command.wait_with_output().expect("run command");

    assert!(!command_output.status.success());
    let payload: Value = serde_json::from_slice(&command_output.stdout).expect("json");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["error"]["kind"], "runtime");
    assert_eq!(
        payload["data"][if with_epf {
            "external_epf_wait"
        } else {
            "client_wait"
        }]["timed_out"],
        true
    );
    // Группу убивают, а снимают её записи асинхронно, поэтому исчезновение потомка —
    // тоже условие, а не мгновенный снимок.
    wait_until(
        "the whole client process group to be terminated by the wait timeout",
        || !process_alive(&pid),
    );
}

#[test]
fn thin_external_epf_wait_runs_on_its_own_declared_timeout() {
    let (_dir, config_path, _install_dir, work_path) = setup_project_with_thin_script("sleep 5");
    let epf = work_path.join("runtime-check.epf");
    let output = work_path.join("runtime.out");
    let stderr = work_path.join("runtime.stderr");
    fs::write(&epf, "epf").expect("epf");

    let started = Instant::now();
    let command_output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            "--execute",
            &epf.display().to_string(),
            "--output",
            &output.display().to_string(),
            "--stderr-output",
            &stderr.display().to_string(),
            "--wait-for-exit",
            "--wait-timeout-ms",
            "800",
        ])
        .output()
        .expect("run command");

    assert!(!command_output.status.success());
    assert!(
        started.elapsed() >= Duration::from_millis(650),
        "the external EPF wait is bounded by its own timeout and by nothing above it; elapsed={:?}",
        started.elapsed()
    );
    let payload: Value = serde_json::from_slice(&command_output.stdout).expect("json");
    assert_eq!(payload["data"]["external_epf_wait"]["timed_out"], true);
    assert!(payload["data"]["message"]
        .as_str()
        .expect("message")
        .contains("800ms"));
}

#[test]
fn thin_external_epf_wait_rejects_normalized_raw_reserved_key_before_spawn() {
    let marker = temp_workspace();
    let started = marker.path().join("started");
    let script = format!("printf started > '{}'\nsleep 1", started.display());
    let (_dir, config_path, _install_dir, work_path) = setup_project_with_thin_script(&script);
    let epf = work_path.join("runtime-check.epf");
    fs::write(&epf, "epf").expect("epf");

    let command_output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            "--execute",
            &epf.display().to_string(),
            "--output",
            "/tmp/runtime.out",
            "--stderr-output",
            "/tmp/runtime.stderr",
            "--wait-for-exit",
            "--wait-timeout-ms",
            "100",
            "--raw-key",
            "//Out=/tmp/override.out",
        ])
        .output()
        .expect("run command");

    assert!(!command_output.status.success());
    assert!(
        !started.exists(),
        "validation must happen before client spawn"
    );
    assert!(String::from_utf8_lossy(&command_output.stdout)
        .contains("does not support raw /C, /Execute, or /Out"));
}

#[test]
fn thin_external_epf_wait_rejects_whitespace_raw_execute_alias_before_spawn() {
    let marker = temp_workspace();
    let started = marker.path().join("started");
    let script = format!("printf started > '{}'\nsleep 1", started.display());
    let (_dir, config_path, _install_dir, work_path) = setup_project_with_thin_script(&script);
    let epf = work_path.join("runtime-check.epf");
    fs::write(&epf, "epf").expect("epf");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            "--execute",
            &epf.display().to_string(),
            "--output",
            "/tmp/runtime.out",
            "--stderr-output",
            "/tmp/runtime.stderr",
            "--wait-for-exit",
            "--wait-timeout-ms",
            "100",
            "--raw-key",
            "/Execute alternate.epf",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert!(
        !started.exists(),
        "validation must happen before client spawn"
    );
}

#[test]
fn thin_external_epf_wait_rejects_attached_c_alias_before_spawn() {
    let marker = temp_workspace();
    let started = marker.path().join("started");
    let script = format!("printf started > '{}'\nsleep 1", started.display());
    let (_dir, config_path, _install_dir, work_path) = setup_project_with_thin_script(&script);
    let epf = work_path.join("runtime-check.epf");
    fs::write(&epf, "epf").expect("epf");

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "thin",
            "--execute",
            &epf.display().to_string(),
            "--output",
            "/tmp/runtime.out",
            "--stderr-output",
            "/tmp/runtime.stderr",
            "--wait-for-exit",
            "--wait-timeout-ms",
            "100",
            "--raw-key",
            "/C\"RunUnitTests\"",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert!(
        !started.exists(),
        "validation must happen before client spawn"
    );
}

/// The bounded wait needs something the client was asked to do: a typed /C
/// value or an external EPF. Without both it is refused before the client
/// starts, and a non-EPF `--execute` next to `--c` is still refused.
#[test]
fn thin_wait_without_c_or_execute_and_with_a_non_epf_execute_are_refused_before_spawn() {
    let marker = temp_workspace();
    let started = marker.path().join("started");
    let script = format!("printf started > '{}'\nsleep 1", started.display());
    let (_dir, config_path, _install_dir, work_path) = setup_project_with_thin_script(&script);
    let not_epf = work_path.join("runtime-check.txt");
    fs::write(&not_epf, "txt").expect("txt");
    let wait = [
        "--output",
        "/tmp/runtime.out",
        "--stderr-output",
        "/tmp/runtime.stderr",
        "--wait-for-exit",
        "--wait-timeout-ms",
        "100",
    ];
    for (extra, expected) in [
        (
            vec![],
            "--wait-for-exit requires an explicit --execute <external.epf> or --c=<value>",
        ),
        (
            vec![
                "--c=DoWork".to_owned(),
                "--execute".to_owned(),
                not_epf.display().to_string(),
            ],
            "--wait-for-exit requires --execute to name an external .epf file",
        ),
    ] {
        let output = v8_runner_command()
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "launch",
                "thin",
            ])
            .args(&extra)
            .args(wait)
            .output()
            .expect("run command");

        assert!(!output.status.success(), "{extra:?}");
        let reported = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(reported.contains(expected), "{extra:?}: {reported}");
        assert!(
            !started.exists(),
            "validation must happen before client spawn: {extra:?}"
        );
    }
}

#[test]
fn launch_mcp_rejects_external_epf_wait_flags() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "mcp",
            "--wait-for-exit",
            "--wait-timeout-ms",
            "100",
            "--stderr-output",
            "/tmp/runtime.stderr",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("supported only for direct `launch thin`")
    );
}

#[test]
fn launch_mcp_va_does_not_duplicate_explicit_testmanager_raw_key() {
    let (_dir, config_path, _install_dir, args_log) =
        setup_mcp_va_project_with_options("work", &["/TESTMANAGER"]);
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "va",
            "--mode",
            "ordinary",
            "--raw-key",
            "/TESTMANAGER",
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

    let args = read_args_log(&args_log);
    let test_manager_count = args
        .split_whitespace()
        .filter(|arg| arg.eq_ignore_ascii_case("/TESTMANAGER"))
        .count();
    assert_eq!(test_manager_count, 1);
}

#[test]
fn launch_mcp_va_adds_testmanager_when_raw_value_matches_name() {
    let (_dir, config_path, _install_dir, args_log) = setup_mcp_va_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "va",
            "--mode",
            "ordinary",
            "--raw-key",
            "/VAUser",
            "--raw-key",
            "TESTMANAGER",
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

    let args = read_args_log(&args_log);
    assert!(args.contains("/VAUser"));
    assert!(args.contains("TESTMANAGER"));
    assert!(args
        .split_whitespace()
        .any(|arg| arg.eq_ignore_ascii_case("/TESTMANAGER")));
}

#[test]
fn launch_mcp_rejects_user_managed_c_payload() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "--c",
            "runMcp",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("launch mcp manages /C internally"));
}

#[test]
fn launch_mcp_rejects_user_managed_execute_payload() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "--execute",
            "tool.epf",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("launch mcp manages /C internally"));
}

#[test]
fn launch_mcp_rejects_reserved_raw_payloads() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "--raw-key",
            "/C\"runOther\"",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not support raw /C"));
}

#[test]
fn launch_mcp_rejects_semicolon_in_mcp_config_path() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "--mcp-config",
            "/tmp/conf;mcpPort=1.json",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("must not contain ';'"));
}

#[test]
fn launch_mcp_rejects_zero_mcp_port() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "--mcp-port",
            "0",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("--mcp-port must be greater than or equal to 1"));
}

#[test]
fn launch_mcp_va_rejects_semicolon_in_generated_params_path() {
    let (_dir, config_path, _install_dir, _args_log) =
        setup_mcp_va_project_with_work_name("work;bad");
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "mcp",
            "va",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("generated Vanessa params path for launch mcp must not contain ';'"));
}

#[test]
fn launch_non_mcp_rejects_mcp_options() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();
    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "launch",
            "thin",
            "--mcp-port",
            "9876",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains(
        "--mcp-config, --mcp-port, --mode, --wait-ready, and MCP_SCENARIO are supported only for `launch mcp`"
    ));
}

/// `launch web` открывает объявленный адрес; без адреса — отказ, который называет,
/// откуда адрес берётся. Раннер не выводит его из строки подключения.
#[test]
fn launch_web_without_a_declared_address_is_refused_with_the_reason() {
    let (_dir, config_path, _install_dir, _work_path) = setup_project();

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "web",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(!output.status.success());
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["error"]["kind"], "validation");
    let message = payload["error"]["message"].as_str().expect("message");
    assert!(message.contains("infobase.web.url"), "{message}");
    assert!(message.contains("publish"), "{message}");
}

/// Превью `launch web` называет открывалку системы и адрес, браузер не трогает.
#[test]
fn launch_web_dry_run_names_the_opener_and_the_address() {
    let (dir, config_path, _install_dir, _work_path) = setup_project();
    let yaml = fs::read_to_string(&config_path).expect("config");
    let yaml = yaml.replace(
        "infobase:\n  connection: 'File=ib'\n",
        "infobase:\n  connection: 'File=ib'\n  web:\n    url: http://localhost/demo\n",
    );
    fs::write(&config_path, yaml).expect("config");
    let _ = dir;

    let output = v8_runner_command()
        .args([
            "--config",
            &config_path.display().to_string(),
            "--json-message",
            "launch",
            "web",
            "--dry-run",
        ])
        .output()
        .expect("run command");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(payload["data"]["mode"], "web");
    assert_eq!(payload["data"]["url"], "http://localhost/demo");
    assert_eq!(payload["data"]["provider_dispatched"], false);
    assert!(payload["data"]["platform_resolution"].is_null());
    let args = payload["data"]["plan"]["args"]
        .as_array()
        .expect("plan args");
    assert_eq!(
        args.last().and_then(Value::as_str),
        Some("http://localhost/demo")
    );
}

/// У цели два адреса, и тонкий клиент открывается любым. `--via web` берёт клиентский и
/// передаёт его как ws-соединение.
#[test]
fn a_thin_client_goes_through_the_web_address_when_asked() {
    let (_dir, config_path, install_dir) = setup_web_project("http://localhost/base", "");

    let payload = launch_json(
        &config_path,
        &["launch", "thin", "--via", "web", "--dry-run"],
    );

    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(payload["data"]["via"], "web", "{payload}");
    assert_eq!(payload["data"]["url"], "http://localhost/base", "{payload}");
    assert_eq!(
        payload["data"]["plan"]["program"]
            .as_str()
            .expect("program"),
        canonical_path_string(&install_dir.join("bin").join("1cv8c"))
    );
    let args = planned_args(&payload);
    let at = args
        .iter()
        .position(|arg| arg == "/WS")
        .unwrap_or_else(|| panic!("no /WS in {args:?}"));
    assert_eq!(args[at + 1], "http://localhost/base", "{args:?}");
    assert!(
        !args.iter().any(|arg| arg == "/IBConnectionString"),
        "клиентский адрес заменяет административный, а не дополняет: {args:?}"
    );
}

/// Умолчание у файловой цели — административный адрес, и объявленный `web.url` его не
/// подменяет: путь выбирает вид цели, а не наличие публикации.
#[test]
fn a_thin_client_keeps_the_connection_address_by_default() {
    let (_dir, config_path, _install) = setup_web_project("http://localhost/base", "");

    let payload = launch_json(&config_path, &["launch", "thin", "--dry-run"]);

    assert_eq!(payload["data"]["via"], "connection", "{payload}");
    assert!(payload["data"]["url"].is_null(), "{payload}");
    let args = planned_args(&payload);
    assert!(
        args.iter().any(|arg| arg == "/IBConnectionString"),
        "{args:?}"
    );
    assert!(!args.iter().any(|arg| arg == "/WS"), "{args:?}");
}

/// План тонкого клиента у серверной базы: адрес в форме платформы `/S host:port\name`,
/// реквизиты отдельными `/N`/`/P`, пароль скрыт (#55).
#[test]
fn a_thin_client_plan_shows_a_declared_server_address_as_s_with_masked_credentials() {
    let (_dir, config_path, install_dir, work_path) = setup_project();
    fs::write(
        &config_path,
        format!(
            "workPath: '{}'\nformat: DESIGNER\ninfobase:\n  connection: 'Srvr=srv:1541;Ref=demo'\n  user: Admin\n  password: s3cret\nsource-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  platform:\n    path: '{}'\n",
            work_path.display(),
            install_dir.display(),
        ),
    )
    .expect("config");

    let payload = launch_json(&config_path, &["launch", "thin", "--dry-run"]);

    assert_eq!(payload["ok"], true, "{payload}");
    let args = planned_args(&payload);
    let at = args
        .iter()
        .position(|arg| arg == "/S")
        .unwrap_or_else(|| panic!("no /S in {args:?}"));
    let window: Vec<&str> = args
        .get(at..at + 6)
        .unwrap_or_else(|| panic!("/S is not followed by an address and credentials: {args:?}"))
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(
        window,
        ["/S", "srv:1541\\demo", "/N", "Admin", "/P", "***"],
        "{args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg == "/IBConnectionString"),
        "{args:?}"
    );
}

/// Развилка есть только у тонкого клиента: у остальных режимов адрес один, и ключ,
/// которому нечего выбирать, отвергается, а не игнорируется молча.
#[test]
fn via_is_refused_where_there_is_no_choice() {
    let (_dir, config_path, _install) = setup_web_project("http://localhost/base", "");

    for mode in ["designer", "thick", "ordinary", "web"] {
        let payload = launch_json(&config_path, &["launch", mode, "--via", "web", "--dry-run"]);

        assert_eq!(payload["ok"], false, "{mode}: {payload}");
        assert_eq!(payload["error"]["kind"], "validation", "{mode}: {payload}");
    }
}

/// Адреса нет — отказывает и `launch web`, и тонкий клиент по вебу, одним и тем же текстом:
/// не хватает им одного и того же.
#[test]
fn a_web_launch_without_an_address_is_refused_the_same_way_for_both_paths() {
    let dir = temp_workspace();
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");
    fs::create_dir_all(dir.path().join("project")).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_script(&install_dir.join("bin").join("1cv8c"));
    write_config(&config_path, dir.path(), &work_path, &install_dir, None);

    for arguments in [
        vec!["launch", "thin", "--via", "web", "--dry-run"],
        vec!["launch", "web", "--dry-run"],
    ] {
        let payload = launch_json(&config_path, &arguments);

        assert_eq!(payload["ok"], false, "{arguments:?}: {payload}");
        assert_eq!(
            payload["error"]["kind"], "validation",
            "{arguments:?}: {payload}"
        );
        assert!(
            payload["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("infobase.web.url"),
            "{arguments:?}: {payload}"
        );
    }
}

/// Поле `via` есть у каждого режима, а не только там, где был выбор: иначе его
/// отсутствие пришлось бы толковать.
#[test]
fn every_launch_names_the_address_it_used() {
    let (_dir, config_path, _install) = setup_web_project("http://localhost/base", "");

    for (arguments, expected) in [
        (vec!["launch", "designer", "--dry-run"], "connection"),
        (vec!["launch", "thick", "--dry-run"], "connection"),
        (vec!["launch", "web", "--dry-run"], "web"),
        (vec!["launch", "thin", "--via", "web", "--dry-run"], "web"),
    ] {
        let payload = launch_json(&config_path, &arguments);

        assert_eq!(payload["ok"], true, "{arguments:?}: {payload}");
        assert_eq!(payload["data"]["via"], expected, "{arguments:?}: {payload}");
    }
}

/// Пароль из userinfo не показывается нигде, где раннер показывает адрес: ни в плане,
/// ни в поле `url`, ни в сообщении. Имя пользователя остаётся — по нему адрес узнаётся.
#[test]
fn a_client_address_is_reported_without_its_userinfo_password() {
    let (_dir, config_path, _install) = setup_web_project("http://alice:s3cret@localhost/base", "");

    for arguments in [
        vec!["launch", "thin", "--via", "web", "--dry-run"],
        vec!["launch", "web", "--dry-run"],
    ] {
        let payload = launch_json(&config_path, &arguments);
        let rendered = payload.to_string();

        assert!(
            !rendered.contains("s3cret"),
            "{arguments:?} показал пароль: {payload}"
        );
        assert!(
            rendered.contains("alice"),
            "{arguments:?} потерял имя пользователя: {payload}"
        );
        assert_eq!(
            payload["data"]["url"], "http://alice:***@localhost/base",
            "{arguments:?}: {payload}"
        );
    }
}

/// Пользовательские ключи запуска дописываются после наших и своего адреса не отменяют:
/// раннер не теряет `/WS` и не падает, даже когда рядом положили второй адрес.
#[test]
fn additional_launch_keys_do_not_displace_the_web_address() {
    let bases = support::temp_workspace();
    let tmp = bases.path().display().to_string();
    let (_dir, config_path, _install) = setup_web_project(
        "http://localhost/base",
        &format!("  enterprise:\n    additional-launch-keys: ['/IBConnectionString', 'File={tmp}/other']\n"),
    );

    let payload = launch_json(
        &config_path,
        &["launch", "thin", "--via", "web", "--dry-run"],
    );

    assert_eq!(payload["ok"], true, "{payload}");
    let args = planned_args(&payload);
    let ws = args
        .iter()
        .position(|arg| arg == "/WS")
        .unwrap_or_else(|| panic!("no /WS in {args:?}"));
    let theirs = args
        .iter()
        .position(|arg| arg == "/IBConnectionString")
        .unwrap_or_else(|| panic!("user key dropped: {args:?}"));
    assert!(ws < theirs, "наш адрес идёт первым: {args:?}");
}

/// Строка прямого шлюза `Srvr=127.0.0.1:1541;Ref=demo` (замер #178) ключом `/S`, которым раннер отдаёт серверную строку платформе.
const DIRECT_GATE_SWITCH: &str = "127.0.0.1:1541\\demo";

/// Проект с автономной целью: `infobase` — тело секции базы с отступом в два пробела,
/// `tools` — добавка к секции `tools`. Клиенты платформы пишут свои аргументы в журнал.
fn setup_standalone_project(infobase: &str, tools: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = temp_workspace();
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");
    let args_log = dir.path().join("client.args.log");
    fs::create_dir_all(dir.path().join("project")).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    fs::create_dir_all(dir.path().join("exchange")).expect("exchange");
    for binary in ["1cv8", "1cv8c"] {
        write_logging_script(&install_dir.join("bin").join(binary), &args_log);
    }
    fs::write(
        &config_path,
        format!(
            "workPath: '{work}'\nformat: DESIGNER\ninfobase:\n{infobase}source-set:\n  - name: main\n    type: CONFIGURATION\n    path: project\ntools:\n  platform:\n    path: '{platform}'\n{tools}",
            work = work_path.display(),
            platform = install_dir.display(),
            infobase = infobase.replace("{exchange}", &dir.path().join("exchange").display().to_string()),
        ),
    )
    .expect("config");
    (dir, config_path, args_log)
}

/// Автономная цель с прямым шлюзом, пользователем базы и клиентским адресом.
const STANDALONE_WITH_THE_DIRECT_GATE: &str = "  connection: 'Srvr=127.0.0.1:1541;Ref=demo'\n  user: Admin\n  password: s3cret\n  web:\n    url: 'http://localhost/standalone'\n  standalone: {}\n";

/// Автономная цель только с SSH-шлюзом и клиентским адресом: строки подключения нет.
const STANDALONE_WITHOUT_THE_DIRECT_GATE: &str = "  user: Admin\n  password: s3cret\n  web:\n    url: 'http://localhost/standalone'\n  standalone:\n    gate: 127.0.0.1:1543\n    exchange:\n      dir: '{exchange}'\n";

/// Где в плане адрес и что за ним идёт: ключ адреса, значение и реквизиты.
fn address_window<'a>(args: &'a [String], switch: &str) -> Vec<&'a str> {
    let at = args
        .iter()
        .position(|arg| arg == switch)
        .unwrap_or_else(|| panic!("no {switch} in {args:?}"));
    args.get(at..at + 6)
        .unwrap_or_else(|| {
            panic!("{switch} is not followed by an address and credentials: {args:?}")
        })
        .iter()
        .map(String::as_str)
        .collect()
}

/// У автономной цели с объявленной строкой прямого шлюза тонкий клиент без ключа и с
/// `--via connection` идёт по ней, как в кластер: `/S host:port\name`, и объявленный
/// клиентский адрес строку не подменяет.
#[test]
fn a_standalone_thin_client_goes_by_the_direct_gate_by_default() {
    let (_dir, config_path, _log) = setup_standalone_project(STANDALONE_WITH_THE_DIRECT_GATE, "");

    for arguments in [
        vec!["launch", "thin", "--dry-run"],
        vec!["launch", "thin", "--via", "connection", "--dry-run"],
        vec!["launch", "mcp", "--dry-run"],
    ] {
        let payload = launch_json(&config_path, &arguments);

        assert_eq!(payload["ok"], true, "{arguments:?}: {payload}");
        assert_eq!(
            payload["data"]["via"], "connection",
            "{arguments:?}: {payload}"
        );
        assert!(payload["data"]["url"].is_null(), "{arguments:?}: {payload}");
        let args = planned_args(&payload);
        assert_eq!(args[0], "ENTERPRISE", "{arguments:?}: {args:?}");
        assert_eq!(
            address_window(&args, "/S")[..2],
            ["/S", DIRECT_GATE_SWITCH],
            "{arguments:?}: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg == "/WS"),
            "{arguments:?}: {args:?}"
        );
    }
}

/// Без строки прямого шлюза тонкий клиент без ключа — и `launch thin`, и `launch mcp` —
/// идёт по клиентскому адресу.
#[test]
fn a_standalone_thin_client_without_the_direct_gate_goes_by_the_web_address() {
    let (_dir, config_path, _log) =
        setup_standalone_project(STANDALONE_WITHOUT_THE_DIRECT_GATE, "");

    for arguments in [
        vec!["launch", "thin", "--dry-run"],
        vec!["launch", "mcp", "--dry-run"],
    ] {
        let payload = launch_json(&config_path, &arguments);

        assert_eq!(payload["ok"], true, "{arguments:?}: {payload}");
        assert_eq!(payload["data"]["via"], "web", "{arguments:?}: {payload}");
        assert_eq!(
            payload["data"]["url"], "http://localhost/standalone",
            "{arguments:?}: {payload}"
        );
        let args = planned_args(&payload);
        let at = args
            .iter()
            .position(|arg| arg == "/WS")
            .unwrap_or_else(|| panic!("no /WS in {args:?}"));
        assert_eq!(args[at + 1], "http://localhost/standalone", "{args:?}");
        assert!(!args.iter().any(|arg| arg == "/S"), "{args:?}");
    }
}

/// Конфигуратор против автономной цели идёт по строке прямого шлюза ключом `/S`.
#[test]
fn a_standalone_designer_goes_by_the_direct_gate() {
    let (_dir, config_path, _log) = setup_standalone_project(STANDALONE_WITH_THE_DIRECT_GATE, "");

    let payload = launch_json(&config_path, &["launch", "designer", "--dry-run"]);

    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(payload["data"]["via"], "connection", "{payload}");
    let args = planned_args(&payload);
    assert_eq!(args[0], "DESIGNER", "{args:?}");
    assert_eq!(
        address_window(&args, "/S")[..2],
        ["/S", DIRECT_GATE_SWITCH],
        "{args:?}"
    );
}

/// `infobase.user` и `infobase.password` автономной цели — пользователь базы, и по строке
/// прямого шлюза Конфигуратор и тонкий клиент получают их ключами `/N` и `/P` сразу за
/// адресом. В плане пароль скрыт.
#[test]
fn a_standalone_client_carries_the_infobase_credentials_by_the_direct_gate() {
    for arguments in [
        vec!["launch", "thin", "--dry-run"],
        vec!["launch", "designer", "--dry-run"],
    ] {
        let (_dir, config_path, _log) =
            setup_standalone_project(STANDALONE_WITH_THE_DIRECT_GATE, "");

        let payload = launch_json(&config_path, &arguments);

        assert_eq!(payload["ok"], true, "{arguments:?}: {payload}");
        let args = planned_args(&payload);
        assert_eq!(
            address_window(&args, "/S"),
            ["/S", DIRECT_GATE_SWITCH, "/N", "Admin", "/P", "***"],
            "{arguments:?}: {args:?}"
        );
        assert!(
            !payload.to_string().contains("s3cret"),
            "{arguments:?} показал пароль: {payload}"
        );
    }
}

/// Тонкий клиент получает реквизиты ИБ при явном и при неявном выборе /WS.
#[test]
fn a_standalone_web_address_carries_the_infobase_credentials() {
    for (infobase, arguments) in [
        (
            STANDALONE_WITH_THE_DIRECT_GATE,
            vec!["launch", "thin", "--via", "web", "--dry-run"],
        ),
        (
            STANDALONE_WITHOUT_THE_DIRECT_GATE,
            vec!["launch", "thin", "--dry-run"],
        ),
    ] {
        let (_dir, config_path, _log) = setup_standalone_project(infobase, "");

        let payload = launch_json(&config_path, &arguments);

        assert_eq!(payload["ok"], true, "{arguments:?}: {payload}");
        assert_eq!(payload["data"]["via"], "web", "{arguments:?}: {payload}");
        let args = planned_args(&payload);
        assert_eq!(
            address_window(&args, "/WS"),
            [
                "/WS",
                "http://localhost/standalone",
                "/N",
                "Admin",
                "/P",
                "***"
            ],
            "{arguments:?}: {args:?}"
        );
        assert!(!payload.to_string().contains("s3cret"), "{payload}");

        let (_dir, config_path, args_log) = setup_standalone_project(infobase, "");
        let dispatched = launch_json(&config_path, &arguments[..arguments.len() - 1]);
        assert_eq!(
            dispatched["data"]["provider_dispatched"], true,
            "{dispatched}"
        );
        assert!(!dispatched.to_string().contains("s3cret"), "{dispatched}");
        let actual: Vec<String> = read_args_log(&args_log)
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            address_window(&actual, "/WS"),
            [
                "/WS",
                "http://localhost/standalone",
                "/N",
                "Admin",
                "/P",
                "s3cret"
            ],
            "{actual:?}"
        );
    }
}

/// У файловой цели клиентский адрес, как и прежде, несёт реквизиты базы.
#[test]
fn a_file_web_address_keeps_the_infobase_credentials() {
    let (_dir, config_path, _log) = setup_standalone_project(
        "  connection: 'File=ib'\n  user: Admin\n  password: s3cret\n  web:\n    url: 'http://localhost/base'\n",
        "",
    );

    let payload = launch_json(
        &config_path,
        &["launch", "thin", "--via", "web", "--dry-run"],
    );

    assert_eq!(payload["ok"], true, "{payload}");
    let args = planned_args(&payload);
    assert_eq!(
        address_window(&args, "/WS"),
        ["/WS", "http://localhost/base", "/N", "Admin", "/P", "***"],
        "{args:?}"
    );
}

#[test]
fn an_awaited_epf_client_receives_credentials_only_in_the_command_file() {
    let (dir, config_path, _) = setup_standalone_project(STANDALONE_WITH_THE_DIRECT_GATE, "");
    let epf = dir.path().join("проверка запуска.epf");
    fs::write(&epf, "epf").unwrap();
    fs::write(
        dir.path().join("platform/bin/1cv8c"),
        r#"#!/bin/sh
set -eu
[ "$#" = 2 ] && [ "$1" = /@ ] || exit 10
case "$2" in /dev/fd/*) ;; *) exit 11 ;; esac
line=$(cat < "$2")
case "$line" in *"/N Admin /P s3cret"*) ;; *) exit 12 ;; esac
case "$line" in *"/Execute "*"проверка запуска.epf"*) ;; *) exit 13 ;; esac
exit 7
"#,
    )
    .unwrap();
    let reply = launch_json(
        &config_path,
        &[
            "launch",
            "thin",
            "--execute",
            epf.to_str().unwrap(),
            "--output",
            dir.path().join("epf.out").to_str().unwrap(),
            "--stderr-output",
            dir.path().join("epf.err").to_str().unwrap(),
            "--wait-for-exit",
            "--wait-timeout-ms",
            &IDLE_WAIT_TIMEOUT_MS.to_string(),
        ],
    );
    assert!(!reply.to_string().contains("s3cret"));
    assert_eq!(reply["ok"], true, "{reply}");
    let wait = &reply["data"]["external_epf_wait"];
    assert_eq!(wait["exit_code"], 7);
    assert_eq!(wait["timed_out"], false);
    assert_eq!(wait["execute_path"], epf.to_str().unwrap());
}

/// Двойник читает исходный argv без разбора из support::write_shell_script.
/// Разрешаем открыть /@ только после выхода раннера.
#[test]
fn a_detached_client_can_read_the_command_after_the_runner_exits() {
    let (dir, config_path, _) = setup_standalone_project(STANDALONE_WITH_THE_DIRECT_GATE, "");
    let client = dir.path().join("platform/bin/1cv8c");
    fs::write(
        &client,
        r#"#!/bin/sh
set -eu
[ "$#" = 2 ] && [ "$1" = /@ ] || exit 10
case "$2" in /dev/fd/*) ;; *) exit 11 ;; esac
case "$2" in *Admin*|*s3cret*) exit 12 ;; esac
i=0
until [ -f "$0.read" ]; do
    i=$((i+1))
    [ "$i" -lt 500 ] || exit 13
    sleep 0.02
done
cat < "$2" > "$0.tmp"
mv "$0.tmp" "$0.command"
"#,
    )
    .unwrap();
    let reply = launch_json(&config_path, &["launch", "thin"]);
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(!reply.to_string().contains("s3cret"));
    fs::write(client.with_extension("read"), "").unwrap();
    let command = read_args_log(&client.with_extension("command"));
    assert!(command.starts_with("\u{feff}ENTERPRISE "));
    assert!(command.contains("/N Admin /P s3cret"));
}

/// Тонкий клиент автономной цели получает настоящий пароль
/// базы, а ответ его не несёт.
#[test]
fn a_launched_standalone_client_receives_the_real_infobase_password() {
    let (_dir, config_path, args_log) =
        setup_standalone_project(STANDALONE_WITH_THE_DIRECT_GATE, "");

    let payload = launch_json(&config_path, &["launch", "thin"]);

    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert!(
        !payload.to_string().contains("s3cret"),
        "ответ не должен нести пароль: {payload}"
    );
    let dispatched: Vec<String> = read_args_log(&args_log)
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        address_window(&dispatched, "/S"),
        ["/S", DIRECT_GATE_SWITCH, "/N", "Admin", "/P", "s3cret"],
        "{dispatched:?}"
    );
}

/// Известный предел порядка ключей: пользовательский `/IBConnectionString` из
/// `tools.enterprise.additional-launch-keys` встаёт после нашего `/S`, а справка платформы
/// требует, чтобы `/IBConnectionString` стоял раньше `/S`. Раннер порядок не чинит.
#[test]
fn a_user_connection_key_lands_after_the_direct_gate_address() {
    let (_dir, config_path, _log) = setup_standalone_project(
        STANDALONE_WITH_THE_DIRECT_GATE,
        "  enterprise:\n    additional-launch-keys: ['/IBConnectionString', 'Srvr=other:1541;Ref=x']\n",
    );

    let payload = launch_json(&config_path, &["launch", "thin", "--dry-run"]);

    assert_eq!(payload["ok"], true, "{payload}");
    let args = planned_args(&payload);
    let ours = args
        .iter()
        .position(|arg| arg == "/S")
        .unwrap_or_else(|| panic!("no /S in {args:?}"));
    let theirs = args
        .iter()
        .position(|arg| arg == "/IBConnectionString")
        .unwrap_or_else(|| panic!("user key dropped: {args:?}"));
    assert!(ours < theirs, "наш адрес идёт первым: {args:?}");
}

/// Маскируется отчёт, а не запуск: в процесс уходит настоящий адрес, иначе клиент никуда
/// не подключится. Проверяется на живом запуске, а не на превью.
#[test]
fn a_real_web_launch_passes_the_unmasked_address_to_the_client() {
    let dir = temp_workspace();
    let work_path = dir.path().join("work");
    let install_dir = dir.path().join("platform");
    let config_path = dir.path().join("v8project.yaml");
    let args_log = dir.path().join("thin.args.log");
    fs::create_dir_all(dir.path().join("project")).expect("base");
    fs::create_dir_all(&work_path).expect("work");
    write_logging_script(&install_dir.join("bin").join("1cv8c"), &args_log);
    write_config_with_web_url(
        &config_path,
        &work_path,
        &install_dir,
        "http://alice:s3cret@localhost/base",
        "",
    );

    let payload = launch_json(&config_path, &["launch", "thin", "--via", "web"]);

    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert_eq!(payload["data"]["via"], "web", "{payload}");
    assert_eq!(
        payload["data"]["url"], "http://alice:***@localhost/base",
        "отчёт несёт замаскированный адрес: {payload}"
    );
    assert!(
        !payload.to_string().contains("s3cret"),
        "отчёт не должен нести пароль: {payload}"
    );

    let dispatched = read_args_log(&args_log);
    assert!(
        dispatched.contains("http://alice:s3cret@localhost/base"),
        "в процесс обязан уйти настоящий адрес, иначе клиент не подключится: {dispatched:?}"
    );
}

/// Клиент запущен под `--wait-for-exit`, и команду прерывают, пока его ждут: работу
/// исполнитель получил, поэтому отказ отвечает формой `launch` с `provider_dispatched: true`.
/// Выхода у клиента нет — ни кода, ни истёкшего срока.
#[test]
fn an_epf_wait_interrupted_after_the_client_started_answers_in_its_form() {
    an_epf_wait_interrupted_after_the_client_started_answers_in_its_form_case(true);
}

#[test]
fn an_application_parameter_wait_interrupted_after_start_answers_in_its_form() {
    an_epf_wait_interrupted_after_the_client_started_answers_in_its_form_case(false);
}

fn an_epf_wait_interrupted_after_the_client_started_answers_in_its_form_case(with_epf: bool) {
    let (dir, config_path, install_dir, work_path) = setup_project_with_thin_script("exit 0");
    let started = dir.path().join("client-started");
    let release = dir.path().join("client-release");
    write_shell_script_atomically(
        &install_dir.join("bin").join("1cv8c"),
        &support::interruptible_stub(&started, &release),
    );
    let epf = work_path.join("runtime-check.epf");
    fs::write(&epf, "epf").expect("epf");
    let stderr_log = dir.path().join("runner.stderr");
    let mut runner = support::RunnerGuard(
        std::process::Command::new(support::v8_runner_binary())
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "launch",
                "thin",
                if with_epf { "--execute" } else { "--c" },
                &epf.display().to_string(),
                "--output",
                &work_path.join("runtime.out").display().to_string(),
                "--stderr-output",
                &work_path.join("runtime.stderr").display().to_string(),
                "--wait-for-exit",
                "--wait-timeout-ms",
                &IDLE_WAIT_TIMEOUT_MS.to_string(),
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(fs::File::create(&stderr_log).expect("stderr log"))
            .spawn()
            .expect("spawn launch"),
    );
    let timeout = Duration::from_secs(30);
    assert!(
        support::wait_for_file(&started, timeout),
        "the client never started"
    );
    let stopped = support::terminate_and_wait(&mut runner.0, timeout);
    fs::write(&release, "").expect("release a stray client");
    assert!(
        stopped,
        "launch did not stop after SIGTERM: {}",
        fs::read_to_string(&stderr_log).unwrap_or_default()
    );

    let mut stdout = String::new();
    runner
        .0
        .stdout
        .as_mut()
        .expect("piped stdout")
        .read_to_string(&mut stdout)
        .expect("stdout");
    let payload: Value = serde_json::from_str(&stdout).expect("one json document");
    assert_eq!(payload["ok"], false, "{payload}");
    // Прерванная работа — отмена, как всякая: род `interruption`, код `cancelled` (#308).
    assert_eq!(payload["error"]["code"], "cancelled", "{payload}");
    assert_eq!(payload["error"]["kind"], "interruption", "{payload}");
    assert_eq!(runner.0.wait().expect("exit status").code(), Some(4));
    assert_eq!(payload["data"]["ok"], false, "{payload}");
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    let wait = &payload["data"][if with_epf {
        "external_epf_wait"
    } else {
        "client_wait"
    }];
    assert!(wait["exit_code"].is_null(), "{payload}");
    assert_eq!(wait["timed_out"], false, "{payload}");
    assert_data_matches_one_of(
        &payload["data"],
        "`launch` wait interrupted after the client started",
        &["launch"],
    );
}

/// Клиент запущен под `--wait-ready`, и команду прерывают, пока ждут его эндпоинта: клиент
/// снят, а отказ — отмена его работы, род `interruption` и код выхода 4, а не отказ ожидания
/// (#308). Форма `launch` называет, что ожидание прервано.
#[test]
fn a_wait_ready_interrupted_after_the_client_started_is_a_cancellation() {
    let (dir, config_path, install_dir, _work_path) = setup_project_with_thin_script("exit 0");
    let started = dir.path().join("client-started");
    let release = dir.path().join("client-release");
    write_shell_script_atomically(
        &install_dir.join("bin").join("1cv8c"),
        &support::interruptible_stub(&started, &release),
    );
    insert_client_mcp_config(
        &config_path,
        &format!("    wait_ready_timeout_ms: {IDLE_WAIT_TIMEOUT_MS}\n"),
    );
    let endpoint = UnresponsiveEndpoint::start();
    let port = endpoint.port();
    let stderr_log = dir.path().join("runner.stderr");
    let mut runner = support::RunnerGuard(
        std::process::Command::new(support::v8_runner_binary())
            .args([
                "--config",
                &config_path.display().to_string(),
                "--json-message",
                "launch",
                "mcp",
                "--mcp-port",
                &port.to_string(),
                "--wait-ready",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(fs::File::create(&stderr_log).expect("stderr log"))
            .spawn()
            .expect("spawn launch"),
    );
    let timeout = Duration::from_secs(30);
    assert!(
        support::wait_for_file(&started, timeout),
        "the client never started"
    );
    let stopped = support::terminate_and_wait(&mut runner.0, timeout);
    fs::write(&release, "").expect("release a stray client");
    assert!(
        stopped,
        "launch did not stop after SIGTERM: {}",
        fs::read_to_string(&stderr_log).unwrap_or_default()
    );

    let mut stdout = String::new();
    runner
        .0
        .stdout
        .as_mut()
        .expect("piped stdout")
        .read_to_string(&mut stdout)
        .expect("stdout");
    let payload: Value = serde_json::from_str(&stdout).expect("one json document");
    assert_eq!(payload["ok"], false, "{payload}");
    assert_eq!(payload["error"]["code"], "cancelled", "{payload}");
    assert_eq!(payload["error"]["kind"], "interruption", "{payload}");
    assert_eq!(runner.0.wait().expect("exit status").code(), Some(4));
    assert_eq!(payload["data"]["provider_dispatched"], true, "{payload}");
    assert_eq!(payload["data"]["mcp_readiness"]["ok"], false, "{payload}");
    assert!(
        payload["data"]["mcp_readiness"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("while waiting for MCP readiness"),
        "{payload}"
    );
}
