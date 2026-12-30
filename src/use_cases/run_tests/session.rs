//! Ordered Vanessa sessions. Only opt-in profiles change the manager or client.
use super::*;
use crate::config::model::VanessaSession;
use crate::domain::test::{FirstRunResult, VaFileResult};
use serde_json::{json, Value};
use std::{net::TcpListener, time::Duration};
mod journal;
use journal::Watch;

#[derive(Default)]
pub(super) struct Session {
    pub first_run: Option<FirstRunResult>,
    pub files: Vec<VaFileResult>,
    pub error: Option<String>,
    pub technical: Option<String>,
    titles: Vec<String>,
    stage: Option<tempfile::TempDir>,
    port: Option<u16>,
    owner: Option<ClientOwner>,
    lock: Option<std::net::UdpSocket>,
    watch: Option<Watch>,
    stop: Option<tokio_util::sync::CancellationToken>,
    observed: Option<(u32, u64)>,
    logged_connection: bool,
    deadline: Option<Instant>,
}

fn invalid(s: &str) -> AppError {
    AppError::Validation(format!("VA session: {s}"))
}
fn io_error(_: std::io::Error) -> AppError {
    invalid("cannot read or stage session files")
}
fn safe_value(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control() || "\"%&|<>^!".contains(c))
}

pub(super) fn validate_session_client(config: &AppConfig) -> Result<(), AppError> {
    let c = config.v8_connection();
    if c.user.is_some()
        || c.password.is_some()
        || c.unlock_code.is_some()
        || c.direct_gate
        || !c.has_single_address()
        || !c.credential_args().is_empty()
    {
        return Err(invalid(
            "use a native client connection without embedded credentials and OS authentication",
        ));
    }
    if let Some(path) = c.file_infobase_dir(&config.base_path) {
        let path = crate::support::path::normalize_windows_verbatim_path(&path);
        path.to_str()
            .filter(|s| safe_value(s))
            .ok_or_else(|| invalid("unsupported client path"))?;
        return Ok(());
    }
    c.cluster_address()
        .filter(|(h, n)| safe_value(h) && safe_value(n))
        .ok_or_else(|| invalid("expected File or Srvr/Ref"))?;
    Ok(())
}

fn valid_client_args(args: &str) -> bool {
    if !safe_value(args) {
        return false;
    }
    let mut words = args.split_whitespace();
    while let Some(word) = words.next() {
        match word.to_ascii_lowercase().as_str() {
            "/disablestartupdialogs"
            | "/disablestartupmessages"
            | "/disablesplash"
            | "/disableunrecoverableerrorreport" => {}
            "/allowexecutescheduledjobs"
                if words.next().is_some_and(|v| v.eq_ignore_ascii_case("-off")) => {}
            _ => return false,
        }
    }
    true
}

#[test]
fn scheduled_jobs_switch_is_explicit_and_cannot_redirect_the_client() {
    assert!(valid_client_args(
        "/AllowExecuteScheduledJobs -Off /DisableSplash"
    ));
    for args in [
        "/AllowExecuteScheduledJobs",
        "-Off",
        "/AllowExecuteScheduledJobs /F",
        "/AllowExecuteScheduledJobs -Off /S",
    ] {
        assert!(!valid_client_args(args));
    }
}

fn connection_overlay(
    params: &mut Value,
    spec: &VanessaSession,
    timeout: u64,
    owner: &ClientOwner,
) -> Result<(), AppError> {
    let args = spec.client_args.as_deref().unwrap_or("");
    if !args.is_empty() && !valid_client_args(args) {
        return Err(invalid("unsupported client launch arguments"));
    }
    let args = format!("{args} /Out \"{}\"", owner.output);
    let port = spec.port;
    let client = params["КлиентыТестирования"]
        .get_mut(0)
        .ok_or_else(|| invalid("missing TestClient row"))?;
    client["ДопПараметры"] = json!(args);
    let options = params.get_mut("КлиентТестирования");
    if options.is_some_and(|v| !v.is_object()) {
        return Err(invalid("invalid client settings"));
    }
    params["КлиентТестирования"]["ДиапазонПортовTestclient"] = json!(format!("{port}-{port}"));
    params["КлиентТестирования"]["ТаймаутЗапуска1С"] = json!(timeout.clamp(1, 180));
    params["ЗакрыватьКлиентТестированияПринудительно"] = json!(false);
    params["ОстановкаПриВозникновенииОшибки"] = json!(true);
    if !spec.variables.is_empty() {
        let vars = params
            .as_object_mut()
            .unwrap()
            .entry("GlobalVars")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| invalid("invalid GlobalVars"))?;
        for (name, value) in &spec.variables {
            vars.insert(name.clone(), json!(value));
        }
    }
    Ok(())
}

#[derive(Clone)]
struct ClientOwner {
    port: u16,
    output: String,
}
impl ClientOwner {
    fn find(&self) -> Result<Option<(u32, u64)>, ()> {
        self.inventory(None)
    }
    fn inventory(&self, observed: Option<(u32, u64)>) -> Result<Option<(u32, u64)>, ()> {
        use crate::platform::service;
        let mut found = None;
        let rows = service::processes(&["1cv8c.exe", "1cv8c"]).ok_or(())?;
        for row in rows {
            let line = row.command.to_lowercase();
            if !line.contains(&format!("/out \"{}\"", self.output.to_lowercase()))
                || !line.contains("/testclient")
                || !line
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(|p| p[0] == "-tport" && p[1] == self.port.to_string())
            {
                if let Some((pid, started)) = observed {
                    if pid == row.pid
                        && service::process_facts(pid).is_none_or(|p| p.started == started)
                    {
                        return Err(());
                    }
                }
                continue;
            }
            let facts = service::process_facts(row.pid).ok_or(())?;
            let current = (row.pid, facts.started);
            if !matches!(facts.image.as_str(), "1cv8c.exe" | "1cv8c")
                || observed.is_some_and(|v| v != current)
                || found.replace(current).is_some()
            {
                return Err(());
            }
        }
        Ok(found)
    }
    fn connected(&self) -> bool {
        self.find().is_ok_and(|v| {
            v.is_some_and(|(pid, _)| crate::platform::service::listens_on(pid, self.port))
        })
    }
    // Vanessa can close the client before it returns control to the runner.
    // Observe the listener while it exists and recheck on a change of PID.
    fn observe(
        &self,
        done: std::sync::mpsc::Receiver<()>,
        identity: &mut Option<(u32, u64)>,
    ) -> Result<(), ()> {
        use crate::platform::service;
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            done.recv_timeout(Duration::from_millis(150))
        {
            let Some(pid) = service::listening_pid(self.port) else {
                continue;
            };
            let Some(facts) = service::process_facts(pid) else {
                continue;
            };
            let current = (pid, facts.started);
            if let Some(previous) = *identity {
                if previous != current {
                    return Err(());
                }
            } else {
                if !service::listens_on(pid, self.port) {
                    continue;
                }
                if self.find()? != Some(current) {
                    return Err(());
                }
                *identity = Some(current);
            }
        }
        Ok(())
    }
    fn cleanup(&self, _context: &ExecutionContext, observed: Option<(u32, u64)>) -> bool {
        use crate::platform::service;
        let Ok(client) = self.inventory(observed) else {
            return false;
        };
        let Some((pid, started)) = client else {
            return true;
        };
        // PID may have been recycled while the first process list was read.
        match self.inventory(Some((pid, started))) {
            Ok(None) => return true,
            Ok(Some(identity)) if identity == (pid, started) => {}
            _ => return false,
        }
        #[cfg(windows)]
        service::with_process_identity(pid, Some(started), || {
            use crate::platform::process::{ProcessExecutor, ProcessRequest, ProcessRunner};
            let mut policy = _context.cleanup_policy();
            policy.timeout = Some(Duration::from_secs(5));
            let request = ProcessRequest {
                program: "taskkill".into(),
                args: vec!["/PID".into(), pid.to_string(), "/F".into()],
                workdir: None,
                stdout_log_path: None,
                stderr_log_path: None,
                startup_probe: None,
                windows_verbatim_args: vec![],
            };
            let _ = ProcessExecutor.run_with_policy(&request, &policy);
        });
        #[cfg(target_os = "linux")]
        let _ = service::signal_owned_process(pid, Some(started), libc::SIGKILL);
        for _ in 0..20 {
            if service::process_facts(pid).is_none_or(|p| p.started != started) {
                return matches!(self.inventory(Some((pid, started))), Ok(None));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }
}

fn record_interruption(files: &mut [VaFileResult], stage: &Path, log: &str) {
    let mut active: Option<usize> = None;
    for path in log
        .lines()
        .filter_map(|line| line.trim_start_matches('\u{feff}').strip_prefix("Фича: "))
    {
        let path = Path::new(path);
        if path.parent() != Some(stage) {
            continue;
        }
        let Some(index) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("step"))
            .and_then(|s| s.strip_suffix(".feature"))
            .filter(|s| s.len() == 6)
            .and_then(|s| s.parse::<usize>().ok())
        else {
            continue;
        };
        if index >= files.len() {
            continue;
        }
        // A later start does not prove that any case in the previous suite ran.
        if let Some(previous) = active {
            if previous != index {
                files[previous].status = "unknown".into();
            }
        }
        active = Some(index);
        files[index].status = "failed".into();
    }
}

#[test]
fn interrupted_file_comes_from_the_last_started_feature() {
    let mut files = vec![
        VaFileResult {
            file: String::new(),
            status: "blocked".into()
        };
        3
    ];
    record_interruption(&mut files,Path::new("run/ordered"),"Фича: run/ordered/step000000.feature\nФича: run/ordered/step000001.feature\nФича: other/ordered/step000002.feature\n");
    assert_eq!(
        files.iter().map(|f| f.status.as_str()).collect::<Vec<_>>(),
        ["unknown", "failed", "blocked"]
    );
}

fn reserve_port(port: u16) -> Result<std::net::UdpSocket, AppError> {
    // Keep the reservation across runner processes even when TEMP differs.
    let lock = std::net::UdpSocket::bind(("127.0.0.1", port))
        .map_err(|_| invalid("TestClient port reserved or UDP unavailable"))?;
    // On Windows a wildcard bind can coexist with a listener on loopback.
    for host in ["127.0.0.1", "0.0.0.0"] {
        TcpListener::bind((host, port)).map_err(|_| invalid("TestClient port is busy"))?;
    }
    Ok(lock)
}

#[test]
fn rejects_busy_loopback_and_parallel_reservations() {
    // A free ephemeral TCP port may already be occupied on UDP.
    let (listener, port) = (38000..39000)
        .find_map(|port| {
            let listener = TcpListener::bind(("127.0.0.1", port)).ok()?;
            let _udp = std::net::UdpSocket::bind(("127.0.0.1", port)).ok()?;
            Some((listener, port))
        })
        .expect("free loopback TCP/UDP pair");
    assert!(reserve_port(port).is_err());
    drop(listener);
    let lock = reserve_port(port).unwrap();
    assert!(reserve_port(port).is_err());
    drop(lock);
    assert!(reserve_port(port).is_ok());
}

impl Session {
    pub(super) fn prepare(
        &mut self,
        context: &ExecutionContext,
        config: &AppConfig,
        args: &TestArgs,
        path: &Path,
        started: Instant,
    ) -> Result<(), AppError> {
        let profile = &config.tests.va.profiles[&args.execution.profile.id];
        let Some(spec) = &profile.session else {
            return Ok(());
        };
        if !args.execution.launch.raw_args.is_empty()
            || !config.tools.enterprise.additional_launch_keys.is_empty()
            || !profile.filter_tags.is_empty()
            || !profile.ignore_tags.is_empty()
            || !profile.scenario_filter.is_empty()
            || !profile.features_to_run.is_empty()
        {
            return Err(invalid(
                "session cannot be combined with filters, raw launch keys or features_to_run",
            ));
        }
        let first = profile.first_run_only || spec.sequence.iter().any(|f| f == "first-run");
        if first && profile.manager_infobase.is_none() {
            return Err(invalid("first-run needs a separate manager_infobase"));
        }
        let port = spec.port.get();
        self.lock = Some(reserve_port(port)?);
        self.port = Some(port);
        let root = path.parent().ok_or_else(|| invalid("no run directory"))?;
        let mut params: Value = serde_json::from_slice(&fs::read(path).map_err(io_error)?)
            .map_err(|_| invalid("invalid params"))?;
        let mut seconds = args
            .execution
            .timeouts
            .total_ms
            .map_or(config.tests.execution_timeout_seconds, |ms| {
                ms.div_ceil(1000)
            });
        if first && !profile.first_run_only && config.tests.va.timeouts.total_ms.is_none() {
            seconds = 1800
        }
        let deadline = started
            .checked_add(Duration::from_secs(seconds))
            .ok_or_else(|| invalid("timeout too large"))?;
        self.deadline = Some(deadline);
        let output = root.join("testclient.out.log").display().to_string();
        if !safe_value(&output) || output.contains('$') {
            return Err(invalid("unsupported run path"));
        }
        let owner = ClientOwner { port, output };
        connection_overlay(&mut params, spec, seconds, &owner)?;
        self.owner = Some(owner);
        let source = profile.feature_path.as_deref().unwrap_or(&config.base_path);
        let order = if profile.first_run_only {
            vec!["first-run".to_owned()]
        } else {
            spec.prepare.iter().chain(&spec.sequence).cloned().collect()
        };
        if order.is_empty() {
            return Err(invalid("empty sequence"));
        }
        let staging = tempfile::Builder::new()
            .prefix("ordered-")
            .tempdir_in(root)
            .map_err(io_error)?;
        let stage = staging.path();
        let mut names = Vec::new();
        for (index, file) in order.iter().enumerate() {
            let (data, title) = if file == "first-run" {
                if self.watch.is_some() || (!profile.first_run_only && index != spec.prepare.len())
                {
                    return Err(invalid("first-run must be first in sequence"));
                }
                let settings = spec
                    .first_run
                    .as_ref()
                    .ok_or_else(|| invalid("missing first_run settings"))?;
                if index + 1 < order.len()
                    && settings
                        .ready_window
                        .as_deref()
                        .is_none_or(|v| v.trim().is_empty())
                {
                    return Err(invalid("dependent features require first_run.ready_window"));
                }
                let watch = Watch::new(
                    context,
                    config,
                    root,
                    settings,
                    deadline,
                    index + 1 < order.len(),
                    self.owner.as_ref().unwrap().clone(),
                )?;
                let text = watch.feature()?;
                self.watch = Some(watch);
                (format!("\u{feff}{text}"), "V8RunnerFirstRun".to_string())
            } else {
                if !file.ends_with(".feature")
                    || !Path::new(file)
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
                {
                    return Err(invalid("expected a relative .feature file"));
                }
                let data = fs::read_to_string(source.join(file)).map_err(io_error)?;
                let title = data
                    .trim_start_matches('\u{feff}')
                    .lines()
                    .find_map(|line| {
                        let line = line.trim_start();
                        ["Функционал", "Функция", "Feature", "Функциональность"]
                            .into_iter()
                            .find_map(|keyword| {
                                line.strip_prefix(keyword)?.trim_start().strip_prefix(':')
                            })
                            .map(|name| name.trim().to_owned())
                    })
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| invalid("feature title missing"))?;
                (data, title)
            };
            if self.titles.contains(&title) {
                return Err(invalid("feature titles must be distinct"));
            }
            let name = format!("step{index:06}.feature");
            fs::write(stage.join(&name), data).map_err(io_error)?;
            self.titles.push(title);
            self.files.push(VaFileResult {
                file: file.clone(),
                status: "blocked".into(),
            });
            names.push(name);
        }
        params["КаталогФич"] = json!(stage);
        params["СписокФичДляВыполнения"] = json!(names);
        vanessa::write_params_file(path, &params).map_err(io_error)?;
        self.stop = Some(self.watch.as_ref().map_or_else(
            || context.cancellation().child_token(),
            |watch| watch.stop.clone(),
        ));
        self.stage = Some(staging);
        Ok(())
    }

    pub(super) fn launch_context(&self, context: &ExecutionContext) -> ExecutionContext {
        match &self.stop {
            Some(stop) => context.clone().with_cancellation(stop.clone()),
            None => context.clone(),
        }
    }
    pub(super) fn remaining_ms(&self, original: Option<u64>) -> Option<u64> {
        self.deadline
            .map(|d| {
                d.saturating_duration_since(Instant::now())
                    .as_millis()
                    .max(1) as u64
            })
            .or(original)
    }

    pub(super) fn run<T>(&mut self, launch: impl FnOnce() -> T) -> T {
        let (Some(owner), Some(stop)) = (self.owner.clone(), self.stop.clone()) else {
            return launch();
        };
        let mut identity = None;
        let (value, observed) = std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let saved = &mut identity;
            let worker = scope.spawn(move || {
                let result = owner.observe(rx, saved);
                if result.is_err() {
                    stop.cancel();
                }
                result
            });
            let value = self.run_watched(launch);
            drop(tx);
            (value, worker.join().unwrap_or(Err(())))
        });
        self.observed = identity;
        if observed.is_err() && !self.handler_failed() {
            self.technical = Some("Could not confirm TestClient ownership".into());
        }
        value
    }
    fn run_watched<T>(&mut self, launch: impl FnOnce() -> T) -> T {
        let Some(watch) = self.watch.as_mut() else {
            return launch();
        };
        let (value, result) = watch.run(launch);
        match result {
            Ok(first) => {
                use crate::domain::test::FirstRunStatus::*;
                if !matches!(first.status, Initialized | AlreadyInitialized)
                    || (watch.batch && !first.ui_ready)
                {
                    self.error = Some(format!(
                        "VA first-run: {:?}, UI ready: {}",
                        first.status, first.ui_ready
                    ));
                }
                self.first_run = Some(first);
            }
            Err(e) => self.technical = Some(e.to_string()),
        }
        value
    }

    pub(super) fn handler_failed(&self) -> bool {
        self.first_run
            .as_ref()
            .is_some_and(|r| r.status == crate::domain::test::FirstRunStatus::InitializationFailed)
    }
    pub(super) fn reconcile_first_run(&mut self) {
        let failed = self.handler_failed();
        if let Some(file) = self.files.iter_mut().find(|f| f.file == "first-run") {
            if failed {
                file.status = "failed".into();
            } else if file.status == "blocked" {
                self.first_run = None;
                self.error
                    .get_or_insert_with(|| "VA sequence stopped before first-run".into());
            }
        }
    }

    // Vanessa may exit before writing JUnit on cancellation. Only mark a
    // staged file whose start was recorded by this run.
    pub(super) fn interrupted(&mut self, log: &Path) {
        if !self.handler_failed()
            && self
                .watch
                .as_ref()
                .is_some_and(|watch| !crate::use_cases::interruption::stop_requested(&watch.stop))
        {
            self.error = None;
        }
        if self.files.is_empty() {
            return;
        }
        if let (Ok(text), Some(stage)) = (fs::read_to_string(log), &self.stage) {
            record_interruption(&mut self.files, stage.path(), &text);
        }
        self.reconcile_first_run();
    }

    pub(super) fn remove_stage(&mut self) -> std::io::Result<()> {
        self.stage.take().map_or(Ok(()), tempfile::TempDir::close)
    }
    pub(super) fn cleanup(&self, context: &ExecutionContext) -> bool {
        self.owner.as_ref().is_none_or(|owner| {
            // A busy host can time out the Windows process inventory.
            // Re-discover and revalidate ownership before any retry.
            (0..2).any(|_| owner.cleanup(context, self.observed))
        })
    }
    pub(super) fn check_port(&mut self, log: &Path) {
        let Some(port) = self.port else { return };
        let text = fs::read_to_string(log).unwrap_or_default();
        let ports: Vec<_> = text
            .lines()
            .filter_map(|l| l.trim().strip_prefix("ПодключениеTestClient:порт <"))
            .collect();
        self.logged_connection = !ports.is_empty();
        if (self.logged_connection && self.observed.is_none())
            || ports
                .iter()
                .any(|p| p.trim_end_matches('>') != port.to_string())
        {
            self.error
                .get_or_insert_with(|| "unexpected TestClient port".into());
        }
    }
    pub(super) fn collect(&mut self, report: &TestReport) {
        if self.port.is_none() {
            return;
        }
        if report.summary.total == 0 && report.suites.iter().all(|s| s.problems.is_empty()) {
            if self.handler_failed() {
                self.reconcile_first_run();
            }
            return;
        }
        if (!self.logged_connection || self.observed.is_none())
            && report
                .suites
                .iter()
                .flat_map(|s| &s.cases)
                .any(|c| c.status == TestStatus::Passed)
        {
            self.error
                .get_or_insert_with(|| "unconfirmed TestClient connection".into());
        }
        let mut next = 0;
        let mut stopped = false;
        for suite in &report.suites {
            let Some(i) = self.titles.iter().position(|n| n == &suite.name) else {
                self.error
                    .get_or_insert_with(|| "unrecognized Vanessa suite".into());
                continue;
            };
            if i != next {
                self.error
                    .get_or_insert_with(|| "unexpected feature order".into());
            }
            next = i + 1;
            // On fail-fast Vanessa emits empty suites for the remaining files.
            if stopped && suite.cases.is_empty() && suite.problems.is_empty() {
                continue;
            }
            let status = if !suite.problems.is_empty()
                || suite
                    .cases
                    .iter()
                    .any(|c| matches!(c.status, TestStatus::Failed | TestStatus::Error))
            {
                "failed"
            } else if suite.cases.iter().any(|c| c.status == TestStatus::Passed) {
                "passed"
            } else if suite.cases.is_empty() {
                "unknown"
            } else {
                "skipped"
            };
            stopped |= status == "failed";
            self.files[i].status = status.into();
        }
        self.reconcile_first_run();
        if self
            .files
            .iter()
            .any(|f| f.status != "passed" && (f.status != "skipped" || f.file == "first-run"))
            && self.error.is_none()
        {
            self.error = Some("incomplete VA sequence".into())
        }
    }
}

#[test]
fn ordered_skips_need_junit_and_cannot_replace_first_run() {
    let mut report = super::tests::sample_report();
    for case in &mut report.suites[0].cases {
        case.status = TestStatus::Skipped;
    }
    let session = || Session {
        port: Some(49522),
        titles: vec!["suite".into()],
        files: vec![VaFileResult {
            file: "smoke.feature".into(),
            status: "blocked".into(),
        }],
        ..Default::default()
    };
    let mut ordinary = session();
    ordinary.collect(&report);
    assert!(ordinary.error.is_none());
    assert_eq!(ordinary.files[0].status, "skipped");
    let mut prepare = session();
    prepare.files[0].file = "first-run".into();
    prepare.collect(&report);
    assert!(prepare.error.is_some());
    let mut missing = session();
    report.suites.clear();
    missing.collect(&report);
    assert!(missing.error.is_some());
    assert_eq!(missing.files[0].status, "blocked");
}

#[test]
fn passing_suite_requires_observed_client() {
    let mut report = super::tests::sample_report();
    report.suites[0].cases.truncate(1);
    for connected in [false, true] {
        let mut s = Session {
            port: Some(49522),
            logged_connection: true,
            observed: connected.then_some((1, 1)),
            titles: vec!["suite".into()],
            files: vec![VaFileResult {
                file: "open.feature".into(),
                status: "blocked".into(),
            }],
            ..Default::default()
        };
        s.collect(&report);
        assert_eq!(s.error.is_none(), connected);
    }
}

#[test]
fn handler_failure_survives_missing_execution_log() {
    let mut state = Session {
        files: vec![VaFileResult {
            file: "first-run".into(),
            status: "blocked".into(),
        }],
        first_run: Some(FirstRunResult {
            status: crate::domain::test::FirstRunStatus::InitializationFailed,
            initialization_window_closed: false,
            ui_ready: false,
            handler: Some("Module.Method".into()),
            message: None,
            confirmation_source: None,
        }),
        error: Some("handler failed".into()),
        ..Default::default()
    };
    state.interrupted(Path::new(""));
    assert!(state.handler_failed());
    assert_eq!(state.error.as_deref(), Some("handler failed"));
    assert_eq!(state.files[0].status, "failed");
}

#[test]
fn fail_fast_empty_suite_is_blocked() {
    let mut report = super::tests::sample_report();
    let mut blocked = report.suites[0].clone();
    blocked.name = "dependent".into();
    blocked.cases.clear();
    report.suites.push(blocked);
    let mut state = Session {
        port: Some(49522),
        titles: vec!["suite".into(), "dependent".into()],
        files: ["setup.feature", "dependent.feature"]
            .map(|file| VaFileResult {
                file: file.into(),
                status: "blocked".into(),
            })
            .into(),
        ..Default::default()
    };
    state.collect(&report);
    assert_eq!(state.files[0].status, "failed");
    assert_eq!(state.files[1].status, "blocked");
    assert!(state.error.is_some());
}

#[test]
fn empty_selection_and_suite_error_have_distinct_file_outcomes() {
    let mut state = Session {
        port: Some(49522),
        titles: vec!["setup".into()],
        files: vec![VaFileResult {
            file: "setup.feature".into(),
            status: "blocked".into(),
        }],
        ..Default::default()
    };
    for (xml, expected) in [
        ("<testsuites/>", "blocked"),
        (
            "<testsuite name='setup'><error message='initialization failed'/></testsuite>",
            "failed",
        ),
    ] {
        let report = junit::parse_normalized(xml.as_bytes()).payload.unwrap();
        state.collect(&report);
        assert_eq!(state.files[0].status, expected);
        assert_eq!(state.error.is_some(), expected == "failed");
    }
}
