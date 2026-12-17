//! Метка владельца файловой базы: какая рабочая копия держит базу.
//!
//! Базу, с которой ведут разработку, держит одна рабочая копия
//! (`INV.USE-CASES.A-DEVELOPMENT-BASE-IS-HELD-BY-ONE-WORKING-COPY`). Кто её держит, записано
//! в метке рядом с каталогом базы, снаружи него: копия каталога базы метку не уносит. Форма
//! метки закреплена `CTR.USE-CASES.INFOBASE-OWNER-MARKER`.
//!
//! Проверку зовёт только граница команды (`use_cases::transport`), сразу после замка базы.
//! Команда записи на базе другой живой копии не отказывает: она идёт, а ответ предупреждает,
//! чью базу она меняет и как завести свою
//! (`INV.USE-CASES.A-WRITE-ON-A-BASE-OF-ANOTHER-COPY-RUNS-WITH-A-WARNING`); метку такая
//! команда не трогает. Команда записи на базе из местного слоя, у которой нет живого владельца,
//! кроме этой копии, записывает свою копию в метку. Команда чтения метку только читает; превью
//! читает её без замка и ничего не пишет.

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::loader::{load_declared_infobases, ConfigLoadError};
use crate::config::model::{default_project_file, AppConfig, InfobaseConfig};
use crate::domain::status::HolderStatus;
use crate::domain::warning::{CodedWarning, Warning};
use crate::platform::connection::V8Connection;
use crate::support::fs::{read_optional, write_file_atomically};
use crate::support::machine::{host_name, machine_hash, machine_id};
use crate::support::path::{nearest_existing_canonical_path, stable_path_identity};
use crate::use_cases::infobase_lock::BaseAccess;
use crate::use_cases::result::{UseCaseError, UseCaseErrorKind};

/// Версия формы метки, которую пишет этот раннер.
pub const OWNER_MARKER_VERSION: u32 = 2;

/// Прежняя версия формы, которую раннер читает: поля её записей, которых нет в нынешней
/// форме, он пропускает, а метку этой версии переписывает нынешней, когда записывает в неё
/// свою копию.
const LEGACY_OWNER_MARKER_VERSION: u32 = 1;

/// Файл, в котором лежит порождённая форма метки.
#[allow(dead_code, reason = "читает сторож свежести артефакта")]
pub const OWNER_MARKER_SCHEMA_PATH: &str = "docs/schemas/infobase-owner-marker.schema.json";

/// Хвост имени файла метки: `.<имя каталога базы>.v8-runner.owners.json`.
const OWNER_MARKER_SUFFIX: &str = ".v8-runner.owners.json";

/// Метка владельца файловой базы.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(
    title = "v8-runner infobase owner marker",
    description = "Кто держит файловую базу: метка лежит рядом с каталогом базы как `.<имя каталога>.v8-runner.owners.json`."
)]
pub struct OwnerMarker {
    /// Версия формы. Метку незнакомой версии раннер не переписывает; метку версии 1 он
    /// читает.
    #[schemars(range(min = 2, max = 2))]
    pub version: u32,
    /// Рабочие копии, которые держат базу.
    pub owners: Vec<OwnerRecord>,
}

/// Рабочая копия, которая держит базу.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OwnerRecord {
    /// Машина копии: SHA-256 от `v8-runner/owner/` и идентификатора машины, который
    /// переживает смену имени хоста (`machine-id` у Linux, аппаратный UUID у macOS,
    /// `MachineGuid` у Windows; без него — `host:<имя хоста>`), шестнадцатеричной строкой.
    /// Сам идентификатор в метку не попадает: `machine-id(5)` просит его не показывать.
    #[schemars(regex(pattern = r"^[0-9a-f]{64}$"))]
    pub machine: String,
    /// Имя хоста на момент записи — для людей; машину называет `machine`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Канонический абсолютный каталог проекта копии: там лежит её местный слой.
    pub project: PathBuf,
    /// Когда копия записана в метку.
    #[schemars(with = "String", extend("format" = "date-time"))]
    pub since: DateTime<Utc>,
}

/// Эта рабочая копия: машина и каталог проекта.
#[derive(Debug, Clone)]
pub(crate) struct ThisCopy {
    /// Хеш идентификатора машины, как его пишет метка; `None`, если машина не называет ни
    /// идентификатора, ни имени хоста.
    machine: Option<String>,
    host: Option<String>,
    project: PathBuf,
    /// Каталог проекта, когда копию называет `working-copy`: прежняя запись проекции под
    /// своим именем — это она же до ключа.
    projection: Option<PathBuf>,
    /// Имя проектного файла, которым загружен конфиг этой команды (`--config` /
    /// `V8TR_CONFIG`): под ним читаются объявления баз других копий того же проекта.
    project_file: OsString,
}

impl ThisCopy {
    /// Копия, которой принадлежит проект `config`, на этой машине: каталог проекта или
    /// копия, которую называет `working-copy` местного слоя.
    fn of(config: &AppConfig) -> Self {
        let host = host_name();
        let identity = machine_id().or_else(|| host.as_ref().map(|host| format!("host:{host}")));
        let this = match config.working_copy.as_deref() {
            Some(copy) => Self {
                projection: Some(canonical(&config.base_path)),
                ..Self::on(identity.as_deref(), host, copy)
            },
            None => Self::on(identity.as_deref(), host, &config.base_path),
        };
        Self {
            project_file: config.project_file.clone(),
            ..this
        }
    }

    /// Копия с идентификатором машины `identity` в открытом виде; в метку идёт его хеш.
    fn on(identity: Option<&str>, host: Option<String>, project: &Path) -> Self {
        Self {
            machine: identity.map(machine_hash),
            host,
            project: canonical(project),
            projection: None,
            project_file: default_project_file(),
        }
    }

    /// Запись проекции под её собственным каталогом, сделанная до ключа `working-copy`.
    fn is_the_projection_of(&self, record: &OwnerRecord) -> bool {
        self.is_on_the_machine_of(record)
            && self
                .projection
                .as_deref()
                .is_some_and(|projection| same_path(&record.project, projection))
    }

    fn is(&self, record: &OwnerRecord) -> bool {
        self.is_on_the_machine_of(record) && same_path(&record.project, &self.project)
    }

    fn is_on_the_machine_of(&self, record: &OwnerRecord) -> bool {
        self.machine.as_deref() == Some(record.machine.as_str())
    }
}

/// Чего команда ждёт от проверки: прогон записывает свою копию, превью только называет то,
/// что сказал бы прогон.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerCheck {
    Run,
    Preview,
}

/// Каталог файловой базы команды: строка соединения разрешается от каталога проекта,
/// приведённого к абсолютному от текущего каталога процесса (как у `status`). `None` — база не
/// файловая. Один источник у проверки владельца, у `holders` и у
/// адреса `status`: адрес в предупреждении совпадает с адресом в `status` байт в байт.
pub(crate) fn file_infobase_dir(config: &AppConfig) -> Option<PathBuf> {
    let base_path = crate::support::path::absolute_from_current_dir(&config.base_path)
        .unwrap_or_else(|_| config.base_path.clone());
    config.v8_connection().file_infobase_dir(&base_path)
}

/// Адрес файловой базы без учётных данных — как его называет `status`.
pub(crate) fn file_address(base_dir: &Path) -> String {
    format!("file:{}", base_dir.display())
}

/// Проверяет, чья база, и записывает эту копию в метку, если должна.
///
/// Возвращает то, что ответ команды говорит сверх своего: запись в базу другой живой копии
/// (с кодом `infobase_of_another_copy`), взятие базы без метки, смену ушедшего владельца,
/// нечитаемую метку у команды чтения.
/// `Runtime` — когда метку не прочитать, не понять или не записать.
/// Метку пишет только прогон команды записи, и только под замком базы: его держит
/// вызывающий.
pub(crate) fn check_infobase_owner(
    config: &AppConfig,
    command_name: &str,
    access: BaseAccess,
    check: OwnerCheck,
) -> Result<Vec<Warning>, UseCaseError> {
    check_as(&ThisCopy::of(config), config, command_name, access, check)
}

fn check_as(
    this: &ThisCopy,
    config: &AppConfig,
    command_name: &str,
    access: BaseAccess,
    check: OwnerCheck,
) -> Result<Vec<Warning>, UseCaseError> {
    let writes = match access {
        BaseAccess::Untouched => return Ok(Vec::new()),
        BaseAccess::Reads
        | BaseAccess::ReadsWithLock
        | BaseAccess::ReadsWithMemory
        | BaseAccess::ScopedPush => false,
        BaseAccess::CreatesNewFile => return Ok(Vec::new()),
        BaseAccess::Writes | BaseAccess::Creates => true,
    };
    let Some(base_dir) = file_infobase_dir(config) else {
        return Ok(Vec::new());
    };
    let Some(marker_path) = owner_marker_path(&base_dir) else {
        return Ok(Vec::new());
    };
    if let Some(copy) = config.working_copy.as_deref() {
        named_copy_declares(copy, &config.project_file, &base_dir)?;
    }
    let beside = marker_path.parent().unwrap_or(&base_dir).to_path_buf();
    if !writes {
        if !beside.exists() {
            return Ok(Vec::new());
        }
        return Ok(match read_marker(&marker_path) {
            Ok(_) => Vec::new(),
            Err(error) => vec![Warning::Plain(format!(
                "{}; {command_name} reads the infobase '{}' without knowing who holds it",
                error.describe(&beside),
                base_dir.display()
            ))],
        });
    }

    let marker = read_marker(&marker_path).map_err(|error| {
        UseCaseError::new(
            UseCaseErrorKind::Runtime,
            format!(
                "cannot start {command_name}: {}; a command that writes the infobase '{}' does not run without knowing who holds it",
                error.describe(&beside),
                base_dir.display()
            ),
        )
    })?;
    let owners = classified(this, marker, &base_dir);
    let nobody_held_it = owners.is_empty();

    let alive: Vec<(&OwnerRecord, &Alive)> = owners
        .iter()
        .filter_map(|(owner, standing)| match standing {
            Standing::Alive(why) => Some((owner, why)),
            Standing::This | Standing::Gone(_) => None,
        })
        .collect();
    let recorded = owners
        .iter()
        .any(|(_, standing)| matches!(standing, Standing::This));
    // База другой живой копии: команда идёт с предупреждением, а метку не трогает — ни
    // прогон, ни превью. Владельцем остаётся прежняя копия, и её следующая команда сама
    // увидит, что база ушла вперёд её памяти.
    if !alive.is_empty() {
        return Ok(vec![Warning::Coded(CodedWarning::InfobaseOfAnotherCopy {
            message: another_copy_warning(command_name, &base_dir, &marker_path, &alive),
            name: config.infobase_name.clone(),
            address: file_address(&base_dir),
            owners: alive
                .iter()
                .map(|(owner, _)| holder_status(this, owner))
                .collect(),
        })]);
    }
    // Превью ничего не берёт, а строка соединения владельцем не становится — даже на базе
    // без метки или с ушедшим владельцем.
    let records = check == OwnerCheck::Run && config.infobase_name.is_some();
    if !records {
        return Ok(Vec::new());
    }
    let gone: Vec<(&OwnerRecord, &Gone)> = owners
        .iter()
        .filter_map(|(owner, standing)| match standing {
            Standing::Gone(why) => Some((owner, why)),
            Standing::This | Standing::Alive(_) => None,
        })
        .collect();
    if recorded && gone.is_empty() {
        return Ok(Vec::new());
    }
    let Some(machine) = this.machine.clone() else {
        return Ok(vec![Warning::Plain(format!(
            "this machine gives neither an identifier nor a host name, so the working copy '{}' is not recorded as the owner of the infobase '{}'",
            this.project.display(),
            base_dir.display()
        ))]);
    };

    let mut notes = Vec::new();
    for (owner, why) in &gone {
        notes.push(format!(
            "the working copy '{}' no longer holds the infobase '{}': {}; this working copy '{}' holds it now (owner marker '{}')",
            owner.project.display(),
            base_dir.display(),
            why.describe(),
            this.project.display(),
            marker_path.display()
        ));
    }
    if nobody_held_it && base_dir.is_dir() {
        notes.push(format!(
            "the infobase '{}' had no owner and is now held by this working copy '{}' (owner marker '{}')",
            base_dir.display(),
            this.project.display(),
            marker_path.display()
        ));
    }
    // Взявшая базу копия до первой удачной отправки выгрузку не предлагает: признак пишется
    // в её память о базе раньше метки, чтобы метка без признака не появилась.
    if !notes.is_empty() {
        crate::use_cases::exchange_guard::remember_new_owner(config).map_err(|error| {
            UseCaseError::new(
                UseCaseErrorKind::Runtime,
                format!(
                    "cannot start {command_name}: the mark that this working copy took the infobase '{}' over cannot be written: {error}",
                    base_dir.display()
                ),
            )
        })?;
    }
    // Ушедших сменяет эта копия; живых здесь уже нет.
    let mut kept: Vec<OwnerRecord> = owners
        .iter()
        .filter(|(_, standing)| matches!(standing, Standing::This))
        .map(|(owner, _)| owner.clone())
        .collect();
    if !recorded {
        kept.push(OwnerRecord {
            machine,
            host: this.host.clone(),
            project: this.project.clone(),
            since: Utc::now(),
        });
    }
    let marker = OwnerMarker {
        version: OWNER_MARKER_VERSION,
        owners: kept,
    };
    // Метка базы под `localPath` — тоже первый писатель в нём.
    config
        .local_dir()
        .prepare_for(&marker_path)
        .and_then(|()| write_marker(&marker_path, &marker))
        .map_err(|error| {
        UseCaseError::new(
            UseCaseErrorKind::Runtime,
            format!(
                "cannot start {command_name}: the owner marker cannot be written next to '{}': {error}; a command that writes the infobase '{}' does not run without recording who holds it",
                beside.display(),
                base_dir.display()
            ),
        )
    })?;
    Ok(notes.into_iter().map(Warning::Plain).collect())
}

/// Записи метки и где каждая по отношению к этой копии — один отбор у проверки записи и у
/// `holders`.
fn classified(
    this: &ThisCopy,
    marker: Option<OwnerMarker>,
    base_dir: &Path,
) -> Vec<(OwnerRecord, Standing)> {
    marker
        .map(|marker| marker.owners)
        .unwrap_or_default()
        .into_iter()
        .map(|owner| {
            let standing = standing(this, &owner, base_dir);
            (owner, standing)
        })
        .collect()
}

/// Запись метки, как её называет ответ: без хеша машины.
fn holder_status(this: &ThisCopy, owner: &OwnerRecord) -> HolderStatus {
    HolderStatus {
        this_copy: this.is(owner),
        this_machine: this.is_on_the_machine_of(owner),
        project: owner.project.clone(),
        host: owner.host.clone(),
        since: owner.since,
    }
}

/// Живые копии, которые держат выбранную файловую базу, по её метке — для `status`
/// (`INV.CLI.STATUS-NAMES-THE-LIVE-HOLDERS-WITHOUT-THE-PLATFORM`), превью `infobase create
/// --recreate` и `init --from`. Ушедших копий, которых команда записи сменила бы, в списке нет:
/// отбор тот же, что у проверки записи. Только читает: ни замка, ни записи в метку
/// (`INV.USE-CASES.READING-A-BASE-MAKES-NO-OWNER`), платформа не запускается. `None` — база не
/// файловая.
pub(crate) fn holders(config: &AppConfig) -> Option<crate::domain::status::HoldersStatus> {
    use crate::domain::status::HoldersStatus;
    let base_dir = file_infobase_dir(config)?;
    let marker = owner_marker_path(&base_dir)?;
    let beside = marker.parent().unwrap_or(&base_dir).to_path_buf();
    // Названная копия проверяется так же, как у команд: не объявляющая базу ею не делает.
    if let Some(error) = config
        .working_copy
        .as_deref()
        .and_then(|copy| named_copy_declares(copy, &config.project_file, &base_dir).err())
    {
        return Some(HoldersStatus {
            marker,
            owners: None,
            reason: Some(error.to_string()),
        });
    }
    let this = ThisCopy::of(config);
    Some(match read_marker(&marker) {
        Ok(read) => HoldersStatus {
            owners: Some(
                classified(&this, read, &base_dir)
                    .iter()
                    .filter(|(_, standing)| !matches!(standing, Standing::Gone(_)))
                    .map(|(owner, _)| holder_status(&this, owner))
                    .collect(),
            ),
            reason: None,
            marker,
        },
        Err(error) => HoldersStatus {
            owners: None,
            reason: Some(error.describe(&beside)),
            marker,
        },
    })
}

/// Объявляет ли какая-нибудь секция местного слоя копии файловую базу `base_dir`; пути — от
/// каталога копии `project`.
fn declares<'a>(
    sections: impl IntoIterator<Item = &'a InfobaseConfig>,
    project: &Path,
    base_dir: &Path,
) -> bool {
    sections.into_iter().any(|infobase| {
        let managed = infobase
            .standalone
            .as_ref()
            .and_then(|standalone| standalone.managed.as_ref())
            .and_then(|managed| managed.db_path.as_ref());
        managed.is_some_and(|dir| same_path(dir, base_dir))
            || V8Connection::from_connection_string(&infobase.connection)
                .file_infobase_dir(project)
                .is_some_and(|dir| same_path(&dir, base_dir))
    })
}

/// Копия, которую называет `working-copy`, должна быть живой копией той же базы: её
/// каталог есть и объявляет эту базу. Иначе назваться можно было бы любой копией и
/// перехватить чужую базу.
fn named_copy_declares(
    copy: &Path,
    project_file: &OsStr,
    base_dir: &Path,
) -> Result<(), UseCaseError> {
    let refusal = |why: &str| {
        UseCaseError::new(
            UseCaseErrorKind::Validation,
            format!(
                "working-copy '{}' of v8project.local.yaml {why}; it must name the working copy that declares the infobase '{}'",
                copy.display(),
                base_dir.display()
            ),
        )
    };
    // Объявления читаются так же, как у копии из метки: от канонического каталога.
    let canonical = match std::fs::canonicalize(copy) {
        Ok(canonical) if canonical.is_dir() => canonical,
        Ok(_) => return Err(refusal("is not a directory")),
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(refusal("does not exist")),
        Err(error) => return Err(refusal(&format!("cannot be read: {}", error.kind()))),
    };
    match copy_declares(&canonical, project_file, base_dir) {
        Err(error) => Err(refusal(&format!(
            "cannot be checked: {}",
            unreadable_declarations_reason(&error)
        ))),
        Ok(true) => Ok(()),
        Ok(false) => Err(refusal("does not declare this infobase")),
    }
}

/// Объявляет ли проект в каталоге `project` файловую базу `base_dir`. Объявленный путь
/// разрешается от каталога проекта: у проекта, скопированного целиком, `File=build/ib`
/// указывает на его собственную базу. Проектный файл копии ищется под именем файла конфига
/// этой команды (`project_file`: копии одного проекта загружаются одним именем) и под
/// `v8project.yaml`: копию держит объявление в любом из них, а файл, который не прочитать, —
/// ошибка, и копия остаётся живой.
fn copy_declares(
    project: &Path,
    project_file: &OsStr,
    base_dir: &Path,
) -> Result<bool, ConfigLoadError> {
    let default = default_project_file();
    let mut names = vec![project_file];
    if project_file != default.as_os_str() {
        names.push(default.as_os_str());
    }
    for name in names {
        let declared = load_declared_infobases(project, name)?;
        if declares(declared.values(), project, base_dir) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Где копия-владелец по отношению к этой команде.
enum Standing {
    /// Эта самая копия.
    This,
    /// Живая другая копия: базу она держит.
    Alive(Alive),
    /// Ушедшая копия этой машины: её сменяет команда записи.
    Gone(Gone),
}

enum Alive {
    /// Каталог копии на этой машине есть и объявляет базу.
    Declares,
    /// Местный слой копии не прочитать: она считается живой. Причина — без текста чужих
    /// файлов: в нём бывают пароли.
    Unreadable(String),
    /// Копия с другой машины: проверить её отсюда нельзя. `maybe_this_machine` — тот же
    /// каталог проекта и то же имя хоста, что у этой копии: возможно, это эта машина, у
    /// которой сменился идентификатор.
    Remote { maybe_this_machine: bool },
}

enum Gone {
    NoDirectory,
    NoLongerDeclares,
    /// Проекция, которая теперь выступает названной копией.
    ActsAsTheNamedCopy,
}

impl Gone {
    fn describe(&self) -> &'static str {
        match self {
            Self::NoDirectory => "its directory is gone",
            Self::NoLongerDeclares => "its local layer no longer declares the infobase",
            Self::ActsAsTheNamedCopy => "it now acts as the working copy its working-copy names",
        }
    }
}

/// Причина непроверяемых объявлений — без содержимого файлов и текста ошибки ОС.
fn unreadable_declarations_reason(error: &ConfigLoadError) -> String {
    match error {
        ConfigLoadError::ReadError(error) if error.kind() == ErrorKind::Unsupported => {
            "its coherent project declarations cannot be established on this volume".to_owned()
        }
        ConfigLoadError::ReadError(error) => format!(
            "its v8project.yaml or v8project.local.yaml cannot be read: {}",
            error.kind()
        ),
        ConfigLoadError::NotFound(_)
        | ConfigLoadError::ParseError(_)
        | ConfigLoadError::ValidationError(_)
        | ConfigLoadError::LocalOverlayAsPrimaryConfig(_)
        | ConfigLoadError::LocalOverlayForbiddenKey(_)
        | ConfigLoadError::LocalOverlayUnsupportedKey(_)
        | ConfigLoadError::LocalOverlayUnsupportedShape(_)
        | ConfigLoadError::UnsupportedShape(_)
        | ConfigLoadError::StandOfAnotherProject(_) => {
            "its v8project.yaml or v8project.local.yaml cannot be parsed".to_owned()
        }
    }
}

fn standing(this: &ThisCopy, owner: &OwnerRecord, base_dir: &Path) -> Standing {
    if this.is(owner) {
        return Standing::This;
    }
    if this.is_the_projection_of(owner) {
        return Standing::Gone(Gone::ActsAsTheNamedCopy);
    }
    if !this.is_on_the_machine_of(owner) {
        let maybe_this_machine = owner.host.is_some()
            && owner.host == this.host
            && same_path(&owner.project, &this.project);
        return Standing::Alive(Alive::Remote { maybe_this_machine });
    }
    // Ушедшим владельца делает только ответ «нет такого каталога»: каталог, который не
    // прочитать, ещё может объявлять базу.
    match std::fs::metadata(&owner.project) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Standing::Gone(Gone::NoDirectory),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Standing::Gone(Gone::NoDirectory)
        }
        Err(error) => {
            return Standing::Alive(Alive::Unreadable(format!(
                "its directory cannot be read: {}",
                error.kind()
            )))
        }
    }
    match copy_declares(&owner.project, &this.project_file, base_dir) {
        // Текст ошибки разбора цитирует файл, а в местном слое лежат пароли: причина
        // называется без него.
        Err(error) => Standing::Alive(Alive::Unreadable(unreadable_declarations_reason(&error))),
        Ok(true) => Standing::Alive(Alive::Declares),
        Ok(false) => Standing::Gone(Gone::NoLongerDeclares),
    }
}

/// Живые копии из метки, кроме этой, — для людей.
fn describe_holders(alive: &[(&OwnerRecord, &Alive)]) -> String {
    alive
        .iter()
        .map(|(owner, why)| match why {
            Alive::Declares => format!(
                "the working copy '{}' on this machine",
                owner.project.display()
            ),
            Alive::Unreadable(reason) => format!(
                "the working copy '{}' on this machine, whose local layer cannot be read ({reason}) and which therefore counts as holding it",
                owner.project.display()
            ),
            Alive::Remote { maybe_this_machine } => {
                let maybe = if *maybe_this_machine {
                    " (its record names this project and this host name with another machine identifier — perhaps it is this machine whose identifier changed)"
                } else {
                    ""
                };
                format!(
                    "the working copy '{}' on machine '{}'{maybe}",
                    owner.project.display(),
                    owner.host.as_deref().unwrap_or("with an unknown host name")
                )
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Как освободить базу от живых копий из метки.
fn describe_release(alive: &[(&OwnerRecord, &Alive)]) -> String {
    alive
        .iter()
        .map(|(owner, why)| match why {
            Alive::Declares => format!(
                "remove the infobase from v8project.local.yaml of '{}' or remove that working copy",
                owner.project.display()
            ),
            Alive::Unreadable(_) | Alive::Remote { .. } => format!(
                "delete the record of '{}' from the owner marker by hand",
                owner.project.display()
            ),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Предупреждение команды записи на базе другой копии: чья база, что команда её меняет,
/// где метка, как освободить базу и как завести свою. Метку команда не меняет: владельцем
/// остаётся прежняя копия.
fn another_copy_warning(
    command_name: &str,
    base_dir: &Path,
    marker_path: &Path,
    alive: &[(&OwnerRecord, &Alive)],
) -> String {
    format!(
        "{command_name} writes the infobase '{}' of another working copy: it is held by {}. \
         The command changes that working copy's infobase, and its owner stays as it is in the owner marker '{}'. \
         To free the infobase: {}. \
         Ways to an infobase of this working copy's own (`init --infobase` keeps the previous section as upstream): {}",
        base_dir.display(),
        describe_holders(alive),
        marker_path.display(),
        describe_release(alive),
        crate::domain::next_step::ways_to_an_own_infobase("upstream")
    )
}

/// Почему метку не прочитать.
#[derive(Debug)]
enum MarkerReadError {
    Io(std::io::Error),
    Malformed(String),
    UnknownVersion(serde_json::Value),
}

impl MarkerReadError {
    fn describe(&self, beside: &Path) -> String {
        let beside = beside.display();
        match self {
            Self::Io(error) => format!("the owner marker next to '{beside}' cannot be read: {error}"),
            Self::Malformed(error) => {
                format!("the owner marker next to '{beside}' cannot be understood: {error}")
            }
            Self::UnknownVersion(version) => format!(
                "the owner marker next to '{beside}' has version {version}, and this runner knows version {OWNER_MARKER_VERSION} (and reads version {LEGACY_OWNER_MARKER_VERSION}); a marker of another version is not rewritten — use a runner that knows it, or remove the marker by hand"
            ),
        }
    }
}

/// Метка рядом с базой: `None`, если её ещё нет. Версия сверяется раньше формы: незнакомая
/// версия называется как версия, а не как непонятная форма. Метка прежней версии читается в
/// нынешней форме.
fn read_marker(path: &Path) -> Result<Option<OwnerMarker>, MarkerReadError> {
    let Some(raw) = read_optional(path).map_err(MarkerReadError::Io)? else {
        return Ok(None);
    };
    let mut value: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|error| MarkerReadError::Malformed(error.to_string()))?;
    let Some(version) = value.get("version").cloned() else {
        return Err(MarkerReadError::Malformed(
            "the marker names no version".to_owned(),
        ));
    };
    match version.as_u64() {
        Some(known) if known == u64::from(OWNER_MARKER_VERSION) => {}
        Some(legacy) if legacy == u64::from(LEGACY_OWNER_MARKER_VERSION) => {
            keep_fields_of_this_version(&mut value);
        }
        _ => return Err(MarkerReadError::UnknownVersion(version)),
    }
    let marker: OwnerMarker = serde_json::from_value(value)
        .map_err(|error| MarkerReadError::Malformed(error.to_string()))?;
    // Неабсолютный каталог владельца раннер разрешил бы от своего каталога и спросил бы не
    // того владельца: такую метку он не понимает.
    if let Some(owner) = marker
        .owners
        .iter()
        .find(|owner| !owner.project.is_absolute())
    {
        return Err(MarkerReadError::Malformed(format!(
            "the owner record names the project '{}', which is not an absolute path",
            owner.project.display()
        )));
    }
    Ok(Some(marker))
}

/// Метка прежней версии в нынешней форме: у записей остаются только поля нынешней формы,
/// остальное раннер пропускает; проверяет запись затем нынешняя форма. Поля повторяют
/// `OwnerRecord`: форма версии 1 закрыта, и список читает только её.
fn keep_fields_of_this_version(value: &mut serde_json::Value) {
    const FIELDS: [&str; 4] = ["machine", "host", "project", "since"];
    if let Some(owners) = value
        .get_mut("owners")
        .and_then(serde_json::Value::as_array_mut)
    {
        for owner in owners
            .iter_mut()
            .filter_map(serde_json::Value::as_object_mut)
        {
            owner.retain(|field, _| FIELDS.contains(&field.as_str()));
        }
    }
    value["version"] = serde_json::Value::from(OWNER_MARKER_VERSION);
}

/// Пишет метку заменой файла целиком: читатель без замка видит прежнюю метку или новую.
fn write_marker(path: &Path, marker: &OwnerMarker) -> std::io::Result<()> {
    let mut encoded = serde_json::to_vec_pretty(marker).map_err(std::io::Error::other)?;
    encoded.push(b'\n');
    write_file_atomically(path, |file| file.write_all(&encoded))
}

/// Файл метки рядом с каталогом базы.
fn owner_marker_path(base_dir: &Path) -> Option<PathBuf> {
    let parent = base_dir.parent()?;
    let name = base_dir.file_name()?;
    let mut marker_name = std::ffi::OsString::from(".");
    marker_name.push(name);
    marker_name.push(OWNER_MARKER_SUFFIX);
    Some(parent.join(marker_name))
}

fn canonical(path: &Path) -> PathBuf {
    nearest_existing_canonical_path(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Пути сравниваются канонически и так же, как у замков: на macOS и Windows без учёта
/// регистра.
fn same_path(left: &Path, right: &Path) -> bool {
    stable_path_identity(&canonical(left)) == stable_path_identity(&canonical(right))
}

/// Форма метки, порождённая из типов.
#[allow(dead_code, reason = "читает сторож свежести артефакта")]
pub fn generated_owner_marker_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(OwnerMarker);
    let mut value = crate::command_data::generated_schema(schema, "infobase-owner-marker");
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "$id".to_owned(),
            serde_json::Value::String(format!(
                "{}/infobase-owner-marker.schema.json",
                crate::command_data::REPOSITORY_RAW_SCHEMA_ROOT
            )),
        );
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{
        check_as, generated_owner_marker_schema, owner_marker_path, read_marker, OwnerCheck,
        OwnerMarker, ThisCopy, OWNER_MARKER_SCHEMA_PATH,
    };
    use crate::config::model::{AppConfig, InfobaseConfig, SourceFormat, TestsConfig, ToolsConfig};
    use crate::use_cases::infobase_lock::BaseAccess;
    use crate::use_cases::result::UseCaseErrorKind;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tempfile::tempdir;

    /// Копия в `root`, чей местный слой объявляет `base`.
    fn project(root: &Path, base: &Path) -> AppConfig {
        fs::create_dir_all(root).expect("project");
        fs::write(
            root.join("v8project.local.yaml"),
            format!(
                "infobases:\n  origin:\n    connection: 'File={}'\n",
                base.display()
            ),
        )
        .expect("local layer");
        let infobase = InfobaseConfig::file(format!("File={}", base.display()));
        AppConfig {
            local_path: fs::canonicalize(root)
                .expect("canonical project")
                .join(".local"),
            base_path: fs::canonicalize(root).expect("canonical project"),
            work_path: root.join("work"),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase,
            infobases: Default::default(),
            infobase_name: Some("origin".to_owned()),
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: Vec::new(),
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        }
    }

    fn base(dir: &Path) -> PathBuf {
        let base = dir.join("bases").join("ib");
        fs::create_dir_all(&base).expect("base");
        fs::canonicalize(base).expect("canonical base")
    }

    fn marker(base: &Path) -> OwnerMarker {
        read_marker(&owner_marker_path(base).expect("marker path"))
            .expect("readable")
            .expect("present")
    }

    fn on(machine: &str, host: &str, config: &AppConfig) -> ThisCopy {
        ThisCopy {
            project_file: config.project_file.clone(),
            ..ThisCopy::on(Some(machine), Some(host.to_owned()), &config.base_path)
        }
    }

    /// Непроверяемую копию не сменяют; предупреждение называет рабочий способ убрать
    /// именно её запись из метки, и ни превью, ни прогон не переписывают метку.
    #[test]
    fn an_unreadable_owner_names_its_marker_record_as_the_way_to_release_the_base() {
        const SECRET: &str = "OWNER_DECLARATIONS_TEST_SECRET";
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let first = project(&dir.path().join("first"), &base);
        let second = project(&dir.path().join("second"), &base);
        check_as(
            &on("machine-a", "host", &first),
            &first,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the first copy takes the base");
        let marker_path = owner_marker_path(&base).expect("marker path");
        let recorded = fs::read(&marker_path).expect("original marker bytes");
        fs::write(
            first.base_path.join("v8project.local.yaml"),
            format!("infobases: [\npassword: {SECRET}\n"),
        )
        .expect("malformed owner declarations");

        let warned = [OwnerCheck::Preview, OwnerCheck::Run].map(|check| {
            check_as(
                &on("machine-a", "host", &second),
                &second,
                "push",
                BaseAccess::Writes,
                check,
            )
            .expect("an unreadable owner warns without blocking the write")
        });

        assert_eq!(
            warned[0], warned[1],
            "preview and run give the same warning"
        );
        assert_eq!(
            fs::read(&marker_path).expect("unchanged marker bytes"),
            recorded,
            "an unreadable owner's exact marker is preserved"
        );
        for notes in &warned {
            assert_eq!(notes.len(), 1, "one ownership warning");
            let warning = notes[0].message();
            assert!(warning.contains(&first.base_path.display().to_string()));
            assert!(warning.contains(&marker_path.display().to_string()));
            assert!(warning.contains("cannot be parsed"));
            assert!(!warning.contains(SECRET), "owner contents stay private");
            assert!(
                warning.contains(&format!(
                    "To free the infobase: delete the record of '{}' from the owner marker by hand",
                    first.base_path.display()
                )),
                "an unreadable owner needs a working marker-record release instruction"
            );
            assert!(
                !warning.contains(
                    "To free the infobase: remove the infobase from v8project.local.yaml"
                ),
                "unreadable declarations cannot establish that the YAML edit released the base"
            );
        }
    }

    /// Ошибки чтения и разбора могут содержать чужие секреты: граница предупреждения
    /// называет только безопасный вид причины, включая ограничение согласованного чтения.
    #[test]
    fn unreadable_declaration_errors_name_safe_causes_without_their_contents() {
        use crate::config::loader::ConfigLoadError;
        use std::io::{Error, ErrorKind};

        const SECRET: &str = "OWNER_DECLARATIONS_TEST_SECRET";
        let parse = serde_yaml::from_str::<u64>(SECRET).expect_err("a string is not a number");
        let cases = [
            (
                ConfigLoadError::ReadError(Error::new(ErrorKind::Unsupported, SECRET)),
                "its coherent project declarations cannot be established on this volume",
            ),
            (
                ConfigLoadError::ReadError(Error::new(ErrorKind::PermissionDenied, SECRET)),
                "its v8project.yaml or v8project.local.yaml cannot be read: permission denied",
            ),
            (
                ConfigLoadError::ParseError(parse),
                "its v8project.yaml or v8project.local.yaml cannot be parsed",
            ),
        ];
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let first = project(&dir.path().join("first"), &base);
        check_as(
            &on("machine-a", "host", &first),
            &first,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the first copy takes the base");
        let marker_path = owner_marker_path(&base).expect("marker path");
        let recorded = fs::read(&marker_path).expect("original marker bytes");
        let owner = marker(&base).owners.remove(0);

        for (error, expected) in cases {
            assert!(
                error.to_string().contains(SECRET),
                "the input error carries a secret"
            );
            let reason = super::unreadable_declarations_reason(&error);
            assert!(
                reason == expected,
                "the warning uses only the fixed safe cause"
            );
            assert!(
                !reason.contains(SECRET),
                "the reason does not render the error"
            );
            let alive = super::Alive::Unreadable(reason);
            let warning =
                super::another_copy_warning("push", &base, &marker_path, &[(&owner, &alive)]);
            assert!(
                !warning.contains(SECRET),
                "the full warning keeps the error private"
            );
            assert!(warning.contains(&format!(
                "To free the infobase: delete the record of '{}' from the owner marker by hand",
                owner.project.display()
            )));
            assert_eq!(
                fs::read(&marker_path).expect("unchanged marker bytes"),
                recorded,
                "classifying a read failure leaves the owner marker alone"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_owner_whose_config_pair_changes_is_kept_alive_until_a_coherent_read() {
        use crate::config::loader::{with_declared_read_hook, DeclaredReadPoint};
        let directory = tempdir().unwrap();
        let base = base(directory.path());
        let first = project(&directory.path().join("first"), &base);
        let first_copy = on("machine", "host", &first);
        check_as(
            &first_copy,
            &first,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .unwrap();
        let owner = marker(&base).owners.remove(0);
        let other = project(&directory.path().join("other"), &base);
        let other_copy = on("machine", "host", &other);
        let primary = owner.project.join("v8project.yaml");
        let local = owner.project.join("v8project.local.yaml");
        fs::write(&primary, "format: DESIGNER\n").unwrap();
        let original = fs::read(&primary).unwrap();
        let held = owner.project.join("previous-primary");
        let local_held = owner.project.join("previous-local");
        let result = with_declared_read_hook(
            move |point| match point {
                DeclaredReadPoint::ProjectCaptured => {
                    fs::rename(&primary, &held).unwrap();
                    fs::write(&primary, "null\n").unwrap();
                    fs::rename(&local, &local_held).unwrap();
                }
                DeclaredReadPoint::LocalCaptured => {
                    fs::remove_file(&primary).unwrap();
                    fs::write(&primary, &original).unwrap();
                    fs::rename(&local_held, &local).unwrap();
                }
                DeclaredReadPoint::BeforeRecheck | DeclaredReadPoint::AfterProjectRecheck => {}
            },
            || super::standing(&other_copy, &owner, &base),
        );
        assert!(matches!(
            result,
            super::Standing::Alive(super::Alive::Unreadable(_))
        ));
        assert!(matches!(
            super::standing(&other_copy, &owner, &base),
            super::Standing::Alive(super::Alive::Declares)
        ));

        let local = owner.project.join("v8project.local.yaml");
        fs::remove_file(&local).unwrap();
        assert!(matches!(
            super::standing(&other_copy, &owner, &base),
            super::Standing::Gone(super::Gone::NoLongerDeclares)
        ));
        fs::write(
            &local,
            "infobases: [\nsecret: keep-this-out-of-the-answer\n",
        )
        .unwrap();
        let super::Standing::Alive(super::Alive::Unreadable(reason)) =
            super::standing(&other_copy, &owner, &base)
        else {
            panic!("malformed config must keep its owner alive")
        };
        assert!(!reason.contains("keep-this-out-of-the-answer"));
        let this = with_declared_read_hook(
            |_| panic!("this copy must not parse its own projection"),
            || super::standing(&first_copy, &owner, &base),
        );
        assert!(matches!(this, super::Standing::This));
    }

    /// Машину называет её идентификатор, а не имя хоста: после смены имени копия узнаёт
    /// себя, а копию этой машины, чей каталог исчез, сменяет как ушедшую — а не держит как
    /// копию с другой машины.
    #[test]
    fn a_host_rename_keeps_the_machine() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let first = project(&dir.path().join("first"), &base);
        let second = project(&dir.path().join("second"), &base);

        check_as(
            &on("machine-a", "old-name", &first),
            &first,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the first copy takes the base");
        let recorded = marker(&base);

        let notes = check_as(
            &on("machine-a", "new-name", &first),
            &first,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the renamed machine is the same machine");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(marker(&base), recorded, "the owner is not written again");

        let warned = check_as(
            &on("machine-a", "new-name", &second),
            &second,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("a write on a base of a live copy runs");
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0]
                .message()
                .contains(&first.base_path.display().to_string()),
            "{warned:?}"
        );
        assert_eq!(marker(&base), recorded, "the owner stays");

        fs::remove_dir_all(dir.path().join("first")).expect("remove the first copy");
        let notes = check_as(
            &on("machine-a", "new-name", &second),
            &second,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("a gone copy of this machine is replaced");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(marker(&base).owners.len(), 1);
        assert_eq!(marker(&base).owners[0].project, second.base_path);
        assert_eq!(marker(&base).owners[0].host.as_deref(), Some("new-name"));
    }

    /// Пока замок базы держит другая команда, проверка до метки не доходит: граница
    /// отказывает раньше, и метку не пишет никто, кроме держателя замка.
    #[test]
    fn a_base_whose_lock_is_busy_keeps_its_marker() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let first = project(&dir.path().join("first"), &base);
        let second = project(&dir.path().join("second"), &base);
        let _held = crate::use_cases::infobase_lock::acquire_infobase_lock(
            &first,
            "push",
            BaseAccess::Writes,
        )
        .expect("the first command holds the base");

        let refused = crate::use_cases::transport::dispatch_with_workspace_lock(
            &second,
            crate::use_cases::context::CommandName::Build,
            BaseAccess::Writes,
            |_| Ok(()),
            || (),
        )
        .expect_err("the base lock is busy");

        assert_eq!(refused.error.kind(), UseCaseErrorKind::InfobaseBusy);
        assert!(!owner_marker_path(&base).expect("marker path").exists());
    }

    /// Превью и команда чтения метку не заводят; команда записи со строкой соединения —
    /// тоже.
    #[test]
    fn only_a_run_of_a_write_on_a_declared_base_records_a_copy() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        let this = on("machine-a", "host", &config);
        let marker_path = owner_marker_path(&base).expect("marker path");

        check_as(
            &this,
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Preview,
        )
        .expect("preview");
        check_as(
            &this,
            &config,
            "infobase.dump",
            BaseAccess::Reads,
            OwnerCheck::Run,
        )
        .expect("read");
        let mut ad_hoc = config.clone();
        ad_hoc.infobase_name = None;
        check_as(&this, &ad_hoc, "push", BaseAccess::Writes, OwnerCheck::Run).expect("ad hoc");
        assert!(!marker_path.exists());

        check_as(&this, &config, "push", BaseAccess::Writes, OwnerCheck::Run).expect("run");
        assert!(marker_path.exists());
    }

    /// Порождённая форма метки совпадает с закреплённым артефактом.
    #[test]
    fn generated_owner_marker_schema_is_current() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(OWNER_MARKER_SCHEMA_PATH);
        let generated = crate::command_data::schema_json_pretty(&generated_owner_marker_schema());
        if std::env::var_os("UPDATE_OWNER_MARKER_SCHEMA").is_some() {
            fs::write(&path, &generated).expect("write owner marker schema");
        }
        let actual = fs::read_to_string(&path).expect("owner marker schema artifact");
        assert_eq!(
            actual, generated,
            "{OWNER_MARKER_SCHEMA_PATH} is stale; rerun UPDATE_OWNER_MARKER_SCHEMA=1 cargo test generated_owner_marker_schema_is_current"
        );
    }

    /// Метку, которую пишет раннер, принимает её закреплённая форма.
    #[test]
    fn a_written_marker_passes_its_schema() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        check_as(
            &on("machine-a", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("run");
        let written: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(owner_marker_path(&base).expect("marker path")).expect("marker"),
        )
        .expect("json");

        let schema = generated_owner_marker_schema();
        let validator = jsonschema::validator_for(&schema).expect("schema");
        assert!(validator.is_valid(&written), "{written}");
    }

    /// Метку, которую не записать, команда записи не обходит: отказ называет каталог и
    /// причину, а метки не появляется. Каталог рядом с базой закрыт на запись; под root права
    /// не действуют, и тогда проверке не на чем стоять.
    #[cfg(unix)]
    #[test]
    fn a_marker_that_cannot_be_written_stops_a_write() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        let marker_path = owner_marker_path(&base).expect("marker path");
        let beside = base.parent().expect("parent").to_path_buf();
        fs::set_permissions(&beside, fs::Permissions::from_mode(0o555)).expect("chmod");
        let probe = beside.join("probe");
        if fs::write(&probe, "").is_ok() {
            fs::remove_file(&probe).expect("remove probe");
            eprintln!("skipped: permissions do not apply to this user");
            return;
        }

        let refused = check_as(
            &on("machine-a", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        );
        fs::set_permissions(&beside, fs::Permissions::from_mode(0o755)).expect("chmod back");

        let refused = refused.expect_err("the marker cannot be written");
        assert_eq!(refused.kind(), UseCaseErrorKind::Runtime);
        assert!(
            refused.message().contains(&beside.display().to_string()),
            "{refused}"
        );
        assert!(refused.message().contains("cannot be written"), "{refused}");
        assert!(!marker_path.exists());
    }

    /// Метка хранит хеш идентификатора машины, а не сам идентификатор.
    #[test]
    fn the_marker_keeps_the_machine_hashed() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        check_as(
            &on("4c2f8e0a9b7d41d6a1f3c5e7d9b2a4c6", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("run");

        let text =
            fs::read_to_string(owner_marker_path(&base).expect("marker path")).expect("marker");
        assert!(!text.contains("4c2f8e0a9b7d41d6a1f3c5e7d9b2a4c6"), "{text}");
        let machine = &marker(&base).owners[0].machine;
        assert_eq!(
            machine,
            &super::machine_hash("4c2f8e0a9b7d41d6a1f3c5e7d9b2a4c6")
        );
        assert_eq!(machine.len(), 64);
        assert!(machine
            .chars()
            .all(|ch| matches!(ch, '0'..='9' | 'a'..='f')));
    }

    /// Запись этого проекта с этим именем хоста, но с другой машиной раннер не сменяет —
    /// это может быть и другая машина с тем же путём, — но отказ подсказывает, что это,
    /// возможно, эта машина со сменившимся идентификатором.
    #[test]
    fn a_record_of_this_project_and_host_on_another_machine_is_named_as_maybe_this_one() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        check_as(
            &on("old-machine", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("run");

        let recorded = marker(&base);

        let warned = check_as(
            &on("new-machine", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("a write on a base of another machine runs");

        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0]
                .message()
                .contains("perhaps it is this machine whose identifier changed"),
            "{warned:?}"
        );
        assert_eq!(
            marker(&base),
            recorded,
            "the record of the other machine stays"
        );
    }

    /// Машина без идентификатора и без имени хоста подчиняется владельцу, но в метку себя не
    /// записывает и говорит об этом.
    #[test]
    fn a_machine_without_an_identity_is_not_recorded() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);

        let notes = check_as(
            &ThisCopy::on(None, None, &config.base_path),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("run");

        assert!(
            notes
                .iter()
                .any(|note| note.message().contains("not recorded")),
            "{notes:?}"
        );
        assert!(!owner_marker_path(&base).expect("marker path").exists());
    }

    /// Метку, которая называет каталог владельца не абсолютным путём, раннер не понимает:
    /// команда записи отказывает, а метку не трогает.
    #[test]
    fn a_marker_with_a_relative_project_is_not_understood() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        let marker_path = owner_marker_path(&base).expect("marker path");
        let text = format!(
            "{{\"version\":2,\"owners\":[{{\"machine\":\"{}\",\"project\":\"copy\",\"since\":\"2026-10-01T00:00:00Z\"}}]}}",
            super::machine_hash("machine-a")
        );
        fs::write(&marker_path, &text).expect("marker");

        let refused = check_as(
            &on("machine-a", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect_err("a relative project is not understood");

        assert_eq!(refused.kind(), UseCaseErrorKind::Runtime);
        assert!(
            refused.message().contains("not an absolute path"),
            "{refused}"
        );
        assert_eq!(fs::read_to_string(&marker_path).expect("marker"), text);
    }

    /// Метка версии 1 читается: копия, уже записанная в ней, метку не
    /// переписывает; запись другой живой копии в ней идёт с предупреждением и метку не трогает;
    /// смена ушедшего владельца переписывает её формой нынешней версии.
    #[test]
    fn a_marker_of_version_one_is_read() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        let marker_path = owner_marker_path(&base).expect("marker path");
        let legacy = |owners: &[(&str, &Path)]| {
            let owners = owners
                .iter()
                .map(|(machine, project)| {
                    serde_json::json!({
                        "machine": super::machine_hash(machine),
                        "host": "host",
                        "project": project,
                        "shared": true,
                        "since": "2026-10-01T00:00:00Z"
                    })
                })
                .collect::<Vec<_>>();
            serde_json::json!({"version": 1, "owners": owners}).to_string()
        };

        let own = legacy(&[("machine-a", &config.base_path)]);
        fs::write(&marker_path, &own).expect("marker");
        let notes = check_as(
            &on("machine-a", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("this copy holds the base");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(fs::read_to_string(&marker_path).expect("marker"), own);

        let remote_project = dir.path().join("elsewhere");
        let remote = legacy(&[("machine-b", &remote_project)]);
        fs::write(&marker_path, &remote).expect("marker");
        let warned = check_as(
            &on("machine-a", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("a write on a base of another copy runs");
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0]
                .message()
                .contains(&remote_project.display().to_string()),
            "{warned:?}"
        );
        assert_eq!(fs::read_to_string(&marker_path).expect("marker"), remote);

        let gone = dir.path().join("gone");
        fs::write(&marker_path, legacy(&[("machine-a", &gone)])).expect("marker");
        let notes = check_as(
            &on("machine-a", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("a gone owner is replaced");
        assert_eq!(notes.len(), 1, "{notes:?}");
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&marker_path).expect("marker")).expect("json");
        assert_eq!(written["version"], 2, "{written}");
        let mut fields: Vec<&str> = written["owners"][0]
            .as_object()
            .expect("record")
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(fields, ["host", "machine", "project", "since"], "{written}");
        assert_eq!(marker(&base).owners[0].project, config.base_path);
        let validator =
            jsonschema::validator_for(&generated_owner_marker_schema()).expect("schema");
        assert!(validator.is_valid(&written), "{written}");
    }

    /// Копия, чей конфиг загружен `--config other.yaml` со старым ключом `infobase:`, держит
    /// базу так же, как копия с `v8project.yaml`: её объявления читаются из файла под именем
    /// конфига команды, а также из `v8project.yaml`, и запись другой копии идёт с
    /// предупреждением, не сменяя её (#638).
    #[test]
    fn an_owner_declaring_the_base_in_a_config_named_by_config_stays_alive() {
        for (name, command_file) in [
            ("v8project.yaml", "v8project.yaml"),
            ("other.yaml", "other.yaml"),
            ("v8project.yaml", "other.yaml"),
        ] {
            let dir = tempdir().expect("tempdir");
            let base = base(dir.path());
            let owner = dir.path().join("first");
            fs::create_dir_all(&owner).expect("owner project");
            fs::write(
                owner.join(name),
                format!("infobase:\n  connection: 'File={}'\n", base.display()),
            )
            .expect("owner config");
            let owner = fs::canonicalize(owner).expect("canonical owner");
            let mut config = project(&dir.path().join("second"), &base);
            config.project_file = command_file.into();
            let marker_path = owner_marker_path(&base).expect("marker path");
            let marker = serde_json::json!({
                "version": 2,
                "owners": [
                    {"machine": super::machine_hash("machine"), "host": "host", "project": owner, "since": "2026-10-01T00:00:00Z"}
                ]
            })
            .to_string();
            fs::write(&marker_path, &marker).expect("marker");

            let warned = check_as(
                &on("machine", "host", &config),
                &config,
                "push",
                BaseAccess::Writes,
                OwnerCheck::Run,
            )
            .expect("the write runs");

            assert_eq!(warned.len(), 1, "{name}: {warned:?}");
            assert!(
                warned[0]
                    .message()
                    .contains(&format!("the working copy '{}'", owner.display())),
                "{name}: {warned:?}"
            );
            assert_eq!(
                fs::read_to_string(&marker_path).expect("marker"),
                marker,
                "{name}: the live owner stays in the marker"
            );
        }
    }

    /// Метка с несколькими владельцами — обычный случай: если среди них есть другая живая
    /// копия, команда записи этой копии идёт с обычным предупреждением, и метка не меняется.
    #[test]
    fn a_marker_with_this_copy_and_another_live_one_warns() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let config = project(&dir.path().join("copy"), &base);
        let marker_path = owner_marker_path(&base).expect("marker path");
        let remote_project = dir.path().join("elsewhere");
        let marker = serde_json::json!({
            "version": 2,
            "owners": [
                {"machine": super::machine_hash("machine-a"), "host": "host", "project": config.base_path, "since": "2026-10-01T00:00:00Z"},
                {"machine": super::machine_hash("machine-b"), "host": "build-agent", "project": remote_project, "since": "2026-10-01T00:00:00Z"}
            ]
        })
        .to_string();
        fs::write(&marker_path, &marker).expect("marker");

        let warned = check_as(
            &on("machine-a", "host", &config),
            &config,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the write runs");

        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0].message().contains(&format!(
                "To free the infobase: delete the record of '{}'",
                remote_project.display()
            )),
            "{warned:?}"
        );
        assert_eq!(fs::read_to_string(&marker_path).expect("marker"), marker);
    }

    /// Отказ копии без своей базы и предупреждение о базе другой копии называют одни и те же
    /// выходы: их текст строит один формирователь, и каждый из двух его берёт.
    #[test]
    fn the_refusal_and_the_warning_name_the_same_ways_out() {
        use crate::domain::next_step::ways_to_an_own_infobase;
        let refusal = crate::config::validate::ConfigValidationError::OriginNotDeclared {
            declared: "test".to_owned(),
        }
        .to_string();
        assert!(
            refusal.contains(&ways_to_an_own_infobase("<infobase>")),
            "{refusal}"
        );

        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let first = project(&dir.path().join("first"), &base);
        let second = project(&dir.path().join("second"), &base);
        check_as(
            &on("machine-a", "host", &first),
            &first,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the first copy takes the base");
        let warned = check_as(
            &on("machine-a", "host", &second),
            &second,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the write runs");
        assert!(
            warned[0]
                .message()
                .contains(&ways_to_an_own_infobase("upstream")),
            "{warned:?}"
        );
        assert!(
            warned[0].message().contains(&format!(
                "remove the infobase from v8project.local.yaml of '{}'",
                first.base_path.display()
            )),
            "{warned:?}"
        );
    }

    /// Превью команды записи на базе другой копии говорит то же предупреждение, что прогон, и
    /// метку не трогает.
    #[test]
    fn a_preview_on_a_base_of_another_copy_warns_like_the_run() {
        let dir = tempdir().expect("tempdir");
        let base = base(dir.path());
        let first = project(&dir.path().join("first"), &base);
        let second = project(&dir.path().join("second"), &base);
        check_as(
            &on("machine-a", "host", &first),
            &first,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("the first copy takes the base");
        let recorded = marker(&base);

        let preview = check_as(
            &on("machine-a", "host", &second),
            &second,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Preview,
        )
        .expect("preview");
        let run = check_as(
            &on("machine-a", "host", &second),
            &second,
            "push",
            BaseAccess::Writes,
            OwnerCheck::Run,
        )
        .expect("run");

        assert_eq!(preview, run);
        assert_eq!(marker(&base), recorded);
    }
}
