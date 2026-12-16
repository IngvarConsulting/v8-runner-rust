//! Запись о процессе раннера, который переживает команду: служба стенда под
//! `localPath/infobases/<база>/managed/<служба>/` или процесс в другом каталоге-корне, например
//! в каталоге состояния учётной записи ОС. Единственный носитель такой записи: её вид, чтение,
//! атомарная замена и опознание своего процесса.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::platform::agent::host_key_fingerprint;
use crate::platform::ibsrv::ServerPorts;
use crate::platform::ragent::ClusterPorts;
use crate::platform::service::{process_facts, ProcessFacts};
use crate::support::fs::write_file_atomically;
use crate::support::local_dir::LocalDir;
use crate::support::machine::{machine_hash, machine_id};
use crate::support::path::{compared_path, snapshot_path_identity};

/// Служба стенда базы. Единственный владелец имён их каталогов под
/// `localPath/infobases/<база>/managed/`: имя пишется только здесь.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandService {
    Postgres,
    Standalone,
    Cluster,
    Ras,
    Web,
    /// Сервер отладки `dbgs` автономного сервера, поднятого с `--debug`.
    StandaloneDebug,
}

impl StandService {
    /// Все службы стенда: их обходят тесты.
    #[cfg(test)]
    pub const ALL: [Self; 6] = [
        Self::Postgres,
        Self::Standalone,
        Self::Cluster,
        Self::Ras,
        Self::Web,
        Self::StandaloneDebug,
    ];

    /// Имя каталога службы, её журнала и слово, которым её называет ответ.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Standalone => "standalone",
            Self::Cluster => "cluster",
            Self::Ras => "ras",
            Self::Web => "web",
            Self::StandaloneDebug => "standalone-debug",
        }
    }
}

impl std::fmt::Display for StandService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Метка владельца стенда базы: `managed/owner.json`. Её заводит первая служба стенда, и она
/// переживает `stop` и перезагрузку, в отличие от записи о процессе.
const OWNER_FILE: &str = "owner.json";

/// Каталог служб стенда базы под `localPath`.
fn managed_of(local: &LocalDir, infobase: &str) -> PathBuf {
    local
        .path()
        .join("infobases")
        .join(infobase)
        .join("managed")
}

/// Отпечаток пути в том виде, в каком его сравнивают проверки каталогов раннера.
fn path_identity(path: &Path) -> String {
    snapshot_path_identity(&compared_path(path))
}

/// Место стенда или службы: отпечатки каталога `root` и проекта и сам проект.
fn location_of(root: &Path, local: &LocalDir) -> ServiceLocation {
    ServiceLocation {
        root_identity: path_identity(root),
        project_identity: path_identity(local.project()),
        project: local.project().display().to_string(),
    }
}

/// Проект, которому принадлежит стенд в каталоге `managed`, если это другой проект того же
/// каталога: `localPath` общий. Метка из другого каталога — копия, она ничего не значит.
fn other_owner(managed: &Path, local: &LocalDir) -> Option<String> {
    let expected = location_of(managed, local);
    let written = read_json::<ServiceLocation>(&managed.join(OWNER_FILE))?;
    (written.root_identity == expected.root_identity
        && written.project_identity != expected.project_identity)
        .then_some(written.project)
}

/// Стенд базы в общем `localPath` принадлежит другому проекту: команды этого проекта его не
/// трогают (`INV.PLATFORM.A-SERVICE-IS-TOLD-APART-BY-ITS-IDENTITY`). Единственный текст этого
/// отказа: его говорят и команды стенда, и загрузчик настроек рабочей команды.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandOfAnotherProject {
    pub infobase: String,
    pub local_path: PathBuf,
    pub project: String,
}

impl std::fmt::Display for StandOfAnotherProject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the stand of '{}' under localPath '{}' belongs to the project '{}': this localPath is shared, and the stand is left alone; give this project its own localPath",
            self.infobase,
            self.local_path.display(),
            self.project
        )
    }
}

impl std::error::Error for StandOfAnotherProject {}

/// Принадлежит ли стенд объявленной базы другому проекту. Ответ не зависит от того, работают ли
/// его службы: метка владельца переживает `stop`.
pub fn stand_of_another_project(local: &LocalDir, infobase: &str) -> Option<StandOfAnotherProject> {
    other_owner(&managed_of(local, infobase), local).map(|project| StandOfAnotherProject {
        infobase: infobase.to_owned(),
        local_path: local.path().to_path_buf(),
        project,
    })
}

/// Где живёт служба: каталог `<корень>/<служба>/` с записью, журналом и данными.
#[derive(Debug, Clone)]
pub struct ServicePaths {
    managed: PathBuf,
    root: PathBuf,
    service: String,
    /// `localPath`, которому принадлежит служба стенда; у процесса под другим корнем его нет.
    local: Option<LocalDir>,
}

/// Где записана служба стенда: отпечатки канонического пути её каталога и каталога проекта и
/// сам каталог проекта, чтобы его назвать (`INV.PLATFORM.A-SERVICE-IS-TOLD-APART-BY-ITS-IDENTITY`).
///
/// Другой каталог службы — запись скопирована вместе с `.local`: она устаревшая, а сервер из неё
/// чужой. Тот же каталог при другом проекте — `localPath` общий у двух проектов: запись живая и
/// чужая, её не трогают ([`ServicePaths::another_project`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceLocation {
    pub root_identity: String,
    pub project_identity: String,
    pub project: String,
}

impl ServicePaths {
    /// Служба объявленной базы под `localPath/infobases/<база>/managed/`.
    pub fn new(local: &LocalDir, infobase: &str, service: StandService) -> Self {
        let mut paths = Self::under(&managed_of(local, infobase), service.name());
        paths.local = Some(local.clone());
        paths
    }

    /// Служба под другим корнем: каталог службы — `<managed>/<service>/`, соседние службы
    /// лежат рядом с ним.
    pub fn under(managed: &Path, service: &str) -> Self {
        Self {
            managed: managed.to_path_buf(),
            root: managed.join(service),
            service: service.to_owned(),
            local: None,
        }
    }

    /// Соседняя служба той же базы: сервер над этой СУБД.
    pub fn sibling(&self, service: StandService) -> Self {
        let mut sibling = Self::under(&self.managed, service.name());
        sibling.local = self.local.clone();
        sibling
    }

    /// Место, которое записывает и сверяет служба стенда; `None` — у процесса под другим
    /// корнем.
    pub fn location(&self) -> Option<ServiceLocation> {
        Some(location_of(&self.root, self.local.as_ref()?))
    }

    /// Запись о службе, если она записана здесь: по копии из чужого `localPath` или проекта
    /// раннер ничего не снимает.
    pub fn own_record(&self) -> Option<ServiceRecord> {
        self.read_own_record().ok().flatten()
    }

    /// Like `own_record`, but distinguishes an unreadable record from an absent or foreign one.
    pub(crate) fn read_own_record(&self) -> std::io::Result<Option<ServiceRecord>> {
        match read_json_checked(&self.record()) {
            Ok(record) => Ok(Some(record).filter(|record| self.wrote(record))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Записана ли запись здесь: у службы стенда место в записи совпало с её местом.
    fn wrote(&self, record: &ServiceRecord) -> bool {
        match self.location() {
            Some(location) => record.location.as_ref().is_some_and(|written| {
                written.root_identity == location.root_identity
                    && written.project_identity == location.project_identity
            }),
            None => true,
        }
    }

    #[cfg(test)]
    pub fn managed(&self) -> &Path {
        &self.managed
    }
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn passfile(&self) -> PathBuf {
        self.root.join("passfile")
    }
    pub fn host_key(&self) -> PathBuf {
        self.root.join("host-key")
    }
    pub fn staged_data(&self) -> PathBuf {
        self.root.join("data.staged")
    }
    pub fn password(&self) -> PathBuf {
        self.root.join("password")
    }
    pub fn log(&self) -> PathBuf {
        self.root.join(format!("{}.log", self.service))
    }
    pub fn record(&self) -> PathBuf {
        self.root.join("record.json")
    }
    pub fn pins(&self) -> PathBuf {
        self.root.join("ports.json")
    }
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Запись соседней службы той же базы: сервера над этой СУБД. Нужна только тестам: команды
    /// находят соседей по записям каталога `managed`.
    #[cfg(test)]
    pub fn sibling_record(&self, service: StandService) -> PathBuf {
        self.managed.join(service.name()).join("record.json")
    }

    /// Каталог службы. Служба стенда — первый писатель в `localPath`: каталог заводит
    /// [`LocalDir::prepare`] вместе со своим `.gitignore`, а стенд получает метку владельца —
    /// этот проект. Метку другого проекта того же каталога не перезаписывает, это отказ; метку,
    /// скопированную из другого каталога, заменяет своей.
    pub fn prepare(&self) -> std::io::Result<()> {
        let Some(local) = &self.local else {
            return std::fs::create_dir_all(&self.root);
        };
        local.prepare()?;
        if let Some(project) = other_owner(&self.managed, local) {
            return Err(std::io::Error::other(format!(
                "the stand belongs to the project '{project}'"
            )));
        }
        std::fs::create_dir_all(&self.root)?;
        let owner = location_of(&self.managed, local);
        let marker = self.managed.join(OWNER_FILE);
        if read_json::<ServiceLocation>(&marker).as_ref() != Some(&owner) {
            write_json(&marker, &owner)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecordState {
    Starting,
    Running,
}

/// Запись о запущенной службе. Читатель видит её целиком: замена атомарна.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServiceRecord {
    pub state: RecordState,
    pub pid: Option<u32>,
    pub started: Option<u64>,
    pub image: Option<String>,
    pub machine: Option<String>,
    /// Раннер, записавший `starting`: pid и время старта. Он умер — запись больше не верна.
    #[serde(default)]
    pub starter: Option<(u32, u64)>,
    pub port: u16,
    pub explicit: bool,
    /// Каталог утилит: `status` и `stop` работают, даже если `tools.postgres.path` уже не объявлен.
    pub bin: PathBuf,
    pub version: Option<String>,
    /// Живой агент Конфигуратора, которого держит этот процесс-сторож: у служб стенда его нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<LiveAgentFacts>,
    /// Где записана служба стенда ([`ServicePaths::location`]). У записи сторожа агента его нет;
    /// у записи службы стенда без него место неизвестно, и она считается устаревшей.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<ServiceLocation>,
}

/// Что запись сторожа говорит о его агенте: по этому команда находит агента и сверяет, тот ли
/// он (`INV.PLATFORM.A-LIVE-AGENT-IS-TOLD-APART-BY-ITS-RECORD`). «Занят» здесь нет: это знает
/// и отвечает по `status` только сторож.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveAgentFacts {
    /// Номер процесса агента; `None` — платформа его не назвала.
    pub pid: Option<u32>,
    /// Время старта процесса агента в единицах системы ([`ProcessFacts::started`]).
    pub started: Option<u64>,
    /// Отпечаток ключа хоста, на котором закреплена сессия сторожа.
    pub fingerprint: Option<String>,
    /// Канал сторожа: имя именованного канала Windows или путь сокета Unix.
    pub channel: String,
    /// Путь базы в каноническом виде: по нему находят живых агентов одной базы.
    pub infobase: String,
    /// `workPath` рабочей копии, которая подняла агента: его называет ожидание `agent hold` на
    /// пределе. У записи прежней версии его нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_path: Option<String>,
}

/// Закреплённые порты живут отдельно от записи о запущенной службе: её снятие и замена их не
/// отменяют (`INV.PLATFORM.MANAGED-PORTS-ARE-PINNED`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinnedPorts {
    pub port: u16,
}

/// Закреплённое автономного сервера: блок портов, поднят ли он с сервером отладки и имя, с
/// которым поднят. Блок лежит в корне файла (`flatten`), поэтому закреплённое прежних версий —
/// голый `ServerPorts` — читается без отладки, а читатели одного блока читают и новое.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StandalonePins {
    #[serde(flatten)]
    pub ports: ServerPorts,
    /// `standalone start --debug`: признак держится до `--no-debug`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub debug: bool,
    /// Имя базы в сервере (`--name`): под ним отладчик видит её цели.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Закреплённое кластера: порты, каталог реестра и создана ли в нём база. Признак базы живёт с
/// реестром: новый реестр (`cluster start --new-regport`) получает его только после регистрации.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClusterPins {
    pub ports: ClusterPorts,
    /// Имя каталога реестра под `managed/cluster/`.
    pub registry: String,
    #[serde(default)]
    pub registered: bool,
    /// Идёт перенос в новый реестр (`--new-regport`): прежний ещё не удалён. Прерванный перенос
    /// откатывает следующий `cluster start`, а рабочие команды такой кластер не видят.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<PreviousRegistry>,
    /// Агент поднимается с сервером отладки (`cluster start --debug`). Признак переживает
    /// `stop` и `restart`, пока его не снимет `--no-debug`. Закреплённое без него — кластер без
    /// отладки.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub debug: bool,
}

/// Реестр, из которого идёт перенос.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreviousRegistry {
    pub ports: ClusterPorts,
    pub registry: String,
    pub registered: bool,
}

/// Работающий свой кластер объявленной базы. Посреди переноса реестра его нет.
pub fn running_cluster(local: &LocalDir, infobase: &str) -> Option<ClusterPins> {
    let paths = ServicePaths::new(local, infobase, StandService::Cluster);
    let machine = stand_machine_fingerprint();
    let observed = observe_service(&paths, machine.as_deref(), &process_facts, &|record| {
        adopt_recorded_pid(record, &process_facts, machine.as_deref())
    });
    let Observed::Own(_) = observed else {
        return None;
    };
    read_json::<ClusterPins>(&paths.pins()).filter(|pins| pins.previous.is_none())
}

/// RAS живого кластера этой копии. Записи без собственного слушателя не дают адреса.
pub fn running_ras(local: &LocalDir, infobase: &str) -> Option<ServiceRecord> {
    running_cluster(local, infobase)?;
    let paths = ServicePaths::new(local, infobase, StandService::Ras);
    let machine = stand_machine_fingerprint();
    paths.own_record().filter(|record| {
        adopt_recorded_pid(record, &process_facts, machine.as_deref())
            && record
                .pid
                .is_some_and(|pid| crate::platform::service::listens_on(pid, record.port))
    })
}

/// Работает ли своя служба PostgreSQL этой базы.
pub fn running_postgres(local: &LocalDir, infobase: &str) -> bool {
    let paths = ServicePaths::new(local, infobase, StandService::Postgres);
    record_names_own_process(
        &paths,
        stand_machine_fingerprint().as_deref(),
        &process_facts,
    )
}

/// Запись называет живой свой процесс. Единственная такая проверка вне `observe_service`: ею
/// отказывают, пока работает другая служба (`one-server-owns-a-database`, `dbms stop`). Запись
/// `starting` без pid процесса не называет.
pub fn record_names_own_process(
    paths: &ServicePaths,
    machine: Option<&str>,
    facts: &dyn Fn(u32) -> Option<ProcessFacts>,
) -> bool {
    paths
        .own_record()
        .is_some_and(|record| adopt_recorded_pid(&record, facts, machine))
}

/// Отпечаток машины в записи хранителя живого агента: её формат прежний. Записи служб стенда
/// пишут и читают [`stand_machine_fingerprint`].
pub fn machine_fingerprint() -> Option<String> {
    Some(machine_hash(&machine_id()?))
}

/// Отпечаток машины в записях служб стенда — единственный, которым их пишут и читают. На Linux
/// время старта процесса считается от загрузки, поэтому в отпечаток входит `boot_id`.
pub fn stand_machine_fingerprint() -> Option<String> {
    let machine = machine_id()?;
    #[cfg(target_os = "linux")]
    {
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let boot = boot.trim();
        if boot.is_empty() {
            return None;
        }
        Some(machine_hash(&format!("{machine}:{boot}")))
    }
    #[cfg(not(target_os = "linux"))]
    Some(machine_hash(&machine))
}

/// Сервер, который поднял раннер этой копии, как его видят остальные команды.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningServer {
    #[cfg(target_os = "macos")]
    pub pid: u32,
    pub ports: ServerPorts,
    pub host_fingerprint: Option<String>,
}

/// Служба, как её видят запись и система.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    Nothing,
    /// Запись есть, но процесса из неё нет.
    Stale,
    /// Её прямо сейчас поднимает живой раннер.
    Starting(ServiceRecord),
    Own(ServiceRecord),
}

/// Единственное чтение записи о службе. `adopt` решает судьбу записи `starting`, чей раннер умер:
/// опознанный процесс делает её рабочей.
pub fn observe_service(
    paths: &ServicePaths,
    machine: Option<&str>,
    facts: &dyn Fn(u32) -> Option<ProcessFacts>,
    adopt: &dyn Fn(&mut ServiceRecord) -> bool,
) -> Observed {
    let Some(mut record) = read_json::<ServiceRecord>(&paths.record()) else {
        return Observed::Nothing;
    };
    // Запись из другого места — копия чужого стенда: её процесс не наш, что бы он ни делал.
    if !paths.wrote(&record) {
        return Observed::Stale;
    }
    if record.state == RecordState::Starting {
        if paths.local.is_some() && record.machine.as_deref() != machine {
            return Observed::Stale;
        }
        let starter_alive = record
            .starter
            .is_some_and(|(pid, started)| facts(pid).is_some_and(|facts| facts.started == started));
        if starter_alive {
            return Observed::Starting(record);
        }
        if record.machine.as_deref() == machine && adopt(&mut record) {
            record.state = RecordState::Running;
            record.starter = None;
            return Observed::Own(record);
        }
        return Observed::Stale;
    }
    let seen = record.pid.and_then(facts);
    if record.is_own(seen.as_ref(), machine) {
        Observed::Own(record)
    } else {
        Observed::Stale
    }
}

/// `adopt` для службы, чей pid записан сразу после запуска: она своя, если всё совпало.
pub fn adopt_recorded_pid(
    record: &ServiceRecord,
    facts: &dyn Fn(u32) -> Option<ProcessFacts>,
    machine: Option<&str>,
) -> bool {
    let seen = record.pid.and_then(facts);
    record.is_own(seen.as_ref(), machine)
}

/// Работающий свой сервер объявленной базы. Адрес такой цели не объявлен, его знает только запись.
pub fn running_standalone(local: &LocalDir, infobase: &str) -> Option<RunningServer> {
    let paths = ServicePaths::new(local, infobase, StandService::Standalone);
    let machine = stand_machine_fingerprint();
    let observed = observe_service(&paths, machine.as_deref(), &process_facts, &|record| {
        adopt_recorded_pid(record, &process_facts, machine.as_deref())
    });
    let Observed::Own(record) = observed else {
        return None;
    };
    Some(RunningServer {
        #[cfg(target_os = "macos")]
        pid: record.pid?,
        ports: ServerPorts::from_record(record.port)?,
        host_fingerprint: host_key_fingerprint(&paths.host_key()),
    })
}

impl ServiceRecord {
    /// Свой ли процесс: совпали pid, время старта, образ и машина. Нет `machine_id` — чужой
    /// (`INV.PLATFORM.A-SERVICE-IS-TOLD-APART-BY-ITS-IDENTITY`).
    pub(crate) fn is_own(&self, facts: Option<&ProcessFacts>, machine: Option<&str>) -> bool {
        let (Some(facts), Some(machine)) = (facts, machine) else {
            return false;
        };
        self.machine.as_deref() == Some(machine)
            && self.started == Some(facts.started)
            && self.image.as_deref() == Some(facts.image.as_str())
    }
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    read_json_checked(path).ok()
}

fn read_json_checked<T: for<'de> Deserialize<'de>>(path: &Path) -> std::io::Result<T> {
    serde_json::from_slice(&std::fs::read(path)?).map_err(std::io::Error::other)
}

/// Заменяет файл атомарно: `INV.USE-CASES.A-SERVICE-RECORD-IS-REPLACED-ATOMICALLY`.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_file_atomically(path, |file| {
        serde_json::to_writer_pretty(file, value).map_err(std::io::Error::other)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Защита от повторения: «работает ли своя служба» решают `observe_service` и
    /// `record_names_own_process`. Наблюдение `debug-server status` сверяет точную запись через
    /// тот же `is_own` без усыновления процесса. Вызовы `adopt_recorded_pid` снаружи остаются
    /// рядом с `observe_service` (ревью #538).
    fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }

    fn source_files() -> Vec<PathBuf> {
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        files
    }

    /// Защита от повторения: запись о процессе, переживающем команду, одна. Копия носителя
    /// (`ServicePaths`, `ServiceRecord`, отпечаток машины) под стендом уже жила мёртвым файлом
    /// `managed_stand/record.rs` (#577); живой агент берёт этот носитель с другим корнем
    /// (`ServicePaths::under`), а не заводит свой. Защита сравнивает по именам: копию под другим
    /// именем она не увидит, такую ловит ревью.
    #[test]
    fn the_process_record_has_one_owner() {
        let offenders: Vec<String> = source_files()
            .iter()
            .filter(|path| !path.ends_with("platform/service_record.rs"))
            .filter(|path| {
                let text = std::fs::read_to_string(path).unwrap();
                [
                    "struct ServicePaths",
                    "struct ServiceRecord",
                    "enum RecordState",
                    "fn machine_fingerprint(",
                ]
                .iter()
                .any(|shape| text.contains(shape))
            })
            .map(|path| path.display().to_string())
            .collect();
        assert!(offenders.is_empty(), "{offenders:?}");
    }

    /// Защита от повторения: записи стенда пишутся отпечатком стенда, и читатель с отпечатком
    /// хранителя агента на Linux их не узнаёт (`running_ras` после #747). Отпечаток хранителя
    /// зовут только сам хранитель и его определение.
    #[test]
    fn only_the_agent_keeper_reads_records_with_its_fingerprint() {
        let offenders: Vec<String> = source_files()
            .iter()
            .filter(|path| {
                let shown = path.to_string_lossy().replace('\\', "/");
                !shown.contains("platform/agent_keeper/")
            })
            .flat_map(|path| {
                let text = std::fs::read_to_string(path).unwrap();
                text.lines()
                    .filter(|line| {
                        line.contains("machine_fingerprint()")
                            && !line.contains(".contains(")
                            && !line.contains("stand_machine_fingerprint()")
                            && !line.contains("fn machine_fingerprint()")
                    })
                    .map(|line| format!("{}: {}", path.display(), line.trim()))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(offenders.is_empty(), "{offenders:?}");
    }

    /// RAS кластера стенда, записанный отпечатком стенда, узнаётся читателем (`sessions`,
    /// `cluster_admin`). На Linux отпечаток стенда несёт `boot_id`, и читатель с отпечатком
    /// хранителя агента его не находил.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_ras_written_with_the_stand_fingerprint_is_the_running_ras() {
        use crate::platform::ragent::ClusterPorts;
        let dir = tempfile::tempdir().unwrap();
        let local = LocalDir::new(&dir.path().join(".local"), dir.path());
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let ras_port = listener.local_addr().unwrap().port();
        let pid = std::process::id();
        let facts = process_facts(pid).unwrap();
        let record = |paths: &ServicePaths, port: u16| ServiceRecord {
            state: RecordState::Running,
            pid: Some(pid),
            started: Some(facts.started),
            image: Some(facts.image.clone()),
            machine: stand_machine_fingerprint(),
            starter: None,
            port,
            explicit: true,
            bin: PathBuf::from("ragent"),
            version: None,
            agent: None,
            location: paths.location(),
        };
        let cluster = ServicePaths::new(&local, "origin", StandService::Cluster);
        write_json(
            &cluster.pins(),
            &ClusterPins {
                ports: ClusterPorts::from_first(24000),
                registry: "registry-24001".to_owned(),
                registered: true,
                previous: None,
                debug: false,
            },
        )
        .unwrap();
        write_json(&cluster.record(), &record(&cluster, 24000)).unwrap();
        let ras = ServicePaths::new(&local, "origin", StandService::Ras);
        write_json(&ras.record(), &record(&ras, ras_port)).unwrap();

        let found = running_ras(&local, "origin").expect("the stand's RAS is recognised");
        assert_eq!(found.port, ras_port);
        drop(listener);
    }

    #[test]
    fn only_this_module_tells_an_own_process_by_its_record() {
        let files = source_files();
        let offenders: Vec<String> = files
            .iter()
            .filter(|path| !path.ends_with("platform/service_record.rs"))
            .flat_map(|path| {
                let text = std::fs::read_to_string(path).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                lines
                    .iter()
                    .enumerate()
                    .filter(|(_, line)| line.contains("adopt_recorded_pid("))
                    .filter(|(at, _)| {
                        let from = at.saturating_sub(6);
                        !lines[from..*at]
                            .iter()
                            .any(|line| line.contains("observe_service("))
                    })
                    .map(|(at, _)| format!("{}:{}", path.display(), at + 1))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(offenders.is_empty(), "{offenders:?}");
    }

    fn record() -> ServiceRecord {
        ServiceRecord {
            state: RecordState::Running,
            pid: Some(1),
            started: Some(10),
            image: Some("postgres.exe".to_owned()),
            machine: Some("m".to_owned()),
            starter: None,
            port: 24432,
            explicit: true,
            bin: PathBuf::from("bin"),
            version: None,
            agent: None,
            location: None,
        }
    }

    fn facts(started: u64, image: &str) -> ProcessFacts {
        ProcessFacts {
            started,
            image: image.to_owned(),
        }
    }

    #[test]
    fn a_process_is_own_only_when_every_part_of_the_identity_matches() {
        let record = record();
        assert!(record.is_own(Some(&facts(10, "postgres.exe")), Some("m")));
        assert!(!record.is_own(Some(&facts(11, "postgres.exe")), Some("m")));
        assert!(!record.is_own(Some(&facts(10, "other.exe")), Some("m")));
        assert!(!record.is_own(Some(&facts(10, "postgres.exe")), Some("other")));
        assert!(!record.is_own(None, Some("m")));
    }

    #[test]
    fn a_machine_without_an_id_makes_every_process_foreign() {
        assert!(!record().is_own(Some(&facts(10, "postgres.exe")), None));
    }

    #[test]
    fn a_record_survives_the_round_trip_and_replaces_the_previous_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/record.json");
        write_json(&path, &record()).unwrap();
        let mut second = record();
        second.explicit = false;
        write_json(&path, &second).unwrap();
        assert_eq!(read_json::<ServiceRecord>(&path), Some(second));
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    fn local(dir: &Path) -> LocalDir {
        LocalDir::new(&dir.join(".local"), dir)
    }

    #[test]
    fn a_service_under_another_root_keeps_the_same_layout() {
        let dir = tempfile::tempdir().unwrap();
        let declared = ServicePaths::new(&local(dir.path()), "origin", StandService::Postgres);
        let under = ServicePaths::under(declared.managed(), "postgres");
        assert_eq!(under.record(), declared.record());
        assert_eq!(under.log(), declared.log());
        assert_eq!(
            under.sibling_record(StandService::Cluster),
            declared.sibling_record(StandService::Cluster)
        );

        let state = dir.path().join("agents");
        let agent = ServicePaths::under(&state, "0f1e");
        assert_eq!(agent.record(), state.join("0f1e").join("record.json"));
        assert_eq!(agent.host_key(), state.join("0f1e").join("host-key"));
        assert_eq!(agent.log(), state.join("0f1e").join("0f1e.log"));
    }

    /// Данные стенда лежат под `localPath`, а не под `workPath`
    /// (`INV.PLATFORM.A-MANAGED-SERVER-KEEPS-ITS-OWN-DATA-DIRECTORY`).
    #[test]
    fn a_stand_service_lives_under_the_local_path() {
        let dir = tempfile::tempdir().unwrap();
        let local = local(dir.path());
        for service in StandService::ALL {
            let paths = ServicePaths::new(&local, "origin", service);
            let root = dir
                .path()
                .join(".local")
                .join("infobases")
                .join("origin")
                .join("managed")
                .join(service.name());
            assert_eq!(paths.root(), root.as_path());
            assert_eq!(paths.data(), root.join("data"));
            assert_eq!(paths.record(), root.join("record.json"));
            assert_eq!(paths.pins(), root.join("ports.json"));
        }
    }

    /// Каталог службы заводит `localPath` со своим `.gitignore`; у `managed/` своего нет
    /// (`INV.USE-CASES.THE-LOCAL-DIRECTORY-IGNORES-ITSELF`).
    #[test]
    fn a_stand_service_prepares_the_local_directory_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ServicePaths::new(&local(dir.path()), "origin", StandService::Postgres);
        paths.prepare().unwrap();
        assert!(paths.root().is_dir());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".local").join(".gitignore")).unwrap(),
            "*
"
        );
        assert!(!paths.managed().join(".gitignore").exists());
    }

    /// Защита от повторения: имена каталогов служб стенда пишет только [`StandService`]. Список
    /// строк служб в проверке «стенд другого проекта» повторял `ServicePaths::new` (ревью #608).
    /// Защита сравнивает по виду строки: имя под другим написанием она не увидит, такое ловит
    /// ревью.
    #[test]
    fn stand_service_names_are_spelled_only_here() {
        let offenders: Vec<String> = source_files()
            .iter()
            .filter(|path| !path.ends_with("platform/service_record.rs"))
            .filter(|path| {
                let text = std::fs::read_to_string(path).unwrap();
                text.lines().any(|line| {
                    (line.contains("ServicePaths::new(")
                        || line.contains(".sibling(")
                        || line.contains("sibling_record("))
                        && ["\"postgres\"", "\"standalone\"", "\"cluster\"", "\"ras\""]
                            .iter()
                            .any(|name| line.contains(name))
                })
            })
            .map(|path| path.display().to_string())
            .collect();
        assert!(offenders.is_empty(), "{offenders:?}");
    }

    /// Стенд принадлежит проекту, который первым завёл его каталог: метка владельца переживает
    /// снятие записи о процессе. Другой проект того же `localPath` назван, его `prepare` —
    /// отказ, метка цела; копия метки в другом каталоге ничего не значит и заменяется своей.
    #[test]
    fn the_owner_of_a_stand_outlives_its_record() {
        let dir = tempfile::tempdir().unwrap();
        let own_local = local(&dir.path().join("a"));
        let own = ServicePaths::new(&own_local, "origin", StandService::Postgres);
        own.prepare().unwrap();
        assert!(!own.record().exists());
        assert_eq!(stand_of_another_project(&own_local, "origin"), None);

        let shared = LocalDir::new(&dir.path().join("a").join(".local"), &dir.path().join("c"));
        let refusal = stand_of_another_project(&shared, "origin").expect("another project");
        assert_eq!(refusal.project, dir.path().join("a").display().to_string());
        assert!(
            refusal.to_string().contains("belongs to the project"),
            "{refusal}"
        );
        let marker = own.managed().join(OWNER_FILE);
        let before = std::fs::read(&marker).unwrap();
        for service in StandService::ALL {
            assert!(ServicePaths::new(&shared, "origin", service)
                .prepare()
                .is_err());
        }
        assert_eq!(std::fs::read(&marker).unwrap(), before);
        assert!(!own.managed().join("standalone").exists());

        let copy_local = local(&dir.path().join("b"));
        let copy = ServicePaths::new(&copy_local, "origin", StandService::Postgres);
        std::fs::create_dir_all(copy.managed()).unwrap();
        std::fs::copy(&marker, copy.managed().join(OWNER_FILE)).unwrap();
        assert_eq!(
            stand_of_another_project(&copy_local, "origin"),
            None,
            "a copy is not shared"
        );
        copy.prepare().unwrap();
        assert_eq!(
            read_json::<ServiceLocation>(&copy.managed().join(OWNER_FILE)),
            Some(location_of(copy.managed(), &copy_local))
        );
    }

    /// Запись помнит своё место: в другом `localPath` или проекте она устаревшая, и её процесс,
    /// даже живой и совпавший во всём остальном, не свой.
    #[test]
    fn a_record_copied_to_another_place_names_a_foreign_process() {
        let dir = tempfile::tempdir().unwrap();
        let own = ServicePaths::new(
            &local(&dir.path().join("a")),
            "origin",
            StandService::Postgres,
        );
        own.prepare().unwrap();
        let mut written = record();
        written.location = own.location();
        write_json(&own.record(), &written).unwrap();
        let alive = |_| Some(facts(10, "postgres.exe"));
        assert!(matches!(
            observe_service(&own, Some("m"), &alive, &|_| false),
            Observed::Own(_)
        ));
        assert!(record_names_own_process(&own, Some("m"), &alive));

        // Копия `.local` в другой проект.
        let copy = ServicePaths::new(
            &local(&dir.path().join("b")),
            "origin",
            StandService::Postgres,
        );
        copy.prepare().unwrap();
        std::fs::copy(own.record(), copy.record()).unwrap();
        assert_eq!(
            observe_service(&copy, Some("m"), &alive, &|_| true),
            Observed::Stale
        );
        assert!(!record_names_own_process(&copy, Some("m"), &alive));
        assert_eq!(copy.own_record(), None);

        // Тот же `localPath`, другой проект: общий абсолютный каталог.
        let shared = LocalDir::new(&dir.path().join("a").join(".local"), &dir.path().join("c"));
        let elsewhere = ServicePaths::new(&shared, "origin", StandService::Postgres);
        assert!(!record_names_own_process(&elsewhere, Some("m"), &alive));
        assert_eq!(elsewhere.own_record(), None);

        // Запись без места у службы стенда — тоже не своя.
        let mut unplaced = written.clone();
        unplaced.location = None;
        write_json(&own.record(), &unplaced).unwrap();
        assert_eq!(
            observe_service(&own, Some("m"), &alive, &|_| true),
            Observed::Stale
        );
    }
}
