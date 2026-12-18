//! A private terminal for an operation already confirmed by the operator.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};

use super::{
    capture, ProcessError, ProcessExecutionPolicy, ProcessInterruption, ProcessInterruptionReason,
    ProcessInterruptionSafety, ProcessRequest, ProcessResult,
};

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
    let refused = Arc::new(AtomicBool::new(false));
    let output_finished = finished.clone();
    let output_refused = refused.clone();
    let output = std::thread::spawn(move || {
        capture::read_stream(
            ConfirmingReader {
                reader,
                writer: Some(writer),
                finished: output_finished,
                refused: output_refused,
                prompt: Vec::new(),
                answered: false,
            },
            None,
        )
    });
    let started = Instant::now();
    let mut interruption = None;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.exit_code() as i32),
            Ok(None) => {}
            Err(_) => break child.wait().map(|status| status.exit_code() as i32),
        }
        if interruption.is_none() {
            if policy.cancellation.is_cancelled() {
                interruption = Some(ProcessInterruptionReason::Cancelled);
            } else if policy
                .timeout
                .is_some_and(|limit| started.elapsed() >= limit)
            {
                interruption = Some(ProcessInterruptionReason::TimedOut);
            }
        }
        if output.is_finished() {
            // Reader failure must not leave a child waiting indefinitely for an answer.
            // Closing the terminal input delivers EOF; the critical operation still gets
            // its terminal outcome before the error is returned.
            drop(terminal.take());
            break child.wait().map(|status| status.exit_code() as i32);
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
        .unwrap_or_else(|_| Err(io::Error::other("terminal reader panicked")))
        .map_err(|source| ProcessError::OutputReadFailed {
            cmd: rendered.to_owned(),
            source,
        })?;
    let exit_code = outcome.map_err(|source| ProcessError::StartupCheckFailed {
        cmd: rendered.to_owned(),
        source,
    })?;
    if refused.load(Ordering::Acquire) {
        return Err(ProcessError::OutputReadFailed {
            cmd: rendered.to_owned(),
            source: io::Error::other(
                "the terminal requested an additional confirmation; input was closed",
            ),
        });
    }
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
    refused: Arc<AtomicBool>,
    prompt: Vec<u8>,
    answered: bool,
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
                        if self.answered {
                            self.refused.store(true, Ordering::Release);
                            drop(self.writer.take());
                        } else {
                            let Some(writer) = self.writer.as_mut() else {
                                return Ok(0);
                            };
                            writer.write_all(b"y\r\n")?;
                            writer.flush()?;
                            self.answered = true;
                        }
                        self.prompt.drain(position..position + 5);
                    }
                    let retained = self.prompt.len().saturating_sub(4);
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
    use std::sync::Mutex;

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
            refused: Arc::new(AtomicBool::new(false)),
            prompt: Vec::new(),
            answered: false,
        };
        // One byte at a time proves a prompt split across reads still receives one answer.
        let mut byte = [0u8];
        while reader.read(&mut byte).unwrap() != 0 {}
        let captured = input.lock().unwrap().clone();
        captured
    }

    #[test]
    fn a_terminal_answers_the_deletion_prompt_once_across_reads() {
        assert_eq!(read_question(b"continue [y/n]? again [y/n]?"), b"y\r\n");
    }

    #[test]
    fn a_terminal_does_not_answer_an_authentication_or_host_question() {
        assert!(read_question(b"Password: yes/no? continue?").is_empty());
    }

    #[test]
    fn a_terminal_answers_its_cursor_query_before_the_deletion_prompt() {
        assert_eq!(read_question(b"\x1b[6ncontinue [y/n]"), b"\x1b[1;1Ry\r\n");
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
    #[ignore = "child process fixture, invoked by the terminal test"]
    fn terminal_child() {
        use std::io::IsTerminal;
        assert!(io::stdin().is_terminal());
        print!("Continue [y/n]");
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
