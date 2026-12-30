use super::*;
use crate::domain::test::FirstRunStatus::*;
use crate::platform::{
    locator::UtilityType,
    process::{ProcessExecutionPolicy, ProcessExecutor, ProcessRequest, ProcessRunner},
    utilities::PlatformUtilities,
};
use crate::support::path::FilesystemObjectIdentity;
use crate::use_cases::context::InterruptionSafetyClass;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::mpsc;

type Snapshot = Vec<(PathBuf, FilesystemObjectIdentity)>;
struct Registration {
    rac: PathBuf,
    ras: String,
    name: String,
    cluster: String,
    id: String,
}
pub(super) struct Watch {
    pub(super) stop: tokio_util::sync::CancellationToken,
    registration: Option<Registration>,
    owner: ClientOwner,
    pub(super) batch: bool,
    root: PathBuf,
    dir: PathBuf,
    program: PathBuf,
    policy: ProcessExecutionPolicy,
    deadline: Instant,
    version: String,
    title: Option<String>,
    before: Vec<Value>,
    source: Snapshot,
}

fn valid_registry_dir(base: &Path, port: u16) -> bool {
    base.is_absolute() && base.file_name() == Some(std::ffi::OsStr::new(&format!("reg_{port}")))
}

fn unavailable() -> AppError {
    invalid("registration log unavailable or changed")
}
fn snapshot(dir: &Path) -> Result<Snapshot, AppError> {
    let mut paths = vec![dir.to_owned(), dir.join("1Cv8.lgf")];
    if let Some(db) = dir
        .parent()
        .map(|p| p.join("1Cv8.1CD"))
        .filter(|p| p.exists())
    {
        paths.push(db)
    }
    for entry in fs::read_dir(dir).map_err(|_| unavailable())? {
        let p = entry.map_err(|_| unavailable())?.path();
        if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lgp")) {
            paths.push(p)
        }
    }
    paths
        .into_iter()
        .map(|p| {
            if p != dir
                && p.extension()
                    .is_some_and(|x| !x.eq_ignore_ascii_case("1CD"))
            {
                fs::File::open(&p).map_err(|_| unavailable())?;
            }
            let id = filesystem_object_identity(&p).map_err(|_| unavailable())?;
            Ok((p, id))
        })
        .collect()
}

fn exclusive_restart(before: &[Value], events: &[Value]) -> bool {
    events.starts_with(before)
        && events[before.len()..].iter().any(|e| {
            e["Level"] == "Error"
                && e["Comment"].as_str().is_some_and(|s| {
                    s.starts_with("Невозможно выполнить обновление информационной базы:")
                        && s.contains("Невозможно установить монопольный режим")
                })
        })
}

#[test]
fn only_current_exclusive_refusal_can_indicate_a_restart() {
    let e = [
        json!({"Level":"Error","Comment":"Невозможно выполнить обновление информационной базы:\n- Невозможно установить монопольный режим"}),
    ];
    assert!(exclusive_restart(&[], &e));
    assert!(!exclusive_restart(&e, &e));
    assert!(!exclusive_restart(&e, &[]));
}

fn classify(
    before: &[Value],
    events: &[Value],
    version: &str,
    closed: bool,
    ready: bool,
    expired: bool,
) -> FirstRunResult {
    let mut result = FirstRunResult {
        status: if expired { Timeout } else { Unknown },
        initialization_window_closed: closed,
        ui_ready: ready,
        handler: None,
        message: None,
        confirmation_source: None,
    };
    if !events.starts_with(before) {
        return result;
    }
    let new = &events[before.len()..];
    let success =
        format!("Обновление информационной базы на версию \"{version}\" выполнено успешно.");
    // Deferred procedures may continue after the main update (УТ 11.5).
    let main = |e: &&Value| {
        !(e["Level"] == "Information"
            && e["Comment"]
                .as_str()
                .is_some_and(|s| s.contains("\nотложенного обработчика обновления\n")))
    };
    let matches = |e: &Value| e["Level"] == "Information" && e["Comment"] == success;
    if let Some(error) = new.iter().find(|e| {
        e["Level"] == "Error"
            && e["Comment"]
                .as_str()
                .is_some_and(|s| s.starts_with("При вызове обработчика обновления:"))
    }) {
        result.status = InitializationFailed;
        result.handler = error["Comment"]
            .as_str()
            .and_then(|s| s.lines().nth(1))
            .map(|s| s.trim_matches('"'))
            .filter(|s| {
                !s.is_empty()
                    && s.len() < 256
                    && s.chars().all(|c| c.is_alphanumeric() || "._()".contains(c))
            })
            .map(String::from);
        result.message = Some("Ошибка обработчика обновления информационной базы".into());
    } else if !expired
        && closed
        && new.iter().all(|e| !main(&e))
        && ready
        && before.iter().rev().find(main).is_some_and(matches)
    {
        result.status = AlreadyInitialized;
    } else if !expired
        && closed
        && new.iter().rev().find(main).is_some_and(matches)
        && new.iter().all(|e| e["Level"] != "Error")
        && new
            .iter()
            .filter(|e| {
                e["Comment"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("Обновление информационной базы на версию"))
            })
            .count()
            == 1
    {
        result.status = Initialized;
    } else {
        return result;
    }
    result.confirmation_source = Some("eventlog".into());
    result
}

impl Watch {
    pub(super) fn new(
        context: &ExecutionContext,
        config: &AppConfig,
        root: &Path,
        settings: &crate::config::model::FirstRunConfig,
        deadline: Instant,
        batch: bool,
        owner: ClientOwner,
    ) -> Result<Self, AppError> {
        if !settings
            .expected_version
            .split('.')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            || settings
                .ready_window
                .as_deref()
                .is_some_and(|s| !safe_value(s) || s.contains(['$', '*', '?']))
        {
            return Err(invalid("invalid expected_version or ready_window"));
        }
        let mut tools = PlatformUtilities::from_config(config);
        let program = tools
            .locate(UtilityType::Ibcmd)
            .map_err(|_| invalid("ibcmd required"))?
            .path;
        let policy = context.process_policy(
            InterruptionSafetyClass::Interruptible,
            Some(deadline.saturating_duration_since(Instant::now())),
        );
        let c = config.v8_connection();
        let mut registration = None;
        let dir = if let Some(db) = c.file_infobase_dir(&config.base_path) {
            db.join("1Cv8Log")
        } else {
            let (host, name) = c.cluster_address().ok_or_else(unavailable)?;
            let ras = config
                .infobase
                .cluster
                .as_ref()
                .and_then(|v| v.ras.as_deref())
                .ok_or_else(unavailable)?;
            let rac = tools
                .locate(UtilityType::Rac)
                .map_err(|_| unavailable())?
                .path;
            let (cluster, id) = crate::platform::rac::probe_confirmed_registration(
                &ProcessExecutor,
                &rac,
                ras,
                &name,
                &policy,
            )
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
            let host = if host.contains(':') {
                host.to_string()
            } else {
                format!("{host}:1541")
            };
            if !host.eq_ignore_ascii_case(&format!("{}:{}", cluster.host, cluster.port)) {
                return Err(unavailable());
            }
            let base = settings.registry_dir.as_ref().ok_or_else(unavailable)?;
            if !valid_registry_dir(base, cluster.port) {
                return Err(unavailable());
            }
            registration = Some(Registration {
                rac,
                ras: ras.into(),
                name: name.to_string(),
                cluster: cluster.id,
                id: id.to_string(),
            });
            base.join(id.to_string()).join("1Cv8Log")
        };
        let source = snapshot(&dir)?;
        let mut watch = Self {
            stop: context.cancellation().child_token(),
            registration,
            owner,
            batch,
            root: root.into(),
            dir,
            program,
            policy,
            deadline,
            version: settings.expected_version.clone(),
            title: settings.ready_window.clone(),
            before: vec![],
            source,
        };
        watch.before = watch.read()?;
        Ok(watch)
    }
    fn read(&self) -> Result<Vec<Value>, AppError> {
        let check = || {
            let current = snapshot(&self.dir)?;
            if !self.source.iter().all(|p| current.contains(p)) {
                return Err(unavailable());
            }
            Ok(())
        };
        check()?;
        let tmp = tempfile::tempdir_in(&self.root).map_err(io_error)?;
        let out = tmp.path().join("events.json");
        let request = ProcessRequest {
            program: self.program.clone(),
            args: vec![
                "eventlog".into(),
                "export".into(),
                "-f".into(),
                "json".into(),
                "--skip-root".into(),
                format!("--out={}", out.display()),
                self.dir.display().to_string(),
            ],
            workdir: None,
            stdout_log_path: None,
            stderr_log_path: None,
            startup_probe: None,
            windows_verbatim_args: vec![],
        };
        let mut policy = self.policy.clone();
        policy.timeout = Some(self.deadline.saturating_duration_since(Instant::now()));
        if let Some(r) = &self.registration {
            let (cluster, id) = crate::platform::rac::probe_confirmed_registration(
                &ProcessExecutor,
                &r.rac,
                &r.ras,
                &r.name,
                &policy,
            )
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
            if cluster.id != r.cluster || id.to_string() != r.id {
                return Err(unavailable());
            }
            policy.timeout = Some(self.deadline.saturating_duration_since(Instant::now()));
        }
        let result = ProcessExecutor
            .run_with_policy(&request, &policy)
            .map_err(|_| unavailable())?;
        if result.interruption.is_some() || result.outcome().is_err() {
            return Err(unavailable());
        }
        let mut events = vec![];
        for line in BufReader::new(fs::File::open(out).map_err(io_error)?).lines() {
            let line = line.map_err(io_error)?;
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() {
                continue;
            }
            let e: Value = serde_json::from_str(line).map_err(|_| unavailable())?;
            if e["Event"] == "Обновление информационной базы" {
                events.push(e)
            }
        }
        check()?;
        Ok(events)
    }
    pub(super) fn feature(&self) -> Result<String, AppError> {
        let ready = self.root.join("ready.txt");
        let permit = self.root.join("permit.txt");
        if !safe_value(&self.root.to_string_lossy()) || self.root.to_string_lossy().contains('$') {
            return Err(invalid("unsupported run path"));
        }
        let write = |indent: &str, value: &str| {
            format!(
                "{indent}И я создаю файл \"{}\"\n{indent}\t|'{value}'|",
                ready.display()
            )
        };
        let signal = match &self.title {
            Some(t) => format!(
                "\tЕсли текущее окно имеет заголовок \"{t}\" Тогда\n{}\n\tИначе\n{}",
                write("\t\t", "ready"),
                write("\t\t", "closed")
            ),
            None => write("\t", "closed"),
        };
        let permission = if self.batch {
            format!("\tИ я жду существования файла \"{0}\" в течение 180 секунд\n\tИ файл \"{0}\" содержит строки\n\t\t|'allow'|",permit.display())
        } else {
            String::new()
        };
        Ok(include_str!("first-run.feature")
            .replace("    ", "\t")
            .replace(
                "@SECONDS@",
                &self
                    .deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs()
                    .max(1)
                    .to_string(),
            )
            .replace("@SIGNAL@", &signal)
            .replace("@PERMISSION@", &permission))
    }
    fn observe(&self, done: mpsc::Receiver<()>) -> Result<FirstRunResult, AppError> {
        let last_probe = self
            .deadline
            .checked_sub(Duration::from_secs(5))
            .unwrap_or(self.deadline);
        let mut probe_at = (Instant::now() + Duration::from_secs(30)).min(last_probe);
        let signal = loop {
            let now = Instant::now();
            if now >= probe_at
                && self.deadline.saturating_duration_since(now) > Duration::from_secs(2)
            {
                let events = self.read()?;
                let result = classify(&self.before, &events, &self.version, false, false, false);
                if matches!(result.status, InitializationFailed) {
                    return Ok(result);
                }
                // БП may restart in ordinary mode, without /TESTCLIENT. The new
                // process is not a TestClient. Do not target it for cleanup.
                if exclusive_restart(&self.before, &events)
                    && matches!(self.owner.find(), Ok(None))
                    && fs::read_to_string(self.root.join("runner.log")).is_ok_and(|log| {
                        log.lines().any(|s| {
                            s.trim() == format!("ПодключениеTestClient:порт <{}>", self.owner.port)
                        })
                    })
                {
                    let mut lost = result;
                    lost.message=Some("После отказа в монопольном режиме потеряно подключение TestClient. Обновление может продолжаться.".into());
                    self.stop.cancel();
                    return Ok(lost);
                }
                probe_at = if now < last_probe {
                    (now + Duration::from_secs(30)).min(last_probe)
                } else {
                    self.deadline
                };
            }
            let s = fs::read_to_string(self.root.join("ready.txt")).unwrap_or_default();
            let s = s.trim_start_matches('\u{feff}').trim();
            if matches!(s, "ready" | "closed") {
                break Some(s == "ready");
            }
            if Instant::now() >= self.deadline
                || crate::use_cases::interruption::stop_requested(&self.policy.cancellation)
            {
                break None;
            }
            if done.recv_timeout(Duration::from_millis(100)) != Err(mpsc::RecvTimeoutError::Timeout)
            {
                let s = fs::read_to_string(self.root.join("ready.txt")).unwrap_or_default();
                break match s.trim_start_matches('\u{feff}').trim() {
                    "ready" => Some(true),
                    "closed" => Some(false),
                    _ => None,
                };
            }
        };
        if signal.is_none() && Instant::now() >= self.deadline {
            return Ok(classify(&[], &[], &self.version, false, false, true));
        }
        let events = self.read()?;
        let result = classify(
            &self.before,
            &events,
            &self.version,
            signal.is_some(),
            self.title.is_some() && signal == Some(true),
            Instant::now() >= self.deadline,
        );
        if self.batch && signal.is_some() {
            let log = fs::read_to_string(self.root.join("runner.log")).map_err(io_error)?;
            let ports: Vec<_> = log
                .lines()
                .filter_map(|s| s.trim().strip_prefix("ПодключениеTestClient:порт <"))
                .collect();
            let expected = format!("{}>", self.owner.port);
            let allow = self.owner.connected()
                && !ports.is_empty()
                && ports.iter().all(|p| *p == expected)
                && result.ui_ready
                && matches!(result.status, Initialized | AlreadyInitialized)
                && Instant::now() < self.deadline
                && !crate::use_cases::interruption::stop_requested(&self.policy.cancellation);
            let tmp = self.root.join("decision.tmp");
            fs::write(&tmp, if allow { "allow" } else { "deny" }).map_err(io_error)?;
            fs::rename(tmp, self.root.join("permit.txt")).map_err(io_error)?;
        }
        Ok(result)
    }
    pub(super) fn run<T>(
        &self,
        launch: impl FnOnce() -> T,
    ) -> (T, Result<FirstRunResult, AppError>) {
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let worker = scope.spawn(move || {
                let observed=match self.observe(rx){
                    Err(_) if Instant::now()>=self.deadline && !crate::use_cases::interruption::stop_requested(&self.policy.cancellation)=>{
                        // The last ibcmd export shares the manager deadline.
                        Ok(classify(&[],&[],&self.version,false,false,true))
                    }
                    other=>other,
                };
                let handler_failed = matches!(&observed,
                    Ok(r) if matches!(r.status, InitializationFailed) && !r.initialization_window_closed
                );
                if self.batch && (observed.is_err() || handler_failed) {
                    let _=fs::write(self.root.join("permit.txt"),"deny");
                }
                // Losing observation denies dependent work. Let the running update
                // finish under the original deadline or the operator's cancellation.
                if handler_failed {
                    self.stop.cancel();
                }
                observed
            });
            let value = launch();
            drop(tx);
            (value, worker.join().unwrap_or_else(|_| Err(unavailable())))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn success() -> Value {
        json!({"Level":"Information","Comment":"Обновление информационной базы на версию \"1.2\" выполнено успешно."})
    }
    #[test]
    fn first_run_requires_both_observations() {
        let events = [success()];
        assert_eq!(
            classify(&[], &events, "1.2", true, false, false).status,
            Initialized
        );
        assert_eq!(
            classify(&[], &events, "1.2", false, false, false).status,
            Unknown
        );
        assert_eq!(
            classify(&[], &events, "1.3", true, true, false).status,
            Unknown
        );
        assert_eq!(
            classify(&events, &events, "1.2", true, false, false).status,
            Unknown
        );
        assert_eq!(
            classify(&events, &events, "1.2", true, true, false).status,
            AlreadyInitialized
        );
        assert_eq!(
            classify(&events, &[], "1.2", true, true, false).status,
            Unknown
        );
        assert_eq!(
            classify(&[], &[], "1.2", false, false, true).status,
            Timeout
        );
    }
    #[test]
    fn unrecognized_update_comment_never_confirms_readiness() {
        let mut changed = success();
        changed["Comment"] = json!("Обновление информационной базы на версию \"1.2\" начато.");
        let events = [changed];
        for before in [&events[..0], &events[..]] {
            let result = classify(before, &events, "1.2", true, true, false);
            assert_eq!(result.status, Unknown);
            assert!(result.confirmation_source.is_none());
        }
    }
    #[test]
    fn same_second_and_deferred_jobs() {
        let previous = [success()];
        let mut events = vec![success(), success()];
        assert_eq!(
            classify(&previous, &events, "1.2", true, true, false).status,
            Initialized
        );
        assert_eq!(
            classify(&[], &events, "1.2", true, true, false).status,
            Unknown
        );
        events.push(json!({"Level":"Information","Comment":"Процедура\nотложенного обработчика обновления\n\"Модуль.Метод\"."}));
        assert_eq!(
            classify(&previous, &events, "1.2", true, false, false).status,
            Initialized
        );
        assert_eq!(
            classify(&events, &events, "1.2", true, true, false).status,
            AlreadyInitialized
        );
    }
    #[test]
    fn other_error_cannot_identify_a_handler_or_confirm_success() {
        let error = json!({"Level":"Error","Comment":"Классификатор недоступен"});
        let result = classify(&[], &[error, success()], "1.2", true, true, false);
        assert_eq!(result.status, Unknown);
        assert!(result.handler.is_none());
    }
    #[test]
    fn handler_failure_beats_timeout_without_exposing_stack() {
        let failure = json!({"Level":"Error","Comment":"При вызове обработчика обновления:\n\"Модуль.Метод()\"\nсекрет"});
        let result = classify(&[], &[failure.clone(), failure], "1.2", false, false, true);
        assert_eq!(result.status, InitializationFailed);
        assert_eq!(result.handler.as_deref(), Some("Модуль.Метод()"));
        assert!(!serde_json::to_string(&result).unwrap().contains("секрет"));
    }
    #[test]
    fn missing_log_is_never_created() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("1Cv8Log");
        assert!(snapshot(&dir).is_err());
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        assert!(snapshot(&dir).is_err());
        assert!(!dir.join("1Cv8.lgf").exists());
    }
}
