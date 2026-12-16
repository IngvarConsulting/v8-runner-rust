//! Автономный сервер, которого поднимает раннер: `standalone start|status|stop|restart`.
//! Адрес такой цели остальные команды берут из той же записи, её читает загрузчик настроек.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{
    await_rdbg, await_service_end, being_started, block_conflict, cluster_over, environment,
    first_taken, forget_record, io_failure, owned_by_a_cluster, port_offsets,
    recorded_process_ended, spawn_debugger, stop_with_confirmation, validation, write_record,
    Database, DbmsAccess, DebugChoice, DebuggerLaunch, DebuggerSpawn, MoveCause, RdbgWait,
    ServiceHost, SpawnedDebugger, Stand, DEBUG_READY_TIMEOUT,
};
use crate::config::model::AppConfig;
use crate::config::model::{InfobaseConfig, InfobaseDbmsConfig};
use crate::domain::dbms::{ServiceAction, ServiceState};
use crate::domain::standalone::StandaloneResult;
use crate::platform::agent::write_service_host_key;
use crate::platform::dbgs::{self, DebugPort};
use crate::platform::ibcmd::{IbcmdConnection, IbcmdDsl, IbcmdInfobaseCreateStatus};
use crate::platform::ibsrv::{self, DbmsTarget, ServerPorts, ServerStorage};
use crate::platform::postgres;
use crate::platform::process::ProcessRunner;
use crate::platform::service::{ProcessRow, ServiceSpawnError};
use crate::platform::service_record::StandalonePins;
use crate::platform::service_record::{
    adopt_recorded_pid, observe_service, read_json, write_json, Observed, RecordState,
    ServicePaths, ServiceRecord, StandService,
};
use crate::support::error::{AppError, EnvironmentLayer};
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::context::InterruptionSafetyClass;
use crate::use_cases::interruption::interruption_before_safe_point;
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind, UseCaseFailure, UseCaseResult};

/// Образ сервера в перечне процессов.
pub(super) const IBSRV_IMAGE: &str = if cfg!(unix) { "ibsrv" } else { "ibsrv.exe" };
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const HTTP_START_TIMEOUT: Duration = Duration::from_secs(10);
const SOFT_STOP_TIMEOUT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(200);

/// Команда автономного сервера. Ключ сервера отладки есть у запуска и перезапуска.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandaloneCommand {
    Start { debug: DebugChoice },
    Status,
    Stop,
    Restart { debug: DebugChoice },
}

/// Где лежит база сервера.
enum Storage {
    File(PathBuf),
    Dbms(Database),
}

/// То, что сценарий узнаёт о цели из настроек.
struct Declared {
    infobase: String,
    name: String,
    storage: Storage,
}

fn declared(config: &AppConfig) -> Result<Declared, UseCaseError> {
    let infobase = config.infobase_name.clone().ok_or_else(|| {
        validation("standalone takes a declared infobase: a connection string has neither a record nor a managed section")
    })?;
    let managed = config
        .infobase
        .standalone
        .as_ref()
        .and_then(|standalone| standalone.managed.as_ref())
        .ok_or_else(|| {
            validation("infobase.standalone.managed is not declared for this infobase: the standalone commands start only a server the runner owns")
        })?;
    let name = managed.reference(&infobase);
    let storage = match (&managed.db_path, &config.infobase.dbms) {
        (Some(db_path), None) => Storage::File(db_path.clone()),
        (None, Some(dbms)) => Storage::Dbms(Database::declared(dbms)?),
        _ => {
            return Err(validation(
                "infobase.standalone.managed names one storage: either db-path or the section infobase.dbms",
            ))
        }
    };
    Ok(Declared {
        infobase,
        name,
        storage,
    })
}

/// Закреплённый блок, который запуск сменил.
struct Moved {
    previous: ServerPorts,
    cause: MoveCause,
}

impl Moved {
    fn warning(&self, infobase: &str, ports: ServerPorts) -> String {
        let reason = self.cause.reason(&format!("the server of '{infobase}'"));
        format!(
            "{reason}: the server moved from port {} to port {}, the gate key and its fingerprint stay; take the address from this answer, v8project*.yaml is not changed",
            self.previous.direct, ports.direct
        )
    }
}

struct Server<'a> {
    config: &'a AppConfig,
    context: &'a ExecutionContext,
    runner: &'a dyn ProcessRunner,
    host: &'a dyn ServiceHost,
    locate: &'a dyn Fn() -> Result<PathBuf, UseCaseError>,
    declared: Declared,
    paths: ServicePaths,
    /// Свой `dbgs` сервера, поднятого с `--debug`.
    debugger: ServicePaths,
    started_at: Instant,
    /// Запрошенный сервер отладки: `--debug`, `--no-debug` или как закреплено.
    debug: DebugChoice,
    /// Поднимать ли сервер с отладкой: как попросили, иначе как закреплено. Решается один раз
    /// на команду, при сборке сценария.
    debug_on: bool,
}

impl Server<'_> {
    fn observe(&self) -> Observed {
        let host = self.host;
        let machine = host.machine();
        observe_service(
            &self.paths,
            machine.as_deref(),
            &|pid| host.facts(pid),
            &|record| adopt_recorded_pid(record, &|pid| host.facts(pid), machine.as_deref()),
        )
    }

    fn process_ended(&self, record: &ServiceRecord, pid: u32) -> bool {
        if self.host.standalone_requires_exit_evidence() {
            return recorded_process_ended(self.host, record, pid);
        }
        self.host
            .facts(pid)
            .is_none_or(|facts| Some(facts.started) != record.started)
    }

    fn identifies_process(&self, record: &ServiceRecord, pid: u32) -> bool {
        let facts = self.host.facts(pid);
        if self.host.standalone_requires_exit_evidence() {
            record.is_own(facts.as_ref(), record.machine.as_deref())
        } else {
            facts.is_some_and(|facts| Some(facts.started) == record.started)
        }
    }

    fn can_signal(&self, record: &ServiceRecord, pid: u32) -> bool {
        !self.host.standalone_requires_exit_evidence() || self.identifies_process(record, pid)
    }

    fn direct_gate_ready(&self, record: &ServiceRecord, pid: u32) -> bool {
        self.identifies_process(record, pid)
            && self.host.standalone_ready(pid, record.port)
            && self.identifies_process(record, pid)
    }

    fn record_is_absent(paths: &ServicePaths) -> bool {
        std::fs::symlink_metadata(paths.record())
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    }

    fn verify_no_record(&self, paths: &ServicePaths, name: &str) -> Result<(), UseCaseError> {
        if self.host.standalone_requires_exit_evidence() && !Self::record_is_absent(paths) {
            return Err(environment(format!(
                "cannot read the {name} record; it was retained"
            )));
        }
        Ok(())
    }

    fn verify_stale_record(&self, paths: &ServicePaths, name: &str) -> Result<(), UseCaseError> {
        if !self.host.standalone_requires_exit_evidence() {
            return Ok(());
        }
        let Some(record) = paths
            .read_own_record()
            .map_err(|_| environment(format!("cannot read the {name} record; it was retained")))?
        else {
            return Ok(());
        };
        if let Some(pid) = record.pid {
            match self.host.machine() {
                Some(machine) if record.machine.as_deref() != Some(&machine) => return Ok(()),
                Some(_) if self.process_ended(&record, pid) => return Ok(()),
                None if self.host.debug_process_gone(pid) => return Ok(()),
                _ => return Err(environment(format!(
                    "cannot confirm the identity or exit of {name} pid {pid}; its record was retained"
                ))),
            }
        }
        Ok(())
    }

    /// Файловая база сервера, если он над файловой базой.
    fn db_path(&self) -> Option<&std::path::Path> {
        match &self.declared.storage {
            Storage::File(path) => Some(path),
            _ => None,
        }
    }

    fn verify_target(&self, record: &ServiceRecord) -> Result<(), UseCaseError> {
        let pid = record
            .pid
            .ok_or_else(|| environment("the recorded server has no pid"))?;
        self.host
            .verify_standalone_target(pid, self.db_path(), &self.declared.name)
    }

    /// Отказ: базу обслуживает чужой `ibsrv`.
    fn served_by(&self, pid: u32) -> UseCaseError {
        UseCaseError::new(
            UseCaseErrorKind::WorkspaceBusy,
            format!(
                "the infobase of '{}' is served by ibsrv pid {pid}, which this runner did not start; it is left running",
                self.declared.infobase
            ),
        )
    }

    fn checked_foreign_server(&self) -> Result<Option<u32>, UseCaseError> {
        let Some(keys) = self.foreign_server_keys() else {
            return Ok(None);
        };
        self.host
            .find_standalone_server(self.db_path(), &keys, &self.context.cancellation())
    }

    /// Чужой `ibsrv` над этой же базой в данном перечне процессов.
    fn foreign_server_in(&self, rows: &[ProcessRow]) -> Option<u32> {
        crate::platform::service::first_with_keys(rows, &self.foreign_server_keys()?)
    }

    fn foreign_server_keys(&self) -> Option<Vec<String>> {
        Some(match &self.declared.storage {
            Storage::File(path) => ibsrv::file_base_keys(path),
            Storage::Dbms(database) => {
                let (server, name) = database.address(self.stand().as_ref())?;
                ibsrv::database_keys(&server, &name)
            }
        })
    }

    /// СУБД, которую поднимает раннер, как шаг этого сервера.
    fn stand(&self) -> Option<Stand<'_>> {
        matches!(
            self.declared.storage,
            Storage::Dbms(Database::Managed { .. })
        )
        .then(|| Stand::new(self.config, self.context, self.runner, self.host).ok())
        .flatten()
        .map(Stand::server_step)
    }

    fn pinned(&self) -> Option<StandalonePins> {
        read_json(&self.paths.pins())
    }

    fn pins(&self) -> Option<ServerPorts> {
        self.pinned().map(|pinned| pinned.ports)
    }

    /// Поднимать ли сервер с отладкой.
    fn wanted_debug(&self) -> bool {
        self.debug_on
    }

    /// Pid своего работающего `dbgs`: он гаснет вместе с `ibsrv`, и ответ называет его.
    fn running_debugger(&self) -> Option<u32> {
        match self.observe_debugger() {
            Observed::Own(record) => record.pid,
            _ => None,
        }
    }

    /// Свой `dbgs` сервера по его записи.
    fn observe_debugger(&self) -> Observed {
        let host = self.host;
        let machine = host.machine();
        observe_service(
            &self.debugger,
            machine.as_deref(),
            &|pid| host.facts(pid),
            &|record| adopt_recorded_pid(record, &|pid| host.facts(pid), machine.as_deref()),
        )
    }

    /// Адрес своего работающего `dbgs`.
    fn debug_url(&self) -> Option<String> {
        match self.observe_debugger() {
            Observed::Own(record) => Some(dbgs::url(record.port)),
            _ => None,
        }
    }

    fn result(&self, state: ServiceState, action: ServiceAction) -> StandaloneResult {
        StandaloneResult {
            ok: true,
            infobase: self.declared.infobase.clone(),
            state,
            action,
            pid: None,
            connection: None,
            gate: None,
            http: None,
            data_dir: None,
            log_path: None,
            ready: false,
            http_ready: false,
            stale_record: false,
            occupant_pid: None,
            stopped_pid: None,
            stopped_dbms_pid: None,
            previous_port: None,
            debug_url: None,
            stopped_debug_pid: None,
            duration_ms: crate::support::time::elapsed_ms(self.started_at),
            warnings: Vec::new(),
        }
    }

    fn web_ready(&self, record: &ServiceRecord, pid: u32, port: u16) -> bool {
        self.identifies_process(record, pid)
            && self.host.standalone_http_ready(pid, port)
            && self.identifies_process(record, pid)
    }

    fn running(&self, record: &ServiceRecord, action: ServiceAction) -> StandaloneResult {
        let mut result = self.result(ServiceState::StartedByThisCopy, action);
        let ports = ServerPorts::from_record(record.port);
        if let Some(pid) = record.pid {
            result.ready = self.direct_gate_ready(record, pid);
            result.http_ready = ports.is_some_and(|ports| self.web_ready(record, pid, ports.http));
        }
        self.describe(result, record.pid, ports)
    }

    fn describe(
        &self,
        mut result: StandaloneResult,
        pid: Option<u32>,
        ports: Option<ServerPorts>,
    ) -> StandaloneResult {
        result.pid = pid;
        if let Some(ports) = ports {
            result.connection = Some(ports.connection(&self.declared.name));
            result.gate = Some(ports.gate());
            result.http = Some(ports.http_url());
        }
        result.data_dir = Some(self.paths.data());
        result.log_path = Some(self.paths.log());
        if pid.is_some() {
            result.debug_url = self.debug_url();
        }
        result
    }

    fn occupant(&self, ports: ServerPorts) -> Option<u32> {
        first_taken(self.host, ports.used(self.wanted_debug())).map(|taken| taken.pid)
    }

    /// Закрепить блок, на котором сервер поднялся, вместе с признаком отладки и именем базы.
    fn pin(&self, ports: ServerPorts) -> Result<(), UseCaseError> {
        let pinned = StandalonePins {
            ports,
            debug: self.wanted_debug(),
            name: Some(self.declared.name.clone()),
        };
        write_json(&self.paths.pins(), &pinned)
            .map_err(|error| io_failure("cannot write", &self.paths.pins(), &error))
    }

    /// Свободный блок портов на первый запуск или на смену занятого: не задевает прежний блок и
    /// порт PostgreSQL раннера. Занятый при этом запуске блок заменяется следующим.
    fn choose_ports(
        &self,
        stand: Option<&Stand<'_>>,
        except: Option<ServerPorts>,
    ) -> Result<ServerPorts, UseCaseError> {
        let dbms = stand.and_then(Stand::pinned_port);
        port_offsets(self.paths.root())
            .map(ServerPorts::from_first)
            .find(|ports| {
                except.is_none_or(|old| !old.overlaps(*ports))
                    && ports
                        .used(self.wanted_debug())
                        .all(|port| Some(port) != dbms)
                    && self.occupant(*ports).is_none()
            })
            .ok_or_else(|| environment("no free ports for ibsrv"))
    }

    /// Закреплённый блок занят чужим процессом или в него попал закреплённый порт PostgreSQL
    /// раннера: выход — новый блок (`INV.PLATFORM.STANDALONE-PORTS-AND-KEY-ARE-PINNED`). Отказ, если
    /// блок держит чужой `ibsrv` над этой же базой или перечня процессов нет и не сказать, кто
    /// держит порт. Решается до запуска PostgreSQL шагом: поднятый, он сам занял бы порт блока.
    fn taken_block(&self, dbms: Option<u16>) -> Result<Option<Moved>, UseCaseError> {
        let Some(previous) = self.pins() else {
            return Ok(None);
        };
        let taken = match block_conflict(self.host, previous.used(self.wanted_debug()), dbms) {
            None => return Ok(None),
            Some(MoveCause::Taken(taken)) => taken,
            Some(cause @ MoveCause::Postgres(_)) => return Ok(Some(Moved { previous, cause })),
        };
        let busy = |message: String| UseCaseError::new(UseCaseErrorKind::WorkspaceBusy, message);
        let Some(rows) = self.host.processes(&[IBSRV_IMAGE]) else {
            return Err(busy(format!(
                "port {} of the server of '{}' is taken, and the process list did not answer to tell by whom; repeat the command",
                taken.port, self.declared.infobase
            )));
        };
        if let Some(server) = self.foreign_server_in(&rows) {
            return Err(self.served_by(server));
        }
        Ok(Some(Moved {
            previous,
            cause: MoveCause::Taken(taken),
        }))
    }

    fn write_record(&self, record: &ServiceRecord) -> Result<(), UseCaseError> {
        write_record(&self.paths, record)
    }

    fn forget_record(&self) {
        forget_record(&self.paths);
    }

    fn start(&self, dry_run: bool) -> Result<StandaloneResult, UseCaseError> {
        if dry_run {
            return Ok(self.plan());
        }
        self.admit_start()?;
        self.start_admitted()
    }

    fn admit_start(&self) -> Result<(), UseCaseError> {
        if !self.host.supports_standalone(self.db_path().is_some())
            || !self.host.can_start_as_current_user()
        {
            return Err(environment(
                "the runner starts ibsrv on Windows, or as an ordinary user on Linux and on macOS (file infobases only)",
            ));
        }
        Ok(())
    }

    fn start_admitted(&self) -> Result<StandaloneResult, UseCaseError> {
        let Some(machine) = self.host.machine() else {
            return Err(environment(
                "this system gives no machine id: the runner could not tell its server from a foreign one",
            ));
        };
        let stale = match self.observe() {
            Observed::Own(record) => {
                self.verify_target(&record)?;
                self.refuse_another_debug()?;
                // Запись упавшего раннера становится рабочей: её читают остальные команды.
                self.write_record(&record)?;
                return Ok(self.running(&record, ServiceAction::AlreadyRunning));
            }
            Observed::Starting(_) => {
                return Err(being_started("the server", &self.declared.infobase))
            }
            Observed::Stale => {
                self.verify_stale_record(&self.paths, "ibsrv")?;
                if self.host.standalone_requires_exit_evidence() {
                    self.forget_record();
                }
                true
            }
            Observed::Nothing => {
                self.verify_no_record(&self.paths, "ibsrv")?;
                false
            }
        };
        // `dbgs` упавшего сервера гаснет с ним сам, но не сразу: его порт не должен выглядеть
        // занятым чужим процессом.
        self.stop_debugger()?;
        let foreign = self.checked_foreign_server();
        if let Some(error) =
            interruption_before_safe_point(self.context, "checking for another ibsrv")
        {
            return Err(error.into());
        }
        if let Some(pid) = foreign? {
            return Err(self.served_by(pid));
        }
        if let Storage::Dbms(database) = &self.declared.storage {
            if let Some(owner) = cluster_over(self.config, self.host, database) {
                return Err(owned_by_a_cluster(&owner));
            }
        }
        if let Some(db_path) = self.db_path() {
            if !db_path.join("1Cv8.1CD").is_file() {
                return Err(validation(format!(
                    "there is no infobase in '{}': create it with `infobase create` before the server starts",
                    db_path.display()
                )));
            }
        }
        if self.debug_on {
            // Нет `dbgs` рядом с `ibsrv` — отказ до PostgreSQL шага и до `ibsrv`.
            self.debugger_program(&(self.locate)()?)?;
        }
        let stand = self.stand();
        let moved = self.taken_block(stand.as_ref().and_then(Stand::pinned_port))?;
        // Шаг сервера: поднятая здесь СУБД гаснет при любой неудаче дальше.
        let raised = match &stand {
            Some(stand) => stand.start(false)?.action == ServiceAction::Started,
            None => false,
        };
        match self.start_process(stale, machine, stand.as_ref(), moved) {
            Ok(result) => Ok(result),
            Err(error) => {
                // A start that left its process record did not confirm that the server exited.
                let rollback_dbms = !self.host.standalone_requires_exit_evidence()
                    || Self::record_is_absent(&self.paths);
                if raised && rollback_dbms {
                    if let Some(stand) = &stand {
                        let _ = stand.stop_if_step();
                    }
                }
                Err(error)
            }
        }
    }

    fn start_process(
        &self,
        stale: bool,
        machine: String,
        stand: Option<&Stand<'_>>,
        moved: Option<Moved>,
    ) -> Result<StandaloneResult, UseCaseError> {
        let storage = self.server_storage(stand)?;
        let ibsrv = (self.locate)()?;
        self.paths
            .prepare()
            .map_err(|error| io_failure("cannot prepare", self.paths.root(), &error))?;
        let ports = match (&moved, self.pins()) {
            (Some(moved), _) => self.choose_ports(stand, Some(moved.previous))?,
            (None, Some(pinned)) => pinned,
            (None, None) => self.choose_ports(stand, None)?,
        };
        match self.launch(machine, &storage, ibsrv, ports) {
            Ok(mut result) => {
                result.stale_record = stale;
                if let Some(moved) = moved {
                    result.previous_port = Some(moved.previous.direct);
                    result
                        .warnings
                        .push(moved.warning(&self.declared.infobase, ports));
                }
                Ok(result)
            }
            // Неудавшийся запуск блок не закрепил: смена адреса без сервера никому не видна. Если
            // сервер не снялся, он живёт на новом блоке, и закреплённое переходит к нему.
            Err(error)
                if self.pins() != Some(ports)
                    && matches!(self.observe(), Observed::Own(_) | Observed::Starting(_)) =>
            {
                match self.pin(ports) {
                    Ok(()) => {
                        Err(error.followed_by("the server did not stop and keeps the new ports"))
                    }
                    Err(pin) => Err(error.followed_by(format!(
                        "the server did not stop on port {}, and its ports were not pinned: {pin}",
                        ports.direct
                    ))),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Процесс `ibsrv` на выбранном блоке: запись, запуск, проба готовности; блок закрепляется,
    /// когда сервер на нём поднялся.
    fn launch(
        &self,
        machine: String,
        storage: &OwnedStorage,
        ibsrv: PathBuf,
        ports: ServerPorts,
    ) -> Result<StandaloneResult, UseCaseError> {
        let key = self.paths.host_key();
        if !key.is_file() {
            write_service_host_key(&key)
                .map_err(|error| UseCaseError::new(UseCaseErrorKind::Runtime, error.to_string()))?;
        }
        std::fs::create_dir_all(self.paths.data())
            .map_err(|error| io_failure("cannot prepare", &self.paths.data(), &error))?;
        let starter = {
            let pid = std::process::id();
            self.host.facts(pid).map(|facts| (pid, facts.started))
        };
        let mut record = ServiceRecord {
            state: RecordState::Starting,
            pid: None,
            started: None,
            image: None,
            machine: Some(machine),
            starter,
            port: ports.direct,
            explicit: true,
            bin: ibsrv.clone(),
            version: None,
            agent: None,
            location: self.paths.location(),
        };
        self.write_record(&record)?;
        let debug = self.wanted_debug();
        let debugger_url = debug.then(|| dbgs::url(ports.debug()));
        let request = ibsrv::start_server(
            &ibsrv,
            &self.paths.data(),
            &storage.view(),
            &self.declared.name,
            ports,
            debugger_url.as_deref(),
            &key,
            &self.paths.log(),
        );
        let pid = self
            .host
            .spawn(&request, self.context.work())
            .map_err(|error| {
                self.forget_record();
                if let ServiceSpawnError::Io(_) = error {
                    UseCaseError::new(
                        UseCaseErrorKind::Platform,
                        format!("ibsrv did not start: {error}"),
                    )
                } else {
                    environment(error.to_string())
                }
            })?;
        record.pid = Some(pid);
        let facts = self.host.facts(pid).filter(|facts| {
            !self.host.standalone_requires_exit_evidence()
                || facts.image == crate::platform::service::image_name(&ibsrv)
        });
        let Some(facts) = facts else {
            if !self.process_ended(&record, pid) {
                let error = self.not_ready(&format!(
                    "the system could not identify ibsrv pid {pid}; its record was retained"
                ));
                return Err(match self.write_record(&record) {
                    Ok(()) => error,
                    Err(write_error) => error.followed_by(write_error.to_string()),
                });
            }
            self.forget_record();
            return Err(self.not_ready("ibsrv exited as soon as it started"));
        };
        record.started = Some(facts.started);
        record.image = Some(facts.image);
        if let Err(error) = self.write_record(&record) {
            self.stop_process(&record);
            return Err(error);
        }
        let http_ready = self.await_ready(&record, ports.http)?;
        if debug {
            if let Some(error) =
                interruption_before_safe_point(self.context, "starting the debug server of ibsrv")
            {
                self.stop_process(&record);
                return Err(error.into());
            }
            if let Err(error) = self.raise_debugger(&ibsrv, pid, ports.debug()) {
                return Err(self.abandon_launch(&record, error));
            }
        }
        if let Err(error) = self.pin(ports) {
            return Err(self.abandon_launch(&record, error));
        }
        record.state = RecordState::Running;
        record.starter = None;
        if let Err(error) = self.write_record(&record) {
            return Err(self.abandon_launch(&record, error));
        }
        let mut result = self.result(ServiceState::StartedByThisCopy, ServiceAction::Started);
        result.ready = true;
        result.http_ready = http_ready;
        Ok(self.describe(result, record.pid, Some(ports)))
    }

    /// Значения для ключей `ibsrv`. У управляемой СУБД они из её записи, и БД должна уже быть.
    fn server_storage(&self, stand: Option<&Stand<'_>>) -> Result<OwnedStorage, UseCaseError> {
        match &self.declared.storage {
            Storage::File(path) => {
                #[cfg(target_os = "macos")]
                let path = std::fs::canonicalize(path)
                    .map_err(|error| io_failure("cannot identify", path, &error))?;
                #[cfg(not(target_os = "macos"))]
                let path = path.clone();
                Ok(OwnedStorage::File(path))
            }
            Storage::Dbms(database) => {
                let access = database.access(stand)?;
                if let (Database::Managed { name }, Some(stand)) = (database, stand) {
                    let (port, bin) = stand.running_record()?;
                    if !stand.database_exists(port, &bin, name)? {
                        return Err(validation(format!(
                            "there is no database '{name}' in the PostgreSQL of this infobase: create it with `infobase create` before the server starts"
                        )));
                    }
                }
                Ok(OwnedStorage::Dbms(access))
            }
        }
    }

    fn await_ready(&self, record: &ServiceRecord, http: u16) -> Result<bool, UseCaseError> {
        // The direct gate accepts connections before ibsrv has published its web client.
        let mut http_deadline = None;
        let deadline = Instant::now() + self.host.patience(READY_TIMEOUT);
        let pid = record.pid.expect("a started server has a pid");
        loop {
            if let Some(error) = interruption_before_safe_point(self.context, "waiting for ibsrv") {
                self.stop_process(record);
                return Err(error.into());
            }
            if self.direct_gate_ready(record, pid) {
                let until = http_deadline.get_or_insert_with(|| {
                    deadline.min(Instant::now() + self.host.patience(HTTP_START_TIMEOUT))
                });
                if self.web_ready(record, pid, http) {
                    return Ok(true);
                }
                if Instant::now() >= *until && self.direct_gate_ready(record, pid) {
                    return Ok(false);
                }
            }
            if self.process_ended(record, pid) {
                self.forget_record();
                return Err(
                    self.not_ready("ibsrv exited before its direct gate accepted a connection")
                );
            }
            if Instant::now() >= deadline {
                self.stop_process(record);
                return Err(
                    self.not_ready("the direct gate of ibsrv did not accept a connection in time")
                );
            }
            self.host.sleep(POLL);
        }
    }

    fn not_ready(&self, why: &str) -> UseCaseError {
        UseCaseError::new(
            UseCaseErrorKind::Platform,
            format!("{why}; log: {}", self.paths.log().display()),
        )
    }

    fn plan(&self) -> StandaloneResult {
        let mut result = self.result(ServiceState::NotRunning, ServiceAction::Planned);
        let mut pid = None;
        let mut ports = self.pins();
        match self.observe() {
            Observed::Own(record) => {
                result.state = ServiceState::StartedByThisCopy;
                pid = record.pid;
                ports = self
                    .verify_target(&record)
                    .ok()
                    .and_then(|_| ServerPorts::from_record(record.port));
            }
            Observed::Starting(record) => {
                ports = ServerPorts::from_record(record.port);
                result.state = ServiceState::Starting;
            }
            Observed::Stale => result.stale_record = true,
            Observed::Nothing => {}
        }
        self.describe(result, pid, ports)
    }

    /// Мягко, с проверкой конца процесса; затем принудительно. Запись снимает только подтверждённый
    /// конец. Успех `taskkill` без `/F` ничего не доказывает.
    fn stop_process(&self, record: &ServiceRecord) -> bool {
        let Some(pid) = record.pid else {
            return false;
        };
        if self.can_signal(record, pid) {
            self.host
                .soft_stop(self.runner, pid, record.started, self.context);
        }
        let mut gone = self.await_gone(record, pid, self.host.patience(SOFT_STOP_TIMEOUT));
        if !gone {
            if self.can_signal(record, pid) {
                self.host
                    .hard_stop(self.runner, pid, record.started, self.context);
            }
            gone = self.await_gone(record, pid, self.host.patience(SOFT_STOP_TIMEOUT));
        }
        if gone {
            self.forget_record();
        }
        gone
    }

    fn await_gone(&self, record: &ServiceRecord, pid: u32, timeout: Duration) -> bool {
        await_service_end(self.host, timeout, || self.process_ended(record, pid))
    }

    fn stop_owned_debugger(&self, record: &ServiceRecord, pid: u32, grace: Duration) -> bool {
        stop_with_confirmation(
            self.host,
            self.runner,
            self.context,
            record,
            grace,
            || self.can_signal(record, pid),
            |timeout| self.await_gone(record, pid, timeout),
        )
    }

    fn stop(&self, dry_run: bool) -> Result<StandaloneResult, UseCaseError> {
        let debugger = self.running_debugger();
        let mut result = self.stop_server(dry_run)?;
        if !dry_run {
            // `dbgs` гаснет с `ibsrv` сам; раннер дожидается его конца и снимает запись, в том
            // числе если сервер упал раньше.
            result.stopped_debug_pid = self
                .stop_debugger()
                .map_err(|error| self.after_server_stopped(error, result.stopped_pid))?
                .or(debugger);
            // Сервер гаснет первым: СУБД нужна ему до конца. Шаг сервера гаснет вместе с ним, в том
            // числе если сам сервер уже упал.
            if let Some(stand) = self.stand() {
                result.stopped_dbms_pid = stand.stop_if_step()?;
            }
        }
        Ok(result)
    }

    fn stop_server(&self, dry_run: bool) -> Result<StandaloneResult, UseCaseError> {
        if dry_run {
            return Ok(self.plan());
        }
        let record = match self.observe() {
            Observed::Own(record) => record,
            Observed::Starting(_) => {
                return Err(being_started("the server", &self.declared.infobase))
            }
            Observed::Nothing => {
                self.verify_no_record(&self.paths, "ibsrv")?;
                return self.nothing_to_stop(false);
            }
            Observed::Stale => {
                self.verify_stale_record(&self.paths, "ibsrv")?;
                self.forget_record();
                return self.nothing_to_stop(true);
            }
        };
        if !self.stop_process(&record) {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Platform,
                format!(
                    "ibsrv pid {} did not stop; repeat standalone stop",
                    record.pid.unwrap_or_default()
                ),
            ));
        }
        let mut result = self.result(ServiceState::NotRunning, ServiceAction::Stopped);
        result.stopped_pid = record.pid;
        Ok(result)
    }

    fn nothing_to_stop(&self, stale: bool) -> Result<StandaloneResult, UseCaseError> {
        let mut result = self.result(ServiceState::NotRunning, ServiceAction::NothingToStop);
        result.stale_record = stale;
        self.name_occupant(result)
    }

    fn name_occupant(
        &self,
        mut result: StandaloneResult,
    ) -> Result<StandaloneResult, UseCaseError> {
        if let Some(pid) = self
            .checked_foreign_server()?
            .or_else(|| self.pins().and_then(|ports| self.occupant(ports)))
        {
            result.state = ServiceState::Foreign;
            result.occupant_pid = Some(pid);
        }
        Ok(result)
    }

    fn status(&self, observed: Observed) -> Result<StandaloneResult, UseCaseError> {
        match observed {
            Observed::Own(record) => {
                self.verify_target(&record)?;
                Ok(self.running(&record, ServiceAction::Reported))
            }
            Observed::Starting(record) => {
                let result = self.result(ServiceState::Starting, ServiceAction::Reported);
                Ok(self.describe(result, record.pid, None))
            }
            observed => {
                let mut result = self.result(ServiceState::NotRunning, ServiceAction::Reported);
                result.stale_record = matches!(observed, Observed::Stale);
                self.name_occupant(result)
            }
        }
    }

    fn restart(&self, dry_run: bool) -> Result<StandaloneResult, UseCaseError> {
        if dry_run {
            return Ok(self.plan());
        }
        self.admit_start()?;
        if let Observed::Own(record) = self.observe() {
            self.verify_target(&record)?;
            if self
                .db_path()
                .is_some_and(|path| !path.join("1Cv8.1CD").is_file())
            {
                return Err(validation(
                    "cannot restart without the configured file infobase",
                ));
            }
            let program = (self.locate)()?;
            if self.wanted_debug() {
                self.debugger_program(&program)?;
            }
        }
        // СУБД не трогает: перезапускаются только сервер и его `dbgs`.
        let debugger = self.running_debugger();
        let stopped = self.stop_server(false)?;
        let stopped_debug_pid = self
            .stop_debugger()
            .map_err(|error| self.after_server_stopped(error, stopped.stopped_pid))?
            .or(debugger);
        if let Some(error) = interruption_before_safe_point(self.context, "starting ibsrv again") {
            return Err(error.into());
        }
        let mut started = self.start_admitted()?;
        started.stopped_pid = stopped.stopped_pid;
        started.stopped_debug_pid = stopped_debug_pid;
        Ok(started)
    }

    /// Работающий сервер поднят с другим сервером отладки, чем просят, или его `dbgs` уже нет:
    /// `start` его не перезапускает — это делает `restart` с нужным ключом.
    fn refuse_another_debug(&self) -> Result<(), UseCaseError> {
        let running = self.pinned().is_some_and(|pinned| pinned.debug);
        let infobase = &self.declared.infobase;
        if let Some(wanted) = self.debug.requested().filter(|wanted| *wanted != running) {
            let flag = if wanted { "--debug" } else { "--no-debug" };
            return Err(validation(format!(
                "the standalone server of '{infobase}' is running {} a debug server: run `standalone restart {flag}`",
                if running { "with" } else { "without" },
            )));
        }
        if running && !matches!(self.observe_debugger(), Observed::Own(_)) {
            return Err(environment(format!(
                "the debug server of the standalone server of '{infobase}' is gone: run `standalone restart`"
            )));
        }
        Ok(())
    }

    /// `dbgs` рядом с `ibsrv` той же установки; нет его — отказ окружения слоя платформы.
    fn debugger_program(&self, ibsrv: &std::path::Path) -> Result<PathBuf, UseCaseError> {
        let program = dbgs::beside(ibsrv);
        if program.is_file() {
            return Ok(program);
        }
        Err(UseCaseError::from(AppError::environment_at(
            EnvironmentLayer::Platform,
            format!(
                "there is no {} next to {}: the debug server comes with the server it debugs",
                dbgs::executable_name(),
                ibsrv.display()
            ),
        )))
    }

    /// Свой `dbgs` слушает порт отладки блока и выходит вместе с `ibsrv` (`--ownerPID`). Готов —
    /// ответил по `rdbg` и порт держит он сам; иначе гасится, запись снимается.
    fn raise_debugger(
        &self,
        ibsrv: &std::path::Path,
        owner: u32,
        port: u16,
    ) -> Result<(), UseCaseError> {
        let program = self.debugger_program(ibsrv)?;
        self.debugger
            .prepare()
            .map_err(|error| io_failure("cannot prepare", self.debugger.root(), &error))?;
        let Some(machine) = self.host.machine() else {
            return Err(environment(
                "this system gives no machine id: the runner could not tell its debug server from a foreign one",
            ));
        };
        let notify = self.debugger.root().join("notify");
        let launch = DebuggerLaunch {
            paths: &self.debugger,
            program: &program,
            port: DebugPort::Exact(port),
            notify: &notify,
            owner: Some(owner),
            machine,
            version: None,
            protect_unidentified: self.host.standalone_requires_exit_evidence(),
        };
        let SpawnedDebugger { mut record, pid } =
            match spawn_debugger(self.host, self.runner, self.context, launch) {
                DebuggerSpawn::Spawned(spawned) => *spawned,
                DebuggerSpawn::ExitedAtOnce => {
                    return Err(self.debugger_not_ready("dbgs exited as soon as it started"))
                }
                DebuggerSpawn::Failed(error) | DebuggerSpawn::Uncertain(error) => {
                    return Err(error)
                }
            };
        let alive = || self.identifies_process(&record, pid);
        // Порт держит этот `dbgs`, а не чужой процесс (на Unix слушающего система не называет).
        let ours = || {
            Some(port).filter(|port| {
                self.host
                    .listening_pid(*port)
                    .is_none_or(|listener| listener == pid)
            })
        };
        let failure = match await_rdbg(
            self.host,
            self.context,
            "waiting for the debug server of ibsrv",
            &ours,
            &|| !self.process_ended(&record, pid),
            &|port| alive() && self.host.standalone_debugger_ready(pid, port) && alive(),
        ) {
            RdbgWait::Ready(_) => {
                record.state = RecordState::Running;
                record.starter = None;
                match write_record(&self.debugger, &record) {
                    Ok(()) => return Ok(()),
                    Err(error) => error,
                }
            }
            RdbgWait::Gone => {
                forget_record(&self.debugger);
                return Err(
                    self.debugger_not_ready("dbgs exited before it answered as a debug server")
                );
            }
            RdbgWait::TimedOut => self.debugger_not_ready(&format!(
                "dbgs did not answer as a debug server in {} s",
                DEBUG_READY_TIMEOUT.as_secs()
            )),
            RdbgWait::Interrupted(error) => error,
        };
        // Срок, отмена или запись не легла: свой `dbgs` гасится здесь же, а не ждёт `ibsrv`.
        if self.stop_owned_debugger(&record, pid, Duration::ZERO) {
            forget_record(&self.debugger);
            Err(failure)
        } else {
            Err(failure.followed_by(format!("dbgs pid {pid} did not stop")))
        }
    }

    fn debugger_not_ready(&self, why: &str) -> UseCaseError {
        UseCaseError::new(
            UseCaseErrorKind::Platform,
            format!("{why}; log: {}", self.debugger.log().display()),
        )
    }

    /// Запуск не удался после старта `ibsrv`: гасится он, а с ним и его `dbgs` (`--ownerPID`),
    /// которого раннер дожидается. Не погас — ошибка это называет.
    fn abandon_launch(&self, record: &ServiceRecord, error: UseCaseError) -> UseCaseError {
        let pid = record.pid.unwrap_or_default();
        if !self.stop_process(record) {
            return error.followed_by(format!(
                "ibsrv pid {pid} did not stop; repeat standalone stop"
            ));
        }
        match self.stop_debugger() {
            Ok(_) => error,
            Err(stop) => error.followed_by(stop.to_string()),
        }
    }

    /// `ibsrv` уже погашен, а его `dbgs` — нет: ответ называет и то, и другое.
    fn after_server_stopped(&self, error: UseCaseError, server: Option<u32>) -> UseCaseError {
        match server {
            Some(pid) => error.followed_by(format!("ibsrv pid {pid} is stopped")),
            None => error,
        }
    }

    /// Гасит свой `dbgs` по записи и дожидается его конца: сначала он может выйти сам вместе с
    /// `ibsrv`, затем мягко, затем принудительно. Чужой процесс на месте записи не трогается,
    /// запись снимается. Возвращает pid погашенного.
    fn stop_debugger(&self) -> Result<Option<u32>, UseCaseError> {
        let record = match self.observe_debugger() {
            Observed::Own(record) => record,
            Observed::Starting(_) => {
                return Err(being_started("the debug server", &self.declared.infobase))
            }
            Observed::Stale => {
                self.verify_stale_record(&self.debugger, "dbgs")?;
                forget_record(&self.debugger);
                return Ok(None);
            }
            Observed::Nothing => {
                self.verify_no_record(&self.debugger, "dbgs")?;
                return Ok(None);
            }
        };
        let Some(pid) = record.pid else {
            forget_record(&self.debugger);
            return Ok(None);
        };
        if !self.stop_owned_debugger(&record, pid, SOFT_STOP_TIMEOUT) {
            return Err(UseCaseError::new(
                UseCaseErrorKind::Platform,
                format!("dbgs pid {pid} did not stop; repeat standalone stop"),
            ));
        }
        forget_record(&self.debugger);
        Ok(Some(pid))
    }

    fn failed(&self) -> StandaloneResult {
        let observed = self.observe();
        let mut result = self.status(observed.clone()).unwrap_or_else(|_| {
            let mut result = self.result(ServiceState::NotRunning, ServiceAction::Reported);
            if let Observed::Own(record) = observed {
                result.state = ServiceState::StartedByThisCopy;
                result.pid = record.pid;
            }
            result
        });
        result.ok = false;
        result.log_path = Some(self.paths.log());
        result
    }
}

pub(super) fn run_standalone(
    context: &ExecutionContext,
    config: &AppConfig,
    command: StandaloneCommand,
    dry_run: bool,
    runner: &dyn ProcessRunner,
    host: &dyn ServiceHost,
    locate: &dyn Fn() -> Result<PathBuf, UseCaseError>,
) -> UseCaseResult<StandaloneResult> {
    super::refuse_a_stand_of_another_project(config).map_err(UseCaseFailure::without_payload)?;
    let debug = match command {
        StandaloneCommand::Start { debug } | StandaloneCommand::Restart { debug } => debug,
        StandaloneCommand::Status | StandaloneCommand::Stop => DebugChoice::AsPinned,
    };
    let server = server(config, context, runner, host, locate, debug)
        .map_err(UseCaseFailure::without_payload)?;
    let outcome = match command {
        StandaloneCommand::Start { .. } => server.start(dry_run),
        StandaloneCommand::Status => {
            let observed = server.observe();
            let checked = match observed {
                Observed::Stale => server.verify_stale_record(&server.paths, "ibsrv"),
                Observed::Nothing => server.verify_no_record(&server.paths, "ibsrv"),
                _ => Ok(()),
            };
            checked.and_then(|()| server.status(observed))
        }
        StandaloneCommand::Stop => server.stop(dry_run),
        StandaloneCommand::Restart { .. } => server.restart(dry_run),
    };
    outcome.map_err(|error| UseCaseFailure::with_payload(error, server.failed()))
}

fn server<'a>(
    config: &'a AppConfig,
    context: &'a ExecutionContext,
    runner: &'a dyn ProcessRunner,
    host: &'a dyn ServiceHost,
    locate: &'a dyn Fn() -> Result<PathBuf, UseCaseError>,
    debug: DebugChoice,
) -> Result<Server<'a>, UseCaseError> {
    let declared = declared(config)?;
    let paths = ServicePaths::new(
        &config.local_dir(),
        &declared.infobase,
        StandService::Standalone,
    );
    let debugger = paths.sibling(StandService::StandaloneDebug);
    let pinned_debug =
        read_json::<StandalonePins>(&paths.pins()).is_some_and(|pinned| pinned.debug);
    let debug_on = debug.requested().unwrap_or(pinned_debug);
    Ok(Server {
        config,
        context,
        runner,
        host,
        locate,
        declared,
        paths,
        debugger,
        started_at: Instant::now(),
        debug,
        debug_on,
    })
}

/// Сколько ждать ответа `ibcmd session list`: на замере он отвечает за 0,1–0,2 с.
const SESSIONS_TIMEOUT: Duration = Duration::from_secs(15);

/// Свой `ibsrv` спрашивается по pid из подтверждённой записи службы, чужой — через SSH-шлюз.
pub(super) fn session_target<'a>(
    context: &ExecutionContext,
    config: &'a AppConfig,
    runner: &dyn ProcessRunner,
    host: &dyn ServiceHost,
) -> Option<(PathBuf, ibsrv::SessionSource<'a>)> {
    let standalone = config.infobase.standalone.as_ref()?;
    if standalone.managed.is_some() {
        let no_locate = || Err(validation("a running server names its own utilities"));
        let server = server(
            config,
            context,
            runner,
            host,
            &no_locate,
            DebugChoice::AsPinned,
        )
        .ok()?;
        let Observed::Own(record) = server.observe() else {
            return None;
        };
        let ibcmd = record
            .bin
            .parent()?
            .join(format!("ibcmd{}", std::env::consts::EXE_SUFFIX));
        Some((ibcmd, ibsrv::SessionSource::Pid(record.pid?)))
    } else {
        let gate = standalone.gate.as_deref()?;
        let ibcmd = crate::platform::utilities::PlatformUtilities::from_config(config)
            .locate(crate::platform::locator::UtilityType::Ibcmd)
            .ok()?
            .path;
        Some((ibcmd, ibsrv::SessionSource::Gate(gate)))
    }
}

/// Сеансы базы у автономного сервера: источник признака «базу держат сеансы» у применения
/// (`INV.CLI.APPLY-SESSIONS-GOVERNS-FOREIGN-SESSIONS`). Свой `ibsrv` раннер спрашивает по pid
/// из записи (`ibcmd` из того же каталога, что `ibsrv`), чужой — через объявленный SSH-шлюз
/// (`ibcmd` проекта). `None` — свой сервер не работает, пути нет или `ibcmd` не ответил: на
/// замере #613 у сервера над файловой базой, в котором сеансов ещё не было, он отвечает rc=−1.
pub(super) fn sessions(
    context: &ExecutionContext,
    config: &AppConfig,
    runner: &dyn ProcessRunner,
    host: &dyn ServiceHost,
) -> Option<Vec<crate::platform::rac::Session>> {
    if let Some(gate) = crate::use_cases::sessions::PinnedGate::from_config(config).ok()? {
        let answer = gate
            .execute(
                context,
                config,
                crate::platform::standalone_sessions::SessionCall::List,
            )
            .ok()?;
        return crate::platform::rac::checked_sessions(&answer);
    }
    let (ibcmd, source) = session_target(context, config, runner, host)?;
    let request = ibsrv::session_list(&ibcmd, source);
    let answer = match runner.run_with_policy(
        &request,
        &context.process_policy(
            InterruptionSafetyClass::GracefulThenKill,
            Some(SESSIONS_TIMEOUT),
        ),
    ) {
        Ok(answer) => answer,
        Err(error) => {
            tracing::debug!(%error, "ibcmd session list did not run: no evidence of sessions");
            return None;
        }
    };
    if answer.outcome().is_err() {
        tracing::debug!(
            code = answer.exit_code,
            stderr = answer.stderr.trim(),
            stdout = answer.stdout.trim(),
            "ibcmd session list refused: no evidence of sessions"
        );
        return None;
    }
    Some(crate::platform::rac::sessions(&answer.stdout))
}

/// Значения для ключей `ibsrv`, владеющие своими строками.
enum OwnedStorage {
    File(PathBuf),
    Dbms(DbmsAccess),
}

impl OwnedStorage {
    fn view(&self) -> ServerStorage<'_> {
        match self {
            Self::File(path) => ServerStorage::File(path),
            Self::Dbms(access) => ServerStorage::Dbms(DbmsTarget {
                kind: &access.kind,
                server: &access.server,
                name: &access.name,
                user: access.user.as_deref(),
                password: access.password.as_deref(),
            }),
        }
    }
}

/// `infobase create` базы сервера в СУБД: через `ibcmd`, до запуска сервера. У PostgreSQL раннера
/// существующая БД — отказ до платформы; у вашей СУБД отвечает сам `ibcmd`.
pub(super) fn create_base(
    context: &ExecutionContext,
    config: &AppConfig,
    binary: PathBuf,
    dry_run: bool,
    runner: &dyn ProcessRunner,
    host: &dyn ServiceHost,
) -> Result<String, UseCaseError> {
    super::refuse_a_stand_of_another_project(config)?;
    let declared = declared(config)?;
    let paths = ServicePaths::new(
        &config.local_dir(),
        &declared.infobase,
        StandService::Standalone,
    );
    let database = match &declared.storage {
        Storage::File(_) => {
            return Err(validation("a file infobase is created by its own path"));
        }
        Storage::Dbms(database) => database,
    };
    // Раньше вопроса о БД: иначе отказ назвал бы не ту причину.
    if let Some(owner) = cluster_over(config, host, database) {
        return Err(owned_by_a_cluster(&owner));
    }
    let stand = match database {
        Database::Managed { .. } => Some(Stand::new(config, context, runner, host)?),
        Database::Own(_) => None,
    };
    if let (Database::Managed { name }, Some(stand)) = (database, &stand) {
        let Some((port, bin)) = stand.running_record().ok() else {
            return Err(validation(
                "the PostgreSQL of this infobase is not running: run `dbms start`",
            ));
        };
        if dry_run {
            return Ok(format!(
                "would create the database '{name}' on {}",
                postgres::server_address(port)
            ));
        }
        if stand.database_exists(port, &bin, name)? {
            return Err(validation(format!(
                "the database '{name}' already exists in the PostgreSQL of this infobase: name another with infobase.dbms.name, run infobase create --recreate to replace the infobase, or drop it with PostgreSQL tools using the password file `dbms status` names"
            )));
        }
    }
    let DbmsAccess {
        kind,
        server,
        name,
        user,
        password,
    } = database.access(stand.as_ref())?;
    if dry_run {
        return Ok(format!("would create the database '{name}' on {server}"));
    }
    let dbms = InfobaseDbmsConfig {
        kind: Some(kind),
        server: Some(server.clone()),
        name: Some(name.clone()),
        user,
        password,
        locale: None,
        managed: None,
    };
    let target = InfobaseConfig::server(format!("Srvr=127.0.0.1;Ref={}", declared.name), dbms);
    let connection = IbcmdConnection::from_infobase(&target)
        .map_err(|error| UseCaseError::new(UseCaseErrorKind::Runtime, error.to_string()))?;
    std::fs::create_dir_all(paths.data())
        .map_err(|error| io_failure("cannot prepare", &paths.data(), &error))?;
    let locale = config
        .infobase
        .dbms
        .as_ref()
        .and_then(|dbms| dbms.locale.clone());
    let outcome = IbcmdDsl::new(
        binary,
        connection,
        runner,
        context.process_policy(InterruptionSafetyClass::GracefulThenKill, None),
    )
    .with_data_path(paths.data())
    .with_locale(locale)
    .ensure_infobase_create()
    .map_err(|error| UseCaseError::new(UseCaseErrorKind::Platform, error.to_string()))?;
    match outcome.status {
        IbcmdInfobaseCreateStatus::Created => Ok(format!(
            "the database '{name}' created on {server}; the first push loads every source-set in full"
        )),
        IbcmdInfobaseCreateStatus::AlreadyExists => Err(validation(format!(
            "the database '{name}' on {server} already holds an infobase: infobase create leaves it untouched"
        ))),
        _ => Err(UseCaseError::new(
            UseCaseErrorKind::Platform,
            format!(
                "ibcmd infobase create failed for the database '{name}': {}",
                outcome.result.process.stderr.trim()
            ),
        )),
    }
}

/// Имя образа сервера, как его сравнивает запись.
#[cfg(test)]
fn image() -> String {
    format!("ibsrv{}", std::env::consts::EXE_SUFFIX)
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use crate::use_cases::managed_stand::ServiceCommand;
    use std::collections::{HashMap, HashSet};

    use super::*;
    use crate::config::model::{InfobaseConfig, ManagedServerConfig, StandaloneConfig};
    use crate::platform::process::{
        ProcessError, ProcessExecutionPolicy, ProcessRequest, ProcessResult, SpawnResult, WorkGiven,
    };
    use crate::platform::service::{ProcessFacts, ServiceRequest};
    use crate::use_cases::context::CommandName;
    use crate::use_cases::result::EnvironmentReason;

    const PID: u32 = 7001;
    const DBGS_PID: u32 = 7003;
    const PG_PID: u32 = 7002;
    const STARTED: u64 = 11;
    const MACHINE: &str = "machine";

    /// Утилиты PostgreSQL: те же подделки, что у сценария `dbms`.
    struct Runner<'a> {
        host: &'a Host,
    }

    impl ProcessRunner for Runner<'_> {
        fn run_with_policy(
            &self,
            request: &ProcessRequest,
            _policy: &ProcessExecutionPolicy,
        ) -> Result<ProcessResult, ProcessError> {
            self.host.calls.borrow_mut().push(request.args.clone());
            let tool = request
                .program
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .to_string();
            let mut stdout = String::new();
            match tool.as_str() {
                "initdb" => {
                    let data = PathBuf::from(&request.args[1]);
                    std::fs::create_dir_all(&data).unwrap();
                    std::fs::write(data.join("PG_VERSION"), "17").unwrap();
                }
                "pg_ctl" if request.args[0] == "stop" => {
                    self.host.processes.borrow_mut().remove(&PG_PID);
                    self.host
                        .listeners
                        .borrow_mut()
                        .retain(|_, pid| *pid != PG_PID);
                    self.host.pg_stops.set(self.host.pg_stops.get() + 1);
                }
                "psql" if self.host.database_exists.get() => {
                    stdout = "1".to_owned();
                }
                _ => {}
            }
            Ok(ProcessResult {
                exit_code: 0,
                stdout,
                stderr: String::new(),
                interruption: None,
            })
        }
        fn spawn(
            &self,
            _request: &ProcessRequest,
            _work: &WorkGiven,
        ) -> Result<SpawnResult, ProcessError> {
            unreachable!("a service is started through the host")
        }
    }

    #[derive(Default)]
    struct Host {
        unsupported: Cell<bool>,
        privileged: Cell<bool>,
        require_exit_evidence: Cell<bool>,
        lose_identity_on_stop: Cell<bool>,
        identity_hidden: Cell<bool>,
        machine_unavailable: Cell<bool>,
        processes: RefCell<HashMap<u32, ProcessFacts>>,
        listeners: RefCell<HashMap<u16, u32>>,
        spawned: Cell<u32>,
        exits_at_once: Cell<bool>,
        never_ready: Cell<bool>,
        web_answers: Cell<bool>,
        web_probes: Cell<u32>,
        ignores_soft_stop: Cell<bool>,
        /// `ibsrv`, которого не снять ничем.
        immortal: Cell<bool>,
        /// Отмена команды, наступающая, как только поднят `ibsrv`.
        cancel_on_server: RefCell<Option<tokio_util::sync::CancellationToken>>,
        soft_stops: RefCell<HashSet<u32>>,
        hard_stops: RefCell<HashSet<u32>>,
        last_args: RefCell<Vec<String>>,
        /// Чужие `ibsrv`: pid и командная строка.
        foreign: RefCell<Vec<(u32, String)>>,
        database_exists: Cell<bool>,
        calls: RefCell<Vec<Vec<String>>>,
        pg_stops: Cell<u32>,
        last_stdin: RefCell<Option<String>>,
        /// Перечень процессов не отвечает.
        unlisted: Cell<bool>,
        debugger_args: RefCell<Vec<String>>,
        /// `dbgs` выходит сразу после запуска.
        debugger_exits: Cell<bool>,
        /// `dbgs` не кончается вместе с `ibsrv`.
        debugger_outlives: Cell<bool>,
        /// Не даёт записать PID после запуска и освобождает запись после первого hard stop.
        blocked_debugger_record: RefCell<Option<PathBuf>>,
        /// `dbgs` работает, но по `rdbg` не отвечает.
        debugger_silent: Cell<bool>,
        /// Отмена команды, наступающая, как только поднят `dbgs`.
        cancel_on_debugger: RefCell<Option<tokio_util::sync::CancellationToken>>,
    }

    impl Host {
        /// Процесс кончился; с `ibsrv` кончается и `dbgs`, запущенный с `--ownerPID` его pid.
        fn end(&self, pid: u32) {
            let mut ended = vec![pid];
            if pid == PID && !self.debugger_outlives.get() {
                ended.push(DBGS_PID);
            }
            for pid in ended {
                self.processes.borrow_mut().remove(&pid);
                self.listeners.borrow_mut().retain(|_, held| *held != pid);
            }
        }
    }

    impl ServiceHost for Host {
        fn supported(&self) -> bool {
            !self.unsupported.get()
        }
        fn can_start_as_current_user(&self) -> bool {
            !self.privileged.get()
        }
        fn spawn(
            &self,
            request: &ServiceRequest,
            _work: &WorkGiven,
        ) -> Result<u32, ServiceSpawnError> {
            if request.program.to_string_lossy().contains("pg_ctl") {
                let data = PathBuf::from(&request.args[3]);
                std::fs::write(data.join("postmaster.pid"), format!("{PG_PID}")).unwrap();
                self.processes.borrow_mut().insert(
                    PG_PID,
                    ProcessFacts {
                        started: STARTED,
                        image: "postgres.exe".to_owned(),
                    },
                );
                let port = request
                    .args
                    .last()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap();
                self.listeners
                    .borrow_mut()
                    .insert(port.parse().unwrap(), PG_PID);
                return Ok(7);
            }
            if request.program.to_string_lossy().contains("dbgs") {
                self.debugger_args.replace(request.args.clone());
                if let Some(token) = self.cancel_on_debugger.borrow().as_ref() {
                    token.cancel();
                }
                if self.debugger_exits.get() {
                    return Ok(DBGS_PID);
                }
                self.processes.borrow_mut().insert(
                    DBGS_PID,
                    ProcessFacts {
                        started: STARTED,
                        image: "dbgs.exe".to_owned(),
                    },
                );
                let port = request
                    .args
                    .iter()
                    .find_map(|arg| arg.strip_prefix("--port="))
                    .and_then(|port| port.parse().ok())
                    .expect("the debug port");
                self.listeners.borrow_mut().insert(port, DBGS_PID);
                if let Some(record) = self.blocked_debugger_record.borrow().as_ref() {
                    std::fs::rename(record, record.with_extension("saved"))
                        .expect("preserve the initial debugger record");
                    std::fs::create_dir(record).expect("block the debugger record");
                }
                return Ok(DBGS_PID);
            }
            self.spawned.set(self.spawned.get() + 1);
            if let Some(token) = self.cancel_on_server.borrow().as_ref() {
                token.cancel();
            }
            self.last_args.replace(request.args.clone());
            self.last_stdin.replace(request.stdin.clone());
            if !self.exits_at_once.get() {
                self.processes.borrow_mut().insert(
                    PID,
                    ProcessFacts {
                        started: STARTED,
                        image: image(),
                    },
                );
                if !self.never_ready.get() {
                    let port = request
                        .args
                        .iter()
                        .find_map(|arg| arg.strip_prefix("--direct-regport="))
                        .and_then(|port| port.parse().ok())
                        .expect("the direct port");
                    self.listeners.borrow_mut().insert(port, PID);
                }
            }
            Ok(PID)
        }
        fn facts(&self, pid: u32) -> Option<ProcessFacts> {
            if pid == PID && self.identity_hidden.get() {
                return None;
            }
            self.processes.borrow().get(&pid).cloned()
        }
        fn standalone_http_ready(&self, pid: u32, _port: u16) -> bool {
            assert_eq!(pid, PID);
            self.web_probes.set(self.web_probes.get() + 1);
            self.web_answers.get()
        }
        fn standalone_requires_exit_evidence(&self) -> bool {
            self.require_exit_evidence.get()
        }
        fn debug_process_gone(&self, pid: u32) -> bool {
            !self.processes.borrow().contains_key(&pid)
        }
        fn machine(&self) -> Option<String> {
            (!self.machine_unavailable.get()).then(|| MACHINE.to_owned())
        }
        fn listening_pid(&self, port: u16) -> Option<u32> {
            self.listeners.borrow().get(&port).copied()
        }
        fn port_answers(&self, port: u16) -> bool {
            self.listeners.borrow().contains_key(&port)
        }
        fn soft_stop(
            &self,
            _runner: &dyn ProcessRunner,
            pid: u32,
            _started: Option<u64>,
            _context: &ExecutionContext,
        ) {
            self.soft_stops.borrow_mut().insert(pid);
            if pid == DBGS_PID && self.blocked_debugger_record.borrow().is_some() {
                return;
            }
            if pid == PID && self.lose_identity_on_stop.get() {
                self.identity_hidden.set(true);
            }
            if !self.ignores_soft_stop.get() {
                self.end(pid);
            }
        }
        fn rdbg_answers(&self, port: u16) -> bool {
            !self.debugger_silent.get() && self.listeners.borrow().get(&port) == Some(&DBGS_PID)
        }
        fn hard_stop(
            &self,
            _runner: &dyn ProcessRunner,
            pid: u32,
            _started: Option<u64>,
            _context: &ExecutionContext,
        ) {
            self.hard_stops.borrow_mut().insert(pid);
            if pid == DBGS_PID {
                if let Some(record) = self.blocked_debugger_record.take() {
                    std::fs::remove_dir(&record).expect("unblock the debugger record");
                    std::fs::rename(record.with_extension("saved"), record)
                        .expect("restore the initial debugger record");
                    return;
                }
            }
            if pid == PID && self.immortal.get() {
                return;
            }
            self.end(pid);
        }
        fn sleep(&self, _duration: Duration) {}
        fn patience(&self, _default: Duration) -> Duration {
            Duration::ZERO
        }
        fn processes(&self, images: &[&str]) -> Option<Vec<crate::platform::service::ProcessRow>> {
            assert_eq!(images, [IBSRV_IMAGE]);
            if self.unlisted.get() {
                return None;
            }
            Some(
                self.foreign
                    .borrow()
                    .iter()
                    .map(|(pid, command)| crate::platform::service::ProcessRow {
                        pid: *pid,
                        parent: 1,
                        command: command.clone(),
                    })
                    .collect(),
            )
        }
    }

    struct Setup {
        _root: tempfile::TempDir,
        config: AppConfig,
        /// `ibsrv` установки, рядом с которым лежит `dbgs`.
        ibsrv: PathBuf,
    }

    fn setup() -> Setup {
        let root = tempfile::tempdir().unwrap();
        let db_path = root.path().join("ib");
        std::fs::create_dir_all(&db_path).unwrap();
        std::fs::write(db_path.join("1Cv8.1CD"), "").unwrap();
        let mut infobase = InfobaseConfig::file(String::new());
        infobase.standalone = Some(StandaloneConfig {
            managed: Some(ManagedServerConfig {
                name: Some("demo".to_owned()),
                db_path: Some(db_path),
            }),
            gate: None,
            host_fingerprint: None,
            exchange: None,
        });
        let config = AppConfig {
            local_path: root.path().join(".local"),
            base_path: root.path().to_path_buf(),
            work_path: root.path().join("work"),
            format: crate::config::model::SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase,
            infobases: Default::default(),
            infobase_name: Some("origin".to_owned()),
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: Vec::new(),
            tools: Default::default(),
            mcp: Default::default(),
            tests: Default::default(),
        };
        let bin = root.path().join("platform").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let ibsrv = bin.join(image());
        std::fs::write(&ibsrv, "").unwrap();
        std::fs::write(bin.join(crate::platform::dbgs::executable_name()), "").unwrap();
        Setup {
            _root: root,
            config,
            ibsrv,
        }
    }

    impl Setup {
        fn paths(&self) -> ServicePaths {
            ServicePaths::new(&self.config.local_dir(), "origin", StandService::Standalone)
        }
        fn run(
            &self,
            command: ServiceCommand,
            dry_run: bool,
            host: &Host,
        ) -> Result<StandaloneResult, UseCaseError> {
            self.run_in(
                &ExecutionContext::cli(CommandName::StandaloneStart),
                command,
                dry_run,
                host,
            )
        }
        fn run_in(
            &self,
            context: &ExecutionContext,
            command: ServiceCommand,
            dry_run: bool,
            host: &Host,
        ) -> Result<StandaloneResult, UseCaseError> {
            let command = match command {
                ServiceCommand::Start => StandaloneCommand::Start {
                    debug: DebugChoice::AsPinned,
                },
                ServiceCommand::Status => StandaloneCommand::Status,
                ServiceCommand::Stop => StandaloneCommand::Stop,
                ServiceCommand::Restart => StandaloneCommand::Restart {
                    debug: DebugChoice::AsPinned,
                },
            };
            self.command_in(context, command, dry_run, host)
        }
        fn command(
            &self,
            command: StandaloneCommand,
            host: &Host,
        ) -> Result<StandaloneResult, UseCaseError> {
            self.command_in(
                &ExecutionContext::cli(CommandName::StandaloneStart),
                command,
                false,
                host,
            )
        }
        fn command_in(
            &self,
            context: &ExecutionContext,
            command: StandaloneCommand,
            dry_run: bool,
            host: &Host,
        ) -> Result<StandaloneResult, UseCaseError> {
            let locate = || Ok(self.ibsrv.clone());
            run_standalone(
                context,
                &self.config,
                command,
                dry_run,
                &Runner { host },
                host,
                &locate,
            )
            .map_err(|failure| failure.error)
        }
    }

    fn debug_start(debug: DebugChoice) -> StandaloneCommand {
        StandaloneCommand::Start { debug }
    }

    fn pinned_debug(setup: &Setup) -> StandalonePins {
        read_json(&setup.paths().pins()).expect("pinned")
    }

    /// `standalone start --debug`: `ibsrv` регистрирует цели на своём `dbgs`, который поднят
    /// после него на порту блока и гаснет вместе с ним; признак и имя базы закреплены.
    #[test]
    fn a_debug_start_raises_the_server_with_its_debug_server() {
        let setup = setup();
        let host = Host::default();
        let started = setup.command(debug_start(DebugChoice::On), &host).unwrap();
        let pinned = pinned_debug(&setup);
        assert!(pinned.debug);
        assert_eq!(pinned.name.as_deref(), Some("demo"));
        let port = pinned.ports.debug();
        let url = format!("http://127.0.0.1:{port}");
        assert!(host
            .last_args
            .borrow()
            .contains(&format!("--debug-server-url={url}")));
        let debugger = host.debugger_args.borrow().clone();
        assert!(debugger.contains(&format!("--port={port}")), "{debugger:?}");
        assert!(
            debugger.contains(&format!("--ownerPID={PID}")),
            "{debugger:?}"
        );
        assert_eq!(started.debug_url.as_deref(), Some(url.as_str()));
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_pid, Some(PID));
        assert_eq!(stopped.stopped_debug_pid, Some(DBGS_PID));
        assert!(host.facts(DBGS_PID).is_none());
    }

    /// Признак держится до `--no-debug`; `start` с другим признаком при работающем сервере —
    /// отказ с `restart`, в обе стороны; `restart` применяет свой ключ.
    #[test]
    fn the_debug_server_of_the_standalone_server_stays_on_until_no_debug() {
        let setup = setup();
        let host = Host::default();
        setup.command(debug_start(DebugChoice::On), &host).unwrap();
        let error = setup
            .command(debug_start(DebugChoice::Off), &host)
            .unwrap_err();
        assert!(
            error.to_string().contains("standalone restart --no-debug"),
            "{error}"
        );
        let again = setup
            .command(debug_start(DebugChoice::AsPinned), &host)
            .unwrap();
        assert_eq!(again.action, ServiceAction::AlreadyRunning);
        assert!(again.debug_url.is_some());
        let restarted = setup
            .command(
                StandaloneCommand::Restart {
                    debug: DebugChoice::Off,
                },
                &host,
            )
            .unwrap();
        assert_eq!(restarted.stopped_debug_pid, Some(DBGS_PID));
        assert!(restarted.debug_url.is_none());
        assert!(!pinned_debug(&setup).debug);
        assert!(!host
            .last_args
            .borrow()
            .iter()
            .any(|arg| arg.starts_with("--debug")));
        let error = setup
            .command(debug_start(DebugChoice::On), &host)
            .unwrap_err();
        assert!(
            error.to_string().contains("standalone restart --debug"),
            "{error}"
        );
    }

    /// `dbgs` не поднялся — сервер гасится, закреплённое не меняется, процессов не остаётся.
    #[test]
    fn a_debug_server_that_does_not_start_stops_the_server() {
        let setup = setup();
        let host = Host::default();
        host.debugger_exits.set(true);
        let error = setup
            .command(debug_start(DebugChoice::On), &host)
            .unwrap_err();
        assert_eq!(error.kind(), UseCaseErrorKind::Platform, "{error}");
        assert!(host.facts(PID).is_none());
        assert!(host.facts(DBGS_PID).is_none());
        assert!(read_json::<StandalonePins>(&setup.paths().pins()).is_none());
    }

    #[test]
    fn a_debugger_is_stopped_after_its_pid_record_initially_failed() {
        let setup = setup();
        let host = Host::default();
        host.debugger_outlives.set(true);
        let paths = debugger_paths(&setup);
        host.blocked_debugger_record.replace(Some(paths.record()));

        let error = setup
            .command(debug_start(DebugChoice::On), &host)
            .expect_err("starting with a failed debugger record must fail");

        assert!(error.to_string().contains("did not stop"), "{error}");
        assert!(host.hard_stops.borrow().contains(&DBGS_PID));
        assert!(host.facts(PID).is_none(), "standalone rollback stops ibsrv");
        assert!(
            host.facts(DBGS_PID).is_none(),
            "standalone rollback identifies and stops the surviving dbgs"
        );
        assert!(!paths.record().exists());
    }

    /// Чужой процесс на порту отладки при включённой отладке переносит блок целиком; без
    /// отладки блок остаётся.
    #[test]
    fn a_taken_debug_port_moves_the_block_only_with_the_debug_server() {
        let setup = setup();
        let host = Host::default();
        setup
            .command(debug_start(DebugChoice::AsPinned), &host)
            .unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let pinned = pinned(&setup);
        host.listeners.borrow_mut().insert(pinned.debug(), 9999);
        let started = setup
            .command(debug_start(DebugChoice::AsPinned), &host)
            .unwrap();
        assert_eq!(started.previous_port, None);
        assert_eq!(pinned_debug(&setup).ports, pinned);
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let started = setup.command(debug_start(DebugChoice::On), &host).unwrap();
        assert_eq!(started.previous_port, Some(pinned.direct));
        assert_ne!(pinned_debug(&setup).ports, pinned);
    }

    /// `dbgs` упавшего сервера ещё жив: следующий запуск дожидается его конца и не считает порт
    /// занятым чужим процессом.
    #[test]
    fn a_debug_server_left_by_a_fallen_server_is_stopped_before_the_start() {
        let setup = setup();
        let host = Host::default();
        host.debugger_outlives.set(true);
        setup.command(debug_start(DebugChoice::On), &host).unwrap();
        let pinned = pinned_debug(&setup);
        // `ibsrv` упал, его `dbgs` ещё работает.
        host.processes.borrow_mut().remove(&PID);
        host.listeners.borrow_mut().retain(|_, held| *held != PID);
        let started = setup
            .command(debug_start(DebugChoice::AsPinned), &host)
            .unwrap();
        assert_eq!(started.previous_port, None);
        assert_eq!(pinned_debug(&setup).ports, pinned.ports);
        assert!(host.soft_stops.borrow().contains(&DBGS_PID));
    }

    fn debugger_paths(setup: &Setup) -> ServicePaths {
        setup.paths().sibling(StandService::StandaloneDebug)
    }

    /// `dbgs` работает, но по `rdbg` не отвечает: по сроку гасятся и он, и сервер, записи
    /// снимаются.
    #[test]
    fn a_silent_debug_server_is_stopped_with_the_server() {
        let setup = setup();
        let host = Host::default();
        host.debugger_silent.set(true);
        host.debugger_outlives.set(true);
        let error = setup
            .command(debug_start(DebugChoice::On), &host)
            .unwrap_err();
        assert_eq!(error.kind(), UseCaseErrorKind::Platform, "{error}");
        assert!(host.soft_stops.borrow().contains(&DBGS_PID));
        assert!(host.facts(DBGS_PID).is_none());
        assert!(host.facts(PID).is_none());
        assert!(!debugger_paths(&setup).record().exists());
        assert!(!setup.paths().record().exists());
    }

    /// Отмена во время ожидания `dbgs` гасит и его, и сервер (`INV.USE-CASES.OPERATIONS-
    /// DECLARE-AN-INTERRUPTION-CLASS`).
    #[test]
    fn a_cancellation_while_the_debug_server_starts_stops_both() {
        let setup = setup();
        let host = Host::default();
        host.debugger_silent.set(true);
        host.debugger_outlives.set(true);
        let token = tokio_util::sync::CancellationToken::new();
        host.cancel_on_debugger.replace(Some(token.clone()));
        let context = ExecutionContext::cli(CommandName::StandaloneStart).with_cancellation(token);
        let error = setup
            .command_in(&context, debug_start(DebugChoice::On), false, &host)
            .unwrap_err();
        assert!(
            matches!(error.kind(), UseCaseErrorKind::Cancelled(_)),
            "{error}"
        );
        assert!(host.facts(DBGS_PID).is_none());
        assert!(host.facts(PID).is_none());
        assert!(!debugger_paths(&setup).record().exists());
    }

    /// Нет `dbgs` рядом с `ibsrv` — отказ до запуска `ibsrv`.
    #[test]
    fn a_missing_debug_server_is_refused_before_the_server_starts() {
        let setup = setup();
        std::fs::remove_file(
            setup
                .ibsrv
                .with_file_name(crate::platform::dbgs::executable_name()),
        )
        .unwrap();
        let host = Host::default();
        let error = setup
            .command(debug_start(DebugChoice::On), &host)
            .unwrap_err();
        assert_eq!(
            error.kind(),
            UseCaseErrorKind::Environment(EnvironmentReason::Unavailable),
            "{error}"
        );
        assert_eq!(host.spawned.get(), 0);
    }

    /// `dbgs` пропал под работающим сервером: `start` отказывает с `restart`, `restart`
    /// поднимает оба заново.
    #[test]
    fn a_running_server_whose_debug_server_is_gone_needs_a_restart() {
        let setup = setup();
        let host = Host::default();
        setup.command(debug_start(DebugChoice::On), &host).unwrap();
        host.processes.borrow_mut().remove(&DBGS_PID);
        host.listeners
            .borrow_mut()
            .retain(|_, held| *held != DBGS_PID);
        let error = setup
            .command(debug_start(DebugChoice::AsPinned), &host)
            .unwrap_err();
        assert!(error.to_string().contains("standalone restart"), "{error}");
        let restarted = setup
            .command(
                StandaloneCommand::Restart {
                    debug: DebugChoice::AsPinned,
                },
                &host,
            )
            .unwrap();
        assert!(restarted.debug_url.is_some());
        assert!(host.facts(DBGS_PID).is_some());
    }

    #[test]
    fn start_runs_the_server_and_names_its_addresses() {
        let setup = setup();
        let host = Host::default();
        let started = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(started.action, ServiceAction::Started);
        assert_eq!(started.pid, Some(PID));
        assert!(started.ready);
        let connection = started.connection.unwrap();
        assert!(connection.ends_with(";Ref=demo"), "{connection}");
        assert!(setup.paths().host_key().is_file(), "the gate key is made");
        assert!(host
            .last_args
            .borrow()
            .iter()
            .any(|arg| arg == "--enable-ssh-gate"));
    }

    #[test]
    fn a_second_start_names_the_running_server_and_starts_nothing() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let second = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(second.action, ServiceAction::AlreadyRunning);
        assert_eq!(host.spawned.get(), 1);
    }

    #[test]
    fn the_ports_and_the_key_stay_from_start_to_start() {
        let setup = setup();
        let host = Host::default();
        let first = setup.run(ServiceCommand::Start, false, &host).unwrap();
        let key = std::fs::read(setup.paths().host_key()).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let second = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(first.connection, second.connection);
        assert_eq!(key, std::fs::read(setup.paths().host_key()).unwrap());
    }

    #[test]
    fn start_without_an_infobase_names_the_command_that_creates_it() {
        let setup = setup();
        let host = Host::default();
        let managed = setup
            .config
            .infobase
            .standalone
            .as_ref()
            .unwrap()
            .managed
            .as_ref()
            .unwrap();
        std::fs::remove_file(managed.db_path.as_ref().unwrap().join("1Cv8.1CD")).unwrap();
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::Validation);
        assert!(refused.to_string().contains("infobase create"), "{refused}");
        assert_eq!(host.spawned.get(), 0);
    }

    #[test]
    fn stop_is_soft_first_and_confirms_the_end_of_the_process() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_pid, Some(PID));
        assert!(host.soft_stops.borrow().contains(&PID));
        assert!(host.hard_stops.borrow().is_empty());
        assert!(!setup.paths().record().exists());
    }

    #[test]
    fn a_server_that_ignores_the_soft_stop_is_stopped_hard() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        host.ignores_soft_stop.set(true);
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert!(host.hard_stops.borrow().contains(&PID));
        assert!(!setup.paths().record().exists());
    }

    fn pinned(setup: &Setup) -> ServerPorts {
        read_json(&setup.paths().pins()).expect("pinned")
    }

    #[test]
    fn a_taken_pinned_block_moves_the_server_to_a_new_block_with_the_same_key() {
        for pick in [
            (|ports: ServerPorts| ports.direct) as fn(ServerPorts) -> u16,
            |ports: ServerPorts| ports.ssh,
        ] {
            let setup = setup();
            let host = Host::default();
            let project = setup._root.path().join("v8project.yaml");
            std::fs::write(&project, "infobases: {}\n").unwrap();
            let first = setup.run(ServiceCommand::Start, false, &host).unwrap();
            let key = std::fs::read(setup.paths().host_key()).unwrap();
            setup.run(ServiceCommand::Stop, false, &host).unwrap();
            let old = pinned(&setup);
            let port = pick(old);
            host.listeners.borrow_mut().insert(port, 555);
            let status = setup.run(ServiceCommand::Status, false, &host).unwrap();
            assert_eq!(status.state, ServiceState::Foreign);
            assert_eq!(status.occupant_pid, Some(555));
            let stop = setup.run(ServiceCommand::Stop, false, &host).unwrap();
            assert_eq!(stop.action, ServiceAction::NothingToStop);
            let moved = setup.run(ServiceCommand::Start, false, &host).unwrap();
            assert_eq!(moved.action, ServiceAction::Started);
            assert_eq!(moved.previous_port, Some(old.direct));
            let new = pinned(&setup);
            assert!(
                !new.overlaps(old),
                "the new block keeps clear of the old one"
            );
            assert_eq!(
                std::fs::read_to_string(&project).unwrap(),
                "infobases: {}\n",
                "v8project.yaml is not changed"
            );
            assert_eq!(moved.connection, Some(new.connection("demo")));
            assert_eq!(moved.gate, Some(new.gate()));
            assert_eq!(moved.http, Some(new.http_url()));
            assert_ne!(moved.connection, first.connection);
            assert_eq!(
                key,
                std::fs::read(setup.paths().host_key()).unwrap(),
                "the gate key and its fingerprint stay"
            );
            let warning = moved.warnings.join(" ");
            assert!(warning.contains("process 555"), "{warning}");
            assert!(warning.contains(&format!("port {port}")), "{warning}");
            assert!(!host.hard_stops.borrow().contains(&555), "it is left alone");
            assert!(!host.soft_stops.borrow().contains(&555), "it is left alone");
            // Новый блок закреплён: следующий запуск идёт на нём и ничего не меняет.
            setup.run(ServiceCommand::Stop, false, &host).unwrap();
            let again = setup.run(ServiceCommand::Start, false, &host).unwrap();
            assert_eq!(again.connection, moved.connection);
            assert_eq!(again.previous_port, None);
            assert!(again.warnings.is_empty(), "{:?}", again.warnings);
        }
    }

    #[test]
    fn a_taken_block_without_the_process_list_is_refused_and_the_ports_stay() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let old = pinned(&setup);
        host.listeners.borrow_mut().insert(old.direct, 555);
        host.unlisted.set(true);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::WorkspaceBusy);
        assert!(refused.to_string().contains("process list"), "{refused}");
        assert_eq!(pinned(&setup), old);
        assert_eq!(host.spawned.get(), 1);
    }

    #[test]
    fn a_foreign_server_of_this_base_on_the_pinned_block_is_refused_and_the_ports_stay() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let old = pinned(&setup);
        let db_path = setup
            .config
            .infobase
            .standalone
            .as_ref()
            .and_then(|standalone| standalone.managed.as_ref())
            .and_then(|managed| managed.db_path.clone())
            .unwrap();
        host.foreign.borrow_mut().push((
            30117,
            format!("ibsrv.exe \"--db-path={}\"", db_path.display()),
        ));
        host.listeners.borrow_mut().insert(old.direct, 30117);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::WorkspaceBusy);
        assert!(refused.to_string().contains("30117"), "{refused}");
        assert_eq!(pinned(&setup), old);
        assert_eq!(host.spawned.get(), 1);
    }

    #[test]
    fn no_free_block_is_refused_and_the_ports_stay() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let old = pinned(&setup);
        for first in super::super::port_offsets(setup.paths().root()) {
            host.listeners.borrow_mut().insert(first, 555);
        }
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(
            refused.kind(),
            UseCaseErrorKind::Environment(EnvironmentReason::Unavailable)
        );
        assert!(refused.to_string().contains("no free ports"), "{refused}");
        assert_eq!(pinned(&setup), old);
        assert_eq!(host.spawned.get(), 1);
    }

    #[test]
    fn restart_moves_a_running_server_off_a_taken_port() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let old = pinned(&setup);
        // Порт диапазона заняли, пока сервер работал.
        host.listeners.borrow_mut().insert(old.range_start, 556);
        let again = setup.run(ServiceCommand::Restart, false, &host).unwrap();
        assert_eq!(again.action, ServiceAction::Started);
        assert_eq!(again.stopped_pid, Some(PID));
        assert_eq!(again.previous_port, Some(old.direct));
        assert!(!pinned(&setup).overlaps(old));
        assert!(again.warnings.join(" ").contains("process 556"));
    }

    #[test]
    fn a_failed_start_on_a_new_block_keeps_the_previous_block() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let old = pinned(&setup);
        host.listeners.borrow_mut().insert(old.direct, 555);
        host.exits_at_once.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(pinned(&setup), old, "the previous block is back");
        assert!(!setup.paths().record().exists(), "no record is left");
        host.exits_at_once.set(false);
        let moved = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(moved.previous_port, Some(old.direct));
        assert!(!moved.warnings.is_empty());
    }

    #[test]
    fn a_failed_start_over_a_stale_record_keeps_the_previous_block() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        // Раннер упал: запись осталась, процесса нет.
        host.processes.borrow_mut().clear();
        host.listeners.borrow_mut().clear();
        let old = pinned(&setup);
        host.listeners.borrow_mut().insert(old.direct, 555);
        // Запуск рушится до того, как перезапишет запись: каталог данных не создать.
        let data = setup.paths().data();
        std::fs::remove_dir_all(&data).unwrap();
        std::fs::write(&data, "").unwrap();
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert!(
            !refused.to_string().contains("keeps the new ports"),
            "{refused}"
        );
        assert_eq!(pinned(&setup), old, "no server, so the block stays");
        assert_eq!(host.spawned.get(), 1);
    }

    #[test]
    fn a_pinned_block_over_the_port_of_the_runners_postgres_moves() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        run_dbms(&setup, &host, ServiceCommand::Stop);
        let old = pinned(&setup);
        // PostgreSQL закреплён на порту блока сервера: поднятый, он занял бы этот порт.
        let dbms_port = old.range_start + 2;
        let dbms = ServicePaths::new(&setup.config.local_dir(), "origin", StandService::Postgres);
        write_json(
            &dbms.pins(),
            &crate::platform::service_record::PinnedPorts { port: dbms_port },
        )
        .unwrap();
        let moved = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(moved.action, ServiceAction::Started);
        assert_eq!(moved.previous_port, Some(old.direct));
        assert_eq!(dbms_record(&setup).port, dbms_port);
        let new = pinned(&setup);
        assert!(!new.overlaps(old), "{new:?}");
        assert!(!new.all().any(|port| port == dbms_port), "{new:?}");
        let warning = moved.warnings.join(" ");
        assert!(warning.contains("PostgreSQL"), "{warning}");
        assert!(warning.contains(&format!("port {dbms_port}")), "{warning}");
    }

    #[test]
    fn the_refusals_of_a_taken_block_come_before_the_postgres_starts() {
        for unlisted in [false, true] {
            let setup = over_postgres();
            let host = Host::default();
            host.database_exists.set(true);
            setup.run(ServiceCommand::Start, false, &host).unwrap();
            setup.run(ServiceCommand::Stop, false, &host).unwrap();
            run_dbms(&setup, &host, ServiceCommand::Stop);
            let old = pinned(&setup);
            if unlisted {
                host.listeners.borrow_mut().insert(old.direct, 555);
                host.unlisted.set(true);
            } else {
                // Чужой `ibsrv` этой же базы держит закреплённый блок.
                let pg: crate::platform::service_record::PinnedPorts = read_json(
                    &ServicePaths::new(&setup.config.local_dir(), "origin", StandService::Postgres)
                        .pins(),
                )
                .unwrap();
                host.listeners.borrow_mut().insert(old.direct, 30117);
                host.foreign.borrow_mut().push((
                    30117,
                    format!(
                        "ibsrv.exe --dbms=PostgreSQL \"--db-server=127.0.0.1 port={}\" --db-name=demo_data -W",
                        pg.port
                    ),
                ));
            }
            let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
            assert_eq!(refused.kind(), UseCaseErrorKind::WorkspaceBusy, "{refused}");
            assert!(
                !host.processes.borrow().contains_key(&PG_PID),
                "PostgreSQL is not started: {refused}"
            );
            assert_eq!(pinned(&setup), old, "the pinned ports stay");
            assert_eq!(host.spawned.get(), 1);
        }
    }

    #[test]
    fn a_new_block_whose_server_did_not_stop_stays_pinned() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let old = pinned(&setup);
        host.listeners.borrow_mut().insert(old.direct, 555);
        host.never_ready.set(true);
        host.immortal.set(true);
        host.ignores_soft_stop.set(true);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert!(
            refused.to_string().contains("keeps the new ports"),
            "{refused}"
        );
        assert!(
            !pinned(&setup).overlaps(old),
            "the pins stay with the live server"
        );
    }

    #[test]
    fn a_server_that_exits_at_once_answers_with_the_log() {
        let setup = setup();
        let host = Host::default();
        host.exits_at_once.set(true);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::Platform);
        assert!(refused.to_string().contains("standalone"), "{refused}");
        assert!(!setup.paths().record().exists());
    }

    #[test]
    fn a_gate_that_never_answers_stops_the_server() {
        let setup = setup();
        let host = Host::default();
        host.never_ready.set(true);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::Platform);
        assert!(host.soft_stops.borrow().contains(&PID));
        assert!(!setup.paths().record().exists());
    }

    #[test]
    fn a_cancelled_start_stops_the_server() {
        let setup = setup();
        let host = Host::default();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let context = ExecutionContext::cli(CommandName::StandaloneStart).with_cancellation(token);
        let error = setup
            .run_in(&context, ServiceCommand::Start, false, &host)
            .unwrap_err();
        assert!(
            matches!(error.kind(), UseCaseErrorKind::Cancelled(_)),
            "{error}"
        );
        assert!(host.processes.borrow().is_empty());
    }

    #[test]
    fn a_stale_record_is_named_and_replaced() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        host.processes.borrow_mut().clear();
        host.listeners.borrow_mut().clear();
        let status = setup.run(ServiceCommand::Status, false, &host).unwrap();
        assert_eq!(status.state, ServiceState::NotRunning);
        assert!(status.stale_record);
        let started = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(started.action, ServiceAction::Started);
        assert!(started.stale_record);
    }

    #[test]
    fn other_systems_refuse_and_a_preview_changes_nothing() {
        let setup = setup();
        let host = Host::default();
        host.unsupported.set(true);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(
            refused.kind(),
            UseCaseErrorKind::Environment(EnvironmentReason::Unavailable)
        );
        for command in [
            ServiceCommand::Start,
            ServiceCommand::Stop,
            ServiceCommand::Restart,
        ] {
            assert_eq!(
                setup.run(command, true, &host).unwrap().action,
                ServiceAction::Planned
            );
        }
        assert_eq!(host.spawned.get(), 0);
        assert!(!setup.config.work_path.exists());
    }

    #[test]
    fn web_readiness_is_independent_and_plans_never_probe_http() {
        let setup = setup();
        let host = Host::default();
        let start = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert!(start.ready && !start.http_ready);
        let probes = host.web_probes.get();
        host.web_answers.set(true);
        for action in [
            ServiceCommand::Start,
            ServiceCommand::Restart,
            ServiceCommand::Stop,
        ] {
            let plan = setup.run(action, true, &host).unwrap();
            assert!(!plan.http_ready);
            assert_eq!(host.web_probes.get(), probes);
        }
        let status = setup.run(ServiceCommand::Status, false, &host).unwrap();
        assert!(status.http_ready);
        assert_eq!(status.http, Some(pinned_debug(&setup).ports.http_url()));
        assert_eq!(host.spawned.get(), 1);
    }

    #[test]
    fn macos_admits_only_an_unprivileged_file_standalone() {
        let mac = super::super::RealHost {
            system: super::super::System {
                privileged: || false,
                ..super::super::System::MACOS
            },
        };
        assert!(!mac.supported());
        assert!(mac.supports_standalone(true));
        assert!(!mac.supports_standalone(false));
        assert!(mac.can_start_as_current_user());
    }

    #[test]
    fn linux_standalone_start_admits_an_ordinary_user() {
        let setup = setup();
        let witness = Host::default();
        let linux = super::super::RealHost {
            system: super::super::System {
                privileged: || false,
                ..super::super::System::LINUX
            },
        };
        assert!(linux.supported());
        assert!(linux.can_start_as_current_user());
        let context = ExecutionContext::cli(CommandName::StandaloneStart);
        let runner = Runner { host: &witness };
        let locate = || Err(environment("unexpected ibsrv discovery"));
        let server = server(
            &setup.config,
            &context,
            &runner,
            &linux,
            &locate,
            DebugChoice::AsPinned,
        )
        .unwrap();
        server.admit_start().unwrap();
        assert_eq!(witness.spawned.get(), 0);
    }

    #[test]
    fn privileged_standalone_start_and_restart_leave_a_running_server_alone() {
        let setup = setup();
        let host = Host::default();
        let started = setup.run(ServiceCommand::Start, false, &host).unwrap();
        host.privileged.set(true);
        for command in [ServiceCommand::Start, ServiceCommand::Restart] {
            let refusal = setup.run(command, false, &host).unwrap_err();
            assert_eq!(
                refusal.kind(),
                UseCaseErrorKind::Environment(EnvironmentReason::Unavailable)
            );
            assert!(refusal.to_string().contains("ordinary user"));
        }
        assert_eq!(host.spawned.get(), 1);
        assert!(host.soft_stops.borrow().is_empty());
        assert!(host.hard_stops.borrow().is_empty());
        assert_eq!(
            setup.run(ServiceCommand::Status, false, &host).unwrap().pid,
            started.pid
        );
    }

    #[test]
    fn a_base_without_a_managed_server_is_refused() {
        let mut setup = setup();
        setup.config.infobase.standalone = None;
        let host = Host::default();
        assert_eq!(
            setup
                .run(ServiceCommand::Status, false, &host)
                .unwrap_err()
                .kind(),
            UseCaseErrorKind::Validation
        );
    }

    #[test]
    fn a_foreign_server_over_the_same_base_is_named_and_left_alone() {
        let setup = setup();
        let host = Host::default();
        let db_path = setup
            .config
            .infobase
            .standalone
            .as_ref()
            .unwrap()
            .managed
            .as_ref()
            .unwrap()
            .db_path
            .clone()
            .unwrap();
        host.foreign.borrow_mut().extend([
            (
                30118,
                format!("ibsrv.exe \"--db-path={}x\"", db_path.display()),
            ),
            (
                30117,
                format!("ibsrv.exe \"--db-path={}\" --name=other", db_path.display()),
            ),
        ]);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::WorkspaceBusy);
        assert!(refused.to_string().contains("30117"), "{refused}");
        assert_eq!(host.spawned.get(), 0);
        let status = setup.run(ServiceCommand::Status, false, &host).unwrap();
        assert_eq!(status.state, ServiceState::Foreign);
        assert_eq!(status.occupant_pid, Some(30117));
        let stop = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stop.action, ServiceAction::NothingToStop);
        assert!(host.soft_stops.borrow().is_empty());
    }

    #[test]
    fn a_crashed_start_with_a_live_server_is_taken_over_and_the_record_becomes_running() {
        let setup = setup();
        let host = Host::default();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let mut record: ServiceRecord = read_json(&setup.paths().record()).unwrap();
        record.state = RecordState::Starting;
        record.starter = Some((900, 5));
        write_json(&setup.paths().record(), &record).unwrap();
        // A crash before publishing a moved port block leaves the old pins behind.
        let mut old: StandalonePins = read_json(&setup.paths().pins()).unwrap();
        old.ports = ServerPorts::from_first(record.port + 100);
        write_json(&setup.paths().pins(), &old).unwrap();
        let expected = ServerPorts::from_first(record.port);
        for preview in [true, false] {
            let status = setup.run(ServiceCommand::Start, preview, &host).unwrap();
            assert_eq!(status.http, Some(expected.http_url()));
        }
        let again = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(again.action, ServiceAction::AlreadyRunning);
        assert_eq!(again.gate, Some(expected.gate()));
        let written: ServiceRecord = read_json(&setup.paths().record()).unwrap();
        assert_eq!(written.state, RecordState::Running);
        assert_eq!(host.spawned.get(), 1);
    }

    #[test]
    fn restart_stops_and_starts_the_server_on_the_same_ports() {
        let setup = setup();
        let host = Host::default();
        let first = setup.run(ServiceCommand::Start, false, &host).unwrap();
        let again = setup.run(ServiceCommand::Restart, false, &host).unwrap();
        assert_eq!(again.action, ServiceAction::Started);
        assert_eq!(again.stopped_pid, Some(PID));
        assert_eq!(first.connection, again.connection);
        assert_eq!(host.spawned.get(), 2);
    }

    /// Сервер над базой в PostgreSQL, которого поднимает раннер.
    fn over_postgres() -> Setup {
        let mut setup = setup();
        let build = setup._root.path().join("pg");
        std::fs::create_dir_all(build.join("bin")).unwrap();
        std::fs::write(
            build
                .join("bin")
                .join(format!("pg_ctl{}", std::env::consts::EXE_SUFFIX)),
            "",
        )
        .unwrap();
        setup.config.tools.postgres.path = Some(build);
        setup.config.infobase.dbms = Some(crate::config::model::InfobaseDbmsConfig {
            managed: Some(crate::config::model::ManagedDbmsConfig::default()),
            name: Some("demo_data".to_owned()),
            ..Default::default()
        });
        let standalone = setup.config.infobase.standalone.as_mut().unwrap();
        standalone.managed.as_mut().unwrap().db_path = None;
        setup
    }

    fn dbms_record(setup: &Setup) -> ServiceRecord {
        let paths = ServicePaths::new(&setup.config.local_dir(), "origin", StandService::Postgres);
        read_json(&paths.record()).expect("the record of the PostgreSQL")
    }

    fn run_dbms(
        setup: &Setup,
        host: &Host,
        command: ServiceCommand,
    ) -> crate::domain::dbms::DbmsResult {
        super::super::run_dbms(
            &ExecutionContext::cli(CommandName::DbmsStart),
            &setup.config,
            command,
            false,
            &Runner { host },
            host,
        )
        .map_err(|failure| failure.error)
        .unwrap()
    }

    #[test]
    fn a_dbms_server_starts_over_its_database_with_the_password_on_stdin() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let args = host.last_args.borrow();
        assert!(
            args.iter().any(|arg| arg == "--dbms=PostgreSQL"),
            "{args:?}"
        );
        assert!(
            args.iter().any(|arg| arg == "--db-name=demo_data"),
            "{args:?}"
        );
        assert!(args.iter().any(|arg| arg == "-W"), "{args:?}");
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("--data=") && arg.contains("standalone")),
            "{args:?}"
        );
        let stdin = host.last_stdin.borrow().clone().expect("the password");
        assert!(!args.iter().any(|arg| arg.contains(&stdin)), "{args:?}");
    }

    #[test]
    fn a_new_block_keeps_clear_of_the_port_of_the_runners_postgres() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        let old = pinned(&setup);
        // PostgreSQL закреплён на порту блока, который перебор взял бы первым.
        let next = super::super::port_offsets(setup.paths().root())
            .map(ServerPorts::from_first)
            .find(|ports| !ports.overlaps(old))
            .unwrap();
        let dbms = ServicePaths::new(&setup.config.local_dir(), "origin", StandService::Postgres);
        let dbms_port = next.direct + 4;
        write_json(
            &dbms.pins(),
            &crate::platform::service_record::PinnedPorts { port: dbms_port },
        )
        .unwrap();
        host.listeners.borrow_mut().insert(old.direct, 555);
        let moved = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(moved.previous_port, Some(old.direct));
        assert_eq!(dbms_record(&setup).port, dbms_port);
        let new = pinned(&setup);
        assert!(!new.all().any(|port| port == dbms_port), "{new:?}");
    }

    #[test]
    fn a_foreign_server_over_the_same_database_is_found_by_its_keys() {
        let setup = over_postgres();
        let host = Host::default();
        super::super::run_dbms(
            &ExecutionContext::cli(CommandName::DbmsStart),
            &setup.config,
            ServiceCommand::Start,
            false,
            &Runner { host: &host },
            &host,
        )
        .map_err(|failure| failure.error)
        .unwrap();
        let pins: crate::platform::service_record::PinnedPorts = read_json(
            &ServicePaths::new(&setup.config.local_dir(), "origin", StandService::Postgres).pins(),
        )
        .unwrap();
        host.foreign.borrow_mut().extend([
            (
                30118,
                format!("ibsrv.exe \"--db-server=127.0.0.1 port={}\" --db-name=other", pins.port),
            ),
            (
                30117,
                format!("ibsrv.exe --dbms=PostgreSQL \"--db-server=127.0.0.1 port={}\" --db-name=demo_data -W", pins.port),
            ),
        ]);
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::WorkspaceBusy);
        assert!(refused.to_string().contains("30117"), "{refused}");
        assert_eq!(host.spawned.get(), 0, "no second server");
    }

    #[test]
    fn a_server_over_a_missing_database_names_infobase_create() {
        let setup = over_postgres();
        let host = Host::default();
        let refused = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::Validation);
        assert!(refused.to_string().contains("infobase create"), "{refused}");
        assert_eq!(host.spawned.get(), 0);
        assert!(
            !setup.paths().record().exists(),
            "a refusal leaves no record"
        );
        assert!(
            host.processes.borrow().is_empty(),
            "the step PostgreSQL is stopped"
        );
    }

    #[test]
    fn creating_over_an_existing_database_is_refused() {
        let setup = over_postgres();
        let host = Host::default();
        run_dbms(&setup, &host, ServiceCommand::Start);
        host.database_exists.set(true);
        let refused = create_base(
            &ExecutionContext::cli(CommandName::Init),
            &setup.config,
            PathBuf::from("ibcmd.exe"),
            false,
            &Runner { host: &host },
            &host,
        )
        .unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::Validation);
        assert!(refused.to_string().contains("already exists"), "{refused}");
        assert!(
            refused.to_string().contains("dbms status"),
            "the way out: {refused}"
        );
    }

    #[test]
    fn creating_without_the_postgres_names_dbms_start() {
        let setup = over_postgres();
        let host = Host::default();
        let refused = create_base(
            &ExecutionContext::cli(CommandName::Init),
            &setup.config,
            PathBuf::from("ibcmd.exe"),
            false,
            &Runner { host: &host },
            &host,
        )
        .unwrap_err();
        assert!(refused.to_string().contains("dbms start"), "{refused}");
    }

    #[test]
    fn a_server_step_postgres_stops_with_its_server() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert!(!dbms_record(&setup).explicit);
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_pid, Some(PID));
        assert_eq!(stopped.stopped_dbms_pid, Some(PG_PID));
        assert!(host.processes.borrow().is_empty());
    }

    #[test]
    fn an_explicit_postgres_outlives_its_server() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        run_dbms(&setup, &host, ServiceCommand::Start);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_dbms_pid, None);
        assert!(host.processes.borrow().contains_key(&PG_PID));
    }

    #[test]
    fn a_later_dbms_start_makes_a_step_postgres_explicit() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        run_dbms(&setup, &host, ServiceCommand::Start);
        assert!(dbms_record(&setup).explicit);
        setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert!(host.processes.borrow().contains_key(&PG_PID));
    }

    #[test]
    fn restart_leaves_the_postgres_alone() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        setup.run(ServiceCommand::Restart, false, &host).unwrap();
        assert_eq!(host.pg_stops.get(), 0);
    }

    #[test]
    fn a_failed_server_stops_only_what_this_command_raised() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        host.exits_at_once.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert!(
            host.processes.borrow().is_empty(),
            "the step PostgreSQL is stopped"
        );

        let host = Host::default();
        host.database_exists.set(true);
        host.exits_at_once.set(true);
        run_dbms(&setup, &host, ServiceCommand::Start);
        setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert!(
            host.processes.borrow().contains_key(&PG_PID),
            "the explicit one stays"
        );
    }

    #[test]
    fn a_crashed_server_still_takes_its_step_postgres_down() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        host.processes.borrow_mut().remove(&PID);
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.action, ServiceAction::NothingToStop);
        assert_eq!(stopped.stopped_dbms_pid, Some(PG_PID));
    }

    #[test]
    fn a_fallen_postgres_under_a_live_server_is_named_and_comes_back_explicit_on_its_port() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let port = dbms_record(&setup).port;
        host.processes.borrow_mut().remove(&PG_PID);
        host.listeners.borrow_mut().retain(|_, pid| *pid != PG_PID);
        let status = run_dbms(&setup, &host, ServiceCommand::Status);
        assert_eq!(status.state, ServiceState::NotRunning);
        assert!(status.stale_record, "the fall is named");
        let started = run_dbms(&setup, &host, ServiceCommand::Start);
        assert_eq!(started.action, ServiceAction::Started);
        let record = dbms_record(&setup);
        assert_eq!(record.port, port, "the same port");
        assert!(record.explicit, "dbms start makes it explicit");
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_dbms_pid, None);
        assert!(host.processes.borrow().contains_key(&PG_PID));
    }

    #[test]
    fn after_a_reboot_the_server_starts_again_with_its_postgres_as_a_step() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        let port = dbms_record(&setup).port;
        host.processes.borrow_mut().clear();
        host.listeners.borrow_mut().clear();
        let started = setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert_eq!(started.action, ServiceAction::Started);
        assert!(started.stale_record);
        let record = dbms_record(&setup);
        assert_eq!(record.port, port);
        assert!(!record.explicit, "this start raised it as its step");
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_dbms_pid, Some(PG_PID));
    }

    #[test]
    fn after_a_reboot_an_explicit_postgres_raised_by_the_server_becomes_its_step() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        run_dbms(&setup, &host, ServiceCommand::Start);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert!(dbms_record(&setup).explicit);
        host.processes.borrow_mut().clear();
        host.listeners.borrow_mut().clear();
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        assert!(!dbms_record(&setup).explicit, "standalone start raised it");
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_dbms_pid, Some(PG_PID));
    }

    #[test]
    fn a_cancelled_start_over_postgres_stops_the_server_and_the_postgres_it_raised() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        host.never_ready.set(true);
        let token = tokio_util::sync::CancellationToken::new();
        host.cancel_on_server.replace(Some(token.clone()));
        let context = ExecutionContext::cli(CommandName::StandaloneStart).with_cancellation(token);
        let error = setup
            .run_in(&context, ServiceCommand::Start, false, &host)
            .unwrap_err();
        assert!(
            matches!(error.kind(), UseCaseErrorKind::Cancelled(_)),
            "{error}"
        );
        assert!(
            host.processes.borrow().is_empty(),
            "{:?}",
            host.processes.borrow()
        );
    }

    #[test]
    fn a_server_that_does_not_stop_keeps_its_record_and_its_postgres_and_a_repeat_goes_on() {
        let setup = over_postgres();
        let host = Host::default();
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();
        host.ignores_soft_stop.set(true);
        host.immortal.set(true);
        let refused = setup.run(ServiceCommand::Stop, false, &host).unwrap_err();
        assert!(refused.to_string().contains(&PID.to_string()), "{refused}");
        assert!(
            setup.paths().record().exists(),
            "the record names the live server"
        );
        assert!(
            host.processes.borrow().contains_key(&PG_PID),
            "its database stays"
        );
        host.immortal.set(false);
        let stopped = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(stopped.stopped_pid, Some(PID));
        assert_eq!(stopped.stopped_dbms_pid, Some(PG_PID));
        assert!(host.processes.borrow().is_empty());
    }

    #[test]
    fn an_unidentified_new_server_keeps_its_pid_and_its_postgres() {
        let setup = over_postgres();
        let host = Host::default();
        host.require_exit_evidence.set(true);
        host.database_exists.set(true);
        host.identity_hidden.set(true);
        let error = setup.run(ServiceCommand::Start, false, &host).unwrap_err();
        assert!(error.to_string().contains("could not identify"), "{error}");
        let record = setup.paths().own_record().expect("the starting record");
        assert_eq!(record.pid, Some(PID));
        assert!(host.processes.borrow().contains_key(&PG_PID));
        assert!(host.soft_stops.borrow().is_empty());
        assert!(host.hard_stops.borrow().is_empty());
    }

    #[test]
    fn an_unverified_server_exit_keeps_the_record_and_its_postgres() {
        let setup = over_postgres();
        let host = Host::default();
        host.require_exit_evidence.set(true);
        host.database_exists.set(true);
        setup.run(ServiceCommand::Start, false, &host).unwrap();

        host.ignores_soft_stop.set(true);
        host.immortal.set(true);
        host.lose_identity_on_stop.set(true);
        let refusal = setup.run(ServiceCommand::Stop, false, &host).unwrap_err();
        assert!(refusal.to_string().contains("did not stop"), "{refusal}");
        assert!(setup.paths().record().is_file());
        assert!(host.processes.borrow().contains_key(&PG_PID));

        // A retry must not clear a record for a PID that still cannot be inspected.
        let refusal = setup.run(ServiceCommand::Stop, false, &host).unwrap_err();
        assert!(refusal.to_string().contains("cannot confirm"), "{refusal}");
        assert!(setup.paths().record().is_file());
        assert!(host.processes.borrow().contains_key(&PG_PID));

        host.identity_hidden.set(false);
        host.processes.borrow_mut().get_mut(&PID).unwrap().image = "another-program".to_owned();
        let refusal = setup.run(ServiceCommand::Stop, false, &host).unwrap_err();
        assert!(refusal.to_string().contains("cannot confirm"), "{refusal}");
        host.processes.borrow_mut().get_mut(&PID).unwrap().image = image();

        host.machine_unavailable.set(true);
        let refusal = setup.run(ServiceCommand::Stop, false, &host).unwrap_err();
        assert!(refusal.to_string().contains("cannot confirm"), "{refusal}");
        let record_path = setup.paths().record();
        let saved = std::fs::read(&record_path).unwrap();
        std::fs::write(&record_path, b"{").unwrap();
        let refusal = setup.run(ServiceCommand::Stop, false, &host).unwrap_err();
        assert!(refusal.to_string().contains("cannot read"), "{refusal}");
        assert!(host.processes.borrow().contains_key(&PG_PID));
        assert!(!host.hard_stops.borrow().contains(&PID));

        std::fs::write(&record_path, saved).unwrap();
        host.machine_unavailable.set(false);
        host.end(PID);
        let result = setup.run(ServiceCommand::Stop, false, &host).unwrap();
        assert_eq!(result.stopped_dbms_pid, Some(PG_PID));
        assert!(!setup.paths().record().exists());
    }

    #[test]
    fn a_database_is_created_by_ibcmd_without_a_server_config() {
        let setup = over_postgres();
        let host = Host::default();
        super::super::run_dbms(
            &ExecutionContext::cli(CommandName::DbmsStart),
            &setup.config,
            ServiceCommand::Start,
            false,
            &Runner { host: &host },
            &host,
        )
        .map_err(|failure| failure.error)
        .unwrap();
        host.calls.borrow_mut().clear();
        let mut config = setup.config.clone();
        config.infobase.dbms.as_mut().unwrap().locale = Some("ru".to_owned());
        let message = create_base(
            &ExecutionContext::cli(CommandName::Init),
            &config,
            PathBuf::from("ibcmd.exe"),
            false,
            &Runner { host: &host },
            &host,
        )
        .unwrap();
        assert!(message.contains("demo_data"), "{message}");
        let calls = host.calls.borrow();
        let create = calls
            .iter()
            .find(|args| args.iter().any(|arg| arg == "--create-database"))
            .expect("infobase create");
        assert!(create.iter().any(|arg| arg == "--locale=ru"), "{create:?}");
        assert!(
            !calls.iter().flatten().any(|arg| arg == "init"),
            "{calls:?}"
        );
        assert!(!setup.paths().root().join("passfile").exists());
        assert!(
            !ServicePaths::new(&setup.config.local_dir(), "origin", StandService::Postgres)
                .passfile()
                .exists(),
            "the second copy of the password is gone"
        );
    }

    /// Стенд базы в общем `localPath` принадлежит другому проекту: команды автономного сервера и
    /// `infobase create` его базы в СУБД отказывают `workspace_busy`, называя тот проект, и
    /// ничего не поднимают (`INV.PLATFORM.A-SERVICE-IS-TOLD-APART-BY-ITS-IDENTITY`).
    #[test]
    fn the_server_and_its_base_refuse_the_stand_of_another_project() {
        let first = over_postgres();
        ServicePaths::new(
            &first.config.local_dir(),
            "origin",
            StandService::Standalone,
        )
        .prepare()
        .unwrap();
        let mut second = over_postgres();
        second.config.local_path = first.config.local_path.clone();
        let host = Host::default();
        let project = first.config.base_path.display().to_string();
        for command in [
            ServiceCommand::Start,
            ServiceCommand::Status,
            ServiceCommand::Stop,
            ServiceCommand::Restart,
        ] {
            let refused = second.run(command, false, &host).unwrap_err();
            assert_eq!(refused.kind(), UseCaseErrorKind::WorkspaceBusy, "{refused}");
            assert!(
                refused.to_string().contains(&project),
                "{command:?}: {refused}"
            );
        }
        let refused = create_base(
            &ExecutionContext::cli(CommandName::Init),
            &second.config,
            PathBuf::from("ibcmd.exe"),
            false,
            &Runner { host: &host },
            &host,
        )
        .unwrap_err();
        assert_eq!(refused.kind(), UseCaseErrorKind::WorkspaceBusy, "{refused}");
        assert!(refused.to_string().contains(&project), "{refused}");
        assert_eq!(host.spawned.get(), 0);
        assert!(host.calls.borrow().is_empty());
        assert!(!first.paths().pins().exists());
    }
}
