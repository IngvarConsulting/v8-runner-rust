//! A private terminal for an operation already confirmed by the operator.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use tokio_util::sync::CancellationToken;

use super::{
    capture, ProcessError, ProcessExecutionPolicy, ProcessInterruption, ProcessInterruptionReason,
    ProcessInterruptionSafety, ProcessRequest, ProcessResult,
};

// This bounds waiting for terminal input, never the operation after answering.
const CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(30);
const DELETE_PROMPTS: &[&str] = &[
    "Принять изменения и продолжить обновление [y/n]",
    "Accept the changes and continue update [y/n]",
    "Өзгерістерді қабылдап, жаңартуды жалғастыру [y/n]",
];

#[derive(Clone, Copy)]
enum Confirmation {
    Waiting,
    Sending,
    Unexpected,
    Repeated,
    Interrupted(ProcessInterruptionReason),
}

struct Dialog {
    state: Mutex<Confirmation>,
    cancellation: CancellationToken,
    started: Instant,
    limit: Duration,
}

impl Dialog {
    fn new(policy: &ProcessExecutionPolicy) -> Self {
        Self {
            state: Mutex::new(Confirmation::Waiting),
            cancellation: policy.cancellation.clone(),
            started: Instant::now(),
            limit: policy
                .timeout
                .unwrap_or(CONFIRMATION_TIMEOUT)
                .min(CONFIRMATION_TIMEOUT),
        }
    }

    // The reader claims the critical phase *before* writing the first byte.
    // The waiter can stop the process only if it has excluded that transition.
    fn observe(&self, question: Option<&[u8]>) -> Confirmation {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match *state {
            Confirmation::Waiting => {
                if self.cancellation.is_cancelled() {
                    *state = Confirmation::Interrupted(ProcessInterruptionReason::Cancelled);
                } else if self.started.elapsed() >= self.limit {
                    *state = Confirmation::Interrupted(ProcessInterruptionReason::TimedOut);
                } else if let Some(question) = question {
                    *state = if DELETE_PROMPTS
                        .iter()
                        .any(|text| question.ends_with(text.as_bytes()))
                    {
                        Confirmation::Sending
                    } else {
                        Confirmation::Unexpected
                    };
                }
            }
            Confirmation::Sending if question.is_some() => *state = Confirmation::Repeated,
            Confirmation::Sending
            | Confirmation::Unexpected
            | Confirmation::Repeated
            | Confirmation::Interrupted(_) => {}
        }
        *state
    }
}

/// Only destructive IBCMD deletion uses this path. Its policy must defer interruption.
pub(super) fn run(
    request: &ProcessRequest,
    policy: &ProcessExecutionPolicy,
) -> Result<ProcessResult, ProcessError> {
    let rendered = crate::platform::secrets::render_masked_command(&request.program, &request.args);
    let rendered = rendered.as_str();
    let failed = |error: anyhow::Error| ProcessError::SpawnFailed {
        cmd: rendered.to_owned(),
        // PTY errors may include the unmasked CommandBuilder and its credentials.
        // Keep the OS error when present, without forwarding library context.
        source: error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::raw_os_error)
            .map(io::Error::from_raw_os_error)
            .unwrap_or_else(|| io::Error::other("private terminal operation failed")),
    };
    if policy.cancellation.is_cancelled() {
        return Err(ProcessError::Cancelled {
            cmd: rendered.to_owned(),
            delivered: false,
        });
    }
    if policy.timeout.is_some_and(|limit| limit.is_zero()) {
        return Err(ProcessError::TimedOut {
            cmd: rendered.to_owned(),
            timeout_ms: 0,
        });
    }
    if policy.safety != ProcessInterruptionSafety::CriticalNonAbortable
        || !request.windows_verbatim_args.is_empty()
        || request.stdout_log_path.is_some()
        || request.stderr_log_path.is_some()
    {
        return Err(failed(anyhow::anyhow!(
            "terminal confirmation requires a critical captured IBCMD operation"
        )));
    }
    #[cfg(windows)]
    super::children_die_with_this_process().map_err(|error| failed(error.into()))?;

    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 240,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(failed)?;
    // A nonblocking Unix master lets the reader observe completion even if a descendant
    // keeps the terminal open. Windows cancels its reader's synchronous IO below.
    #[cfg(unix)]
    if let Some(fd) = pair.master.as_raw_fd() {
        // SAFETY: the master owns this valid descriptor for the duration of this call.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(failed(io::Error::last_os_error().into()));
        }
    }
    let reader = pair.master.try_clone_reader().map_err(failed)?;
    let writer = pair.master.take_writer().map_err(failed)?;
    let mut command = CommandBuilder::new(&request.program);
    command.args(&request.args);
    if let Some(directory) = &request.workdir {
        command.cwd(directory);
    }
    command.env_remove(crate::platform::secrets::MAINTENANCE_CODE_ENV);
    command.env_remove("V8_RUNNER_CLIENT_OWNER");
    let mut child = pair.slave.spawn_command(command).map_err(failed)?;
    drop(pair.slave);
    let mut terminal = Some(pair.master);
    if let Some(work) = &policy.work {
        work.mark_work_given();
    }

    let finished = Arc::new(AtomicBool::new(false));
    let dialog = Arc::new(Dialog::new(policy));
    let output_finished = finished.clone();
    let output_dialog = dialog.clone();
    let output = std::thread::spawn(move || {
        capture::read_stream(
            ConfirmingReader {
                reader,
                writer: Some(writer),
                finished: output_finished,
                dialog: output_dialog,
                prompt: Vec::new(),
            },
            None,
        )
    });
    let mut interruption = None;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.exit_code() as i32),
            // A failed poll before consent must not turn into an unbounded wait.
            Err(_)
                if matches!(
                    dialog.observe(None),
                    Confirmation::Sending | Confirmation::Repeated
                ) =>
            {
                break child.wait().map(|status| status.exit_code() as i32);
            }
            Ok(None) | Err(_) => {}
        }
        if matches!(
            dialog.observe(None),
            Confirmation::Unexpected | Confirmation::Interrupted(_)
        ) {
            let _ = child.kill();
            break child.wait().map(|status| status.exit_code() as i32);
        }
        if interruption.is_none() {
            if policy.cancellation.is_cancelled() {
                interruption = Some(ProcessInterruptionReason::Cancelled);
            } else if policy
                .timeout
                .is_some_and(|limit| dialog.started.elapsed() >= limit)
            {
                interruption = Some(ProcessInterruptionReason::TimedOut);
            }
        }
        if output.is_finished() {
            // Reader failure must not leave a child waiting indefinitely for an answer.
            // Closing the terminal input delivers EOF; the critical operation still gets
            // its terminal outcome before the error is returned.
            drop(terminal.take());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // ConPTY can produce final output while closing. Its reader must remain active
    // until the console has closed, otherwise ClosePseudoConsole can wait on itself.
    drop(terminal.take());
    // Let the reader consume the terminal's final buffered output. Completion still
    // has a fixed boundary when a descendant keeps its terminal handle open.
    let drain_started = Instant::now();
    while !output.is_finished() && drain_started.elapsed() < Duration::from_millis(100) {
        std::thread::sleep(Duration::from_millis(10));
    }
    finished.store(true, Ordering::Release);
    stop_reader(&output);
    let captured = output
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("terminal reader panicked")));
    let state = *dialog
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let exit_code = outcome.map_err(|source| ProcessError::StartupCheckFailed {
        cmd: rendered.to_owned(),
        source,
    })?;
    match state {
        Confirmation::Interrupted(ProcessInterruptionReason::Cancelled) => {
            return Err(ProcessError::Cancelled {
                cmd: rendered.to_owned(),
                delivered: policy.work.is_some(),
            });
        }
        Confirmation::Interrupted(ProcessInterruptionReason::TimedOut) => {
            return Err(ProcessError::TimedOut {
                cmd: rendered.to_owned(),
                timeout_ms: dialog.limit.as_millis() as u64,
            });
        }
        Confirmation::Unexpected | Confirmation::Repeated => {
            return Err(ProcessError::OutputReadFailed {
                cmd: rendered.to_owned(),
                source: io::Error::other(if matches!(state, Confirmation::Repeated) {
                    "the terminal requested an additional confirmation; input was closed"
                } else {
                    "the terminal requested an unexpected confirmation; input was closed"
                }),
            });
        }
        Confirmation::Sending | Confirmation::Waiting => {}
    }
    let captured = captured.map_err(|source| ProcessError::OutputReadFailed {
        cmd: rendered.to_owned(),
        source,
    })?;
    if interruption.is_none() && policy.cancellation.is_cancelled() {
        interruption = Some(ProcessInterruptionReason::Cancelled);
    }
    Ok(ProcessResult {
        exit_code,
        stdout: captured.finish().decode(),
        stderr: String::new(),
        interruption: interruption.map(ProcessInterruption::deferred),
    })
}

struct ConfirmingReader {
    reader: Box<dyn Read + Send>,
    writer: Option<Box<dyn Write + Send>>,
    finished: Arc<AtomicBool>,
    dialog: Arc<Dialog>,
    prompt: Vec<u8>,
}

impl Read for ConfirmingReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.finished.load(Ordering::Acquire) {
                return Ok(0);
            }
            match self.reader.read(buffer) {
                Ok(read) => {
                    self.prompt.extend_from_slice(&buffer[..read]);
                    // ConPTY inherits its cursor from the terminal host. Without a
                    // position reply Windows can wait before the child even starts.
                    if let Some(position) =
                        self.prompt.windows(4).position(|part| part == b"\x1b[6n")
                    {
                        if let Some(writer) = self.writer.as_mut() {
                            writer.write_all(b"\x1b[1;1R")?;
                            writer.flush()?;
                        }
                        self.prompt.drain(position..position + 4);
                    }
                    while let Some(position) =
                        self.prompt.windows(5).position(|part| part == b"[y/n]")
                    {
                        let end = position + 5;
                        if matches!(
                            self.dialog.observe(Some(&self.prompt[..end])),
                            Confirmation::Sending
                        ) {
                            let Some(writer) = self.writer.as_mut() else {
                                return Ok(0);
                            };
                            writer.write_all(b"y\r\n")?;
                            writer.flush()?;
                        } else {
                            drop(self.writer.take());
                        }
                        self.prompt.drain(..end);
                    }
                    let longest = DELETE_PROMPTS
                        .iter()
                        .map(|text| text.len())
                        .max()
                        .unwrap_or(5);
                    let retained = self.prompt.len().saturating_sub(longest - 1);
                    self.prompt.drain(..retained);
                    return Ok(read);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) if self.finished.load(Ordering::Acquire) => return Ok(0),
                // A Unix master returns EIO after its slave closes.
                #[cfg(unix)]
                Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(0),
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(windows)]
fn stop_reader(output: &std::thread::JoinHandle<io::Result<capture::CapturedStream>>) {
    use std::os::windows::io::AsRawHandle;
    // Repeat until the reader sees `finished`, covering the race between its check
    // and entering ReadFile. No child's write is cancelled.
    while !output.is_finished() {
        // SAFETY: this is the live reader thread's handle, owned by JoinHandle.
        unsafe {
            windows_sys::Win32::System::IO::CancelSynchronousIo(output.as_raw_handle());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(windows))]
fn stop_reader(_output: &std::thread::JoinHandle<io::Result<capture::CapturedStream>>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    struct Output(Arc<Mutex<Vec<u8>>>);

    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn read_question(question: &[u8]) -> Vec<u8> {
        let input = Arc::new(Mutex::new(Vec::new()));
        let mut reader = ConfirmingReader {
            reader: Box::new(io::Cursor::new(question.to_vec())),
            writer: Some(Box::new(Output(input.clone()))),
            finished: Arc::new(AtomicBool::new(false)),
            dialog: Arc::new(Dialog::new(&ProcessExecutionPolicy::default())),
            prompt: Vec::new(),
        };
        // One byte at a time proves a prompt split across reads still receives one answer.
        let mut byte = [0u8];
        while reader.read(&mut byte).unwrap() != 0 {}
        let captured = input.lock().unwrap().clone();
        captured
    }

    #[test]
    fn a_terminal_answers_the_deletion_prompt_once_across_reads() {
        for prompt in DELETE_PROMPTS {
            let input = format!("ibcmd\r\n{prompt} : {prompt}");
            assert_eq!(read_question(input.as_bytes()), b"y\r\n");
        }
    }

    #[test]
    fn a_terminal_does_not_answer_an_authentication_or_host_question() {
        assert!(read_question(b"Password: yes/no? continue?").is_empty());
        assert!(read_question(b"Trust this host? [y/n] :").is_empty());
        assert!(read_question(b"Continue [y/n]").is_empty());
    }

    #[test]
    fn a_terminal_answers_its_cursor_query_before_the_deletion_prompt() {
        let prompt = "\x1b[6nПринять изменения и продолжить обновление [y/n]";
        assert_eq!(read_question(prompt.as_bytes()), b"\x1b[1;1Ry\r\n");
    }

    #[test]
    fn a_confirmed_process_has_a_terminal_and_answers_its_prompt() {
        let request = terminal_request("terminal_child");
        let policy = ProcessExecutionPolicy {
            safety: ProcessInterruptionSafety::CriticalNonAbortable,
            ..Default::default()
        };
        let output = super::super::ProcessRunner::run_with_terminal_confirmation(
            &super::super::ProcessExecutor,
            &request,
            &policy,
        )
        .unwrap();
        assert_eq!(output.exit_code, 0, "{}", output.stdout);
        assert!(
            output.stdout.contains("terminal answer accepted"),
            "{}",
            output.stdout
        );
        assert!(policy.work.as_ref().unwrap().given());
    }

    fn terminal_request(child: &str) -> ProcessRequest {
        ProcessRequest {
            program: std::env::current_exe().unwrap(),
            args: vec![
                "--ignored".into(),
                "--exact".into(),
                format!("platform::process::terminal::tests::{child}"),
                "--nocapture".into(),
            ],
            workdir: None,
            stdout_log_path: None,
            stderr_log_path: None,
            startup_probe: None,
            windows_verbatim_args: Vec::new(),
        }
    }

    #[test]
    fn a_second_confirmation_closes_input_and_cannot_report_success() {
        let request = terminal_request("terminal_child_repeats");
        let policy = ProcessExecutionPolicy {
            safety: ProcessInterruptionSafety::CriticalNonAbortable,
            ..Default::default()
        };
        let error = super::super::ProcessRunner::run_with_terminal_confirmation(
            &super::super::ProcessExecutor,
            &request,
            &policy,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("additional confirmation"),
            "{error}"
        );
    }

    #[test]
    fn a_terminal_refuses_a_live_host_prompt() {
        let request = terminal_request("terminal_host");
        let policy = ProcessExecutionPolicy {
            safety: ProcessInterruptionSafety::CriticalNonAbortable,
            ..Default::default()
        };
        let error = run(&request, &policy).unwrap_err();
        assert!(
            error.to_string().contains("unexpected confirmation"),
            "{error}"
        );
    }

    #[test]
    fn a_terminal_bounds_a_password_prompt() {
        let root = tempfile::tempdir().unwrap();
        let mut request = terminal_request("terminal_password");
        request.workdir = Some(root.path().to_owned());
        let mut policy = ProcessExecutionPolicy {
            safety: ProcessInterruptionSafety::CriticalNonAbortable,
            ..Default::default()
        };
        assert_eq!(Dialog::new(&policy).limit, CONFIRMATION_TIMEOUT);
        policy.timeout = Some(Duration::from_secs(3));
        let error = run(&request, &policy).unwrap_err();
        assert!(root.path().join("ready").exists());
        assert!(
            matches!(
                error,
                ProcessError::TimedOut {
                    timeout_ms: 3000,
                    ..
                }
            ),
            "{error}"
        );
    }

    fn cancel_at_marker(child: &str) -> Result<ProcessResult, ProcessError> {
        let root = tempfile::tempdir().unwrap();
        let mut request = terminal_request(child);
        request.workdir = Some(root.path().to_owned());
        let policy = ProcessExecutionPolicy {
            safety: ProcessInterruptionSafety::CriticalNonAbortable,
            ..Default::default()
        };
        let operator = super::super::cancel_when_started(
            &root.path().join("ready"),
            policy.cancellation.clone(),
        );
        let release = root.path().join("release");
        std::thread::scope(|scope| {
            scope.spawn(move || {
                assert!(operator.join().unwrap());
                std::fs::write(release, []).unwrap();
            });
            run(&request, &policy)
        })
    }

    #[test]
    fn cancellation_before_confirmation_stops_the_child() {
        let error = cancel_at_marker("terminal_password").unwrap_err();
        assert!(
            matches!(
                error,
                ProcessError::Cancelled {
                    delivered: true,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn cancellation_after_confirmation_waits_for_the_child() {
        let result = cancel_at_marker("terminal_after_answer").unwrap();
        assert_eq!(result.exit_code, 0, "{}", result.stdout);
        assert_eq!(
            result.interruption,
            Some(ProcessInterruption::deferred(
                ProcessInterruptionReason::Cancelled
            ))
        );
    }

    fn wait_for_input(prompt: &str) {
        // A regression must fail the parent test instead of hanging its test runner.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(12));
            std::process::exit(91);
        });
        print!("{prompt}");
        io::stdout().flush().unwrap();
        let mut answer = String::new();
        io::stdin().read_line(&mut answer).unwrap();
        assert!(answer.is_empty(), "unexpected input {answer:?}");
    }

    #[test]
    #[ignore = "child process fixture for a host prompt"]
    fn terminal_host() {
        wait_for_input("Trust this host? [y/n] :");
    }

    #[test]
    #[ignore = "child process fixture for a password prompt"]
    fn terminal_password() {
        std::fs::write("ready", []).unwrap();
        wait_for_input("Password: ");
    }

    #[test]
    #[ignore = "child process fixture for deferred cancellation"]
    fn terminal_after_answer() {
        terminal_child();
        std::fs::write("ready", []).unwrap();
        assert!(super::super::wait_until(
            Instant::now() + Duration::from_secs(10),
            || Path::new("release").exists()
        ));
    }

    #[test]
    #[ignore = "child process fixture, invoked by the terminal test"]
    fn terminal_child() {
        use std::io::IsTerminal;
        assert!(io::stdin().is_terminal());
        print!("Принять изменения и продолжить обновление [y/n]");
        io::stdout().flush().unwrap();
        let mut answer = String::new();
        io::stdin().read_line(&mut answer).unwrap();
        assert_eq!(answer.trim(), "y");
        println!("terminal answer accepted");
    }

    #[test]
    #[ignore = "child process fixture, invoked by the repeated prompt test"]
    fn terminal_child_repeats() {
        terminal_child();
        print!("Continue again [y/n]");
        io::stdout().flush().unwrap();
        let mut answer = String::new();
        // Unix's terminal EOF may first deliver an empty line.
        for _ in 0..3 {
            if io::stdin().read_line(&mut answer).unwrap() == 0 {
                return;
            }
            assert!(answer.trim().is_empty(), "unexpected answer {answer:?}");
            answer.clear();
        }
        panic!("terminal input was not closed");
    }
}
