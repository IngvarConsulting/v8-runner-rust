//! Автономный сервер `ibsrv`, которого поднимает раннер: ключи запуска. Что запускать и в каком
//! порядке, решает `use_cases/managed_stand`.

use std::ffi::OsStr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::platform::process::{
    CapturedInput, ProcessExecutionPolicy, ProcessRequest, ProcessResult, ProcessRunner,
};
use crate::platform::service::ServiceRequest;
use crate::support::error::AppError;

/// Сколько портов в диапазоне прямого шлюза.
pub const DIRECT_RANGE_WIDTH: u16 = 16;

/// Порты сервера. Закрепляются при первом запуске: адрес `Srvr=` и память о базе не меняются от
/// запуска к запуску.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerPorts {
    pub direct: u16,
    pub ssh: u16,
    pub http: u16,
    pub range_start: u16,
}

impl ServerPorts {
    /// Порты блоком от `first`: блоки разных копий выводятся из пути и не пересекаются.
    pub fn from_first(first: u16) -> Self {
        Self {
            direct: first,
            ssh: first + 1,
            http: first + 2,
            range_start: first + 3,
        }
    }

    /// A recovered process can predate the final write of its pins. The record
    /// already has the port that this particular process was launched with.
    pub(crate) fn from_record(port: u16) -> Option<Self> {
        (port != 0 && port.checked_add(4 + DIRECT_RANGE_WIDTH).is_some())
            .then(|| Self::from_first(port))
    }

    pub fn all(self) -> impl Iterator<Item = u16> {
        [self.direct, self.ssh, self.http]
            .into_iter()
            .chain(self.range_start..self.range_start + DIRECT_RANGE_WIDTH)
            .chain(self.monitor())
    }

    /// На macOS у каждого экземпляра свой порт монитора за портом отладки.
    fn monitor(self) -> Option<u16> {
        cfg!(target_os = "macos").then(|| self.debug().saturating_add(1))
    }

    /// Порт сервера отладки стенда (`standalone start --debug`): следом за диапазоном прямых
    /// соединений, внутри шага блока. В [`Self::all`] его нет — его занятость проверяет только
    /// запуск с отладкой, и тогда блок переезжает целиком.
    pub fn debug(self) -> u16 {
        self.range_start.saturating_add(DIRECT_RANGE_WIDTH)
    }

    /// Порты блока, которые займёт запуск: с портом отладки, если она включена.
    pub fn used(self, debug: bool) -> impl Iterator<Item = u16> {
        self.all().chain(debug.then(|| self.debug()))
    }

    /// Блоки делят хотя бы один порт.
    pub fn overlaps(self, other: Self) -> bool {
        crate::platform::service::ports_overlap(self.all(), other.all())
    }

    /// Строка соединения прямого шлюза.
    pub fn connection(self, name: &str) -> String {
        format!("Srvr=127.0.0.1:{};Ref={name}", self.direct)
    }

    /// Адрес SSH-шлюза для `standalone.gate`.
    pub fn gate(self) -> String {
        format!("127.0.0.1:{}", self.ssh)
    }

    pub fn http_url(self) -> String {
        web_client_url(self.http)
    }
}

fn web_client_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/")
}

/// Проверяем страницу встроенного веб-клиента. Адрес принадлежит локальному
/// серверу, поэтому запрос не идёт через прокси и не следует перенаправлениям.
pub(crate) fn web_client_ready(port: u16) -> bool {
    use std::io::Read;

    let Ok(client) = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return false;
    };
    let Ok(response) = client
        .get(web_client_url(port))
        .timeout(std::time::Duration::from_secs(2))
        .send()
    else {
        return false;
    };
    let html = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"));
    if response.status() != reqwest::StatusCode::OK || !html {
        return false;
    }
    let mut prefix = Vec::new();
    response.take(8192).read_to_end(&mut prefix).is_ok()
        && prefix
            .windows(5)
            .any(|tag| tag.eq_ignore_ascii_case(b"<html"))
}

/// Где база сервера.
pub enum ServerStorage<'a> {
    File(&'a Path),
    Dbms(DbmsTarget<'a>),
}

/// База в СУБД: ключи `--dbms`, `--db-server`, `--db-name`, `--db-user`.
pub struct DbmsTarget<'a> {
    pub kind: &'a str,
    pub server: &'a str,
    pub name: &'a str,
    pub user: Option<&'a str>,
    pub password: Option<&'a str>,
}

/// Ключи запуска, которые называют файловую базу. По ним же узнают чужой сервер над ней.
pub fn file_base_keys(db_path: &Path) -> Vec<String> {
    vec![format!("--db-path={}", db_path.display())]
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum FileServerCheckError {
    #[error("could not identify the target directory: {0}")]
    Target(#[source] std::io::Error),
    #[error(transparent)]
    Process(#[from] super::service::ProcessInspectionError),
}

#[derive(Clone, Copy)]
enum FilePathEvidence {
    ExplicitAbsolute,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    RequireUnambiguous,
}

/// A local ibsrv which names this physical file base in its launch arguments.
pub(super) fn file_server_pid(
    base: &Path,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Option<u32>, FileServerCheckError> {
    find_file_server(base, cancellation, FilePathEvidence::ExplicitAbsolute)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn managed_file_server_pid(
    base: &Path,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Option<u32>, FileServerCheckError> {
    find_file_server(base, cancellation, FilePathEvidence::RequireUnambiguous)
}

fn find_file_server(
    base: &Path,
    cancellation: &tokio_util::sync::CancellationToken,
    evidence: FilePathEvidence,
) -> Result<Option<u32>, FileServerCheckError> {
    use crate::platform::file_base_hold::DATABASE_FILE;

    if !cfg!(any(windows, target_os = "linux", target_os = "macos")) {
        return Ok(None);
    }
    let Some(directory) = identity_if_present(base).map_err(FileServerCheckError::Target)? else {
        return Ok(None);
    };
    let data = identity_if_present(&base.join(DATABASE_FILE));
    super::service::first_process_with_arguments(
        "ibsrv",
        match evidence {
            FilePathEvidence::ExplicitAbsolute => super::service::ArgumentScope::Filesystem,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            FilePathEvidence::RequireUnambiguous => {
                super::service::ArgumentScope::ManagedFilesystem
            }
        },
        || cancellation.is_cancelled(),
        |arguments| {
            let Some(path) = explicit_file_base(arguments) else {
                return match evidence {
                    FilePathEvidence::ExplicitAbsolute => Some(false),
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    FilePathEvidence::RequireUnambiguous => {
                        // A relative or repeated argument can still denote this file base.
                        let has_file_argument = arguments.iter().skip(1).any(|argument| {
                            let key = argument
                                .as_encoded_bytes()
                                .split(|byte| *byte == b'=')
                                .next();
                            key.is_some_and(is_file_base_key)
                        });
                        (!has_file_argument).then_some(false)
                    }
                };
            };
            let server_directory = identity_if_present(path);
            if server_directory
                .as_ref()
                .is_ok_and(|id| id.as_ref() == Some(&directory))
            {
                return Some(true);
            }

            // A different directory can still name the same data file through a hard link.
            if let Some(data) = data.as_ref().ok()?.as_ref() {
                let server_data = identity_if_present(&path.join(DATABASE_FILE)).ok()?;
                if server_data.as_ref() == Some(data) {
                    return Some(true);
                }
            }
            server_directory.ok().map(|_| false)
        },
    )
    .map_err(Into::into)
}

fn identity_if_present(
    path: &Path,
) -> std::io::Result<Option<crate::support::path::FilesystemObjectIdentity>> {
    match crate::support::path::filesystem_object_identity(path) {
        Ok(identity) => Ok(Some(identity)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn matches_file_server(pid: u32, base: &Path, name: &str) -> bool {
    super::service::with_process_args(pid, |args| {
        let path = explicit_file_base(args)?;
        let target = identity_if_present(base).ok()??;
        let running = identity_if_present(path).ok()??;
        let alias = format!("--name={name}");
        Some(target == running && args.contains(&OsStr::new(&alias)))
    }) == Some(true)
}

fn explicit_file_base<'a>(argv: &[&'a OsStr]) -> Option<&'a Path> {
    let mut arguments = argv.iter().skip(1);
    let mut path = None;
    while let Some(argument) = arguments.next() {
        let bytes = argument.as_encoded_bytes();
        let end = bytes
            .iter()
            .position(|&byte| byte == b'=')
            .unwrap_or(bytes.len());
        if !is_file_base_key(&bytes[..end]) {
            continue;
        }
        let value = if end == bytes.len() {
            arguments.next()?
        } else {
            // SAFETY: the bytes came from this OsStr and '=' is an ASCII boundary.
            unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[end + 1..]) }
        };
        if path.replace(Path::new(value)).is_some() {
            return None;
        }
    }
    // Relative paths depend on the data directory chosen by the running server.
    path.filter(|path| path.is_absolute())
}

fn is_file_base_key(key: &[u8]) -> bool {
    matches!(key, b"--db-path" | b"--database-path")
}

/// Ключи запуска, которые называют базу в СУБД. По ним же узнают чужой сервер над ней.
pub fn database_keys(server: &str, name: &str) -> Vec<String> {
    vec![format!("--db-server={server}"), format!("--db-name={name}")]
}

/// An existing Linux server that explicitly names this database in its arguments.
#[cfg(target_os = "linux")]
pub(crate) fn database_server_pid(
    keys: &[String],
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<Option<u32>, String> {
    super::service::first_process_with_arguments(
        "ibsrv",
        super::service::ArgumentScope::Network,
        || cancellation.is_cancelled(),
        |arguments| {
            Some(keys.iter().all(|key| {
                let Some((option, value)) = key.split_once('=') else {
                    return false;
                };
                let combined = arguments.contains(&std::ffi::OsStr::new(key));
                let separate = arguments.windows(2).any(|pair| {
                    pair == [std::ffi::OsStr::new(option), std::ffi::OsStr::new(value)]
                });
                combined || separate
            }))
        },
    )
    .map_err(|error| error.to_string())
}

/// Запуск сервера. Без `--enable-extended-designer-features`: с ним сервер не сообщает о готовности,
/// и `ibcmd --pid` не подключается (замер #82). Пароль СУБД уходит через stdin ключом `-W`: в командной
/// строке долгоживущего процесса его видели бы все пользователи машины.
pub fn start_server(
    ibsrv: &Path,
    data: &Path,
    storage: &ServerStorage<'_>,
    name: &str,
    ports: ServerPorts,
    debugger: Option<&str>,
    host_key: &Path,
    log: &Path,
) -> ServiceRequest {
    let mut args = vec![format!("--data={}", data.display())];
    let mut stdin = None;
    match storage {
        ServerStorage::File(db_path) => args.extend(file_base_keys(db_path)),
        ServerStorage::Dbms(target) => {
            args.push(format!("--dbms={}", target.kind));
            args.extend(database_keys(target.server, target.name));
            if let Some(user) = target.user {
                args.push(format!("--db-user={user}"));
            }
            if let Some(password) = target.password {
                args.push("-W".to_owned());
                stdin = Some(password.to_owned());
            }
        }
    }
    args.extend([
        format!("--name={name}"),
        "--http-base=/".to_owned(),
        "--http-address=127.0.0.1".to_owned(),
        format!("--http-port={}", ports.http),
        format!("--direct-regport={}", ports.direct),
        format!(
            "--direct-range={}:{}",
            ports.range_start,
            ports.range_start + DIRECT_RANGE_WIDTH - 1
        ),
        "--enable-ssh-gate".to_owned(),
        "--ssh-address=127.0.0.1".to_owned(),
        format!("--ssh-port={}", ports.ssh),
        format!("--ssh-host-key={}", host_key.display()),
    ]);
    if let Some(port) = ports.monitor() {
        args.extend([
            "--monitor-address=127.0.0.1".to_owned(),
            format!("--monitor-port={port}"),
        ]);
    }
    #[cfg(target_os = "macos")]
    args.push("--schedule-jobs=deny".to_owned());
    // Свой сервер отладки `ibsrv` (`--debug-port`) внешнему отладчику протокола `rdbg` отвечает
    // 406; цели он регистрирует на внешнем `dbgs` по адресу `--debug-server-url` (замер #759).
    if let Some(url) = debugger {
        args.extend([
            "--debug=http".to_owned(),
            format!("--debug-server-url={url}"),
        ]);
    }
    ServiceRequest {
        program: ibsrv.to_path_buf(),
        args,
        workdir: data.parent().map(Path::to_path_buf),
        log_path: log.to_path_buf(),
        stdin,
    }
}

/// Чей список сеансов спрашивает `ibcmd session list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSource<'a> {
    /// `ibsrv` на этой машине по его pid: так раннер спрашивает свой сервер.
    Pid(u32),
    /// Объявленный SSH-шлюз `host:port`: подсистема `scop` шлюза (замер #188).
    Gate(&'a str),
}

/// `ibcmd session list`: сеансы автономного сервера блоками `ключ : значение`, как у `rac`
/// (`session`, `app-id`, `hibernate`, `host`, `user-name`, `started-at`; замер #188, #613).
/// Каталога данных (`--data`) этот режим не берёт: он только спрашивает работающий сервер, и на
/// замере #613 отвечал без него за 0,1–0,2 с.
pub fn session_list(utility: &Path, source: SessionSource<'_>) -> ProcessRequest {
    session_request(utility, source, "list")
}

/// `ibcmd session terminate`: завершает сеанс по UUID и передаёт сообщение, если оно задано.
pub fn session_terminate(
    utility: &Path,
    source: SessionSource<'_>,
    session: &str,
    message: Option<&str>,
) -> ProcessRequest {
    let mut request = session_request(utility, source, "terminate");
    request.args.push(format!("--session={session}"));
    if let Some(message) = message {
        request.args.push(format!("--error-message={message}"));
    }
    request
}

// Точные строки локальных ресурсов ibcli 8.3.27 (корневой язык и ru).
const SESSION_AUTH_GREETINGS: &[&str] = &[
    "Authentication in the infobase is required to perform the operation",
    "Для выполнения операции требуется аутентификация в информационной базе",
];
const SESSION_AUTH_PROMPTS: &[&str] = &["User: Password:", "Имя пользователя: Пароль:"];

/// Запускает управление сеансами с учётной записью ИБ. Подтверждение нового ключа
/// SSH остаётся за оператором: раннер даёт реквизиты только на запрос аутентификации.
pub fn run_session(
    runner: &dyn ProcessRunner,
    request: &ProcessRequest,
    policy: &ProcessExecutionPolicy,
    source: SessionSource<'_>,
    credential_user: Option<&str>,
    credential_password: Option<&str>,
) -> Result<ProcessResult, AppError> {
    let policy = policy.stopping_a_repeated_question();
    let Some(user) = credential_user.filter(|user| !user.is_empty()) else {
        return runner
            .run_with_policy(request, &policy)
            .map_err(AppError::from);
    };
    let password = credential_password.unwrap_or_default();
    if [user, password]
        .iter()
        .any(|value| value.contains(['\r', '\n', '\0']))
    {
        return Err(AppError::Validation(
            "the infobase username and password cannot contain line breaks or NUL in ibcmd session"
                .to_owned(),
        ));
    }
    let credentials = format!("{user}\n{password}\n");
    let bytes = credentials.as_bytes();
    let input = match source {
        SessionSource::Pid(_) => CapturedInput::Immediate(bytes),
        SessionSource::Gate(_) => CapturedInput::AfterStdoutLine {
            bytes,
            prompts: SESSION_AUTH_GREETINGS,
        },
    };
    let mut answer = runner
        .run_with_input(request, &policy, input)
        .map_err(AppError::from)?;
    if answer.outcome().is_ok() {
        let session_output = strip_authentication_prompt(&answer.stdout);
        let prefix_len = answer.stdout.len() - session_output.len();
        answer.stdout.drain(..prefix_len);
    }
    Ok(answer)
}

fn strip_authentication_prompt(stdout: &str) -> &str {
    let Some((greeting, rest)) = stdout.split_once('\n') else {
        return stdout;
    };
    if !SESSION_AUTH_GREETINGS.contains(&greeting.trim_end_matches('\r')) {
        return stdout;
    }
    match rest.split_once('\n') {
        Some((prompt, output)) if SESSION_AUTH_PROMPTS.contains(&prompt.trim_end()) => output,
        None if SESSION_AUTH_PROMPTS.contains(&rest.trim_end()) => "",
        _ => stdout,
    }
}

fn session_request(utility: &Path, source: SessionSource<'_>, action: &str) -> ProcessRequest {
    let source = match source {
        SessionSource::Pid(pid) => format!("--pid={pid}"),
        SessionSource::Gate(gate) => format!("--remote=ssh://{gate}"),
    };
    ProcessRequest {
        program: utility.to_path_buf(),
        args: vec!["session".to_owned(), action.to_owned(), source],
        workdir: None,
        stdout_log_path: None,
        stderr_log_path: None,
        startup_probe: None,
        windows_verbatim_args: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sessions_of_a_server_are_asked_by_its_pid_or_its_gate() {
        let by_pid = session_list(Path::new("ibcmd"), SessionSource::Pid(42));
        assert_eq!(by_pid.args, ["session", "list", "--pid=42"]);
        let by_gate = session_list(Path::new("ibcmd"), SessionSource::Gate("host:1543"));
        assert_eq!(
            by_gate.args,
            ["session", "list", "--remote=ssh://host:1543"]
        );
    }

    #[test]
    fn a_prompt_is_removed_without_changing_the_session_list() {
        let list = "session : id\nsession-id : 24\n";
        for (greeting, prompts) in SESSION_AUTH_GREETINGS.iter().zip(SESSION_AUTH_PROMPTS) {
            let answer = format!("{greeting}\r\n{prompts} \r\n{list}");
            assert_eq!(strip_authentication_prompt(&answer), list);
            assert_eq!(
                strip_authentication_prompt(&format!("{greeting}\n{prompts} ")),
                ""
            );
        }
        let unknown_host = "Trust this host? [y/n]: ";
        assert_eq!(strip_authentication_prompt(unknown_host), unknown_host);
        assert_eq!(strip_authentication_prompt(list), list);
    }

    #[test]
    fn termination_names_the_session_and_only_an_explicit_message() {
        let request = session_terminate(Path::new("ibcmd"), SessionSource::Pid(42), "uuid", None);
        assert_eq!(
            request.args,
            ["session", "terminate", "--pid=42", "--session=uuid"]
        );

        let request = session_terminate(
            Path::new("ibcmd"),
            SessionSource::Gate("host:1543"),
            "uuid",
            Some("Work has ended"),
        );
        assert_eq!(
            request.args,
            [
                "session",
                "terminate",
                "--remote=ssh://host:1543",
                "--session=uuid",
                "--error-message=Work has ended"
            ]
        );
    }

    #[test]
    fn web_client_readiness_requires_html_at_the_publication_root() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        for (status, mime, body, expected) in [
            (
                "200 OK",
                "text/html; charset=UTF-8",
                "<!doctype html><HTML></HTML>",
                true,
            ),
            ("200 OK", "application/json", "<html>", false),
            ("200 OK", "text/html", "", false),
            ("404 Not Found", "text/html", "<html>", false),
            ("302 Found", "text/html", "<html>", false),
        ] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = BufReader::new(&stream).lines();
                assert_eq!(request.next().unwrap().unwrap(), "GET / HTTP/1.1");
                for line in request {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nLocation: /other\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ).unwrap();
            });
            assert_eq!(web_client_ready(port), expected, "{status} {mime}");
            server.join().unwrap();
        }
    }

    #[test]
    fn the_ports_of_a_block_do_not_overlap_and_name_the_addresses() {
        let ports = ServerPorts::from_first(24000);
        let all: Vec<u16> = ports.all().collect();
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), all.len());
        assert_eq!(ports.connection("demo"), "Srvr=127.0.0.1:24000;Ref=demo");
        assert_eq!(ports.gate(), "127.0.0.1:24001");
        assert_eq!(ports.http_url(), "http://127.0.0.1:24002/");
        #[cfg(target_os = "macos")]
        assert!(ports.used(false).any(|port| port == 24020));
    }

    #[test]
    fn the_server_starts_with_the_ssh_gate_and_without_the_extended_designer_features() {
        let request = start_server(
            Path::new("ibsrv"),
            Path::new("root/data"),
            &ServerStorage::File(Path::new("ib")),
            "demo",
            ServerPorts::from_first(24000),
            None,
            Path::new("key"),
            Path::new("log"),
        );
        assert!(request.args.contains(&"--enable-ssh-gate".to_owned()));
        assert!(request.args.contains(&"--http-base=/".to_owned()));
        assert!(request
            .args
            .contains(&"--http-address=127.0.0.1".to_owned()));
        assert!(request.args.contains(&"--ssh-address=127.0.0.1".to_owned()));
        #[cfg(target_os = "macos")]
        for option in [
            "--monitor-address=127.0.0.1",
            "--monitor-port=24020",
            "--schedule-jobs=deny",
        ] {
            assert!(request.args.iter().any(|value| value == option), "{option}");
        }
        assert!(request.args.contains(&"--direct-regport=24000".to_owned()));
        assert!(request
            .args
            .contains(&"--direct-range=24003:24018".to_owned()));
        assert!(!request
            .args
            .iter()
            .any(|arg| arg.contains("extended-designer")));
        assert_eq!(request.workdir.as_deref(), Some(Path::new("root")));
        assert!(!request.args.iter().any(|arg| arg.starts_with("--debug")));
    }

    /// С отладкой `ibsrv` регистрирует цели на внешнем `dbgs`, а свой сервер отладки не
    /// открывает (замер #759); порт отладки — за диапазоном прямых соединений, внутри шага.
    #[test]
    fn a_debug_server_registers_its_targets_on_the_given_debugger() {
        let ports = ServerPorts::from_first(24000);
        assert_eq!(ports.debug(), 24019);
        assert!(!ports.all().any(|port| port == ports.debug()));
        assert!(ports.used(true).any(|port| port == ports.debug()));
        let request = start_server(
            Path::new("ibsrv"),
            Path::new("root/data"),
            &ServerStorage::File(Path::new("ib")),
            "demo",
            ports,
            Some("http://127.0.0.1:24019"),
            Path::new("key"),
            Path::new("log"),
        );
        let at = request
            .args
            .iter()
            .position(|arg| arg == "--debug=http")
            .expect("--debug=http");
        assert_eq!(
            request.args[at + 1],
            "--debug-server-url=http://127.0.0.1:24019"
        );
        assert!(!request
            .args
            .iter()
            .any(|arg| arg.starts_with("--debug-port")));
    }

    #[test]
    fn the_dbms_password_goes_through_stdin_and_never_through_an_argument() {
        let request = start_server(
            Path::new("ibsrv"),
            Path::new("root/data"),
            &ServerStorage::Dbms(DbmsTarget {
                kind: "PostgreSQL",
                server: "127.0.0.1 port=24432",
                name: "demo_data",
                user: Some("postgres"),
                password: Some("secret-value"),
            }),
            "demo",
            ServerPorts::from_first(24000),
            None,
            Path::new("key"),
            Path::new("log"),
        );
        assert!(request.args.contains(&"-W".to_owned()));
        assert!(request
            .args
            .contains(&"--db-server=127.0.0.1 port=24432".to_owned()));
        assert!(!request.args.iter().any(|arg| arg.contains("secret-value")));
        assert_eq!(request.stdin.as_deref(), Some("secret-value"));
    }
}
