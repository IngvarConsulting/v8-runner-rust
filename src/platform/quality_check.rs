//! Execute one trusted plan command under the normal process ownership policy.
use super::process::{ProcessError, ProcessExecutionPolicy, ProcessExecutor, ProcessRequest};
use std::path::Path;

pub(crate) enum Exit {
    Success(String),
    Findings,
    Failure(String),
    Cancelled,
}

pub(crate) fn execute(
    program: &Path,
    args: Vec<String>,
    workdir: &Path,
    policy: &ProcessExecutionPolicy,
    success: &[i32],
    findings: &[i32],
) -> Exit {
    let request = ProcessRequest {
        program: program.to_owned(),
        args,
        workdir: Some(workdir.to_owned()),
        stdout_log_path: None,
        stderr_log_path: None,
        startup_probe: None,
        windows_verbatim_args: vec![],
    };
    match ProcessExecutor.run_tied(&request, policy) {
        Ok(result) => {
            let code = result.outcome().err().map_or(0, |c| c.get());
            if success.contains(&code) {
                Exit::Success(result.stdout)
            } else if findings.contains(&code) {
                Exit::Findings
            } else {
                Exit::Failure(format!("exit {code}"))
            }
        }
        Err(ProcessError::TimedOut { timeout_ms, .. }) => {
            Exit::Failure(format!("timeout after {timeout_ms} ms"))
        }
        Err(error) => {
            if crate::support::error::AppError::from(error)
                .cancellation()
                .is_some()
            {
                Exit::Cancelled
            } else {
                Exit::Failure("cannot start or observe process".into())
            }
        }
    }
}
