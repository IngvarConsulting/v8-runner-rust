//! Build a source-set closure in an owned file infobase before exposing it at the declared address.

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::dt_publication::{self, Publication, Published};
use super::{create_file_infobase, infobase_marker_path, init_result, InitRequest, StepOutcome};
use crate::change_detection::{analyzer, source_sets::SourceSetsService};
use crate::config::model::{AppConfig, SourceFormat, SourceSetConfig, SourceSetPurpose};
use crate::domain::capability::{Provider, ProviderOrigin, ProviderReceipt, TargetKind};
use crate::domain::init::{InitResult, InitialPublication, InitialSourcePreparation};
use crate::domain::status::GenerationAfter;
use crate::platform::locator::UtilityType;
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::support::path::normalize_windows_verbatim_path;
use crate::support::temp::windows_private_temp_dir;
use crate::use_cases::agent_session::{ApplyMark, GenerationLedger};
use crate::use_cases::context::{ExecutionContext, InterruptionSafetyClass};
use crate::use_cases::dump_config::helpers::build_ibcmd_dsl;
use crate::use_cases::extension_identity::extension_name_key;
use crate::use_cases::generation_reader::{read_unapplied, GenerationProcess};
use crate::use_cases::interruption::{
    append_warnings, collecting_deferrals, deferred_interruption_warning_after,
    deferred_interruption_warning_for_command, pending_interruption_error,
};
use crate::use_cases::result::{UseCaseFailure, UseCaseResult};
use crate::use_cases::source_inventory::SourceSetInventory;
use crate::use_cases::transport::record_created_file_owner;

const INFOBASE: &str = "infobase";
const CREATE_STAGE: &str = "create_stage";
const PREPARE_SET: &str = "prepare_source_set";
const CONFIGURE_EXTENSION: &str = "configure_extension";
const PUBLISH: &str = "publish";
const RECORD: &str = "record_generation";

pub(super) fn execute(
    context: &ExecutionContext,
    config: &AppConfig,
    selected: &str,
    request: &InitRequest,
) -> UseCaseResult<InitResult> {
    let started = Instant::now();
    let mut result = init_result(started, Vec::new(), true);
    let mut publication = InitialPublication::NotPublished;
    let answer = run(
        context,
        config,
        selected,
        request,
        &mut result,
        &mut publication,
    );
    result.preparation = Some(InitialSourcePreparation {
        source_set: selected.to_owned(),
        publication,
        trusted_extensions: if result.steps.iter().any(|step| {
            step.action == PUBLISH && step.status == crate::domain::init::InitStepStatus::Ok
        }) {
            result
                .steps
                .iter()
                .filter(|step| {
                    step.action == CONFIGURE_EXTENSION
                        && step.status == crate::domain::init::InitStepStatus::Ok
                })
                .map(|step| step.target.clone())
                .collect()
        } else {
            Vec::new()
        },
    });
    result.duration_ms = started.elapsed().as_millis() as u64;
    match answer {
        Ok(()) => Ok(result),
        Err(error) => {
            result.ok = false;
            Err(UseCaseFailure::with_payload(error, result))
        }
    }
}

fn run(
    context: &ExecutionContext,
    config: &AppConfig,
    selected: &str,
    request: &InitRequest,
    result: &mut InitResult,
    publication: &mut InitialPublication,
) -> Result<(), AppError> {
    let logical_target = request.logical_target.as_deref().ok_or_else(|| {
        AppError::Validation("the physical target must be bound before taking its lock".into())
    })?;
    let target = file_path(config)?;
    verify_target(logical_target, &target)?;
    let observed = dt_publication::observe_exclusive(&target)?;
    let inventory = SourceSetInventory::new(config);
    let ordered = inventory.exchange_source_sets(Some(selected))?;
    if ordered
        .iter()
        .filter(|set| set.purpose == SourceSetPurpose::Configuration)
        .count()
        != 1
        || ordered.iter().any(|set| {
            !matches!(
                set.purpose,
                SourceSetPurpose::Configuration | SourceSetPurpose::Extension
            )
        })
    {
        return Err(AppError::Validation(
            "the selected source-set must resolve to one configuration and optional extensions"
                .into(),
        ));
    }
    let trusted = trusted_indices(&ordered, &request.trust_extensions)?;
    for set in &config.source_sets {
        let root =
            crate::support::path::nearest_existing_canonical_path(&set.path).map_err(io_error)?;
        let root = normalize_windows_verbatim_path(&root);
        let local = crate::support::path::nearest_existing_canonical_path(&config.local_path)
            .map_err(io_error)?;
        let work = crate::support::path::nearest_existing_canonical_path(&config.work_path)
            .map_err(io_error)?;
        let parent = target.parent().expect("validated target has a parent");
        if contains(&root, &target)
            || (contains(parent, &root)
                && !contains(parent, &normalize_windows_verbatim_path(&local))
                && !contains(parent, &normalize_windows_verbatim_path(&work)))
        {
            return Err(AppError::Validation(format!(
                "the target '{}' overlaps sources of '{}'",
                target.display(),
                set.name
            )));
        }
    }
    let mut utilities = PlatformUtilities::from_config(config);
    let binary = utilities.locate(UtilityType::Ibcmd)?.path;
    result.provider = Some(ProviderReceipt {
        selected: Some(Provider::Ibcmd),
        origin: ProviderOrigin::Default,
        skipped: Vec::new(),
        endpoint: None,
        reason: None,
    });
    if request.dry_run {
        result.steps.push(
            StepOutcome::planned(
                INFOBASE,
                CREATE_STAGE,
                Instant::now(),
                format!(
                    "create and prepare a private file infobase for '{}'",
                    target.display()
                ),
            )
            .step,
        );
        for set in &ordered {
            result.steps.push(
                StepOutcome::planned(
                    &set.name,
                    PREPARE_SET,
                    Instant::now(),
                    "load, apply and verify the staged source set",
                )
                .step,
            );
        }
        for &index in &trusted {
            result.steps.push(
                StepOutcome::planned(
                    &ordered[index].name,
                    CONFIGURE_EXTENSION,
                    Instant::now(),
                    "disable safe mode for the explicitly trusted extension",
                )
                .step,
            );
        }
        for (action, message) in [
            (PUBLISH, "publish without replacing a target"),
            (RECORD, "bind generations to the published infobase"),
        ] {
            result
                .steps
                .push(StepOutcome::planned(INFOBASE, action, Instant::now(), message).step);
        }
        *publication = InitialPublication::Planned;
        return Ok(());
    }

    check_cancel(context, CREATE_STAGE)?;
    let parent = target.parent().expect("validated target has a parent");
    let private = windows_private_temp_dir(parent, ".v8-runner-test-seed-").map_err(io_error)?;
    let staged = private.path().join("ib");
    let frozen = private.path().join("sources");
    let private = private.leave();
    let stage_guard = dt_publication::pin_stage(&private).map_err(|error| {
        error.with_context(format!(
            "scoped infobase stage retained at '{}'",
            private.display()
        ))
    })?;

    let mut keep_stage = false;
    let load: Result<(), AppError> = (|| {
        stage_guard.verify()?;
        let snapshots = freeze_sources(context, config, &inventory, &ordered, &frozen)?;
        let mut stage_config = config.clone();
        let staged_address = staged.to_str().ok_or_else(|| {
            AppError::Validation("the staging path cannot be represented in a file address".into())
        })?;
        stage_config.infobase.connection = format!("/F \"{staged_address}\"");
        stage_config.infobase.user = None;
        stage_config.infobase.password = None;
        let attempt = (|| {
            check_cancel(context, CREATE_STAGE)?;
            let (_, warnings) = step(result, INFOBASE, CREATE_STAGE, || {
                collecting_deferrals(|deferrals| {
                    create_file_infobase(
                        context,
                        &stage_config,
                        &mut utilities,
                        Provider::Ibcmd,
                        None,
                        &infobase_marker_path(&staged),
                        deferrals,
                    )
                    .map(|_| ())
                })
            })?;
            annotate_last_step(result, &warnings);
            let mut generations = Vec::with_capacity(ordered.len());
            for (index, set) in ordered.iter().enumerate() {
                check_cancel(context, PREPARE_SET)?;
                stage_guard.verify()?;
                let (token, warnings) = step(result, &set.name, PREPARE_SET, || {
                    prepare_set(
                        context,
                        &stage_config,
                        &binary,
                        &utilities,
                        set,
                        &frozen.join(index.to_string()),
                    )
                })?;
                annotate_last_step(result, &warnings);
                generations.push(token);
            }
            for &index in &trusted {
                check_cancel(context, CONFIGURE_EXTENSION)?;
                stage_guard.verify()?;
                let name = &ordered[index].name;
                let (_, warnings) = step(result, name, CONFIGURE_EXTENSION, || {
                    collecting_deferrals(|deferrals| {
                        trust_extension(
                            context,
                            &stage_config,
                            &binary,
                            &utilities,
                            name,
                            &generations[index],
                            deferrals,
                        )
                    })
                })?;
                annotate_last_step(result, &warnings);
            }
            Ok::<_, AppError>(generations)
        })();
        let generations = attempt.inspect_err(|error| {
            if matches!(
                error,
                AppError::PlatformProcess(_) | AppError::PlatformProcessContext { .. }
            ) {
                keep_stage = true;
            }
        })?;
        check_cancel(context, PUBLISH)?;
        let phase = context
            .run_no_process_critical_phase(|| {
                let published = step(result, INFOBASE, PUBLISH, || {
                    stage_guard.verify()?;
                    verify_target(logical_target, &target)?;
                    match dt_publication::publish(&staged, &target, observed)? {
                        Publication::Bound(guard) => {
                            *publication = InitialPublication::Published;
                            Ok(guard)
                        }
                        Publication::Unbound(error) | Publication::InstalledWithError(error) => {
                            *publication = InitialPublication::Published;
                            Err(error)
                        }
                        Publication::Uncertain(error) => {
                            *publication = InitialPublication::Unconfirmed;
                            keep_stage = true;
                            Err(error)
                        }
                    }
                })?;
                step(result, INFOBASE, RECORD, || {
                    verify_target(logical_target, &target)?;
                    record_metadata(config, &published, &ordered, &snapshots, &generations)
                })
            })
            .map_err(|error| {
                if let Some(warning) = deferred_interruption_warning_after(
                    context,
                    "scoped infobase publication ended",
                ) {
                    error.with_context(warning)
                } else {
                    error
                }
            })?;
        let mut warnings = phase.value;
        if let Some(interruption) = phase.deferred_interruption {
            warnings.push(deferred_interruption_warning_for_command(
                "scoped infobase publication completed",
                context.command(),
                interruption,
            ));
        }
        annotate_last_step(result, &warnings);
        Ok(())
    })();

    if keep_stage {
        return load.map_err(|error| {
            error.with_context(format!(
                "scoped infobase stage retained at '{}'; inspect target '{}'",
                private.display(),
                target.display()
            ))
        });
    }
    match (load, stage_guard.cleanup()) {
        (result, Ok(())) => result,
        (Ok(()), Err(cleanup)) => Err(AppError::Runtime(format!(
            "could not remove stage '{}': {cleanup}",
            private.display()
        ))),
        (Err(error), Err(cleanup)) => Err(error.with_context(format!(
            "could not remove stage '{}': {cleanup}",
            private.display()
        ))),
    }
}

pub(crate) struct BoundTarget {
    pub(crate) config: AppConfig,
    pub(crate) logical: PathBuf,
    _parent: std::fs::File,
}

impl BoundTarget {
    pub(crate) fn bind(config: &AppConfig) -> Result<Self, AppError> {
        if config.format != SourceFormat::Designer {
            return Err(AppError::Validation(
                "infobase create --source-set requires DESIGNER sources".into(),
            ));
        }
        if !config
            .infobase_name
            .as_ref()
            .is_some_and(|name| config.infobases.contains_key(name))
            || config.target_kind() != TargetKind::File
            || !config.v8_connection().has_single_file_launch_target()
        {
            return Err(AppError::Validation(
            "infobase create --source-set requires a named file infobase with one native address"
                .into(),
        ));
        }
        let logical = file_path(config)?;
        let target = canonical_parent_target(&logical)?;
        for path in [&config.work_path, &config.local_path] {
            let path =
                crate::support::path::nearest_existing_canonical_path(path).map_err(io_error)?;
            let path = normalize_windows_verbatim_path(&path);
            if contains(&path, &target) {
                return Err(AppError::Validation(format!(
                    "the target '{}' contains runner state '{}'",
                    target.display(),
                    path.display()
                )));
            }
        }
        if let Some(memory) = SourceSetsService::new(config).base_memory_dir() {
            let memory =
                crate::support::path::nearest_existing_canonical_path(&memory).map_err(io_error)?;
            let memory = normalize_windows_verbatim_path(&memory);
            // A named infobase may own a db subdirectory of its base memory directory.
            // No writer state is allowed beneath that db directory.
            if contains(&memory, &target) {
                return Err(AppError::Validation(
                    "the target contains the infobase memory directory".into(),
                ));
            }
        }
        let spelling = target.to_str().ok_or_else(|| {
            AppError::Validation("the file address cannot be represented in a command line".into())
        })?;
        let mut bound = config.clone();
        bound.infobase.connection = format!("/F \"{spelling}\"");
        if file_path(&bound)? != target {
            return Err(AppError::Validation(
                "could not bind the file address".into(),
            ));
        }
        let parent = dt_publication::pin_parent(&target)?;
        verify_target(&logical, &target)?;
        Ok(Self {
            config: bound,
            logical,
            _parent: parent,
        })
    }
}

fn file_path(config: &AppConfig) -> Result<PathBuf, AppError> {
    let connection = config.v8_connection();
    let path = connection
        .file_path()
        .ok_or_else(|| AppError::Validation("a file infobase address is required".into()))?;
    Ok(crate::support::path::resolve_from(
        &config.base_path,
        Path::new(path),
    ))
}

fn canonical_parent_target(path: &Path) -> Result<PathBuf, AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::Validation("the new infobase needs an existing parent directory".into())
    })?;
    let resolved =
        normalize_windows_verbatim_path(&std::fs::canonicalize(parent).map_err(io_error)?);
    Ok(resolved.join(
        path.file_name().ok_or_else(|| {
            AppError::Validation("the new infobase needs a directory name".into())
        })?,
    ))
}

fn verify_target(logical: &Path, observed: &Path) -> Result<(), AppError> {
    if canonical_parent_target(logical)? != observed {
        return Err(AppError::Validation(
            "the configured file address changed during staged creation".into(),
        ));
    }
    Ok(())
}

fn contains(path: &Path, ancestor: &Path) -> bool {
    use crate::support::path::stable_path_identity;
    let ancestor = stable_path_identity(ancestor);
    path.ancestors()
        .any(|path| stable_path_identity(path) == ancestor)
}

fn freeze_sources(
    context: &ExecutionContext,
    config: &AppConfig,
    inventory: &SourceSetInventory<'_>,
    ordered: &[&SourceSetConfig],
    frozen: &Path,
) -> Result<Vec<analyzer::FullSnapshot>, AppError> {
    ordered
        .iter()
        .enumerate()
        .map(|(index, set)| {
            check_cancel(context, PREPARE_SET)?;
            let source = inventory.designer_context(&set.name).ok_or_else(|| {
                AppError::Validation(format!("no Designer source context for '{}'", set.name))
            })?;
            let input = frozen.join(index.to_string());
            let snapshot = analyzer::freeze_source_snapshot(source, &config.work_path, &input)?;
            if !input.join("Configuration.xml").is_file() {
                return Err(AppError::Validation(format!(
                    "source-set '{}' has no Configuration.xml",
                    set.name
                )));
            }
            if set.purpose == SourceSetPurpose::Extension {
                inventory.extension_name_at(&set.name, &input)?;
            }
            Ok(snapshot)
        })
        .collect()
}

fn prepare_set(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    utilities: &PlatformUtilities,
    set: &SourceSetConfig,
    frozen: &Path,
) -> Result<(String, Vec<String>), AppError> {
    use crate::use_cases::apply::act::{apply, Applier, Subject, SubjectKind};

    let runner = utilities.runner_for(UtilityType::Ibcmd);
    let dsl = build_ibcmd_dsl(
        context,
        config,
        binary,
        runner,
        InterruptionSafetyClass::CriticalNonAbortable,
    )?;
    let extension = (set.purpose == SourceSetPurpose::Extension).then_some(set.name.as_str());
    collecting_deferrals(|deferrals| {
        let loaded = dsl.config_import_full(frozen, extension)?;
        deferrals.note_result("ibcmd import", &loaded);
        require_success(loaded, config, "ibcmd import")?;
        let subject = Subject {
            kind: SubjectKind::SourceSet,
            name: &set.name,
            extension,
            timeline: "scoped infobase: apply staged source-set",
        };
        apply(
            context,
            config,
            Applier::Ibcmd { binary, runner },
            &subject,
            deferrals,
        )?;
        check_cancel(context, "confirm applied source set")?;
        let token = || {
            dsl.config_generation_id(extension)
                .map_err(AppError::from)
                .and_then(|value| {
                    value.ok_or_else(|| {
                        AppError::InvalidOutput(format!(
                            "ibcmd provided no generation for '{}'",
                            set.name
                        ))
                    })
                })
        };
        let generation = token()?;
        let applied = if let Some(extension) = extension {
            use crate::use_cases::generation_reader::{
                ibcmd_applied_extension, AppliedExtensionState,
            };
            ibcmd_applied_extension(&dsl, extension, &generation)?
                == AppliedExtensionState::Confirmed
        } else {
            !read_unapplied(
                context,
                config,
                || {
                    Ok(GenerationProcess::Ibcmd {
                        binary,
                        runner: utilities.runner_for(UtilityType::Ibcmd),
                    })
                },
                None,
            )?
        };
        if !applied || token()? != generation {
            return Err(AppError::InvalidOutput(format!(
                "the loaded generation of '{}' is not confirmed as applied",
                set.name
            )));
        }
        Ok(generation)
    })
}

fn trusted_indices(
    ordered: &[&SourceSetConfig],
    requested: &[String],
) -> Result<std::collections::BTreeSet<usize>, AppError> {
    requested
        .iter()
        .map(|name| {
            let key = extension_name_key(name);
            ordered
                .iter()
                .position(|set| {
                    set.purpose == SourceSetPurpose::Extension
                        && extension_name_key(&set.name) == key
                })
                .ok_or_else(|| {
                    AppError::Validation(format!(
                        "--trust-extension '{name}' is not an extension in the selected source-set"
                    ))
                })
        })
        .collect()
}

fn trust_extension(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: &Path,
    utilities: &PlatformUtilities,
    name: &str,
    generation: &str,
    deferrals: &mut crate::use_cases::interruption::Deferrals,
) -> Result<(), AppError> {
    use crate::platform::extension_inventory::parse_extension_inventory;
    use crate::use_cases::generation_reader::{ibcmd_applied_extension, AppliedExtensionState};
    let dsl = build_ibcmd_dsl(
        context,
        config,
        binary,
        utilities.runner_for(UtilityType::Ibcmd),
        InterruptionSafetyClass::CriticalNonAbortable,
    )?;
    let wanted = extension_name_key(name);
    let read = || {
        let result = dsl.infobase_extension_list()?;
        let stdout = result.process.stdout.replace("\r\n", "\n");
        require_success(result, config, "ibcmd extension list")?;
        let mut entries = parse_extension_inventory(&stdout)
            .map_err(|_| {
                AppError::InvalidOutput("ibcmd returned invalid extension properties".into())
            })?
            .into_iter()
            .filter(|entry| extension_name_key(&entry.name) == wanted);
        let entry = entries.next().ok_or_else(|| {
            AppError::InvalidOutput(
                "ibcmd did not return properties for the trusted extension".into(),
            )
        })?;
        if entries.next().is_some() {
            return Err(AppError::InvalidOutput(
                "ibcmd returned ambiguous extension properties".into(),
            ));
        }
        Ok::<_, AppError>(entry)
    };
    let before = read()?;
    let changed = dsl.infobase_extension_update_properties(&before.name, false, None)?;
    deferrals.note_result(CONFIGURE_EXTENSION, &changed);
    require_success(changed, config, "ibcmd extension update safe mode")?;
    let after = read()?;
    if after.safe_mode
        || before.unsafe_action_protection != after.unsafe_action_protection
        || !after.active
        || before.hash_sum != after.hash_sum
        || !dsl
            .config_generation_id(Some(name))?
            .is_some_and(|token| token == generation)
        || ibcmd_applied_extension(&dsl, name, generation)? != AppliedExtensionState::Confirmed
    {
        return Err(AppError::InvalidOutput(
            "the extension safe mode and unchanged applied generation could not be confirmed"
                .into(),
        ));
    }
    Ok(())
}

fn record_metadata(
    config: &AppConfig,
    published: &Published,
    sets: &[&SourceSetConfig],
    snapshots: &[analyzer::FullSnapshot],
    generations: &[String],
) -> Result<Vec<String>, AppError> {
    published.verify()?;
    let warnings =
        record_created_file_owner(config).map_err(|error| AppError::Refused(Box::new(error)))?;
    if let Some(warning) = warnings.iter().find(|warning| {
        matches!(
            warning.coded(),
            Some(crate::domain::warning::CodedWarning::InfobaseOfAnotherCopy { .. })
        )
    }) {
        return Err(AppError::Runtime(warning.message().to_owned()));
    }
    published.verify()?;
    if let Some(error) = crate::use_cases::exchange_guard::forget_base_memory(config) {
        return Err(AppError::Runtime(error));
    }
    let contexts = SourceSetsService::new(config).designer_contexts();
    for ((set, snapshot), generation) in sets.iter().zip(snapshots).zip(generations) {
        published.verify()?;
        let set = contexts
            .iter()
            .find(|context| context.name() == set.name)
            .ok_or_else(|| AppError::Runtime(format!("missing memory for '{}'", set.name)))?;
        let ledger = GenerationLedger::of(set).ok_or_else(|| {
            AppError::Runtime(format!("missing generation ledger for '{}'", set.name()))
        })?;
        analyzer::commit_full_snapshot(set, &config.work_path, snapshot)
            .map_err(|error| AppError::Runtime(error.to_string()))?;
        ledger.record_as(
            Provider::Ibcmd,
            generation,
            GenerationAfter::Build,
            ApplyMark::Applied,
        )?;
    }
    if let Some(error) = crate::use_cases::exchange_guard::forget_new_owner(config) {
        return Err(AppError::Runtime(error));
    }
    published.verify()?;
    Ok(warnings
        .into_iter()
        .map(|warning| warning.message().to_owned())
        .collect())
}

fn annotate_last_step(result: &mut InitResult, warnings: &[String]) {
    if let Some(step) = result.steps.last_mut().filter(|_| !warnings.is_empty()) {
        step.message = Some(append_warnings(
            step.message.take().unwrap_or_default(),
            warnings,
        ));
    }
}

fn require_success(
    result: crate::platform::result::PlatformCommandResult,
    config: &AppConfig,
    operation: &str,
) -> Result<(), AppError> {
    result.process.outcome().map_err(|code| {
        let text = crate::platform::secrets::mask_text(
            &format!(
                "{} {}",
                result.process.stdout.trim(),
                result.process.stderr.trim()
            ),
            &super::infobase_secrets(config),
        );
        AppError::Platform(format!("{operation} failed with exit code {code}: {text}"))
    })
}

fn step<T>(
    result: &mut InitResult,
    target: &str,
    action: &str,
    run: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    let started = Instant::now();
    let answer = run();
    let outcome = match &answer {
        Ok(_) => StepOutcome::ok(target, action, started, "confirmed"),
        Err(error) => StepOutcome::failed(
            target,
            action,
            started,
            AppError::Runtime(error.to_string()),
        ),
    };
    result.steps.push(outcome.step);
    answer
}

fn check_cancel(context: &ExecutionContext, action: &str) -> Result<(), AppError> {
    pending_interruption_error(context, action).map_or(Ok(()), Err)
}

fn io_error(error: std::io::Error) -> AppError {
    AppError::Runtime(format!("cannot prepare the file infobase: {error}"))
}
