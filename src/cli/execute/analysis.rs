use super::{
    cli_context, print_failure, render_pre_dispatch_error, with_cli_workspace_lock, AppConfig,
    AppError, BaseAccess, CancellationToken, CommandName, Envelope, Presenter, UseCaseError,
    UseCaseErrorKind,
};

pub(super) fn dispatch(
    config: &AppConfig,
    args: &crate::cli::args::AnalysisCommand,
    presenter: &Presenter,
    cancellation: CancellationToken,
) -> Result<(), UseCaseError> {
    use crate::cli::args::AnalysisCommand;
    use crate::use_cases::analysis::{execute, Input};
    let command = CommandName::Analysis;
    let context = cli_context(config, command, cancellation);
    let (input, out) = match args {
        AnalysisCommand::Run { sets, out } => (Input::Run(sets), out),
        AnalysisCommand::Filter { inputs, out } => (Input::Filter(inputs), out),
    };
    let start = std::time::Instant::now();
    let result = with_cli_workspace_lock(
        config,
        presenter,
        command,
        BaseAccess::Untouched,
        false,
        || {
            execute(&context, config, input, out).map_err(|e| {
                render_pre_dispatch_error(
                    presenter,
                    command,
                    AppError::Validation(format!("{e:#}")),
                )
            })
        },
    )?;
    let elapsed = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    if !presenter.is_json() {
        presenter.print_bare(&result.describe());
    }
    if result.failed {
        let error = UseCaseError::new(
            UseCaseErrorKind::Runtime,
            "analysis failed; see summary.json",
        );
        if presenter.is_json() {
            print_failure(presenter, command, Some(result), |_| elapsed, &error);
        }
        return Err(error);
    }
    if presenter.is_json() {
        presenter.print_envelope(&Envelope::ok(command.as_str(), elapsed, result));
    }
    Ok(())
}
