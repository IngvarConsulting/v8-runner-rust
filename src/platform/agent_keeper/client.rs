//! Клиент сторожа: находит живого агента ключа по записи в рабочей копии или поднимает сторожа,
//! открывает сессию команды (`begin` … `end`) и говорит с ним по каналу. Замок учётной записи
//! ([`Registry::lock`]) берётся на подсчёт сторожей, запись «запускается» и подъём сторожа до
//! его канала, а не на все 6–9 с подъёма агента; замок ключа ([`KeeperHome::lock`]) — только
//! на чтение и запись записи, после замка учётной записи.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::BufReader;
use tokio_util::sync::CancellationToken;

use super::channel::{connect, connect_own, Stream};
use super::protocol::{read_line, write_line, Frame, Holder, KeeperError, KeeperStatus, Request};
use super::{credentials_digest, KeeperHome, LEGACY_SERVICE};
use crate::platform::agent::{AgentError, AgentMessage, AgentReply, AtOpen, WaitPolicy};
use crate::platform::live_registry::{legacy_agents_path, Registry, RegistryLock};
use crate::platform::process::ProcessInterruptionReason;
use crate::platform::service::{process_facts, ServiceRequest, ServiceSpawnError};
use crate::platform::service_record::{
    adopt_recorded_pid, machine_fingerprint, observe_service, read_json, write_json, Observed,
    RecordState, ServiceRecord,
};

/// Что поднять агентом: всё, кроме учётных данных.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeeperLaunch {
    /// `1cv8` выбранной платформы.
    pub v8: PathBuf,
    /// Адрес базы для командной строки агента (`/F`, `/S`).
    pub infobase_args: Vec<String>,
    /// Объявленный порт агента; без него — свободный.
    pub port: Option<u16>,
    /// Объявленный ключ хоста (`tools.designer_agent.host-key`); без него — одноразовый.
    pub host_key: Option<PathBuf>,
    pub startup_timeout_ms: u64,
    /// Путь базы в каноническом виде: он идёт в запись агента.
    pub infobase: String,
    /// `workPath` рабочей копии: в нём дом агента ([`KeeperHome::of`]); он идёт в запись
    /// агента, и его называет ожидание на пределе.
    pub work_path: PathBuf,
    #[serde(default)]
    pub managed_sessions: Option<crate::platform::rac::ManagedSessionTarget>,
}

/// Учётные данные базы: сторож открывает ими сессию агента. В командную строку и журнал они не
/// попадают. `digest` — их отпечаток ([`credentials_digest`]) с солью рабочей копии: его
/// считает команда, и с ним сторож сверяет каждый запрос.
#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub user: String,
    pub password: String,
    pub digest: String,
}

impl Credentials {
    /// Учётные данные с отпечатком по соли из `salt_dir` (`localPath/agent`).
    pub fn new(user: String, password: String, salt_dir: &Path) -> std::io::Result<Self> {
        let digest = credentials_digest(salt_dir, &user, &password)?;
        Ok(Self {
            user,
            password,
            digest,
        })
    }
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials { .. }")
    }
}

/// Строка stdin сторожа.
#[derive(Debug, Serialize, Deserialize)]
pub struct KeeperStart {
    pub launch: KeeperLaunch,
    pub credentials: Credentials,
    /// Подключать ли агента к базе при подъёме: агент, поднятый заранее для `push`, базы не
    /// касается, пока разбор не нашёл работы (#574). Строка без поля — подключать, как прежде.
    #[serde(default = "connect_at_open")]
    pub at_open: AtOpen,
}

fn connect_at_open() -> AtOpen {
    AtOpen::Connect
}

/// Сторож не поднят или агент не взят.
#[derive(Debug, thiserror::Error)]
pub enum KeeperStartError {
    /// Раннер в Job с kill-on-close без права выхода: сторож не переживёт команду, и команда
    /// работает с разовым агентом (`INV.PLATFORM.A-CLOSED-JOB-KEEPS-THE-AGENT-ONE-SHOT`).
    #[error("the runner runs in a Job that kills its processes on close and forbids leaving it")]
    Job,
    /// Живых агентов учётной записи уже столько, сколько допускает предел, и снять
    /// простаивающего некого (`INV.PLATFORM.A-COMMAND-OVER-THE-LIMIT-USES-A-ONE-SHOT-AGENT`).
    /// `held` — удерживаемые агенты, когда удерживаются все; у команды, которая не ждёт, может
    /// быть пуст.
    #[error("the OS account already keeps {limit} live agents, and none of them is idle")]
    Limit { limit: u8, held: Vec<HeldAgent> },
    /// Живой агент этого ключа ещё служит сессии другой команды.
    #[error("the live agent still serves another command{}", .command.as_deref().map(|command| format!(": {command}")).unwrap_or_default())]
    Busy { command: Option<String> },
    /// Сторож не поднялся или не ответил: путь канала, отказ запуска, срок. `source` — отказ
    /// ОС или запуска, если он был.
    #[error("{detail}")]
    Unavailable {
        detail: String,
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },
    #[error(transparent)]
    Agent(#[from] AgentError),
}

impl From<std::io::Error> for KeeperStartError {
    fn from(error: std::io::Error) -> Self {
        Self::Agent(AgentError::Keeper {
            detail: error.to_string(),
        })
    }
}

/// Сколько ждут сторожа сверх срока подъёма агента.
const START_MARGIN: Duration = Duration::from_secs(30);
/// Шаг ожидания сторожа, который поднимает другой клиент или который закрывается.
const WAIT_STEP: Duration = Duration::from_millis(100);
/// Сколько раз клиент поднимает сторожа заново, если поднятый вышел, не ответив: так бывает,
/// когда канал ещё держит уходящий сторож того же ключа.
const RESPAWNS: u32 = 3;
/// Сколько клиент ждёт, пока поднятый им сторож займёт канал, держа замок учётной записи.
const BIND_PATIENCE: Duration = Duration::from_secs(5);
/// Сколько клиент ждёт ответа на `end`: отключение от базы ограничено своим сроком у сторожа.
const END_PATIENCE: Duration = Duration::from_secs(30);
/// Сколько клиент ждёт подключения к каналу и ответа на `status`, `hold`, `release`: зависший
/// сторож не держит ни команду, ни обход сторожей учётной записи.
const QUERY_PATIENCE: Duration = Duration::from_secs(5);
/// Сколько клиент ждёт ответа на `stop`: сторож отвечает, когда агент снят, а критическую
/// команду он доводит до исхода.
const STOP_PATIENCE: Duration = Duration::from_secs(120);
/// Сколько клиент ждёт ухода процесса сторожа, оборвавшего канал, прежде чем считать сторожа
/// живым.
const GONE_PATIENCE: Duration = Duration::from_secs(3);

/// Открытая сессия команды: её подключение держится до `end`.
struct OpenSession {
    id: String,
    stream: BufReader<Stream>,
    /// Ответ агента на подключение к базе, ещё не записанный в журнал команды.
    connected: Vec<AgentMessage>,
}

/// Подключение команды к сторожу ключа.
pub struct KeeperClient {
    home: KeeperHome,
    channel: String,
    digest: String,
    /// Процесс сторожа: канал должен обслуживать он.
    keeper: u32,
    /// Взят ли уже живой агент, а не поднят этим клиентом.
    reused: bool,
    session: Option<OpenSession>,
    /// Ответ агента на подключение `attach`, ещё не записанный в журнал команды.
    attached: Vec<AgentMessage>,
    /// Прерывание, отложенное в критической фазе за всю сессию, и последней командой.
    deferred: Option<ProcessInterruptionReason>,
    last_deferral: Option<ProcessInterruptionReason>,
    /// Команду прервали, пока агент выполнял её запрос, или его сессия оборвалась: сторож
    /// снимает агента (`INV.PLATFORM.AN-INTERRUPTED-COMMAND-REMOVES-THE-LIVE-AGENT`).
    interrupted: bool,
    runtime: tokio::runtime::Runtime,
}

/// Что делать со сторожем ключа по его записи.
enum Found {
    Live(u32),
    /// Его поднимает другой клиент.
    Starting,
    /// Его нет: запись «запускается» уже стоит за этим клиентом, а замок учётной записи
    /// держится, пока поднятый сторож не займёт свой канал.
    Absent(RegistryLock),
    /// Его нет, а живых агентов других ключей уже столько, сколько допускает предел.
    OverLimit,
    /// Записи нет, а канал ключа занят: сторож ещё пишет запись или уходит — в том числе сам,
    /// заметив, что его дом убрали (`git clean`), пока он жил. Его ждут: новый сторож этого
    /// ключа канала не получит, пока старый не ушёл.
    Orphan,
}

/// Живой сторож учётной записи, найденный по записи.
pub struct LiveKeeper {
    pub key: String,
    pub client: KeeperClient,
}

/// Чем кончился безусловный `stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Агент снят: сторож ответил или подтверждённо ушёл.
    Done,
    /// Сторож принял `stop`, но не ответил за срок или ожидание отменили: агент снимется после
    /// команды, которую выполняет.
    Pending,
}

/// Чем кончился `disconnect`.
#[derive(Debug)]
pub enum Disconnected {
    /// Агент был подключён к базе и отключён.
    Done,
    /// Агент к базе не подключён или сторожа уже нет.
    NotConnected,
    /// Агент выполняет команду или идёт сессия команды: его подключение не снято.
    InUse {
        command: Option<String>,
        holders: Vec<Holder>,
    },
}

/// Чем кончился `stop` с условием.
#[derive(Debug)]
pub enum Stopped {
    /// Агент снят: сторож ответил или подтверждённо ушёл.
    Removed,
    /// Сторож принял `stop`, но не ответил за срок или команду отменили, пока ждали ответа:
    /// агент снимется, как только кончится команда, которую он выполняет.
    Pending,
    /// Агент занят или его держат: сторож его не снял.
    InUse {
        command: Option<String>,
        holders: Vec<Holder>,
    },
}

/// Живой агент на пределе, которого держат, — для отказа `agent_limit`.
#[derive(Debug, Clone)]
pub struct HeldAgent {
    pub key: String,
    pub infobase: Option<String>,
    pub work_path: Option<String>,
    pub holders: Vec<Holder>,
    /// Сторож не отвечает дольше [`SILENCE_LIMIT`]: держит ли кто агента, неизвестно, и ждать
    /// его не стоит.
    pub answering: bool,
}

/// Что сделал или увидел `make_room` на пределе.
enum Room {
    /// Простаивающий агент без держателей снят: место есть.
    Freed,
    /// Снять некого, но агент освободится сам: он выполняет команду без держателей, свежий
    /// или закрывается. Строка называет, чего ждут.
    Wait(String),
    /// Все агенты на пределе удерживаются.
    Held(Vec<HeldAgent>),
}

/// Шаг ожидания места на пределе: каждый шаг спрашивает сторожей учётной записи.
const ROOM_STEP: Duration = Duration::from_millis(500);
/// Сколько сторож может молчать подряд, пока его ещё ждут на пределе: дольше — его агент
/// считается неизвестным и ожидания не продлевает.
const SILENCE_LIMIT: Duration = Duration::from_secs(3 * 5);

/// Что сделать со взятым живым агентом.
enum Take<'a> {
    /// Открыть сессию команды.
    Session,
    /// Поставить держателя.
    Hold(&'a Holder),
    /// Подключить взятого агента к базе без сессии команды: сессию команда откроет позже,
    /// [`KeeperClient::begin_session`], и возьмёт это подключение (#644).
    Attach(&'a CancellationToken),
    /// Взять агента как есть, без подключения к базе: подключит его сессия команды (#653).
    Unattached,
}

/// Чего ждёт клиент, поднимая агента (#574): `cancel` — отмена команды, при которой сторож,
/// поднятый ею и ещё не ответивший, снимается, как прежде; `stop` — дочерний знак `cancel`, по
/// которому команда больше не ждёт (отказала до работы или выбрала другого исполнителя):
/// ожидание кончается, а поднятый сторож остаётся жить по обычным правилам. Оба смотрят все
/// ожидания подъёма и начала сессии.
pub struct EarlyWait<'w> {
    pub cancel: &'w CancellationToken,
    pub stop: &'w CancellationToken,
}

/// Что команда делает с агентом, которого поднимает заранее.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlySession {
    /// `pull`: сессия с подключением к базе открывается сразу, пока команда готовится.
    Now,
    /// `push`: агент поднимается и подключается к базе, пока идёт разбор, а сессию команды
    /// открывает, только когда разбор нашёл работу (#644,
    /// `INV.PLATFORM.AGENT-SESSION-LIVES-WITH-THE-LOCK`).
    Later,
    /// `push`, у набора которого поколение до загрузки спросит другой инструмент своим процессом
    /// (`ibcmd`, Конфигуратор): агент поднимается без подключения к базе, и подключает его только
    /// сессия команды — после сверки (#653). Подключённый агент держал бы файловую базу, а
    /// поколение расширения агент читает не то, что `ibcmd`.
    AfterRecordCheck,
}

/// Чем кончилось ожидание поднятого сторожа.
#[derive(Debug)]
enum Started {
    Answered,
    /// Сторож вышел, не ответив: ключ ищется заново.
    Exited,
}

fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn unavailable(detail: String) -> KeeperStartError {
    KeeperStartError::Unavailable {
        detail,
        source: None,
    }
}

fn unavailable_by(
    detail: &str,
    source: impl std::error::Error + Send + Sync + 'static,
) -> KeeperStartError {
    KeeperStartError::Unavailable {
        detail: detail.to_owned(),
        source: Some(Box::new(source)),
    }
}

/// Реестр живых агентов учётной записи недоступен: замок не дался за срок, его имя заняла другая
/// учётная запись, или система не называет каталог состояния. Живого агента не будет, а команда
/// работает с разовым (`reason: keeper_failed`), как при любом отказе сторожа.
pub(crate) fn registry_unavailable(error: std::io::Error) -> KeeperStartError {
    unavailable_by(
        "the live agent registry of this OS account is not available",
        error,
    )
}

/// Отмена команды, пока она ждала сторожа: агенту ничего не отправлено.
fn cancelled_waiting() -> KeeperStartError {
    KeeperStartError::Agent(AgentError::NotSent {
        command: "start of the live agent".to_owned(),
    })
}

impl KeeperClient {
    /// Клиент сторожа `keeper` в каталоге `home` без сессии команды и без учётных данных: для
    /// `status`, `hold`, `release` и `stop`.
    pub fn detached(home: KeeperHome, keeper: u32) -> std::io::Result<Self> {
        Ok(Self {
            channel: home.channel(),
            home,
            digest: String::new(),
            keeper,
            reused: true,
            session: None,
            attached: Vec::new(),
            deferred: None,
            last_deferral: None,
            interrupted: false,
            runtime: runtime()?,
        })
    }

    /// Живой агент ключа `key` с открытой сессией команды: берётся, если его сторож жив, иначе
    /// поднимается новый сторож. Подъём сторожа и агента работой команды не считается. Отмена
    /// `cancel` прекращает ожидание сторожа.
    pub fn connect_or_start(
        key: &str,
        launch: &KeeperLaunch,
        credentials: &Credentials,
        limit: u8,
        cancel: &CancellationToken,
    ) -> Result<Self, KeeperStartError> {
        let mut client = Self::prepare(key, launch, credentials)?;
        client.obtain(
            launch,
            credentials,
            limit,
            &EarlyWait {
                cancel,
                stop: &cancel.child_token(),
            },
            AtOpen::Connect,
            &Take::Session,
            &mut |_| {},
        )?;
        Ok(client)
    }

    /// Живой агент ключа `key`, поднятый в начале команды, пока она готовится (#574), — без
    /// подключения к базе при подъёме: [`EarlySession::Now`] — сразу с сессией команды (`pull`),
    /// [`EarlySession::Later`] — подключённый к базе без сессии (`push` откроет её сам,
    /// [`Self::begin_session`], когда разбор найдёт работу), [`EarlySession::AfterRecordCheck`] —
    /// без подключения и без сессии: подключит сессия, открытая после сверки поколения.
    /// После отправки Attach ждём ответа даже при завершении разбора. Отказ подготовки
    /// или отмена команды останавливают и это ожидание через `stop_attach` (#872).
    pub fn start_early(
        key: &str,
        launch: &KeeperLaunch,
        credentials: &Credentials,
        limit: u8,
        wait: &EarlyWait<'_>,
        session: EarlySession,
        stop_attach: &CancellationToken,
    ) -> Result<Self, KeeperStartError> {
        let mut client = Self::prepare(key, launch, credentials)?;
        // Агента поднимают без подключения к базе в обоих случаях: подключает его сессия
        // команды или `attach`, и отказ подключения отвечает одинаково для свежего и взятого.
        let take = match session {
            EarlySession::Now => Take::Session,
            EarlySession::Later => Take::Attach(stop_attach),
            EarlySession::AfterRecordCheck => Take::Unattached,
        };
        client.obtain(
            launch,
            credentials,
            limit,
            wait,
            AtOpen::Idle,
            &take,
            &mut |_| {},
        )?;
        Ok(client)
    }

    /// Открывает сессию команды у агента, взятого без неё ([`Self::start_early`]). Отмена
    /// команды `cancel` прекращает ожидание, как у [`Self::connect_or_start`].
    pub fn begin_session(&mut self, cancel: &CancellationToken) -> Result<(), KeeperStartError> {
        self.begin(&cancel.child_token())
    }

    /// Есть ли у клиента сессия команды.
    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    /// Живой агент ключа `key` с держателем `holder`: берётся или поднимается, как у
    /// [`connect_or_start`](Self::connect_or_start), но без сессии команды: поднятый агент
    /// подключается к базе и остаётся подключённым (#644). Отметка ставится,
    /// как только агент взят, а агент, которого снимают, ожидается до ухода и поднимается заново:
    /// свежего агента ради предела не снимут, пока отметки нет. Ответ — клиент и держатели после
    /// отметки. Для `agent hold`.
    pub fn start_and_hold(
        key: &str,
        launch: &KeeperLaunch,
        credentials: &Credentials,
        limit: u8,
        cancel: &CancellationToken,
        holder: &Holder,
        on_wait: &mut dyn FnMut(&str),
    ) -> Result<(Self, Vec<Holder>), KeeperStartError> {
        let mut client = Self::prepare(key, launch, credentials)?;
        let holders = client.obtain(
            launch,
            credentials,
            limit,
            &EarlyWait {
                cancel,
                stop: &cancel.child_token(),
            },
            AtOpen::Connect,
            &Take::Hold(holder),
            on_wait,
        )?;
        Ok((client, holders))
    }

    fn prepare(
        key: &str,
        launch: &KeeperLaunch,
        credentials: &Credentials,
    ) -> Result<Self, KeeperStartError> {
        let registry = Registry::of_account().map_err(registry_unavailable)?;
        // Остатки 0.17.0–0.17.3 убираются до замка учётной записи: медленное удаление его не
        // держит.
        sweep_former_layout(&registry);
        let home = KeeperHome::of(&registry, &launch.work_path, key)?;
        let mut client = Self::detached(home, 0)?;
        client.digest = credentials.digest.clone();
        Ok(client)
    }

    /// Берёт или поднимает агента и делает с ним `take`. Сторож, который закрывается, отказал
    /// учётным данным или ещё не принимает подключений, ожидается до ответа или ухода; ушёл —
    /// поднимается новый. Ответ — держатели после отметки ([`Take::Hold`]).
    #[allow(clippy::too_many_arguments)]
    fn obtain(
        &mut self,
        launch: &KeeperLaunch,
        credentials: &Credentials,
        limit: u8,
        wait: &EarlyWait<'_>,
        at_open: AtOpen,
        take: &Take<'_>,
        on_wait: &mut dyn FnMut(&str),
    ) -> Result<Vec<Holder>, KeeperStartError> {
        let cancel = wait.cancel;
        let key = self.home.key().to_owned();
        // `agent hold` на пределе ждёт агентов, которые освободятся сами; команда не ждёт, а
        // работает с разовым агентом.
        let waits = matches!(take, Take::Hold(_));
        let mut waiting_for = String::new();
        let mut silent: std::collections::HashMap<String, Instant> =
            std::collections::HashMap::new();
        let mut deadline =
            Instant::now() + Duration::from_millis(launch.startup_timeout_ms) + START_MARGIN;
        let mut respawns = 0;
        let mut evictions = 0;
        // Копия раннера для сторожа кладётся до замка учётной записи: копирование файла его не
        // держит. Нужна она, только когда своего сторожа нет.
        let mut program: Option<std::io::Result<PathBuf>> = None;
        loop {
            if program.is_none() && !self.home.paths().record().is_file() {
                program = Some(keeper_exe(self.home.live()));
            }
            if cancel.is_cancelled() || wait.stop.is_cancelled() {
                return Err(cancelled_waiting());
            }
            match self.find(limit)? {
                Found::OverLimit => {
                    // Сверх предела снимается свой простаивающий агент без держателей;
                    // занятого раннер не снимает.
                    match make_room(self.home.registry(), &key, wait.stop, &mut silent) {
                        Room::Freed if waits || evictions <= usize::from(limit) => {
                            evictions += 1;
                            continue;
                        }
                        Room::Wait(what) if waits => {
                            if what != waiting_for {
                                on_wait(&what);
                                waiting_for = what;
                            }
                            std::thread::sleep(ROOM_STEP);
                            // Ожидание места срок подъёма сторожа не съедает.
                            deadline = Instant::now()
                                + Duration::from_millis(launch.startup_timeout_ms)
                                + START_MARGIN;
                            continue;
                        }
                        Room::Held(held) if !held.is_empty() => {
                            return Err(KeeperStartError::Limit { limit, held })
                        }
                        // Удерживаемых не видно, а предел занят: запись сменилась между подсчётом
                        // и обходом — ключ ищется заново.
                        Room::Held(_) if waits => {
                            std::thread::sleep(ROOM_STEP);
                            continue;
                        }
                        Room::Freed | Room::Wait(_) | Room::Held(_) => {
                            return Err(KeeperStartError::Limit {
                                limit,
                                held: Vec::new(),
                            })
                        }
                    }
                }
                Found::Live(keeper) => {
                    self.keeper = keeper;
                    match self.take(take, wait.stop) {
                        Ok(holders) => return Ok(holders),
                        // Сторож закрывается, отказал учётным данным, его канал уже закрыт или
                        // он ещё поднимает агента: ждём, пока он ответит или уйдёт.
                        Err(KeeperStartError::Agent(
                            AgentError::LiveAgentGone { .. } | AgentError::KeeperUnreachable { .. },
                        )) => {}
                        Err(error) => return Err(error),
                    }
                }
                Found::Starting | Found::Orphan => {}
                Found::Absent(account) => {
                    self.reused = false;
                    let copy = match program.get_or_insert_with(|| keeper_exe(self.home.live())) {
                        Ok(copy) => Ok(copy.clone()),
                        Err(error) => Err(unavailable(format!(
                            "no copy of the runner for the keeper: {error}"
                        ))),
                    };
                    let pid = match copy
                        .and_then(|copy| self.spawn(&copy, launch, credentials, at_open))
                    {
                        Ok(pid) => pid,
                        Err(error) => {
                            drop(account);
                            self.forget_start();
                            return Err(error);
                        }
                    };
                    self.keeper = pid;
                    // Пока сторож не занял канал, другие команды учётной записи его не видят:
                    // замок учётной записи держится до тех пор, и предел не превысят.
                    self.await_channel(pid, deadline.min(Instant::now() + BIND_PATIENCE));
                    drop(account);
                    match self.await_start(pid, deadline, wait)? {
                        Started::Answered => match self.take(take, wait.stop) {
                            Ok(holders) => return Ok(holders),
                            // Поднятого агента сняли, не дав взять (простой, предел): ключ
                            // ищется заново, и при нужде поднимается новый сторож.
                            Err(KeeperStartError::Agent(
                                AgentError::LiveAgentGone { .. }
                                | AgentError::KeeperUnreachable { .. },
                            )) => self.reused = true,
                            Err(error) => return Err(error),
                        },
                        Started::Exited if respawns < RESPAWNS => respawns += 1,
                        Started::Exited => {
                            return Err(unavailable(format!(
                                "the keeper of the live agent exited before answering; see {}",
                                self.home.log().display()
                            )))
                        }
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(unavailable(format!(
                    "the keeper of the live agent did not answer in time; see {}",
                    self.home.log().display()
                )));
            }
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Живой сторож дома `home`, если он есть, — без сессии команды и без подъёма нового: для
    /// `status`, `stop` и снятия. Ничего не создаёт: запись читается как есть (она заменяется
    /// атомарно).
    pub fn attach(home: KeeperHome) -> std::io::Result<Option<Self>> {
        let machine = machine_fingerprint();
        let observed = observe_service(
            home.paths(),
            machine.as_deref(),
            &process_facts,
            &|record| adopt_recorded_pid(record, &process_facts, machine.as_deref()),
        );
        let Observed::Own(record) = observed else {
            return Ok(None);
        };
        let Some(keeper) = record.pid else {
            return Ok(None);
        };
        Self::detached(home, keeper).map(Some)
    }

    /// Ответ агента на подключение к базе в начале сессии команды — один раз: для журнала
    /// разговора команды.
    pub fn take_connect_reply(&mut self) -> Vec<AgentMessage> {
        let mut said = std::mem::take(&mut self.attached);
        if let Some(session) = self.session.as_mut() {
            said.append(&mut session.connected);
        }
        said
    }

    /// Взят ли уже живой агент.
    pub fn reused(&self) -> bool {
        self.reused
    }

    /// Ключ живого агента.
    pub fn key(&self) -> &str {
        self.home.key()
    }

    /// Порт агента из записи сторожа.
    pub fn port(&self) -> Option<u16> {
        read_json::<ServiceRecord>(&self.home.paths().record())
            .map(|record| record.port)
            .filter(|port| *port != 0)
    }

    /// `AgentBaseDir` агента.
    pub fn base_dir(&self) -> PathBuf {
        self.home.base_dir()
    }

    /// Найденный живой сторож годится: отвечает, называет ключ хоста из записи, и сессия
    /// команды открыта или держатель поставлен. Ответ — держатели после отметки.
    fn take(
        &mut self,
        take: &Take<'_>,
        stop: &CancellationToken,
    ) -> Result<Vec<Holder>, KeeperStartError> {
        self.check_fingerprint()?;
        match take {
            Take::Session => {
                self.begin(stop)?;
                Ok(Vec::new())
            }
            Take::Attach(stop_attach) => {
                self.connect_infobase(stop, stop_attach)?;
                Ok(Vec::new())
            }
            Take::Unattached => Ok(Vec::new()),
            Take::Hold(holder) => {
                let request = Request::Hold {
                    holder: (*holder).clone(),
                    credentials: Some(self.digest.clone()),
                };
                match self.exchange(&request, QUERY_PATIENCE)? {
                    Frame::Holders { holders } => Ok(holders),
                    other => Err(unexpected(&other).into()),
                }
            }
        }
    }

    /// Ищет сторожа под замком учётной записи и замком ключа; не нашёл — ставит запись
    /// «запускается» за собой, если живых агентов других ключей меньше `limit`, и отдаёт замок
    /// учётной записи: его держат, пока поднятый сторож не займёт канал. Подсчёт, запись и подъём
    /// идут под одним замком, поэтому одновременные команды учётной записи — и из разных рабочих
    /// копий — предел вместе не превысят.
    fn find(&self, limit: u8) -> Result<Found, KeeperStartError> {
        let registry = self.home.registry();
        let account = registry.lock().map_err(registry_unavailable)?;
        let held = self.home.lock().map_err(registry_unavailable)?;
        let paths = self.home.paths();
        let machine = machine_fingerprint();
        let observed = observe_service(paths, machine.as_deref(), &process_facts, &|record| {
            adopt_recorded_pid(record, &process_facts, machine.as_deref())
        });
        match observed {
            Observed::Own(record) => Ok(record.pid.map_or(Found::Starting, Found::Live)),
            Observed::Starting(_) => Ok(Found::Starting),
            Observed::Nothing | Observed::Stale => {
                if registry.has_channel(self.home.key()) {
                    return Ok(Found::Orphan);
                }
                let others = account_keepers(registry)
                    .into_iter()
                    .filter(|key| key != self.home.key())
                    .count();
                if others >= usize::from(limit) {
                    return Ok(Found::OverLimit);
                }
                self.home.prepare()?;
                let own = std::process::id();
                let started = process_facts(own).map(|facts| facts.started);
                let record = ServiceRecord {
                    state: RecordState::Starting,
                    pid: None,
                    started: None,
                    image: None,
                    machine,
                    starter: started.map(|started| (own, started)),
                    port: 0,
                    explicit: false,
                    bin: PathBuf::new(),
                    version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                    agent: None,
                    location: None,
                };
                write_json(&paths.record(), &record)?;
                drop(held);
                Ok(Found::Absent(account))
            }
        }
    }

    /// Ждёт, пока поднятый сторож `pid` займёт канал или выйдет, не дольше `deadline`: всё это
    /// время замок учётной записи держится, и сторожа, которого другие команды ещё не видят, они
    /// не обгонят. Сторож занимает канал первым делом, поэтому срок короткий
    /// ([`BIND_PATIENCE`]).
    fn await_channel(&self, pid: u32, deadline: Instant) {
        while Instant::now() < deadline {
            if self.home.registry().has_channel(self.home.key()) || process_facts(pid).is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        tracing::warn!(
            pid,
            "the keeper did not open its channel before the start deadline"
        );
    }

    /// Снимает свою запись «запускается», когда сторож так и не поднят.
    fn forget_start(&self) {
        let Ok(_held) = self.home.lock() else {
            return;
        };
        let path = self.home.paths().record();
        let own = std::process::id();
        if read_json::<ServiceRecord>(&path).is_some_and(|record| {
            record.state == RecordState::Starting
                && record.starter.is_some_and(|(pid, _)| pid == own)
        }) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Поднимает сторожа отделённым процессом из копии исполняемого файла раннера.
    fn spawn(
        &self,
        program: &Path,
        launch: &KeeperLaunch,
        credentials: &Credentials,
        at_open: AtOpen,
    ) -> Result<u32, KeeperStartError> {
        let program = program.to_path_buf();
        let start = KeeperStart {
            launch: launch.clone(),
            credentials: credentials.clone(),
            at_open,
        };
        let request = ServiceRequest {
            program,
            args: vec![
                "agent".to_owned(),
                "keeper".to_owned(),
                "--key".to_owned(),
                self.home.key().to_owned(),
            ],
            // Текущий каталог сторожа — каталог живых агентов рабочей копии, а не дом агента:
            // дом сторож убирает, уходя.
            workdir: Some(self.home.live().to_path_buf()),
            log_path: self.home.log(),
            stdin: Some(serde_json::to_string(&start).map_err(std::io::Error::other)?),
        };
        // Подъём сторожа — подъём сессии, а не работа команды: признак работы он не ставит
        // (`INV.WIRE.PROVIDER-DISPATCHED-SAYS-WHETHER-AN-EXECUTOR-GOT-WORK`).
        crate::platform::service::spawn_hidden(&request).map_err(|error| match error {
            ServiceSpawnError::WouldNotSurvive => KeeperStartError::Job,
            other => unavailable_by("the keeper did not start", other),
        })
    }

    /// Ждёт, пока поднятый сторож поднимет агента и ответит. Отмена команды снимает сторожа,
    /// который ещё не ответил ([`Self::abandon_start`]); `stop` только прекращает ожидание:
    /// сторож поднимает агента дальше, и тот живёт по обычным правилам (#574).
    fn await_start(
        &self,
        pid: u32,
        deadline: Instant,
        wait: &EarlyWait<'_>,
    ) -> Result<Started, KeeperStartError> {
        loop {
            if wait.cancel.is_cancelled() {
                self.abandon_start(pid);
                return Err(cancelled_waiting());
            }
            if wait.stop.is_cancelled() {
                return Err(cancelled_waiting());
            }
            match self.status() {
                Ok(_) => return Ok(Started::Answered),
                // Канала ещё нет или агент ещё поднимается: сторож запускается.
                Err(AgentError::KeeperUnreachable { .. }) => {}
                Err(error) => return Err(error.into()),
            }
            if process_facts(pid).is_none() {
                self.forget_start();
                return Ok(Started::Exited);
            }
            if Instant::now() >= deadline {
                self.forget_start();
                return Err(unavailable(format!(
                    "the keeper of the live agent did not answer in time; see {}",
                    self.home.log().display()
                )));
            }
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Команду отменили, пока поднятый ею сторож поднимал агента: процесс сторожа завершается
    /// сразу, без ожидания — агент уходит вместе со сторожем
    /// (`INV.PLATFORM.A-LIVE-AGENT-DIES-WITH-ITS-KEEPER`), и свежего агента, которого никто не
    /// возьмёт, не остаётся. Его запись уберёт обычная уборка записей.
    fn abandon_start(&self, pid: u32) {
        if let Err(error) = terminate_keeper(pid) {
            tracing::warn!(pid, %error, "the keeper started by a cancelled command was not terminated");
        }
        self.forget_start();
    }

    /// Отпечаток ключа хоста, который назвал сторож, — тот же, что в его записи
    /// (`INV.PLATFORM.A-LIVE-AGENT-IS-TOLD-APART-BY-ITS-RECORD`).
    fn check_fingerprint(&self) -> Result<(), AgentError> {
        let status = self.status()?;
        let recorded = read_json::<ServiceRecord>(&self.home.paths().record())
            .and_then(|record| record.agent)
            .and_then(|agent| agent.fingerprint);
        if recorded.is_some() && recorded != status.fingerprint {
            return Err(AgentError::Keeper {
                detail: format!(
                    "the live agent answers with host key {:?}, its record names {:?}",
                    status.fingerprint, recorded
                ),
            });
        }
        Ok(())
    }

    /// Открывает сессию команды: сторож подключает агента к базе. `stop` прекращает ожидание
    /// ответа: подключение к сторожу закрывается, и сторож, подключив агента, сам отключает
    /// его, раз команда ушла (#574).
    fn begin(&mut self, stop: &CancellationToken) -> Result<(), KeeperStartError> {
        let request = Request::Begin {
            credentials: self.digest.clone(),
        };
        let (channel, keeper) = (self.channel.clone(), self.keeper);
        // Журнал команды называет сессию, как у разового агента: учётные данные уходят
        // входом в сессию через сторожа, а не ключами запуска.
        tracing::debug!(keeper, "opening agent session");
        let opened = self.runtime.block_on(async {
            let stream = connect_within(&channel, keeper, QUERY_PATIENCE).await?;
            let mut stream = BufReader::new(stream);
            write_line(stream.get_mut(), &request)
                .await
                .map_err(|source| unreachable_at(&channel, source))?;
            let answer = tokio::select! {
                answer = read_line::<_, Frame>(&mut stream) => answer,
                () = stop.cancelled() => return Err(cancelled_waiting()),
            };
            match answer {
                Ok(Some(Frame::Begun { session, messages })) => Ok(OpenSession {
                    id: session,
                    stream,
                    connected: messages,
                }),
                Ok(Some(Frame::Error {
                    error: KeeperError::Busy { command },
                })) => Err(KeeperStartError::Busy { command }),
                Ok(Some(Frame::Error { error })) => Err(error.into_agent().into()),
                Ok(Some(other)) => Err(unexpected(&other).into()),
                Ok(None) | Err(_) => Err(AgentError::LiveAgentGone {
                    detail: "the keeper closed the channel before the session began".to_owned(),
                }
                .into()),
            }
        })?;
        self.session = Some(opened);
        Ok(())
    }

    /// Подключает агента к базе без сессии команды (`attach`, #644).
    fn connect_infobase(
        &mut self,
        stop_start: &CancellationToken,
        stop_attach: &CancellationToken,
    ) -> Result<(), KeeperStartError> {
        let request = Request::Attach {
            credentials: self.digest.clone(),
        };
        let channel = self.channel.clone();
        let keeper = self.keeper;
        let answer = self.runtime.block_on(async {
            let stream = connect_within(&channel, keeper, QUERY_PATIENCE).await?;
            let mut stream = BufReader::new(stream);
            // Сторож продолжает переданный Attach и после закрытия канала. До отправки
            // можно передумать, после неё успешный push должен дождаться ответа.
            if stop_start.is_cancelled() {
                return Err(cancelled_waiting());
            }
            write_line(stream.get_mut(), &request)
                .await
                .map_err(|source| unreachable_at(&channel, source))?;
            tokio::select! {
                answer = read_line::<_, Frame>(&mut stream) => Ok(answer),
                () = stop_attach.cancelled() => Err(cancelled_waiting()),
            }
        })?;
        match answer {
            Ok(Some(Frame::Attached { messages })) => {
                self.attached = messages;
                Ok(())
            }
            Ok(Some(Frame::Error { error })) => Err(error.into_agent().into()),
            Ok(Some(other)) => Err(unexpected(&other).into()),
            Ok(None) | Err(_) => Err(AgentError::LiveAgentGone {
                detail: "the keeper closed the channel before the agent connected".to_owned(),
            }
            .into()),
        }
    }

    /// Отключает агента от базы, если он не занят: агент остаётся жить (#644). Ответ — был ли он
    /// подключён; занятый — [`Disconnected::InUse`].
    pub fn disconnect(&self) -> Result<Disconnected, AgentError> {
        match self.exchange_frame(&Request::Disconnect, STOP_PATIENCE) {
            Ok(Frame::Disconnected { was }) => Ok(if was {
                Disconnected::Done
            } else {
                Disconnected::NotConnected
            }),
            Ok(Frame::Error {
                error: KeeperError::NotIdle { command, holders },
            }) => Ok(Disconnected::InUse { command, holders }),
            Ok(Frame::Error { error }) => Err(error.into_agent()),
            Ok(other) => Err(unexpected(&other)),
            Err(error) if self.gone(&error) => Ok(Disconnected::NotConnected),
            Err(error) => Err(error),
        }
    }

    /// Закрывает сессию команды: агент остаётся подключённым к базе и жить, если сторож не
    /// решил его снять (#644). Ответ — `status` сторожа после `end`: `closing` в нём
    /// значит, что агент не останется; отказ — сторож не ответил, и ушёл ли он, говорит
    /// [`Self::gone`].
    pub fn end(&mut self) -> Result<KeeperStatus, AgentError> {
        if let Some(mut session) = self.session.take() {
            self.runtime.block_on(async {
                let _ = tokio::time::timeout(END_PATIENCE, async {
                    write_line(session.stream.get_mut(), &Request::End).await?;
                    read_line::<_, Frame>(&mut session.stream).await
                })
                .await;
            });
        }
        self.status()
    }

    /// Ушёл ли сторож после отказа `error`: канала нет или процесса сторожа подтверждённо нет.
    /// Отказ иного рода (занятый канал, чужой процесс на нём, срок) — сторож может быть жив.
    pub fn gone(&self, error: &AgentError) -> bool {
        let absent = matches!(
            error,
            AgentError::KeeperUnreachable { source, .. }
                if matches!(
                    source.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                )
        );
        absent || self.keeper_exited_within(GONE_PATIENCE)
    }

    fn keeper_exited_within(&self, patience: Duration) -> bool {
        let deadline = Instant::now() + patience;
        loop {
            if self.keeper == 0 || process_facts(self.keeper).is_none() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(WAIT_STEP);
        }
    }

    /// Процесс сторожа.
    pub fn keeper_pid(&self) -> u32 {
        self.keeper
    }

    /// Рабочая копия агента из записи сторожа.
    pub fn work_path(&self) -> Option<String> {
        read_json::<ServiceRecord>(&self.home.paths().record())
            .and_then(|record| record.agent)
            .and_then(|agent| agent.work_path)
    }

    /// Процесс агента из записи сторожа.
    pub fn agent_pid(&self) -> Option<u32> {
        read_json::<ServiceRecord>(&self.home.paths().record())
            .and_then(|record| record.agent)
            .and_then(|agent| agent.pid)
    }

    /// Команда агенту через сторожа в открытой сессии. Кадры ответа отдаются `on_batch` по мере
    /// прихода. Отмена или истёкший срок некритической команды пишут сторожу `cancel` и уходят —
    /// сторож бросает команду и снимает агента; критическую они не прерывают: её доводят до
    /// исхода, а прерывание записывается отложенным.
    pub fn run(
        &mut self,
        command: &str,
        policy: &WaitPolicy,
        on_batch: &mut dyn FnMut(&[AgentMessage]),
    ) -> Result<AgentReply, AgentError> {
        self.last_deferral = None;
        // Срок некритической команды уже истёк: команда агенту не уходит, и агента ей не
        // прерывают.
        if let Some(deadline) = policy.deadline.filter(|_| !policy.is_critical()) {
            if Instant::now() >= deadline {
                return Err(AgentError::TimedOut {
                    command: command.to_owned(),
                    timeout_ms: 0,
                });
            }
        }
        let timing =
            crate::support::timing::platform(|| crate::platform::agent::operation(command).0);
        let outcome = self.exchange_run(command, policy, on_batch);
        drop(timing);
        // Критическую команду ни отмена, ни срок не прерывают: сторож доводит её до исхода, а
        // команда называет отложенное прерывание, как с разовым агентом.
        if policy.is_critical() {
            if policy.cancellation.is_cancelled() {
                self.defer(ProcessInterruptionReason::Cancelled);
            }
            if policy
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                self.defer(ProcessInterruptionReason::TimedOut);
            }
        }
        if outcome.as_ref().is_err_and(|error| {
            matches!(
                error,
                AgentError::Cancelled {
                    delivered: true,
                    ..
                } | AgentError::SessionClosed { .. }
                    | AgentError::InvalidReply { .. }
                    | AgentError::TimedOut { .. }
                    | AgentError::LiveAgentGone { .. }
                    | AgentError::KeeperUnreachable { .. }
            )
        }) {
            self.interrupted = true;
        }
        outcome
    }

    fn defer(&mut self, reason: ProcessInterruptionReason) {
        self.last_deferral.get_or_insert(reason);
        self.deferred.get_or_insert(reason);
    }

    /// Прерывание, отложенное в критической фазе за всю сессию.
    pub fn deferred_interruption(&self) -> Option<ProcessInterruptionReason> {
        self.deferred
    }

    /// Прерывание, которое отложила последняя команда.
    pub fn last_command_deferral(&self) -> Option<ProcessInterruptionReason> {
        self.last_deferral
    }

    /// Прервана ли команда посреди запроса агенту: тогда сторож снимает агента.
    pub fn interrupted(&self) -> bool {
        self.interrupted
    }

    fn exchange_run(
        &self,
        command: &str,
        policy: &WaitPolicy,
        on_batch: &mut dyn FnMut(&[AgentMessage]),
    ) -> Result<AgentReply, AgentError> {
        if policy.cancellation.is_cancelled() {
            return Err(AgentError::NotSent {
                command: command.to_owned(),
            });
        }
        let Some(session) = &self.session else {
            return Err(AgentError::LiveAgentGone {
                detail: "the command session with the live agent is closed".to_owned(),
            });
        };
        let request = Request::Run {
            session: session.id.clone(),
            command: command.to_owned(),
            critical: policy.is_critical(),
            credentials: self.digest.clone(),
        };
        let critical = policy.is_critical();
        // В отказе — срок, который команда получила, а не прошедшее время.
        let budget_ms = policy.deadline.map_or(0, |deadline| {
            u64::try_from(
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis(),
            )
            .unwrap_or(u64::MAX)
        });
        let deadline = policy.deadline.map(tokio::time::Instant::from_std);
        self.runtime.block_on(async {
            let stream = connect_within(&self.channel, self.keeper, QUERY_PATIENCE).await?;
            let (read, mut write) = tokio::io::split(stream);
            let mut reader = BufReader::new(read);
            write_line(&mut write, &request)
                .await
                .map_err(|source| unreachable_at(&self.channel, source))?;
            policy.mark_work_given();
            match await_reply(
                &mut reader,
                &policy.cancellation,
                critical,
                deadline,
                on_batch,
            )
            .await
            {
                Ok(reply) => Ok(reply),
                Err(Abandoned::Failed(error)) => Err(error),
                Err(Abandoned::Cancelled) => {
                    // Строка `cancel` доходит до сторожа и тогда, когда разрыв канала он
                    // увидел бы не сразу.
                    let _ = write_line(&mut write, &Request::Cancel).await;
                    Err(AgentError::Cancelled {
                        command: command.to_owned(),
                        delivered: true,
                    })
                }
                Err(Abandoned::TimedOut) => {
                    let _ = write_line(&mut write, &Request::Cancel).await;
                    Err(AgentError::TimedOut {
                        command: command.to_owned(),
                        timeout_ms: budget_ms,
                    })
                }
            }
        })
    }

    pub fn status(&self) -> Result<KeeperStatus, AgentError> {
        match self.exchange(&Request::Status, QUERY_PATIENCE)? {
            Frame::Status { status } => Ok(status),
            other => Err(unexpected(&other)),
        }
    }

    /// Снимает держателя; ответ — держатели после запроса.
    pub fn release(&self, holder: Holder) -> Result<Vec<Holder>, AgentError> {
        match self.exchange(&Request::Release { holder }, QUERY_PATIENCE)? {
            Frame::Holders { holders } => Ok(holders),
            other => Err(unexpected(&other)),
        }
    }

    /// Сторож отпускает и снимает агента и выходит; ответ приходит, когда агент снят. Ждёт
    /// не дольше [`STOP_PATIENCE`] и до отмены `cancel`: не дождался — [`Stopped::Pending`].
    pub fn stop(&self, cancel: &CancellationToken) -> Result<Removal, AgentError> {
        match self.stop_if(false, false, cancel)? {
            Stopped::Removed => Ok(Removal::Done),
            Stopped::Pending => Ok(Removal::Pending),
            Stopped::InUse { .. } => Err(AgentError::Keeper {
                detail: "the keeper refused an unconditional stop".to_owned(),
            }),
        }
    }

    /// `stop` с условием, которое сторож проверяет под своим замком: `only_idle` — агент не
    /// выполняет команду и сессии нет, `only_unheld` — держателей нет. Снятым агент считается,
    /// только если сторож ответил `stopped` или подтверждённо ушёл ([`Self::gone`]); иной отказ
    /// канала — отказ, а не снятие.
    pub fn stop_if(
        &self,
        only_idle: bool,
        only_unheld: bool,
        cancel: &CancellationToken,
    ) -> Result<Stopped, AgentError> {
        let request = Request::Stop {
            only_idle,
            only_unheld,
        };
        let answer = self.runtime.block_on(async {
            let stream = connect_within(&self.channel, self.keeper, QUERY_PATIENCE).await?;
            let (read, mut write) = tokio::io::split(stream);
            let mut reader = BufReader::new(read);
            write_line(&mut write, &request)
                .await
                .map_err(|source| unreachable_at(&self.channel, source))?;
            // Запрос уже у сторожа: срок и отмена его не отменяют, а только кончают ожидание.
            tokio::select! {
                biased;
                frame = tokio::time::timeout(STOP_PATIENCE, read_line::<_, Frame>(&mut reader)) => {
                    Ok(frame.ok())
                }
                () = cancel.cancelled() => Ok(None),
            }
        });
        match answer {
            Ok(None) => Ok(Stopped::Pending),
            Ok(Some(Ok(Some(Frame::Stopped)))) => Ok(Stopped::Removed),
            Ok(Some(Ok(Some(Frame::Error {
                error: KeeperError::NotIdle { command, holders },
            })))) => Ok(Stopped::InUse { command, holders }),
            Ok(Some(Ok(Some(Frame::Error { error })))) => Err(error.into_agent()),
            Ok(Some(Ok(Some(other)))) => Err(unexpected(&other)),
            Ok(Some(Ok(None) | Err(_))) => {
                let error = AgentError::LiveAgentGone {
                    detail: "the keeper closed the channel before the answer to stop".to_owned(),
                };
                if self.gone(&error) {
                    Ok(Stopped::Removed)
                } else {
                    Err(error)
                }
            }
            Err(error) if self.gone(&error) => Ok(Stopped::Removed),
            Err(error) => Err(error),
        }
    }

    /// Запрос с одним итоговым кадром; отказ сторожа — отказом агентского пути.
    fn exchange(&self, request: &Request, patience: Duration) -> Result<Frame, AgentError> {
        match self.exchange_frame(request, patience)? {
            Frame::Error { error } => Err(error.into_agent()),
            frame => Ok(frame),
        }
    }

    /// Запрос с одним итоговым кадром, как он пришёл. Подключение ждёт не дольше
    /// [`QUERY_PATIENCE`], ответ — не дольше `patience`: зависший сторож — отказ
    /// [`AgentError::KeeperUnreachable`] с родом `TimedOut`.
    fn exchange_frame(&self, request: &Request, patience: Duration) -> Result<Frame, AgentError> {
        self.runtime.block_on(async {
            let stream = connect_within(&self.channel, self.keeper, QUERY_PATIENCE).await?;
            let (read, mut write) = tokio::io::split(stream);
            let mut reader = BufReader::new(read);
            write_line(&mut write, request)
                .await
                .map_err(|source| unreachable_at(&self.channel, source))?;
            match tokio::time::timeout(patience, read_line::<_, Frame>(&mut reader)).await {
                Err(_) => Err(timed_out(&self.channel, patience)),
                Ok(Ok(Some(frame))) => Ok(frame),
                Ok(Ok(None) | Err(_)) => Err(AgentError::LiveAgentGone {
                    detail: "the keeper closed the channel before the answer".to_owned(),
                }),
            }
        })
    }
}

/// Почему клиент перестал ждать ответа на `run`.
enum Abandoned {
    /// Некритическую команду отменили: клиент пишет сторожу `cancel`.
    Cancelled,
    /// Срок некритической команды истёк: клиент пишет сторожу `cancel`.
    TimedOut,
    /// Сторож отказал или ушёл.
    Failed(AgentError),
}

/// Кадры ответа на `run` до итогового. Чтение кадра создаётся один раз на кадр и переживает
/// отмену и срок: `read_line` к отмене не устойчив, и брошенное посреди строки чтение теряло бы
/// половину кадра. Пришедший кадр важнее отмены и срока. Некритическую команду отмена и срок
/// бросают; критическую — нет: клиент один раз пишет строку отложенного прерывания, как
/// разовый агент, и ждёт исхода.
async fn await_reply<R>(
    reader: &mut R,
    cancellation: &CancellationToken,
    critical: bool,
    deadline: Option<tokio::time::Instant>,
    on_batch: &mut dyn FnMut(&[AgentMessage]),
) -> Result<AgentReply, Abandoned>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let expired = async {
        match deadline {
            Some(deadline) => tokio::time::sleep_until(deadline).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(expired);
    let mut cancel_noted = false;
    let mut deadline_noted = false;
    let mut messages = Vec::new();
    loop {
        let read = read_line::<_, Frame>(&mut *reader);
        tokio::pin!(read);
        let frame = loop {
            tokio::select! {
                biased;
                frame = &mut read => break frame,
                () = cancellation.cancelled(), if !cancel_noted => {
                    if !critical {
                        // Та же строка, что у разового агента: работа команды брошена.
                        tracing::info!("{}", crate::platform::agent::AGENT_COMMAND_ABANDONED);
                        return Err(Abandoned::Cancelled);
                    }
                    cancel_noted = true;
                    note_deferral(ProcessInterruptionReason::Cancelled);
                }
                () = &mut expired, if !deadline_noted => {
                    if !critical {
                        return Err(Abandoned::TimedOut);
                    }
                    deadline_noted = true;
                    note_deferral(ProcessInterruptionReason::TimedOut);
                }
            }
        };
        match frame {
            Ok(Some(Frame::Batch { messages: batch })) => {
                on_batch(&batch);
                messages.extend(batch);
            }
            Ok(Some(Frame::Done)) => return Ok(AgentReply { messages }),
            Ok(Some(Frame::Error { error })) => return Err(Abandoned::Failed(error.into_agent())),
            Ok(Some(other)) => return Err(Abandoned::Failed(unexpected(&other))),
            Ok(None) | Err(_) => {
                return Err(Abandoned::Failed(AgentError::LiveAgentGone {
                    detail: "the keeper closed the channel before the reply".to_owned(),
                }))
            }
        }
    }
}

/// Строка отложенного прерывания критической команды, как у разового агента. Команду в
/// журнал не пишет: маски учётных данных у клиента нет.
fn note_deferral(reason: ProcessInterruptionReason) {
    tracing::warn!(
        reason = ?reason,
        "{}",
        crate::platform::process::CRITICAL_INTERRUPTION_DEFERRED
    );
}

/// Завершает процесс сторожа, которого эта команда сама запустила.
#[cfg(windows)]
fn terminate_keeper(pid: u32) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    // SAFETY: plain values; the handle is checked and closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let terminated = TerminateProcess(handle, 1);
        let error = std::io::Error::last_os_error();
        CloseHandle(handle);
        if terminated == 0 {
            return Err(error);
        }
    }
    Ok(())
}

/// Завершает процесс сторожа, которого эта команда сама запустила.
#[cfg(unix)]
fn terminate_keeper(pid: u32) -> std::io::Result<()> {
    let pid = libc::pid_t::try_from(pid).map_err(std::io::Error::other)?;
    // SAFETY: a plain signal to one process id that this command started.
    if unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(unix, windows)))]
fn terminate_keeper(_pid: u32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this system cannot terminate a process",
    ))
}

/// Подключение к каналу сторожа не дольше `patience`.
async fn connect_within(
    channel: &str,
    keeper: u32,
    patience: Duration,
) -> Result<Stream, AgentError> {
    match tokio::time::timeout(patience, connect(channel, keeper)).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(source)) => Err(unreachable_at(channel, source)),
        Err(_) => Err(timed_out(channel, patience)),
    }
}

fn timed_out(channel: &str, patience: Duration) -> AgentError {
    unreachable_at(
        channel,
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("the keeper did not answer within {} s", patience.as_secs()),
        ),
    )
}

/// Ответ сторожа на `whereabouts`: его ключ, дом агента и процесс.
struct Whereabouts {
    key: String,
    home: PathBuf,
    pid: u32,
}

/// Спрашивает сторожа на канале `channel`, где он живёт. Канал должен обслуживать процесс своей
/// учётной записи, и это тот самый процесс, что назвал себя в ответе: чужой процесс, занявший
/// имя канала, команде дом не подсунет.
async fn whereabouts(channel: &str) -> Result<Whereabouts, AgentError> {
    let (stream, server) = match tokio::time::timeout(QUERY_PATIENCE, connect_own(channel)).await {
        Ok(Ok(connected)) => connected,
        Ok(Err(source)) => return Err(unreachable_at(channel, source)),
        Err(_) => return Err(timed_out(channel, QUERY_PATIENCE)),
    };
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    write_line(&mut write, &Request::Whereabouts)
        .await
        .map_err(|source| unreachable_at(channel, source))?;
    match tokio::time::timeout(QUERY_PATIENCE, read_line::<_, Frame>(&mut reader)).await {
        Err(_) => Err(timed_out(channel, QUERY_PATIENCE)),
        Ok(Ok(Some(Frame::Whereabouts { key, home, pid, .. })))
            if server.is_none_or(|server| server == pid) =>
        {
            Ok(Whereabouts { key, home, pid })
        }
        Ok(Ok(Some(other))) => Err(unexpected(&other)),
        Ok(Ok(None) | Err(_)) => Err(AgentError::LiveAgentGone {
            detail: "the keeper closed the channel before the answer".to_owned(),
        }),
    }
}

/// Ключи живых сторожей учётной записи для предела: каналы, которые есть сейчас (уходящий сторож
/// держит свой, пока его агент не ушёл), и сторожа 0.17.0–0.17.3 по их записям. Занятый сторож
/// тоже занимает место.
fn account_keepers(registry: &Registry) -> Vec<String> {
    let mut keys: Vec<String> = registry
        .channels()
        .into_iter()
        .map(|listed| listed.key)
        .collect();
    keys.extend(
        legacy_keys(registry)
            .into_iter()
            .map(|(home, _)| home.key().to_owned()),
    );
    keys
}

/// Сторожа 0.17.0–0.17.3 с живой записью в каталоге состояния: свой процесс по записи или
/// запуск, который ведёт живой раннер. Только читает.
fn legacy_keys(registry: &Registry) -> Vec<(KeeperHome, ServiceRecord)> {
    discover_legacy(registry, false).unwrap_or_default()
}

fn require_direct_directory(path: &std::path::Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata)
            if !crate::support::path::is_indirect_entry(&metadata) && metadata.is_dir() =>
        {
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
        Ok(_) => Err(incomplete_discovery()),
    }
}

fn discover_legacy(
    registry: &Registry,
    strict: bool,
) -> std::io::Result<Vec<(KeeperHome, ServiceRecord)>> {
    let machine = machine_fingerprint();
    let legacy = legacy_agents_path(registry.state());
    if strict && !require_direct_directory(&legacy)? {
        return Ok(Vec::new());
    }
    let dirs = match std::fs::read_dir(&legacy) {
        Ok(dirs) => dirs,
        Err(error) if strict && error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        Err(_) => return Ok(Vec::new()),
    };
    let mut found = Vec::new();
    for dir in dirs {
        let dir = match dir {
            Ok(dir) => dir,
            Err(error) if strict => return Err(error),
            Err(_) => continue,
        };
        let Some(key) = dir.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let home = if strict {
            let Some(home) = KeeperHome::legacy_candidate(registry, &key) else {
                continue;
            };
            // Neither redirects nor denied metadata reads prove absence.
            if !require_direct_directory(&dir.path())?
                || !require_direct_directory(home.paths().root())?
            {
                continue;
            }
            home
        } else {
            if !dir.path().is_dir() {
                continue;
            }
            let Some(home) = KeeperHome::legacy(registry, &key) else {
                continue;
            };
            home
        };
        match observe_service(
            home.paths(),
            machine.as_deref(),
            &process_facts,
            &|record| adopt_recorded_pid(record, &process_facts, machine.as_deref()),
        ) {
            Observed::Own(record) | Observed::Starting(record) => found.push((home, record)),
            Observed::Nothing if strict => return Err(incomplete_discovery()),
            Observed::Nothing | Observed::Stale => {}
        }
    }
    Ok(found)
}

fn incomplete_discovery() -> std::io::Error {
    std::io::Error::other("Cannot verify the live agent registry")
}

/// Живые сторожа учётной записи и их записи: по каналам — каждый называет свой дом
/// (`whereabouts`), запись читается там, и её процесс — тот, что ответил; сторожа
/// 0.17.0–0.17.3 — по записям в каталоге состояния. Сторож без записи (ещё пишет её или его дом
/// убрали) и не ответивший не идут.
fn live_keys(registry: &Registry) -> Vec<(KeeperHome, ServiceRecord)> {
    discover_keys(registry, false).unwrap_or_else(|_| legacy_keys(registry))
}

fn discover_keys(
    registry: &Registry,
    strict: bool,
) -> std::io::Result<Vec<(KeeperHome, ServiceRecord)>> {
    let machine = machine_fingerprint();
    let runtime = runtime()?;
    let mut found = Vec::new();
    for listed in registry.list_channels(strict)? {
        let observed = (|| {
            let answer = runtime.block_on(whereabouts(&listed.channel)).ok()?;
            if !crate::platform::live_registry::is_key(&answer.key)
                || !answer.key.starts_with(&listed.key)
            {
                return None;
            }
            let home = KeeperHome::found(registry, &answer.key, &answer.home).ok()?;
            match observe_service(
                home.paths(),
                machine.as_deref(),
                &process_facts,
                &|record| adopt_recorded_pid(record, &process_facts, machine.as_deref()),
            ) {
                Observed::Own(record) if record.pid == Some(answer.pid) => Some((home, record)),
                _ => None,
            }
        })();
        match observed {
            Some(entry) => found.push(entry),
            None if strict => return Err(incomplete_discovery()),
            None => {}
        }
    }
    found.extend(discover_legacy(registry, strict)?);
    Ok(found)
}

/// Живые сторожа учётной записи с каналом, которому можно задать вопрос, и их записи.
pub fn live_keepers(registry: &Registry) -> Vec<(LiveKeeper, ServiceRecord)> {
    live_keys(registry)
        .into_iter()
        .filter_map(|(home, record)| {
            let keeper = record.pid?;
            let key = home.key().to_owned();
            let client = KeeperClient::detached(home, keeper).ok()?;
            Some((LiveKeeper { key, client }, record))
        })
        .collect()
}

/// Живые агенты базы `infobase` (путь в каноническом виде) с их состоянием. Состояние
/// спрашивается под замком учётной записи: пока его держат, новый агент не поднимается. Сторож,
/// который не ответил за [`QUERY_PATIENCE`], идёт с отказом.
pub fn keepers_of(
    registry: &Registry,
    infobase: &str,
) -> Vec<(LiveKeeper, Result<KeeperStatus, AgentError>)> {
    query_keepers(registry, infobase, false).unwrap_or_else(|error| {
        tracing::warn!(%error, "the live agent registry cannot be read");
        Vec::new()
    })
}

type KeeperQuery = (LiveKeeper, Result<KeeperStatus, AgentError>);

/// Keep ordinary best-effort discovery separate from evidence of absence.
/// The account lock covers enumeration and all status requests together.
pub(crate) fn query_keepers(
    registry: &Registry,
    infobase: &str,
    strict: bool,
) -> std::io::Result<Vec<KeeperQuery>> {
    let _account = registry.lock()?;
    let records = if strict {
        discover_keys(registry, true)?
    } else {
        live_keys(registry)
    };
    let mut found = Vec::new();
    for (home, record) in records {
        let Some(agent) = record.agent else {
            if strict {
                return Err(incomplete_discovery());
            }
            continue;
        };
        if agent.infobase != infobase {
            continue;
        }
        let Some(pid) = record.pid else {
            if strict {
                return Err(incomplete_discovery());
            }
            continue;
        };
        let key = home.key().to_owned();
        let client = match KeeperClient::detached(home, pid) {
            Ok(client) => client,
            Err(error) if strict => return Err(error),
            Err(_) => continue,
        };
        let status = client.status();
        found.push((LiveKeeper { key, client }, status));
    }
    Ok(found)
}

/// [`keepers_of`] для подсказок и превью: без каналов сторожей и без каталога сторожей прежней
/// раскладки — сразу пусто, без замка учётной записи и без каталогов.
pub fn keepers_of_seen(
    registry: &Registry,
    infobase: &str,
) -> Vec<(LiveKeeper, Result<KeeperStatus, AgentError>)> {
    if registry.channels().is_empty() && !legacy_agents_path(registry.state()).is_dir() {
        return Vec::new();
    }
    keepers_of(registry, infobase)
}

/// Снимает живого агента дома `home`, если он есть; ответ — был ли он. Агента, который
/// выполняет критическую команду, сторож снимает после неё.
pub fn stop_keeper(home: KeeperHome) -> Result<bool, AgentError> {
    match KeeperClient::attach(home) {
        Ok(Some(keeper)) => keeper.stop(&CancellationToken::new()).map(|_| true),
        Ok(None) => Ok(false),
        Err(error) => Err(AgentError::Keeper {
            detail: error.to_string(),
        }),
    }
}

/// Освобождает место на пределе: снимает простаивающего дольше всех живого агента без
/// держателей, кроме своего ключа `own`. Условие «простаивает и без держателей» сторож проверяет
/// сам под своим замком (`stop` с `only_idle` и `only_unheld`): команда, открывшая сессию между
/// вопросом и снятием, агента сохраняет. Освобождением считается только подтверждённое снятие.
/// Снять некого — ответ говорит, освободится ли кто-то сам (выполняет команду без держателей,
/// свежий, закрывается, не ответил) или удерживаются все. Сторожа другой версии раннера условным
/// `stop` не трогают — прежний сторож понял бы его как безусловный, — а ждут его простоя.
fn make_room(
    registry: &Registry,
    own: &str,
    cancel: &CancellationToken,
    silent: &mut std::collections::HashMap<String, Instant>,
) -> Room {
    let ours = Some(env!("CARGO_PKG_VERSION"));
    let mut idle: Vec<(u64, LiveKeeper, String)> = Vec::new();
    let mut wait: Option<String> = None;
    let mut held = Vec::new();
    let found = live_keys(registry);
    // Канал есть, а записи с ответом нет: сторож поднимается, уходит или не отвечает — место он
    // занимает, и снять его некому. Молчащего дольше [`SILENCE_LIMIT`] ожидание не продлевает.
    for key in account_keepers(registry) {
        let named = found
            .iter()
            .any(|(home, _)| home.key().starts_with(&key) || key.starts_with(home.key()));
        if key == own || own.starts_with(&key) || named {
            continue;
        }
        let since = *silent.entry(key.clone()).or_insert_with(Instant::now);
        if since.elapsed() < SILENCE_LIMIT {
            wait.get_or_insert_with(|| "a live agent to start, to close or to answer".to_owned());
        } else {
            held.push(HeldAgent {
                key,
                infobase: None,
                work_path: None,
                holders: Vec::new(),
                answering: false,
            });
        }
    }
    for (home, record) in found {
        let key = home.key().to_owned();
        if key == own {
            continue;
        }
        let place = place_of(&record);
        let infobase = record.agent.as_ref().map(|agent| agent.infobase.clone());
        let work_path = record
            .agent
            .as_ref()
            .and_then(|agent| agent.work_path.clone());
        // Запись «запускается» предел уже занимает, а канала у неё ещё нет.
        let Some(client) = record
            .pid
            .and_then(|pid| KeeperClient::detached(home, pid).ok())
        else {
            wait.get_or_insert_with(|| "a live agent to start".to_owned());
            continue;
        };
        let keeper = LiveKeeper { key, client };
        let status = keeper.client.status();
        if status.is_ok() {
            silent.remove(&keeper.key);
        }
        match status {
            Err(error) => {
                tracing::warn!(key = %keeper.key, %error, "a live agent did not answer its status");
                let since = *silent
                    .entry(keeper.key.clone())
                    .or_insert_with(Instant::now);
                if since.elapsed() < SILENCE_LIMIT {
                    wait.get_or_insert_with(|| format!("{place} to answer"));
                } else {
                    held.push(HeldAgent {
                        key: keeper.key.clone(),
                        infobase,
                        work_path,
                        holders: Vec::new(),
                        answering: false,
                    });
                }
            }
            Ok(status) if status.closing => {
                wait.get_or_insert_with(|| format!("{place} to close"));
            }
            Ok(status) if !status.holders.is_empty() => held.push(HeldAgent {
                key: keeper.key.clone(),
                infobase,
                work_path,
                holders: status.holders,
                answering: true,
            }),
            Ok(status) if status.holds_the_infobase() => {
                wait.get_or_insert_with(|| {
                    format!("{place} to finish '{}'", verb(status.command()))
                });
            }
            Ok(status) if status.fresh => {
                wait.get_or_insert_with(|| {
                    format!("{place} to be taken by the command that started it")
                });
            }
            Ok(_) if record.version.as_deref() != ours => {
                wait.get_or_insert_with(|| {
                    format!("{place} of another runner version to idle out")
                });
            }
            Ok(status) => idle.push((status.idle_ms, keeper, place)),
        }
    }
    idle.sort_by_key(|(idle_ms, _, _)| std::cmp::Reverse(*idle_ms));
    for (_, keeper, place) in idle {
        match keeper.client.stop_if(true, true, cancel) {
            Ok(Stopped::Removed) => {
                tracing::info!(key = %keeper.key, "an idle live agent is removed to stay within the limit");
                return Room::Freed;
            }
            Ok(Stopped::Pending) => {
                wait.get_or_insert_with(|| format!("{place} to close"));
            }
            Ok(Stopped::InUse { command, holders }) => {
                tracing::debug!(key = %keeper.key, "the live agent got busy before it was removed");
                if holders.is_empty() {
                    wait.get_or_insert_with(|| {
                        format!("{place} to finish '{}'", verb(command.as_deref()))
                    });
                }
            }
            Err(error) => {
                tracing::warn!(key = %keeper.key, %error, "an idle live agent was not removed");
                wait.get_or_insert_with(|| format!("{place} to answer"));
            }
        }
    }
    match wait {
        Some(what) => Room::Wait(what),
        None => Room::Held(held),
    }
}

/// Глагол команды чужого агента — первые два слова (`config dump-cfg`): её ключи и пути в
/// строку ожидания не идут.
fn verb(command: Option<&str>) -> String {
    match command {
        Some(command) => command
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" "),
        None => "its command".to_owned(),
    }
}

/// Живой агент для строки ожидания: база и рабочая копия по его записи.
fn place_of(record: &ServiceRecord) -> String {
    let Some(agent) = record.agent.as_ref() else {
        return "a live agent".to_owned();
    };
    match &agent.work_path {
        Some(work_path) => format!(
            "the live agent of {} (working copy {work_path})",
            agent.infobase
        ),
        None => format!("the live agent of {}", agent.infobase),
    }
}

fn unreachable_at(channel: &str, source: std::io::Error) -> AgentError {
    AgentError::KeeperUnreachable {
        channel: channel.to_owned(),
        source,
    }
}

fn unexpected(frame: &Frame) -> AgentError {
    AgentError::Keeper {
        detail: format!("the keeper gave an unexpected answer: {frame:?}"),
    }
}

/// Сколько живёт копия раннера, которую никто не держит, и недописанная копия: моложе их не
/// трогают — их может прямо сейчас класть другой клиент.
const STALE_COPY: Duration = Duration::from_secs(10 * 60);

/// Копия исполняемого файла раннера, из которой запускается сторож:
/// `workPath/agent/live/bin/<версия>/<метка>/<имя>`. Метка — от размера и времени изменения
/// файла, поэтому пересобранный раннер той же версии получает свою копию, а работающий сторож
/// держит свою. Прежние копии, из которых не работает ни один сторож этой рабочей копии, и
/// брошенные недописанные копии убираются.
fn keeper_exe(live: &Path) -> std::io::Result<PathBuf> {
    let source = std::env::current_exe()?;
    let name = source
        .file_name()
        .ok_or_else(|| std::io::Error::other("the runner executable has no file name"))?
        .to_owned();
    let stamp = stamp_of(&source)?;
    let dir = live.join("bin").join(env!("CARGO_PKG_VERSION")).join(stamp);
    let target = dir.join(&name);
    sweep_copies(live, &dir);
    if target.is_file() {
        return Ok(target);
    }
    std::fs::create_dir_all(&dir)?;
    let staged = dir.join(format!(
        ".{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::copy(&source, &staged)?;
    match std::fs::rename(&staged, &target) {
        Ok(()) => Ok(target),
        // Другой клиент успел положить ту же копию.
        Err(_) if target.is_file() => {
            let _ = std::fs::remove_file(&staged);
            Ok(target)
        }
        Err(error) => {
            let _ = std::fs::remove_file(&staged);
            Err(error)
        }
    }
}

/// Отметка сборки исполняемого файла `path`: его размер и время изменения. Два файла одной
/// версии раннера из разных сборок получают разные отметки.
fn stamp_of(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let metadata = std::fs::metadata(path)?;
    let modified = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let digest = Sha256::new()
        .chain_update(metadata.len().to_be_bytes())
        .chain_update(modified.to_be_bytes())
        .finalize();
    Ok(digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Отметка сборки этого раннера — часть ключа живого агента: сторож другой сборки той же версии
/// говорит другим протоколом, и команда его не берёт (#644). Файла не прочитать — пусто: ключ
/// тогда различает только версию.
pub fn build_stamp() -> String {
    std::env::current_exe()
        .and_then(|exe| stamp_of(&exe))
        .unwrap_or_default()
}

/// Убирает копии раннера под `<live>/bin` (или `<state>/bin` прежней раскладки), кроме
/// `current` и тех, из которых работает живой сторож, и недописанные копии старше
/// [`STALE_COPY`]. Отказы не мешают: копию, которую держит процесс, Windows удалить не даст, и её
/// уберёт следующий раз.
fn sweep_copies(root: &Path, current: &Path) {
    let in_use = live_keeper_bins(root);
    let old = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age >= STALE_COPY)
    };
    let Ok(versions) = std::fs::read_dir(root.join("bin")) else {
        return;
    };
    for version in versions.flatten() {
        let Ok(stamps) = std::fs::read_dir(version.path()) else {
            continue;
        };
        for stamp in stamps.flatten() {
            let path = stamp.path();
            if path == current {
                if let Ok(files) = std::fs::read_dir(&path) {
                    for file in files.flatten() {
                        let file = file.path();
                        if file.extension().is_some_and(|extension| extension == "tmp")
                            && old(&file)
                        {
                            let _ = std::fs::remove_file(file);
                        }
                    }
                }
                continue;
            }
            let files_old = std::fs::read_dir(&path)
                .is_ok_and(|files| files.flatten().all(|file| old(&file.path())));
            if in_use.iter().any(|bin| bin.starts_with(&path)) || !files_old {
                continue;
            }
            let _ = std::fs::remove_dir_all(&path);
        }
        let _ = std::fs::remove_dir(version.path());
    }
}

/// Исполняемые файлы, из которых работают живые сторожа под `root`: в каталоге живых агентов
/// рабочей копии — дома `<key16>/`, в каталоге состояния прежней раскладки — `agents/<key>/agent/`.
fn live_keeper_bins(root: &Path) -> Vec<PathBuf> {
    let machine = machine_fingerprint();
    let mut homes: Vec<crate::platform::service_record::ServicePaths> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(crate::platform::live_registry::is_key)
            {
                homes.push(crate::platform::service_record::ServicePaths::under(
                    root,
                    &name.to_string_lossy(),
                ));
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(legacy_agents_path(root)) {
        for entry in entries.flatten() {
            homes.push(crate::platform::service_record::ServicePaths::under(
                &entry.path(),
                LEGACY_SERVICE,
            ));
        }
    }
    homes
        .iter()
        .filter_map(|paths| {
            match observe_service(paths, machine.as_deref(), &process_facts, &|record| {
                adopt_recorded_pid(record, &process_facts, machine.as_deref())
            }) {
                Observed::Own(record) => Some(record.bin),
                Observed::Starting(_) | Observed::Nothing | Observed::Stale => None,
            }
        })
        .collect()
}

/// Убирает то, что 0.17.0–0.17.3 оставили в каталоге состояния учётной записи (#735): каталоги
/// ключей без живого сторожа, копии раннера, из которых не работает ни один сторож, а когда живых
/// сторожей прежней раскладки не осталось — соль и замок реестра; пустой каталог состояния на
/// своём месте по умолчанию уходит тоже. Сторожа прежней раскладки, которые ещё живы, остаются:
/// их уберёт следующий подъём после их простоя. Всё — по возможности: отказ команду не
/// останавливает.
fn sweep_former_layout(registry: &Registry) {
    let state = registry.state();
    let agents = legacy_agents_path(state);
    if !agents.is_dir() && !state.join("bin").is_dir() && !state.join("account-salt").is_file() {
        return;
    }
    // Живые сторожа прежней раскладки и уборка — под её замком: команда прежней версии пишет
    // запись «запускается» под ним же. Замок, уходя, убирает свои файлы сам.
    let alive = match crate::platform::live_registry::lock_legacy_registry(state) {
        Some(Ok(_former)) => {
            let alive = legacy_keys(registry);
            for entry in std::fs::read_dir(&agents).into_iter().flatten().flatten() {
                let path = entry.path();
                let key = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() && !alive.iter().any(|(home, _)| home.key() == key) {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
            alive.len()
        }
        Some(Err(error)) => {
            tracing::debug!(%error, "the former live agent registry is not swept");
            return;
        }
        None => 0,
    };
    let _ = std::fs::remove_dir(&agents);
    sweep_copies(state, &PathBuf::new());
    let _ = std::fs::remove_dir(state.join("bin"));
    if alive == 0 {
        let _ = std::fs::remove_file(state.join("account-salt"));
        // На Windows в каталоге состояния больше ничего нет; на Unix в нём сокеты сторожей.
        if cfg!(windows) && crate::support::machine::account::state_location_is_default() {
            let _ = std::fs::remove_dir(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Дом агента для теста: рабочая копия — `dir`, реестр учётной записи — `dir/state`.
    fn test_home(dir: &Path, key: &str) -> KeeperHome {
        let registry = Registry::at(dir.join("state"));
        registry.prepare().unwrap();
        let home = KeeperHome::of(&registry, dir, key).unwrap();
        home.prepare().unwrap();
        home
    }

    /// Сторож запускается из своей копии раннера, а не из файла, который обновляют
    /// (`INV.PLATFORM.A-LIVE-AGENT-DIES-WITH-ITS-KEEPER`); вторая копия той же сборки не
    /// делается, а брошенные копии убираются.
    #[test]
    fn the_keeper_runs_from_its_own_copy_of_the_runner() {
        let state = tempfile::tempdir().unwrap();
        let stale = state.path().join("bin").join("0.0.1").join("abcdef");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("v8-runner"), "old").unwrap();
        let old = SystemTime::now() - STALE_COPY - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(stale.join("v8-runner"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let first = keeper_exe(state.path()).unwrap();
        let second = keeper_exe(state.path()).unwrap();
        assert_eq!(first, second);
        assert!(first.starts_with(state.path().join("bin").join(env!("CARGO_PKG_VERSION"))));
        assert_eq!(
            std::fs::metadata(&first).unwrap().len(),
            std::fs::metadata(std::env::current_exe().unwrap())
                .unwrap()
                .len()
        );
        assert_eq!(
            std::fs::read_dir(first.parent().unwrap()).unwrap().count(),
            1
        );
        assert!(!stale.exists(), "a copy no keeper runs from is swept");
    }

    /// Что делает поддельный сторож после первого кадра ответа.
    #[derive(Clone, Copy)]
    enum After {
        /// Ждёт, что клиент напишет или уйдёт, и отдаёт прочитанное.
        Probe,
        /// Через `ms` отвечает `done`.
        DoneAfter(u64),
    }

    /// Клиент с открытой сессией, приёмник «запрос и что клиент написал после», отбой
    /// поддельному сторожу и каталог состояния.
    type FakeKeeper = (
        KeeperClient,
        std::sync::mpsc::Receiver<(Request, Option<String>)>,
        std::sync::mpsc::Sender<()>,
        tempfile::TempDir,
    );

    /// Поддельный сторож на одно подключение `run`: отвечает кадром `batch`, затем `after`.
    /// Ответ — клиент с открытой сессией и приёмник: запрос и то, что клиент написал после.
    fn fake_keeper(after: After) -> FakeKeeper {
        use tokio::io::AsyncReadExt;

        // Путь сокета короток: временный каталог macOS для него слишком длинен.
        let state = if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        let home = test_home(state.path(), &"ab".repeat(16));
        let channel = if cfg!(windows) {
            format!(
                r"\\.\pipe\v8-runner-agent-test-{}",
                uuid::Uuid::new_v4().simple()
            )
        } else {
            home.channel()
        };
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let server_channel = channel.clone();
        let (bound_tx, bound_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let mut listener = super::super::channel::Listener::bind(&server_channel).unwrap();
                bound_tx.send(()).unwrap();
                let stream = listener.accept().await.unwrap();
                let (read, mut write) = tokio::io::split(stream);
                let mut reader = BufReader::new(read);
                let request: Request = read_line(&mut reader).await.unwrap().unwrap();
                let batch: Vec<AgentMessage> = serde_json::from_str(
                    r#"[{"type":"progress","body":{"message":"dump","percent":10}}]"#,
                )
                .unwrap();
                write_line(&mut write, &Frame::Batch { messages: batch })
                    .await
                    .unwrap();
                let written = match after {
                    After::Probe => {
                        let mut probe = [0u8; 64];
                        tokio::time::timeout(Duration::from_secs(5), reader.read(&mut probe))
                            .await
                            .ok()
                            .map(|read| {
                                String::from_utf8_lossy(&probe[..read.unwrap_or(0)]).into_owned()
                            })
                    }
                    After::DoneAfter(ms) => {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                        write_line(&mut write, &Frame::Done).await.unwrap();
                        None
                    }
                };
                seen_tx.send((request, written)).unwrap();
                // Клиент ещё жив: сторож видит строку `cancel`, а не выход процесса.
                let _ = done_rx.recv_timeout(Duration::from_secs(10));
                listener.remove();
            });
        });
        bound_rx.recv().unwrap();
        let mut client = KeeperClient::detached(home, std::process::id()).unwrap();
        client.channel = channel;
        client.digest = "digest".to_owned();
        client.session = Some(OpenSession {
            id: "session".to_owned(),
            stream: BufReader::new(Box::new(tokio::io::duplex(64).0)),
            connected: Vec::new(),
        });
        (client, seen_rx, done_tx, state)
    }

    /// Клиент отдаёт кадры по мере прихода, а отменённая некритическая команда пишет сторожу
    /// `cancel`, и сторож видит уход клиента, пока тот ещё жив
    /// (`INV.PLATFORM.AN-INTERRUPTED-COMMAND-REMOVES-THE-LIVE-AGENT`).
    #[test]
    fn a_cancelled_run_leaves_the_channel_and_the_keeper_sees_it() {
        let (mut client, seen, done, _state) = fake_keeper(After::Probe);
        let cancellation = tokio_util::sync::CancellationToken::new();
        let policy = WaitPolicy::for_keeper(cancellation.clone(), false);
        let mut batches = 0;
        let outcome = client.run("config dump-config-to-files --dir d", &policy, &mut |_| {
            batches += 1;
            cancellation.cancel();
        });
        assert!(
            matches!(
                outcome,
                Err(AgentError::Cancelled {
                    delivered: true,
                    ..
                })
            ),
            "{outcome:?}"
        );
        assert_eq!(batches, 1);
        let (request, left) = seen.recv_timeout(Duration::from_secs(10)).unwrap();
        let _ = done.send(());
        assert!(
            matches!(request, Request::Run { critical: false, ref credentials, ref session, .. }
                if credentials == "digest" && session == "session"),
            "{request:?}"
        );
        assert!(
            left.is_some(),
            "the keeper sees the client leave while the client still lives"
        );
        assert!(client.interrupted());
    }

    /// Срок шага у живого агента — тот же, что у разового: некритическую команду он прерывает
    /// строкой `cancel` и отказом `TimedOut`, и сторож снимает агента
    /// (`INV.PLATFORM.AN-INTERRUPTED-COMMAND-REMOVES-THE-LIVE-AGENT`).
    #[test]
    fn a_run_past_its_deadline_is_cancelled() {
        let (mut client, seen, done, _state) = fake_keeper(After::Probe);
        let mut policy = WaitPolicy::for_keeper(tokio_util::sync::CancellationToken::new(), false);
        policy.deadline = Some(Instant::now() + Duration::from_millis(300));
        let outcome = client.run("config dump-config-to-files --dir d", &policy, &mut |_| {});
        assert!(
            matches!(outcome, Err(AgentError::TimedOut { .. })),
            "{outcome:?}"
        );
        let (_, written) = seen.recv_timeout(Duration::from_secs(10)).unwrap();
        let _ = done.send(());
        assert!(
            written
                .as_deref()
                .is_some_and(|line| line.contains("cancel")),
            "the keeper gets `cancel`: {written:?}"
        );
        assert!(client.interrupted(), "the timed-out agent is removed");
        assert_eq!(client.last_command_deferral(), None);
    }

    /// Критическую команду срок не прерывает: её доводят до исхода, а истёкший срок команда
    /// называет отложенным прерыванием, как с разовым агентом.
    #[test]
    fn a_critical_run_past_its_deadline_is_finished_and_the_deadline_is_deferred() {
        let (mut client, seen, done, _state) = fake_keeper(After::DoneAfter(800));
        let mut policy = WaitPolicy::for_keeper(tokio_util::sync::CancellationToken::new(), true);
        policy.deadline = Some(Instant::now() + Duration::from_millis(100));
        let outcome = client.run("config update-db-cfg", &policy, &mut |_| {});
        let _ = seen.recv_timeout(Duration::from_secs(10)).unwrap();
        let _ = done.send(());
        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(
            client.last_command_deferral(),
            Some(ProcessInterruptionReason::TimedOut)
        );
        assert_eq!(
            client.deferred_interruption(),
            Some(ProcessInterruptionReason::TimedOut)
        );
        assert!(
            !client.interrupted(),
            "the finished command keeps the agent"
        );
    }

    /// Отмена, пока поднятый командой сторож поднимает агента, возвращается сразу и завершает
    /// его процесс: свежего агента не остаётся, и команда не ждёт подъёма агента.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_cancelled_start_returns_at_once_and_terminates_the_keeper() {
        let state = if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        let home = test_home(state.path(), &"0c".repeat(16));
        let mut keeper = a_live_process();
        let client = KeeperClient::detached(home, keeper.id()).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let started = Instant::now();
        let outcome = client.await_start(
            keeper.id(),
            started + Duration::from_secs(60),
            &EarlyWait {
                cancel: &cancel,
                stop: &CancellationToken::new(),
            },
        );
        assert!(
            matches!(
                outcome,
                Err(KeeperStartError::Agent(AgentError::NotSent { .. }))
            ),
            "{outcome:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the cancellation returned at once: {:?}",
            started.elapsed()
        );
        let exited = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            keeper.try_wait().ok().flatten().is_some()
        });
        assert!(exited, "the keeper the command started is terminated");
    }

    /// Команда, которая перестала ждать агента, поднятого заранее (отказ до работы, другой
    /// исполнитель), возвращается сразу, но сторожа не снимает: агент живёт по обычным правилам
    /// живого агента (#574).
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_start_the_command_stopped_waiting_for_keeps_the_keeper() {
        let state = if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        let home = test_home(state.path(), &"0d".repeat(16));
        let mut keeper = a_live_process();
        let client = KeeperClient::detached(home, keeper.id()).unwrap();
        let stop = CancellationToken::new();
        stop.cancel();
        let started = Instant::now();
        let outcome = client.await_start(
            keeper.id(),
            started + Duration::from_secs(60),
            &EarlyWait {
                cancel: &CancellationToken::new(),
                stop: &stop,
            },
        );
        assert!(
            matches!(
                outcome,
                Err(KeeperStartError::Agent(AgentError::NotSent { .. }))
            ),
            "{outcome:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            keeper.try_wait().ok().flatten().is_none(),
            "the keeper outlives a command that stopped waiting for it"
        );
        let _ = keeper.kill();
        let _ = keeper.wait();
    }

    /// Начало сессии, которого команда больше не ждёт, кончается по `stop`, даже если сторож
    /// молчит (подключение к базе он не прерывает): ожидание ограничено, и сторож видит уход
    /// клиента (#574).
    #[test]
    fn a_begin_the_command_stopped_waiting_for_returns_at_once() {
        let state = if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        let home = test_home(state.path(), &"0e".repeat(16));
        let channel = if cfg!(windows) {
            format!(
                r"\\.\pipe\v8-runner-agent-test-{}",
                uuid::Uuid::new_v4().simple()
            )
        } else {
            home.channel()
        };
        let (bound_tx, bound_rx) = std::sync::mpsc::channel();
        let (left_tx, left_rx) = std::sync::mpsc::channel();
        let server_channel = channel.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let mut listener = super::super::channel::Listener::bind(&server_channel).unwrap();
                bound_tx.send(()).unwrap();
                let stream = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let request: Request = read_line(&mut reader).await.unwrap().unwrap();
                assert!(matches!(request, Request::Begin { .. }), "{request:?}");
                // Сторож подключает агента и не отвечает; клиент уходит по `stop`.
                let after = tokio::time::timeout(
                    Duration::from_secs(10),
                    read_line::<_, Request>(&mut reader),
                )
                .await;
                left_tx
                    .send(matches!(after, Ok(Ok(None)) | Ok(Err(_))))
                    .unwrap();
                listener.remove();
            });
        });
        bound_rx.recv().unwrap();
        let mut client = KeeperClient::detached(home, std::process::id()).unwrap();
        client.channel = channel;
        client.digest = "digest".to_owned();
        let stop = CancellationToken::new();
        let stopper = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            stopper.cancel();
        });
        let started = Instant::now();
        let outcome = client.begin(&stop);
        assert!(
            matches!(
                outcome,
                Err(KeeperStartError::Agent(AgentError::NotSent { .. }))
            ),
            "{outcome:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the begin waited past its stop: {:?}",
            started.elapsed()
        );
        assert!(!client.has_session());
        drop(client);
        assert!(
            left_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            "the keeper sees the client leave"
        );
    }

    /// Строка подъёма от прежней версии раннера, без `at_open`, подключает агента, как прежде.
    #[test]
    fn a_start_line_without_at_open_connects_the_agent() {
        let start: KeeperStart = serde_json::from_value(serde_json::json!({
            "launch": {
                "v8": "1cv8",
                "infobase_args": [],
                "port": null,
                "host_key": null,
                "startup_timeout_ms": 1,
                "infobase": "",
                "work_path": "/work",
            },
            "credentials": { "user": "", "password": "", "digest": "" },
        }))
        .unwrap();
        assert_eq!(start.at_open, AtOpen::Connect);
    }

    /// Запись «запускается» без процесса сторожа предел уже занимает: на пределе её ждут, а не
    /// отказывают с пустым перечнем удерживаемых.
    #[test]
    fn a_starting_record_at_the_limit_is_waited_for() {
        let state = if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        // Сторож прежней раскладки (0.17.0–0.17.3) с записью «запускается» в каталоге состояния.
        let registry = Registry::at(state.path().join("state"));
        let legacy = state
            .path()
            .join("state")
            .join("agents")
            .join("0a".repeat(16))
            .join("agent");
        std::fs::create_dir_all(&legacy).unwrap();
        let home = KeeperHome::legacy(&registry, &"0a".repeat(16)).expect("legacy home");
        let own = std::process::id();
        let record = ServiceRecord {
            state: RecordState::Starting,
            pid: None,
            started: None,
            image: None,
            machine: machine_fingerprint(),
            starter: process_facts(own).map(|facts| (own, facts.started)),
            port: 0,
            explicit: false,
            bin: PathBuf::new(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            agent: None,
            location: None,
        };
        write_json(&home.paths().record(), &record).unwrap();
        let mut silent = std::collections::HashMap::new();
        let room = make_room(
            &registry,
            &"0b".repeat(16),
            &CancellationToken::new(),
            &mut silent,
        );
        assert!(
            matches!(&room, Room::Wait(what) if what == "a live agent to start"),
            "the starting agent is waited for"
        );
    }

    /// Канал сторожа без ответа и без записи предел занимает (сторож поднимается, уходит или
    /// завис): на пределе его ждут, а замолчавшего дольше срока называют неотвечающим (#735).
    #[test]
    fn a_keeper_channel_without_an_answer_takes_its_place_at_the_limit() {
        let state = if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        let registry = Registry::at(state.path().join("state"));
        registry.prepare().unwrap();
        let silent_key = uuid::Uuid::new_v4().simple().to_string();
        let channel = registry.channel(&silent_key);
        let runtime = runtime().unwrap();
        let _listener =
            runtime.block_on(async { super::super::channel::Listener::bind(&channel).unwrap() });
        assert!(account_keepers(&registry)
            .iter()
            .any(|key| silent_key.starts_with(key.as_str())));
        let mut silent = std::collections::HashMap::new();
        let room = make_room(
            &registry,
            &"0b".repeat(16),
            &CancellationToken::new(),
            &mut silent,
        );
        assert!(
            matches!(&room, Room::Wait(what) if what.contains("to answer")),
            "the silent keeper is waited for"
        );
        for since in silent.values_mut() {
            *since -= SILENCE_LIMIT;
        }
        let room = make_room(
            &registry,
            &"0b".repeat(16),
            &CancellationToken::new(),
            &mut silent,
        );
        assert!(
            matches!(&room, Room::Held(held) if held.len() == 1 && !held[0].answering),
            "a keeper silent past the limit is named as not answering"
        );
    }

    /// Промежуточный кадр сторожа доходит до команды, пока агент ещё работает: сторож пишет
    /// итог только после того, как команда увидела ход. Копи клиент кадры до итога, ответ
    /// не пришёл бы вовсе (`INV.USE-CASES.A-LONG-AGENT-COMMAND-SHOWS-ITS-PROGRESS`).
    #[test]
    fn a_progress_frame_reaches_the_command_before_the_reply_ends() {
        let runtime = runtime().unwrap();
        runtime.block_on(async {
            let (mut keeper, client) = tokio::io::duplex(1024);
            let mut reader = BufReader::new(client);
            let cancellation = CancellationToken::new();
            let (seen_tx, seen_rx) = tokio::sync::oneshot::channel::<()>();
            let writer = async move {
                write_line(
                    &mut keeper,
                    &Frame::Batch {
                        messages: serde_json::from_str(
                            r#"[{"type":"progress","body":{"message":"load","percent":50}}]"#,
                        )
                        .unwrap(),
                    },
                )
                .await
                .unwrap();
                let seen = tokio::time::timeout(Duration::from_secs(5), seen_rx).await;
                write_line(&mut keeper, &Frame::Done).await.unwrap();
                seen.is_ok()
            };
            let mut seen_tx = Some(seen_tx);
            let mut on_batch = |_: &[AgentMessage]| {
                if let Some(seen) = seen_tx.take() {
                    let _ = seen.send(());
                }
            };
            let (reply, streamed) = tokio::join!(
                await_reply(&mut reader, &cancellation, false, None, &mut on_batch),
                writer
            );
            assert!(
                streamed,
                "the progress frame reached the command before the end"
            );
            assert!(matches!(reply, Ok(reply) if reply.messages.len() == 1));
        });
    }

    /// Отмена критической команды посреди кадра его не рвёт: чтение кадра переживает отмену,
    /// и ответ, дописанный после неё, приходит целым.
    #[test]
    fn a_cancellation_in_the_middle_of_a_frame_keeps_the_frame_whole() {
        use tokio::io::AsyncWriteExt;
        let runtime = runtime().unwrap();
        runtime.block_on(async {
            let (mut keeper, client) = tokio::io::duplex(1024);
            let mut reader = BufReader::new(client);
            let cancellation = CancellationToken::new();
            let line = format!(
                "{}\n{}\n",
                serde_json::to_string(&Frame::Batch {
                    messages: serde_json::from_str(
                        r#"[{"type":"progress","body":{"message":"load","percent":50}}]"#
                    )
                    .unwrap(),
                })
                .unwrap(),
                serde_json::to_string(&Frame::Done).unwrap()
            );
            let (head, tail) = line.split_at(line.len() / 3);
            let (head, tail) = (head.to_owned(), tail.to_owned());
            let writer = {
                let cancellation = cancellation.clone();
                async move {
                    keeper.write_all(head.as_bytes()).await.unwrap();
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    cancellation.cancel();
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    keeper.write_all(tail.as_bytes()).await.unwrap();
                    keeper
                }
            };
            let mut batches = 0;
            let mut count = |_: &[AgentMessage]| batches += 1;
            let (reply, _keeper) = tokio::join!(
                await_reply(&mut reader, &cancellation, true, None, &mut count),
                writer
            );
            assert!(
                matches!(&reply, Ok(reply) if reply.messages.len() == 1),
                "the frame cut by the cancellation came whole"
            );
            assert_eq!(batches, 1);
        });
    }

    /// Срок некритической команды истёк до отправки: команда сторожу не уходит, и агента ей не
    /// прерывают.
    #[test]
    fn a_run_whose_deadline_has_passed_is_not_sent() {
        let state = tempfile::tempdir().unwrap();
        let home = test_home(state.path(), &"cd".repeat(16));
        let mut client = KeeperClient::detached(home, std::process::id()).unwrap();
        // Сторожа на канале нет: отправка была бы отказом подключения, а не сроком.
        client.channel = format!("{}-absent", client.channel);
        client.session = Some(OpenSession {
            id: "session".to_owned(),
            stream: BufReader::new(Box::new(tokio::io::duplex(64).0)),
            connected: Vec::new(),
        });
        let mut policy = WaitPolicy::for_keeper(tokio_util::sync::CancellationToken::new(), false);
        policy.deadline = Some(Instant::now() - Duration::from_millis(1));
        let outcome = client.run("config dump-cfg", &policy, &mut |_| {});
        assert!(
            matches!(outcome, Err(AgentError::TimedOut { timeout_ms: 0, .. })),
            "{outcome:?}"
        );
        assert!(!client.interrupted(), "nothing was sent, nothing to remove");
    }

    /// Живой процесс, который не сторож: сторож может быть жив, и его отказ — не снятие.
    #[cfg(any(windows, target_os = "linux"))]
    fn a_live_process() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("ping");
            command.args(["-n", "60", "127.0.0.1"]);
            command
        } else {
            let mut command = std::process::Command::new("sleep");
            command.arg("60");
            command
        };
        command.stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    /// `stop` считает агента снятым только по ответу сторожа, по отсутствию канала или по
    /// ушедшему процессу сторожа. Канал, который обслуживает не сторож из записи, — отказ, а не
    /// снятие: так предел не засчитывает освобождение, которого не было.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_stop_counts_as_a_removal_only_when_the_keeper_is_gone() {
        let state = if cfg!(unix) {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        let home = test_home(state.path(), &"ef".repeat(16));
        let channel = if cfg!(windows) {
            format!(
                r"\\.\pipe\v8-runner-agent-test-{}",
                uuid::Uuid::new_v4().simple()
            )
        } else {
            home.channel()
        };
        let mut keeper = a_live_process();
        let mut client = KeeperClient::detached(home, keeper.id()).unwrap();
        client.channel = channel.clone();
        let never = CancellationToken::new();

        // Канала нет — сторожа нет.
        assert!(matches!(
            client.stop_if(true, true, &never),
            Ok(Stopped::Removed)
        ));

        // Канал есть, но обслуживает его этот процесс, а не сторож из записи.
        let runtime = runtime().unwrap();
        let listener =
            runtime.block_on(async { super::super::channel::Listener::bind(&channel).unwrap() });
        let outcome = client.stop_if(true, true, &never);
        assert!(
            matches!(&outcome, Err(AgentError::KeeperUnreachable { source, .. })
                if source.kind() == std::io::ErrorKind::PermissionDenied),
            "{outcome:?}"
        );
        listener.remove();
        drop(listener);
        let _ = keeper.kill();
        let _ = keeper.wait();
    }

    #[test]
    fn credentials_never_show_in_debug_output() {
        let start = KeeperStart {
            launch: KeeperLaunch {
                v8: PathBuf::from("1cv8"),
                infobase_args: Vec::new(),
                port: None,
                host_key: None,
                startup_timeout_ms: 1,
                infobase: String::new(),
                work_path: PathBuf::from("/work"),
                managed_sessions: None,
            },
            credentials: Credentials {
                user: "Администратор".to_owned(),
                password: "secret".to_owned(),
                digest: "digest".to_owned(),
            },
            at_open: AtOpen::Connect,
        };
        let shown = format!("{start:?}");
        assert!(
            !shown.contains("secret") && !shown.contains("Администратор"),
            "{shown}"
        );
    }
}
