#![allow(dead_code)]

pub mod command_data;
pub mod memory;
#[cfg(unix)]
pub mod previews;

use std::fs;
use std::future::Future;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use assert_cmd::prelude::*;
use tempfile::{tempdir, TempDir};

/// Блок `providers:`, который ставит Конфигуратор первым там, где цепочка умолчаний
/// начинается с агента (#206). Двойник платформы в этих тестах — пакетный Конфигуратор:
/// агента он не поднимает.
pub const DESIGNER_LEADS: &str = "providers:\n  push: designer\n  apply: designer\n  pull: designer\n  download: designer\n  infobase.dump: designer\n  infobase.restore: designer\n";

pub fn compile_fake_designer(target_dir: &Path) -> PathBuf {
    fs::create_dir_all(target_dir).expect("platform dir");
    let target = target_dir.join(format!("1cv8{}", std::env::consts::EXE_SUFFIX));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/fake_platform.rs");
    let compile = Command::new("rustc")
        .arg("--edition=2021")
        .arg(&source)
        .arg("-o")
        .arg(&target)
        .output()
        .expect("run rustc for fake platform");
    assert!(
        compile.status.success(),
        "failed to compile {}: {}",
        source.display(),
        String::from_utf8_lossy(&compile.stderr)
    );

    target
}

pub fn temp_workspace() -> TempDir {
    tempdir().expect("tempdir")
}

/// Keep the OS lock alive until the test finishes running the competing command.
#[must_use]
pub fn hold_workspace_lock(work: &Path) -> fs::File {
    fs::create_dir_all(work).expect("work");
    let file = fs::File::create(work.join(".v8-runner.workspace.lock")).expect("lock file");
    file.try_lock().expect("hold workspace lock");
    file
}

/// Создаёт контрольный коммит для проверок поведения внутри репозитория.
pub fn commit_sources(dir: &Path) {
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
    };
    if !dir.join(".git").exists() {
        git(&["init", "-q", "-b", "main", "."]);
    }
    git(&["add", "-A"]);
    git(&["commit", "-q", "--allow-empty", "-m", "sources"]);
}

/// Срок простоя живых агентов тестов: сторож, оставшийся после теста, уходит сам вскоре после
/// него, а команды одного теста, идущие подряд, агента ещё застают.
pub const TEST_AGENT_IDLE_MS: &str = "10000";

/// Команда раннера с каталогом состояния учётной записи этого теста: живые агенты тестов не
/// попадают в каталог состояния пользователя и не видят агентов других тестов.
pub fn v8_runner_command() -> Command {
    let mut command = Command::cargo_bin("v8-runner").expect("binary");
    command
        .env("V8_RUNNER_STATE_DIR", test_state_dir())
        .env("V8_RUNNER_AGENT_IDLE_MS", TEST_AGENT_IDLE_MS);
    command
}

/// Снимает запущенного в проекте агента, пока его конфигурация и двойник ещё доступны.
#[cfg(unix)]
pub fn stop_managed_agent(config: &Path) {
    let output = v8_runner_command()
        .arg("--config")
        .arg(config)
        .args(["--json-message", "agent", "stop"])
        .output()
        .expect("agent stop");
    let reply: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("agent stop reply");
    assert!(output.status.success(), "{reply}");
    assert_eq!(
        reply["data"]["stopped"].as_array().map(Vec::len),
        Some(1),
        "{reply}"
    );
}

/// Таблицы команд проверяют результат после согласия на удаление.
pub fn confirmed_command(dir: &Path, arguments: &[String]) -> Command {
    let mut command = v8_runner_command();
    if matches!(arguments, [cmd, action, ..] if cmd == "extensions" && action == "delete") {
        let answer = dir.join("confirm-delete");
        fs::write(&answer, "y\n").expect("confirmation");
        command.stdin(fs::File::open(answer).expect("open confirmation"));
    }
    command
}

/// Каталог состояния этого теста: свой у каждого потока теста, удаляется, когда тест кончился.
/// На Unix — короткий путь в `/tmp`: путь сокета сторожа живого агента ограничен.
pub fn test_state_dir() -> PathBuf {
    thread_local! {
        static DIR: tempfile::TempDir = if cfg!(unix) {
            tempfile::Builder::new()
                .prefix("v8rs")
                .tempdir_in("/tmp")
                .expect("state dir")
        } else {
            tempfile::tempdir().expect("state dir")
        };
    }
    DIR.with(|dir| dir.path().to_path_buf())
}

pub fn v8_runner_binary() -> PathBuf {
    assert_cmd::cargo::cargo_bin("v8-runner")
}

/// Поддельные утилиты платформы пишутся как shell-скрипты, поэтому живут только под
/// unix; наборы тестов, которым поддельная утилита не нужна (двойник агента — обычный
/// сервер на russh), идут и под Windows.
#[cfg(unix)]
pub fn make_executable(path: &Path) {
    let mut perms = fs::metadata(path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod");
}

#[cfg(unix)]
fn script(body: &str) -> String {
    let prelude = include_str!("command_file.sh");
    format!("#!/bin/sh\n{prelude}\n{body}\n")
}

#[cfg(unix)]
pub fn write_shell_script(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(path, script(body)).expect("write script");
    make_executable(path);
}

#[cfg(unix)]
pub fn write_edt_script(path: &Path, calls_log: &Path) {
    let body = format!(
        "args=\"$*\"\ntarget=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--configuration-files\" ]; then target=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nif [ -n \"$target\" ]; then mkdir -p \"$target\"; printf '<Configuration />\\n' > \"$target/Configuration.xml\"; fi\nprintf '%s\\n' \"$args\" >> \"{}\"\nexit 0",
        calls_log.display()
    );
    let info = r#"if [ "$4" = project-info ]; then
  case "$5" in
    client_mcp) dir=exts/client-mcp ;;
    client-mcp-project) dir=tools/client-mcp ;;
    *) dir="$5" ;;
  esac
  printf 'Name %s\nLocation %s\n' "$5" "$(dirname "$0")/../project/$dir"
  exit 0
fi"#;
    write_shell_script(path, &format!("{info}\n{body}"));
}

#[cfg(unix)]
pub fn write_empty_cluster_rac(path: &Path) {
    write_shell_script(
        path,
        r#"case "$1 $2" in
  'cluster list') printf 'cluster : aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa\nhost : cluster\nport : 1541\n';;
  'infobase summary') exit 0;;
  *) exit 98;;
esac"#,
    );
}

#[cfg(unix)]
pub fn write_shell_script_atomically(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    let staged = path.with_extension("tmp");
    fs::write(&staged, script(body)).expect("write script");
    make_executable(&staged);
    fs::rename(&staged, path).expect("rename script");
}

pub fn wait_until<F>(timeout: Duration, interval: Duration, mut condition: F) -> bool
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        thread::sleep(interval);
    }
    condition()
}

/// Раннер, которого тест снимет сам, если не дождётся его конца: брошенный процесс пережил
/// бы временный каталог.
pub struct RunnerGuard(pub std::process::Child);

impl Drop for RunnerGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Тело заглушки, которая отмечает старт файлом `started` и работает, пока тест не создаст
/// `release` (не дольше полуминуты); сигнал завершения она принимает и выходит. На ней
/// команду прерывают уже после того, как исполнитель получил работу.
#[cfg(unix)]
pub fn interruptible_stub(started: &Path, release: &Path) -> String {
    format!(
        "trap 'exit 143' TERM INT\n\
         printf started > '{started}'\n\
         waited=0\n\
         while [ ! -e '{release}' ] && [ \"$waited\" -lt 300 ]; do\n\
           sleep 0.1\n\
           waited=$((waited + 1))\n\
         done\n\
         exit 0",
        started = started.display(),
        release = release.display(),
    )
}

/// Шлёт процессу SIGTERM — сигнал, которым оператор отменяет команду.
#[cfg(unix)]
pub fn send_sigterm(process: &std::process::Child) {
    let signalled = Command::new("kill")
        .args(["-TERM", &process.id().to_string()])
        .status()
        .expect("kill");
    assert!(signalled.success(), "SIGTERM was not delivered");
}

/// Шлёт раннеру SIGTERM и ждёт его выхода; `true` — вышел вовремя.
#[cfg(unix)]
pub fn terminate_and_wait(runner: &mut std::process::Child, timeout: Duration) -> bool {
    send_sigterm(runner);
    wait_until(timeout, Duration::from_millis(20), || {
        runner.try_wait().expect("wait runner").is_some()
    })
}

pub fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    wait_until(timeout, Duration::from_millis(50), || path.exists())
}

pub fn wait_for_received_line<F>(
    rx: &mpsc::Receiver<String>,
    timeout: Duration,
    interval: Duration,
    mut predicate: F,
) -> bool
where
    F: FnMut(&str) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        match rx.recv_timeout(interval) {
            Ok(line) if predicate(&line) => return true,
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
    false
}

pub fn read_line_count(path: &Path) -> usize {
    fs::read_to_string(path)
        .ok()
        .map(|contents| contents.lines().count())
        .unwrap_or(0)
}

pub fn free_tcp_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind free port")
        .local_addr()
        .expect("local addr")
        .port()
}

pub async fn wait_until_async<F>(attempts: usize, interval: Duration, mut condition: F) -> bool
where
    F: FnMut() -> bool,
{
    for _ in 0..attempts {
        if condition() {
            return true;
        }
        tokio::time::sleep(interval).await;
    }
    condition()
}

pub async fn wait_until_async_condition<F, Fut>(
    attempts: usize,
    interval: Duration,
    mut condition: F,
) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..attempts {
        if condition().await {
            return true;
        }
        tokio::time::sleep(interval).await;
    }
    condition().await
}

pub async fn wait_for_log_contains(path: &Path, needle: &str) {
    if wait_until_async(100, Duration::from_millis(20), || {
        fs::read_to_string(path)
            .map(|contents| contents.contains(needle))
            .unwrap_or(false)
    })
    .await
    {
        return;
    }

    panic!("timed out waiting for '{needle}' in {}", path.display());
}

pub async fn wait_for_line_count(path: &Path, expected: usize) {
    if wait_until_async(1_000, Duration::from_millis(10), || {
        read_line_count(path) >= expected
    })
    .await
    {
        return;
    }

    panic!(
        "timed out waiting for {expected} lines in {}",
        path.display()
    );
}

/// Двойник агента и шлюза: обычный сервер на `russh`, поэтому кросс-платформенный.
/// Поддельный процесс платформы внутри него помечен `cfg(unix)` поимённо — он нужен
/// только управляемому режиму.
pub mod fake_agent;

/// Строка журнала, с которой раннер откладывает прерывание критической фазы.
pub const CRITICAL_INTERRUPTION_DEFERRED: &str =
    "interruption requested during critical process phase; waiting for terminal outcome";

/// Строка журнала, с которой раннер бросает ответ некритической команды агента по отмене.
pub const AGENT_COMMAND_ABANDONED: &str = "agent command abandoned: the command was cancelled";

/// Строка журнала, которой раннер отмечает, что прерывание оператора дошло до команды.
pub const OPERATOR_INTERRUPT_RECEIVED: &str =
    "operator interrupt received; the command is cancelled";

/// Раннер, которого прерывают посреди работы, удержанной двойником: ждёт `started`, шлёт
/// SIGTERM, ждёт в журнале действий строку `logged` — раннер уже видел сигнал, — отпускает
/// двойника (`release`) и ждёт выхода. Порядок задают знаки, а не часы. Возвращает код
/// выхода и конверт.
#[cfg(unix)]
pub fn interrupt_at_hold(
    command: Command,
    action_log: &Path,
    started: &Path,
    release: &Path,
    logged: &str,
) -> (i32, serde_json::Value) {
    interrupt_at_hold_waiting_for_any(command, action_log, started, release, &[logged])
}

/// Прерывает раннер дважды на удержанной работе двойника: первый SIGTERM — когда работа
/// началась (`started`), второй — когда в журнале появилась строка `waiting`. Работу
/// двойник не отпускает, пока раннер не вышел: так видно, что раннер её бросил, а не
/// дождался. Возвращает код выхода и конверт.
#[cfg(unix)]
pub fn interrupt_twice_at_hold(
    mut command: Command,
    action_log: &Path,
    started: &Path,
    release: &Path,
    waiting: &str,
) -> (i32, serde_json::Value) {
    use std::io::Read;

    /// Отпускает двойника и тогда, когда тест упал раньше: иначе тот ждал бы полминуты.
    struct ReleaseOnDrop<'a>(&'a Path);
    impl Drop for ReleaseOnDrop<'_> {
        fn drop(&mut self) {
            let _ = fs::write(self.0, "");
        }
    }

    let _release = ReleaseOnDrop(release);
    let mut runner = RunnerGuard(
        command
            .env("V8TR_ACTION_LOG_FILE", action_log)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn runner"),
    );
    let mut stdout = runner.0.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).map(|_| text)
    });
    let timeout = Duration::from_secs(30);
    assert!(
        wait_for_file(started, timeout),
        "the held work never started"
    );
    send_sigterm(&runner.0);
    let first = std::time::Instant::now();
    let waited = wait_until(timeout, Duration::from_millis(20), || {
        fs::read_to_string(action_log).is_ok_and(|log| log.contains(waiting))
    });
    assert!(
        waited,
        "the runner never logged {waiting:?}: {}",
        fs::read_to_string(action_log).unwrap_or_default()
    );
    // Второй сигнал — после строки ожидания и не раньше секунды после первого: раннер
    // считает сигнал в пределах секунды тем же нажатием (`SECOND_SIGNAL_GAP`).
    std::thread::sleep(Duration::from_millis(1500).saturating_sub(first.elapsed()));
    send_sigterm(&runner.0);
    let exited = wait_until(timeout, Duration::from_millis(20), || {
        runner.0.try_wait().expect("wait runner").is_some()
    });
    assert!(
        exited,
        "the runner kept waiting for the held work after the second interrupt: {}",
        fs::read_to_string(action_log).unwrap_or_default()
    );
    let stdout = reader
        .join()
        .expect("stdout reader")
        .expect("runner stdout");
    let code = runner.0.wait().expect("exit status").code().unwrap_or(-1);
    let payload = serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("no json envelope: {error}: {stdout}"));
    (code, payload)
}

#[cfg(unix)]
pub fn interrupt_at_hold_waiting_for_any(
    mut command: Command,
    action_log: &Path,
    started: &Path,
    release: &Path,
    logged: &[&str],
) -> (i32, serde_json::Value) {
    use std::io::Read;

    /// Отпускает двойника и тогда, когда тест упал раньше: иначе тот ждал бы полминуты.
    struct ReleaseOnDrop<'a>(&'a Path);
    impl Drop for ReleaseOnDrop<'_> {
        fn drop(&mut self) {
            let _ = fs::write(self.0, "");
        }
    }

    let _release = ReleaseOnDrop(release);
    let mut runner = RunnerGuard(
        command
            .env("V8TR_ACTION_LOG_FILE", action_log)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn runner"),
    );
    // Конверт читается в своём потоке: большой ответ не упрётся в буфер канала, пока тест
    // ждёт выхода раннера.
    let mut stdout = runner.0.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).map(|_| text)
    });
    let timeout = Duration::from_secs(30);
    assert!(
        wait_for_file(started, timeout),
        "the held work never started"
    );
    send_sigterm(&runner.0);
    let seen = wait_until(timeout, Duration::from_millis(20), || {
        fs::read_to_string(action_log).is_ok_and(|log| logged.iter().any(|line| log.contains(line)))
    });
    fs::write(release, "").expect("release the held work");
    assert!(
        seen,
        "the runner never logged any of {logged:?}: {}",
        fs::read_to_string(action_log).unwrap_or_default()
    );
    // Оборванная сессия оставляет раннеру ждать своего агента до конца грации закрытия.
    let exited = wait_until(Duration::from_secs(60), Duration::from_millis(20), || {
        runner.0.try_wait().expect("wait runner").is_some()
    });
    assert!(exited, "the runner did not exit after the release");
    let stdout = reader
        .join()
        .expect("stdout reader")
        .expect("runner stdout");
    let code = runner.0.wait().expect("exit status").code().unwrap_or(-1);
    let payload = serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("no json envelope: {error}: {stdout}"));
    (code, payload)
}
