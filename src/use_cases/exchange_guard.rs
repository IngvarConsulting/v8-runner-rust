//! Проверки перед обменом с базой: есть ли о ней память и не ушла ли она вперёд.
//!
//! Чья база, проверяет граница команды (`transport.rs`); здесь — то, что идёт после неё
//! (`INV.USE-CASES.OWNERSHIP-IS-CHECKED-BEFORE-MEMORY-AND-GENERATION`):
//!
//! - `push` без памяти о базе отказывает до загрузки, и для пустой базы тоже: поколение
//!   пустой базы зависит от версии платформы (`INV.USE-CASES.A-PUSH-WITHOUT-MEMORY-OF-THE-BASE-IS-REFUSED`);
//! - `push` в базу, чьё поколение отличается от записанного тем же инструментом, отказывает
//!   `non_fast_forward` (`INV.USE-CASES.A-PUSH-INTO-A-BASE-THAT-MOVED-AHEAD-IS-REFUSED`);
//!   обходит обе проверки только `push --force` ([`PushMode::Force`]);
//! - после удачной загрузки поколение читается снова и записывается; без ответа запись
//!   набора стирается, и ответ это называет; после неудачной запись помечается как сделанная
//!   перед ней;
//! - `pull` записывает поколение после выгрузки, если оно до и после одно и то же, иначе —
//!   поколение до неё, и следующая отправка видит расхождение.
//!
//! Отказы `untracked_base` и `non_fast_forward` и их следующий шаг строит только этот модуль.
//! Память о наборе — своя запись журнала поколений или своя хеш-память этой пары «база ↔
//! каталог», в том числе пустая. Признак нового владельца — взял базу без метки или сменил
//! ушедшего — лежит в памяти базы под `workPath` и снимается первой удачной отправкой
//! (`INV.USE-CASES.A-NEW-OWNER-IS-OFFERED-NO-PULL-UNTIL-ITS-FIRST-PUSH`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::change_detection::analyzer::{self, SnapshotMemory};
use crate::change_detection::source_sets::SourceSetsService;
use crate::config::model::AppConfig;
use crate::domain::capability::{Provider, TargetKind};
use crate::domain::next_step::NextStep;
use crate::domain::reset::HashMemoryFate;
use crate::domain::source_set::SourceSetContext;
use crate::domain::status::{GenerationAfter, GenerationVerdict, MemoryState};
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::use_cases::agent_session::{
    ApplyMark, GenerationComparison, GenerationLedger, GenerationRecord, Recorded, TokenScope,
};
use crate::use_cases::context::{shell_word, ExecutionContext};
use crate::use_cases::request::PushMode;
use crate::use_cases::result::{Generations, UseCaseError, UseCaseErrorKind};

/// Файл признака нового владельца под памятью базы.
const NEW_OWNER_FILE_NAME: &str = "new-owner.json";

/// Признак нового владельца: когда копия взяла базу.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct NewOwnerMark {
    since: String,
}

fn new_owner_file(config: &AppConfig) -> Option<PathBuf> {
    SourceSetsService::new(config)
        .base_memory_dir()
        .map(|dir| dir.join(NEW_OWNER_FILE_NAME))
}

/// Записывает признак нового владельца: копия взяла базу без метки или сменила ушедшего
/// владельца. Зовёт его проверка владельца под замками базы и `workPath`.
pub(crate) fn remember_new_owner(config: &AppConfig) -> Result<(), String> {
    let Some(file) = new_owner_file(config) else {
        return Ok(());
    };
    let text = serde_json::to_vec(&NewOwnerMark {
        since: chrono::Utc::now().to_rfc3339(),
    })
    .map_err(|error| error.to_string())?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    crate::support::fs::write_file_atomically(&file, |out| std::io::Write::write_all(out, &text))
        .map_err(|error| format!("'{}': {error}", file.display()))
}

/// Снимает признак нового владельца: первая удачная отправка или созданная раннером база.
/// Несостоявшееся снятие — предупреждение: признак лишь сужает выходы будущих отказов.
pub(crate) fn forget_new_owner(config: &AppConfig) -> Option<String> {
    let file = new_owner_file(config)?;
    match std::fs::remove_file(&file) {
        Ok(()) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => Some(format!(
            "the mark that this working copy took the infobase over was not removed from '{}': {error}; refusals keep offering no pull",
            file.display()
        )),
    }
}

/// Когда копия взяла базу, если она — новый владелец до первой удачной отправки.
///
/// Признак, который не прочесть или не разобрать, всё равно признак: выгрузку не предлагаем.
/// Так безопаснее — лишний раз не предложенный `pull` стоит меньше, чем предложенная
/// выгрузка чужой работы в этот каталог.
pub(crate) fn new_owner_since(config: &AppConfig) -> Option<String> {
    let file = new_owner_file(config)?;
    let text = match std::fs::read(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::debug!(file = %file.display(), %error, "the new owner mark is not readable; it stands");
            return Some("at an unknown time".to_owned());
        }
    };
    Some(
        serde_json::from_slice::<NewOwnerMark>(&text)
            .map(|record| record.since)
            .unwrap_or_else(|_| "at an unknown time".to_owned()),
    )
}

/// Файл признака копии под памятью базы.
const COPIED_FROM_FILE_NAME: &str = "copied-from.json";

/// Признак копии: содержимое базы пришло из другой базы (`infobase create --from`), и в
/// неё ещё не отправляли. Это вся память о ней
/// (`INV.USE-CASES.A-COPIED-BASE-STARTS-WITH-A-FULL-PUSH`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CopiedFrom {
    /// Имя базы-источника в местном слое.
    pub(crate) source: String,
    /// Образ DT, из которого создана база.
    pub(crate) snapshot: PathBuf,
    /// Когда база создана.
    pub(crate) since: chrono::DateTime<chrono::Utc>,
}

/// Признак копии, как его прочла команда. Признак, который не прочесть или не разобрать,
/// всё равно признак: выгрузку не предлагаем, отправка полная.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CopyMark {
    Read(CopiedFrom),
    Unreadable,
}

impl std::fmt::Display for CopyMark {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(copied) => write!(
                f,
                "the infobase '{}' ({})",
                copied.source,
                copied.since.to_rfc3339()
            ),
            Self::Unreadable => f.write_str("another infobase"),
        }
    }
}

/// Признак копии в каталоге памяти базы — единственное место, где складывается его путь.
fn copy_mark_in(base_memory_dir: &Path) -> PathBuf {
    base_memory_dir.join(COPIED_FROM_FILE_NAME)
}

fn copied_from_file(config: &AppConfig) -> Option<PathBuf> {
    SourceSetsService::new(config)
        .base_memory_dir()
        .map(|dir| copy_mark_in(&dir))
}

/// Записи памяти базы, которые описывают её прежнее содержимое: хеш-память наборов, копии
/// файла версий, журнал поколений и признак нового владельца.
const PREVIOUS_MEMORY: &[&str] = &[
    "hashes",
    "dump-info",
    crate::domain::source_set::GENERATION_FILE_NAME,
    NEW_OWNER_FILE_NAME,
];

/// Память о базе, которую раннер только что создал копией другой базы: прежняя память под
/// её именем стирается — хешей и файла версий у копии нет, — и пишется признак копии с
/// поколением новой базы. Сбой — строка для ответа: база создана, а первая отправка назовёт
/// выходы.
pub(crate) fn remember_copied_base(config: &AppConfig, copied: &CopiedFrom) -> Option<String> {
    let Some(dir) = SourceSetsService::new(config).base_memory_dir() else {
        return Some(
            "the address of the created infobase is not recognized, so the runner keeps no memory of it; the first push names the ways out".to_owned(),
        );
    };
    let file = copy_mark_in(&dir);
    let mut failures = erase_previous_memory(&dir);
    let written = serde_json::to_vec_pretty(copied)
        .map_err(|error| error.to_string())
        .and_then(|text| {
            std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
            crate::support::fs::write_file_atomically(&file, |out| {
                std::io::Write::write_all(out, &text)
            })
            .map_err(|error| format!("'{}': {error}", file.display()))
        });
    if let Err(error) = written {
        failures.push(error);
    }
    (!failures.is_empty()).then(|| {
        format!(
            "the memory of the copied infobase was not written ({}); the first push names the ways out",
            failures.join("; ")
        )
    })
}

/// Стирает записи прежнего содержимого базы в каталоге её памяти; возвращает несостоявшиеся.
fn erase_previous_memory(dir: &Path) -> Vec<String> {
    PREVIOUS_MEMORY
        .iter()
        .filter_map(|name| {
            let entry = dir.join(name);
            let removed = match std::fs::symlink_metadata(&entry) {
                Ok(metadata) if metadata.is_dir() => std::fs::remove_dir_all(&entry),
                Ok(_) => std::fs::remove_file(&entry),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error),
            };
            removed
                .err()
                .map(|error| format!("'{}': {error}", entry.display()))
        })
        .collect()
}

/// Память о базе, которую `infobase create --recreate` откладывает или вернул после неудачи:
/// хеш-память, файлы версий, журнал поколений, признаки нового владельца и копии стираются.
/// Отложенная или возвращённая база — не та, которую помнил каталог, и первая отправка в неё
/// без `pull --force` откажет (`INV.USE-CASES.WHAT-COUNTS-AS-MEMORY-OF-THE-BASE`). Сбой —
/// строка для ответа.
pub(crate) fn forget_base_memory(config: &AppConfig) -> Option<String> {
    let dir = SourceSetsService::new(config).base_memory_dir()?;
    let mut failures = erase_previous_memory(&dir);
    if let Some(failure) = forget_copied_base(config) {
        failures.push(failure);
    }
    (!failures.is_empty()).then(|| {
        format!(
            "the memory of the old infobase was not erased ({})",
            failures.join("; ")
        )
    })
}

/// Снимает признак копии: первая удачная отправка или новая база, собранная из исходников.
pub(crate) fn forget_copied_base(config: &AppConfig) -> Option<String> {
    let file = copied_from_file(config)?;
    match std::fs::remove_file(&file) {
        Ok(()) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => Some(format!(
            "the mark that the infobase is a copy of another one was not removed from '{}': {error}; the next push loads every source-set in full again and refusals keep offering no pull",
            file.display()
        )),
    }
}

/// Снимает признак копии после отправки, когда у каждого набора базы снова есть своя
/// память — хеш-память или запись поколения. Отправка части наборов признак оставляет: у
/// остальных памяти нет, и пока он стоит, отправка полная, а выгрузку не предлагают
/// (`INV.USE-CASES.A-COPIED-BASE-OFFERS-NO-PULL-BEFORE-ITS-FIRST-PUSH`).
pub(crate) fn forget_copied_base_once_every_set_remembers(config: &AppConfig) -> Option<String> {
    let every_set_remembers = SourceSetsService::new(config)
        .designer_contexts()
        .iter()
        .filter(|set| set.storage_identity().is_some())
        .all(|set| own_memory_of(set, &config.work_path) == Some(MemoryState::Remembered));
    if every_set_remembers {
        forget_copied_base(config)
    } else {
        None
    }
}

/// Из какой базы скопирована выбранная база, если в неё ещё не отправляли.
pub(crate) fn copied_from(config: &AppConfig) -> Option<CopyMark> {
    read_copy_mark(&copied_from_file(config)?)
}

fn read_copy_mark(file: &Path) -> Option<CopyMark> {
    let text = match std::fs::read(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::debug!(file = %file.display(), %error, "the copy mark is not readable; it stands");
            return Some(CopyMark::Unreadable);
        }
    };
    Some(
        serde_json::from_slice::<CopiedFrom>(&text)
            .map(CopyMark::Read)
            .unwrap_or(CopyMark::Unreadable),
    )
}

/// Положение базы, от которого зависят выходы отказа.
struct Standing {
    /// Копия взяла базу без метки или сменила ушедшего владельца и ещё не отправляла.
    new_owner: Option<String>,
    /// База создана копией другой базы, и в неё ещё не отправляли: из какой.
    copied: Option<CopyMark>,
    /// База в кластере или на автономном сервере: метки у неё нет.
    server: bool,
}

impl Standing {
    fn of(config: &AppConfig) -> Self {
        Self {
            new_owner: new_owner_since(config),
            copied: copied_from(config),
            server: config.target_kind() != TargetKind::File,
        }
    }

    /// Выгрузку предлагают всем, кроме нового владельца до первой отправки.
    ///
    /// Копии базы до первой отправки выгрузку не предлагают никогда: её конфигурация
    /// принадлежит ветке источника
    /// (`INV.USE-CASES.A-COPIED-BASE-OFFERS-NO-PULL-BEFORE-ITS-FIRST-PUSH`).
    fn offers_pull(&self) -> bool {
        self.copied.is_none() && self.new_owner.is_none()
    }

    /// Почему выгрузка не предложена и кто ещё мог менять базу.
    fn caveats(&self) -> String {
        let mut text = String::new();
        if let Some(source) = &self.copied {
            text.push_str(&format!(
                " The infobase is a copy of {source} and nothing has been pushed into it since: its configuration belongs to the branch of the source, and taking it into this directory would bring that branch here, so only the overwrite is offered."
            ));
        }
        if let Some(since) = &self.new_owner {
            text.push_str(&format!(
                " This working copy took the infobase over ({since}) and has not pushed into it since: other working copies may have changed it, and taking its state into this directory would bring their work here, so only the overwrite is offered."
            ));
        }
        if self.server {
            text.push_str(
                " A server infobase has no owner marker: another working copy may have changed it, and only the generation check protects it.",
            );
        }
        text
    }
}

/// Выход из отказа обмена, который стоит следующим шагом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WayOut {
    /// `pull <SET>`: выгрузка поверх каталога; память запишет ответ о поколении.
    Pull,
    /// `push [<SET>] --force`: перезапись базы.
    PushForce,
}

impl WayOut {
    /// Следующий шаг отказа. Отказы `untracked_base` и `non_fast_forward` строят его только здесь.
    fn step(self, pull_set: &str, push_set: Option<&str>) -> NextStep {
        match self {
            Self::Pull => NextStep::command("pull").for_source_set(pull_set),
            Self::PushForce => {
                let next = NextStep::command("push").with_key("--force", "");
                match push_set {
                    Some(set) => next.for_source_set(set),
                    None => next,
                }
            }
        }
    }
}

/// Отказ `push` без памяти о базе. Наборы `contexts` — те, что пойдут в базу; каждому
/// нужна своя память: запись журнала поколений или своя хеш-память этой пары. Чужая и
/// нечитаемая хеш-память — отсутствие памяти: она не доказывает, что каталог происходит от
/// этой базы, а полная загрузка (`--full`) её и не читает.
pub(crate) fn require_memory(
    context: &ExecutionContext,
    config: &AppConfig,
    contexts: &[SourceSetContext],
    selected_set: Option<&str>,
) -> Result<(), UseCaseError> {
    if let Some(set) = contexts
        .iter()
        .find(|set| recorded_generation(set).is_some_and(|record| record.merge_pending()))
    {
        return Err(UseCaseError::new(
            UseCaseErrorKind::NonFastForward,
            format!("the working merge baseline for '{}' was not fully saved; retry acceptance or pull again", set.name()),
        ));
    }
    let forgotten: Vec<&SourceSetContext> = contexts
        .iter()
        .filter(|set| !remembers(set, &config.work_path))
        .collect();
    let Some(first) = forgotten.first() else {
        return Ok(());
    };
    let standing = Standing::of(config);
    let names = forgotten
        .iter()
        .map(|set| format!("'{}'", set.name()))
        .collect::<Vec<_>>()
        .join(", ");
    let target = config.v8_connection().describe_target();
    let push_force = context.advised_command(&match selected_set {
        Some(set) => format!("push {} --force", shell_word(set)),
        None => "push --force".to_owned(),
    });
    let overwrite = format!(
        "{push_force}, which loads the whole directory and replaces the configuration in the infobase, losing what was changed there"
    );
    let mut message = format!(
        "cannot push: this working copy has no memory of {target} for source-set {names}, so nothing proves that the sources derive from its state; an empty infobase is not told apart, because its generation depends on the platform version"
    );
    if forgotten
        .iter()
        .any(|set| keeps_other_memory(set, &config.work_path))
    {
        message.push_str(
            "; the memory kept under its name was written for another infobase or source directory, or cannot be read, and is not used",
        );
    }
    let way_out = if standing.offers_pull() {
        WayOut::Pull
    } else {
        WayOut::PushForce
    };
    match way_out {
        WayOut::Pull => {
            let pulls = forgotten
                .iter()
                .map(|set| context.advised_command(&format!("pull {}", shell_word(set.name()))))
                .collect::<Vec<_>>()
                .join(", ");
            message.push_str(&format!(
                ". If the infobase holds the right state, see what is there with {pulls}; if the source directory does, run {overwrite}"
            ));
        }
        WayOut::PushForce => message.push_str(&format!(". To load the sources run {overwrite}")),
    }
    message.push('.');
    message.push_str(&standing.caveats());
    Err(UseCaseError::new(UseCaseErrorKind::UntrackedBase, message)
        .with_next(way_out.step(first.name(), selected_set)))
}

/// Помнит ли рабочая копия базу для набора: своя запись поколения или своя хеш-память
/// этой пары, в том числе пустая — её пишет создание базы раннером. Хеш-память другой пары
/// или нечитаемая отменяет и свою запись поколения: каталог от этой базы она не выводит
/// (`INV.USE-CASES.WHAT-COUNTS-AS-MEMORY-OF-THE-BASE`).
fn remembers(set: &SourceSetContext, work_path: &Path) -> bool {
    memory_of(set, work_path) == MemoryState::Remembered
}

/// Что копия помнит о базе для набора — единственное определение памяти: по нему отказывает
/// `push` и отвечает `status`. Своя хеш-память решает первой; без неё — запись журнала
/// поколений, а без неё — признак копии базы. Чужая или нечитаемая хеш-память — не память,
/// даже рядом со своей записью.
pub(crate) fn memory_of(set: &SourceSetContext, work_path: &Path) -> MemoryState {
    if set.storage_identity().is_none() {
        return MemoryState::Unbound;
    }
    match own_memory_of(set, work_path) {
        Some(state) => state,
        // Копия базы до первой отправки: память — признак копии
        // (`INV.USE-CASES.A-COPIED-BASE-STARTS-WITH-A-FULL-PUSH`).
        None if set
            .base_memory_dir()
            .and_then(|dir| read_copy_mark(&copy_mark_in(&dir)))
            .is_some() =>
        {
            MemoryState::Remembered
        }
        None => MemoryState::Missing,
    }
}

/// Своя память набора без признака копии: хеш-память, а без неё запись журнала поколений;
/// `None` — ни той, ни другой.
fn own_memory_of(set: &SourceSetContext, work_path: &Path) -> Option<MemoryState> {
    match analyzer::snapshot_memory(set, work_path) {
        SnapshotMemory::Own => Some(MemoryState::Remembered),
        SnapshotMemory::Foreign => Some(MemoryState::Foreign),
        SnapshotMemory::Unreadable => Some(MemoryState::Unreadable),
        SnapshotMemory::Nothing => match GenerationLedger::of(set).map(|l| l.read()) {
            Some(Recorded::Ours(_)) => Some(MemoryState::Remembered),
            Some(Recorded::Foreign { .. }) => Some(MemoryState::Foreign),
            Some(Recorded::Nothing) | None => None,
        },
    }
}

/// Лежит ли под именем базы память набора, которая не его: записанная для другой пары или
/// нечитаемая. Её отказ называет, чтобы отсутствие памяти не выглядело чистым листом.
fn keeps_other_memory(set: &SourceSetContext, work_path: &Path) -> bool {
    let foreign_record = GenerationLedger::of(set)
        .is_some_and(|ledger| matches!(ledger.read(), Recorded::Foreign { .. }));
    foreign_record
        || matches!(
            analyzer::snapshot_memory(set, work_path),
            SnapshotMemory::Foreign | SnapshotMemory::Unreadable
        )
}

/// Запись журнала поколений этой пары «база ↔ каталог»: чужая и неразборчивая — не запись.
pub(crate) fn recorded_generation(set: &SourceSetContext) -> Option<GenerationRecord> {
    match GenerationLedger::of(set)?.read() {
        Recorded::Ours(record) => Some(record),
        Recorded::Nothing | Recorded::Foreign { .. } => None,
    }
}

/// Чьи токены сравнимы у записи набора — единственное место этого решения
/// (`INV.USE-CASES.A-GENERATION-TOKEN-IS-COMPARED-WITHIN-ITS-OWN-TOOL`): у основной
/// конфигурации файловой базы — любого из агента, Конфигуратора и `ibcmd` (замер #559), у
/// расширения, кластера и автономного сервера — только своего инструмента.
pub(crate) fn token_scope(config: &AppConfig, set: &SourceSetContext) -> TokenScope {
    let main_configuration = config.source_sets.iter().any(|source_set| {
        source_set.name == set.name()
            && source_set.purpose == crate::config::model::SourceSetPurpose::Configuration
    });
    if main_configuration && config.target_kind() == TargetKind::File {
        TokenScope::AnyTool
    } else {
        TokenScope::OwnTool
    }
}

/// Имя расширения набора для вопроса о поколении: у набора расширения — его имя.
pub(crate) fn extension_of<'a>(config: &AppConfig, set: &'a SourceSetContext) -> Option<&'a str> {
    config
        .source_sets
        .iter()
        .any(|source_set| {
            source_set.name == set.name()
                && source_set.purpose == crate::config::model::SourceSetPurpose::Extension
        })
        .then(|| set.name())
}

/// Admission for a protected extension load. The compared value must be the
/// loaded generation, which only ibcmd supplies.
pub(crate) fn extension_generation_blocker(
    tool: Provider,
    record: Option<&GenerationRecord>,
) -> Option<&'static str> {
    if tool != Provider::Ibcmd {
        return Some(
            "extension loads with this provider require --force; use ibcmd for a protected push",
        );
    }
    match record {
        Some(record) if record.tool == Provider::Ibcmd => None,
        _ => Some("the loaded extension generation has no recorded ibcmd baseline"),
    }
}

/// Что покажет сверка поколения перед загрузкой набора — единственное место сравнения токена с
/// записью: по нему отказывает `push` ([`GenerationGate`]) и отвечает `status --deep`. Ничего
/// не пишет и не отказывает. Токены сравниваются в пределах `scope` ([`token_scope`]).
/// Запись другого инструмента при несравнимых токенах `status --deep` называет `other_tool`
/// и инструментом записи не спрашивает: его сессия держала бы базу. `push` такую запись
/// сверяет инструментом записи и без его ответа отказывает ([`GenerationGate::check_foreign`]).
///
/// `answer` — инструмент и токен, которыми ответила база; `None` — ответа нет.
pub(crate) fn predict(
    record: Option<&GenerationRecord>,
    answer: Option<(Provider, &str)>,
    scope: TokenScope,
) -> GenerationVerdict {
    let Some(record) = record else {
        return GenerationVerdict::NoRecord;
    };
    let Some((tool, token)) = answer else {
        return GenerationVerdict::NoAnswer;
    };
    match record.compare(tool, token, scope) {
        GenerationComparison::Unchanged => GenerationVerdict::Unchanged,
        GenerationComparison::Changed => GenerationVerdict::MovedAhead,
        GenerationComparison::NoAnswer => GenerationVerdict::OtherTool,
    }
}

/// Что показало поколение перед загрузкой.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BeforeLoad {
    /// Сверки не было: `--force`, записи того же инструмента нет или нет ответа.
    Unchecked,
    /// Поколение совпало с записанным тем же инструментом.
    Matched,
}

/// Что стало с записью поколения после загрузки набора.
#[derive(Debug)]
pub(crate) enum LoadRecord {
    /// Поколение записано.
    Recorded,
    /// Записи нет: ответа не было или запись не удалась, и прежняя запись стёрта (её могло и
    /// не быть); строка — для ответа.
    Erased(Option<String>),
    /// Записи нет, а прежнюю стереть не удалось: она описывает базу до загрузки.
    NotErased(String),
    /// У набора нет памяти о базе, и журнала поколений нет.
    NoLedger,
}

impl LoadRecord {
    /// Строка для ответа, если она есть.
    pub(crate) fn into_note(self) -> Option<String> {
        match self {
            Self::Erased(note) => note,
            Self::NotErased(note) => Some(note),
            Self::Recorded | Self::NoLedger => None,
        }
    }
}

/// Сверка поколения у отправки: перед загрузкой набора и после неё.
pub(crate) struct GenerationGate<'a> {
    context: &'a ExecutionContext,
    config: &'a AppConfig,
    mode: PushMode,
    require_match: bool,
    /// Сверки, сделанные заранее, до первой загрузки команды: по имени набора.
    checked: RefCell<HashMap<String, BeforeLoad>>,
    /// Что неудачная загрузка оставила для ответа о поколении.
    failed_load: RefCell<Option<String>>,
}

impl<'a> GenerationGate<'a> {
    pub(crate) fn new(
        context: &'a ExecutionContext,
        config: &'a AppConfig,
        mode: PushMode,
    ) -> Self {
        Self {
            context,
            config,
            mode,
            require_match: false,
            checked: RefCell::new(HashMap::new()),
            failed_load: RefCell::new(None),
        }
    }

    pub(crate) fn require_confirmed_match(mut self) -> Self {
        self.require_match = true;
        self
    }

    fn confirm_if_required(
        &self,
        set: &SourceSetContext,
        before: &BeforeLoad,
    ) -> Result<(), AppError> {
        if !self.require_match || *before == BeforeLoad::Matched {
            return Ok(());
        }
        if let Some(error) = crate::use_cases::interruption::pending_interruption_error(
            self.context,
            "the configuration generation",
        ) {
            return Err(error);
        }
        Err(AppError::Refused(Box::new(UseCaseError::new(
            UseCaseErrorKind::NonFastForward,
            format!(
                "cannot prepare test source-set '{}': the infobase generation was not confirmed",
                set.name()
            ),
        ))))
    }

    /// Сверка заранее всех наборов, которые команда загрузит, до первой загрузки
    /// (`INV.USE-CASES.EVERY-SET-IS-CHECKED-BEFORE-THE-FIRST-LOAD`): отказ по набору, идущему не
    /// первым, не должен приходить после того, как наборы перед ним уже легли в базу. Чтения
    /// те же, что сделала бы сверка перед загрузкой каждого набора, — только раньше: их ответы
    /// [`Self::before_load`] берёт, а не спрашивает снова. Одному набору сверка заранее не
    /// нужна: его сверит загрузка. Отказ — с именем набора.
    pub(crate) fn check_early(
        &self,
        sets: &[&SourceSetContext],
        tool: Provider,
        mut read: impl FnMut(&SourceSetContext) -> Result<Option<String>, AppError>,
    ) -> Result<(), (String, AppError)> {
        // A bounded push has only one main set. Compare its live generation in
        // before_load, after planning, instead of caching an earlier answer.
        if sets.len() < 2 && (!self.require_match || self.context.push_scope.is_some()) {
            return Ok(());
        }
        for set in sets {
            // Набор, сверенный первым проходом инструментом записи, не спрашивается снова.
            if let Some(before) = self.checked.borrow().get(set.name()) {
                self.confirm_if_required(set, before)
                    .map_err(|error| (set.name().to_owned(), error))?;
                continue;
            }
            let before = self
                .compare(set, tool, || read(set))
                .and_then(|before| self.confirm_if_required(set, &before).map(|()| before))
                .map_err(|error| (set.name().to_owned(), error))?;
            self.checked
                .borrow_mut()
                .insert(set.name().to_owned(), before);
        }
        Ok(())
    }

    /// Перед загрузкой набора: поколение базы, прочитанное тем же инструментом, что записал
    /// прошлое, отличается от записанного — отказ `non_fast_forward` до загрузки. Без записи
    /// того же инструмента поколение не читается: сравнивать не с чем. Набор, сверенный
    /// заранее ([`Self::check_early`]), не спрашивается снова.
    pub(crate) fn before_load(
        &self,
        set: &SourceSetContext,
        tool: Provider,
        read: impl FnOnce() -> Result<Option<String>, AppError>,
    ) -> Result<BeforeLoad, AppError> {
        let checked = self.checked.borrow_mut().remove(set.name());
        let before = match checked {
            Some(before) => before,
            None => self.compare(set, tool, read)?,
        };
        self.confirm_if_required(set, &before)?;
        Ok(before)
    }

    pub(crate) fn require_partial_load(
        &self,
        set: &SourceSetContext,
        mode: &crate::domain::build::BuildMode,
    ) -> Result<(), AppError> {
        if self.mode != PushMode::Force
            && matches!(mode, crate::domain::build::BuildMode::Full)
            && recorded_generation(set).is_some_and(|record| record.merge_baseline.is_some())
        {
            return Err(AppError::Refused(Box::new(UseCaseError::new(
                UseCaseErrorKind::NonFastForward,
                format!("the working merge for '{}' cannot be loaded partially; review the changes before a full replacement", set.name()),
            ))));
        }
        Ok(())
    }

    fn compare(
        &self,
        set: &SourceSetContext,
        tool: Provider,
        read: impl FnOnce() -> Result<Option<String>, AppError>,
    ) -> Result<BeforeLoad, AppError> {
        // После отмены поколение не спрашивают: загрузку остановит её безопасная точка.
        if self.mode == PushMode::Force
            || crate::use_cases::interruption::pending_interruption_error(
                self.context,
                "the configuration generation",
            )
            .is_some()
        {
            return Ok(BeforeLoad::Unchecked);
        }
        let record = recorded_generation(set);
        let extension = extension_of(self.config, set).is_some();
        if extension {
            if let Some(reason) = extension_generation_blocker(tool, record.as_ref()) {
                return Err(self.refuse_extension_load(set.name(), reason));
            }
        }
        let Some(record) = record else {
            return Ok(BeforeLoad::Unchecked);
        };
        if record.merge_pending() {
            return Err(self.unanswered(
                set.name(),
                &record,
                "the working merge baseline was not fully saved",
            ));
        }
        let scope = token_scope(self.config, set);
        if self.foreign(&record, tool, scope) {
            // Сюда доходит только набор, не сверенный первым проходом
            // ([`Self::check_foreign`]): сверка та же.
            return self.compare_foreign(
                set,
                &record,
                &mut PlatformUtilities::from_config(self.config),
            );
        }
        let unchecked = |why: &str| {
            if record.merge_baseline.is_some() {
                Err(self.unanswered(set.name(), &record, why))
            } else {
                Ok(BeforeLoad::Unchecked)
            }
        };
        if !scope.compares(record.tool, tool) {
            return unchecked("the loading tool's generation cannot be compared");
        }
        let Some(token) = read()? else {
            return if extension {
                Err(self.refuse_extension_load(
                    set.name(),
                    "ibcmd did not report the loaded extension generation",
                ))
            } else {
                unchecked("the loading tool gave no generation")
            };
        };
        match predict(Some(&record), Some((tool, &token)), scope) {
            GenerationVerdict::Unchanged => Ok(BeforeLoad::Matched),
            GenerationVerdict::MovedAhead => Err(self.moved_ahead(set.name(), &token, &record)),
            GenerationVerdict::OtherTool
            | GenerationVerdict::NoRecord
            | GenerationVerdict::NoAnswer => unchecked("the generation could not be confirmed"),
        }
    }

    /// Сверка заранее наборов, чью запись сделал другой известный инструмент при несравнимых
    /// токенах (расширение, кластер, автономный сервер; #559): поколение спрашивает инструмент
    /// записи. Первым проходом — до первого своего чтения и до сессии загрузчика, и даже у
    /// одного набора: файловая база, которую держит сессия агента, Конфигуратору и `ibcmd`
    /// не отвечает. Нет ответа — отказ, а не пропуск сверки. Ответы [`Self::before_load`]
    /// берёт, а не спрашивает снова. Отказ — с именем набора.
    pub(crate) fn check_foreign(
        &self,
        sets: &[&SourceSetContext],
        tool: Provider,
    ) -> Result<(), (String, AppError)> {
        if self.mode == PushMode::Force
            || crate::use_cases::interruption::pending_interruption_error(
                self.context,
                "the configuration generation",
            )
            .is_some()
        {
            return Ok(());
        }
        for set in sets {
            if extension_of(self.config, set).is_some() {
                if let Some(reason) =
                    extension_generation_blocker(tool, recorded_generation(set).as_ref())
                {
                    return Err((
                        set.name().to_owned(),
                        self.refuse_extension_load(set.name(), reason),
                    ));
                }
            }
        }
        let mut utilities = None;
        for set in sets {
            let Some(record) = self.record_to_ask(set, tool) else {
                continue;
            };
            let utilities =
                utilities.get_or_insert_with(|| PlatformUtilities::from_config(self.config));
            let before = self
                .compare_foreign(set, &record, utilities)
                .map_err(|error| (set.name().to_owned(), error))?;
            self.checked
                .borrow_mut()
                .insert(set.name().to_owned(), before);
        }
        Ok(())
    }

    /// Спросит ли [`Self::check_foreign`] поколение инструментом записи хоть у одного из `sets`:
    /// тот же выбор, что у сверки, без вопроса платформе. По нему `push` не подключает к базе
    /// живого агента, поднятого заранее, пока сверка не прошла (#653).
    pub(crate) fn asks_the_record_tool(&self, sets: &[&SourceSetContext], tool: Provider) -> bool {
        sets.iter()
            .any(|set| self.record_to_ask(set, tool).is_some())
    }

    /// Запись набора, о которой [`Self::check_foreign`] спрашивает инструмент записи, когда
    /// набор грузит `tool`; `None` — не спрашивает. Единственное место этого выбора: по нему же
    /// `push` решает о раннем подключении агента ([`Self::asks_the_record_tool`]).
    fn record_to_ask(&self, set: &SourceSetContext, tool: Provider) -> Option<GenerationRecord> {
        if self.mode == PushMode::Force {
            return None;
        }
        recorded_generation(set)
            .filter(|record| self.foreign(record, tool, token_scope(self.config, set)))
    }

    /// Запись сделал другой известный инструмент, и с токеном загрузчика её токен несравним.
    fn foreign(&self, record: &GenerationRecord, tool: Provider, scope: TokenScope) -> bool {
        !scope.compares(record.tool, tool) && TokenScope::measured(record.tool)
    }

    /// Сверка инструментом записи: расхождение — `non_fast_forward`, нет ответа — отказ с
    /// причиной.
    fn compare_foreign(
        &self,
        set: &SourceSetContext,
        record: &GenerationRecord,
        utilities: &mut PlatformUtilities,
    ) -> Result<BeforeLoad, AppError> {
        use crate::use_cases::generation_reader::{read_with_record_tool, RecordToolAnswer};
        let answer = read_with_record_tool(
            self.context,
            self.config,
            utilities,
            record.tool,
            &format!("push-{}-record-generation", set.name()),
            extension_of(self.config, set),
        )?;
        let token = match answer {
            RecordToolAnswer::Token(token) => token,
            RecordToolAnswer::NoAnswer(why) => {
                return Err(self.unanswered(set.name(), record, &why))
            }
        };
        match predict(
            Some(record),
            Some((record.tool, &token)),
            token_scope(self.config, set),
        ) {
            GenerationVerdict::Unchanged => Ok(BeforeLoad::Matched),
            GenerationVerdict::MovedAhead => Err(self.moved_ahead(set.name(), &token, record)),
            // Недостижимо: запись есть, ответ дал её же инструмент. Ветки держит общий
            // `predict`, а не эта сверка.
            GenerationVerdict::OtherTool
            | GenerationVerdict::NoRecord
            | GenerationVerdict::NoAnswer => Ok(BeforeLoad::Unchecked),
        }
    }

    /// Отказ, когда инструмент записи поколением не ответил: сверить нечем, а пропустить
    /// сверку значило бы грузить в базу, которая могла уйти вперёд.
    fn unanswered(&self, set: &str, record: &GenerationRecord, why: &str) -> AppError {
        let standing = Standing::of(self.config);
        let target = self.config.v8_connection().describe_target();
        let push_force = self
            .context
            .advised_command(&format!("push {} --force", shell_word(set)));
        let pull = self
            .context
            .advised_command(&format!("pull {}", shell_word(set)));
        let tool = record.tool;
        let mut message = format!(
            "cannot push source-set '{set}': its configuration generation was recorded by {tool} ({}), and only {tool} can tell whether {target} moved ahead since, but {why}",
            record.recorded_at
        );
        let way_out = if standing.offers_pull() {
            message.push_str(&format!(
                "; take the state of the infobase with {pull}, which records its generation again, or overwrite it with {push_force}"
            ));
            WayOut::Pull
        } else {
            message.push_str(&format!("; to overwrite the infobase run {push_force}"));
            WayOut::PushForce
        };
        message.push('.');
        message.push_str(&standing.caveats());
        AppError::Refused(Box::new(
            UseCaseError::new(UseCaseErrorKind::NonFastForward, message)
                .with_next(way_out.step(set, Some(set))),
        ))
    }

    fn refuse_extension_load(&self, set: &str, reason: &str) -> AppError {
        let force = self
            .context
            .advised_command(&format!("push {} --force", shell_word(set)));
        let pull = self
            .context
            .advised_command(&format!("pull {}", shell_word(set)));
        let message = format!(
            "cannot push extension source-set '{set}': {reason}; record the loaded generation with {pull} using ibcmd, or explicitly overwrite with {force}"
        );
        AppError::Refused(Box::new(
            UseCaseError::new(UseCaseErrorKind::NonFastForward, message)
                .with_next(WayOut::PushForce.step(set, Some(set))),
        ))
    }

    fn moved_ahead(&self, set: &str, base: &str, record: &GenerationRecord) -> AppError {
        let standing = Standing::of(self.config);
        let target = self.config.v8_connection().describe_target();
        let push_force = self
            .context
            .advised_command(&format!("push {} --force", shell_word(set)));
        let local = &record.token;
        let recorded_at = &record.recorded_at;
        let mut message = match record.after {
            GenerationAfter::FailedBuild => format!(
                "cannot push source-set '{set}': the configuration generation of {target} is {base}, not {local} that was recorded before the last push of this working copy failed ({recorded_at}); that failed push or another working copy changed the infobase, and the runner cannot tell which"
            ),
            GenerationAfter::Build | GenerationAfter::Dump => format!(
                "cannot push source-set '{set}': {target} moved ahead since the last exchange of this working copy — its configuration generation is {base}, the one recorded after the last {} ({recorded_at}) is {local}",
                record.after
            ),
        };
        let pull = self
            .context
            .advised_command(&format!("pull {}", shell_word(set)));
        let way_out = if standing.offers_pull() {
            WayOut::Pull
        } else {
            WayOut::PushForce
        };
        match (way_out, record.after) {
            // Расхождение после своей неудачной загрузки чаще всего её же след: естественный
            // выход — повторить загрузку перезаписью; выгрузка — если базу правил кто-то ещё.
            (WayOut::Pull, GenerationAfter::FailedBuild) => message.push_str(&format!(
                "; if the change is that failed push, load the directory again with {push_force}; if someone else changed the infobase, take their changes first with {pull}"
            )),
            (WayOut::Pull, GenerationAfter::Build | GenerationAfter::Dump) => message.push_str(
                &format!("; take its changes first with {pull}, or overwrite them with {push_force}"),
            ),
            (WayOut::PushForce, _) => {
                message.push_str(&format!("; to overwrite them run {push_force}"));
            }
        }
        message.push('.');
        message.push_str(&standing.caveats());
        AppError::Refused(Box::new(
            UseCaseError::new(UseCaseErrorKind::NonFastForward, message)
                .with_next(way_out.step(set, Some(set)))
                .with_generations(Generations {
                    base: base.to_owned(),
                    local: local.clone(),
                }),
        ))
    }

    /// После удачной загрузки набора: поколение записывается с инструментом. Без ответа
    /// запись набора стирается — прежний токен описывает уже не ту базу, и следующая
    /// отправка не должна принять свою же загрузку за чужую правку; стёртую запись ответ
    /// называет. Загрузка уже прошла, поэтому сбой записи — предупреждение, а не отказ.
    /// `ApplyMark::Unapplied` — загрузка не применена к конфигурации базы данных, и запись это
    /// помнит (`INV.USE-CASES.A-LOAD-WITHOUT-APPLY-IS-REMEMBERED-AS-UNAPPLIED`); ответ
    /// говорит, записана ли запись на самом деле: только тогда загрузку без применения можно
    /// запомнить памятью исходников.
    #[must_use]
    pub(crate) fn after_load(
        &self,
        set: &SourceSetContext,
        tool: Provider,
        token: Option<&str>,
        mark: ApplyMark,
    ) -> LoadRecord {
        let Some(ledger) = GenerationLedger::of(set) else {
            return LoadRecord::NoLedger;
        };
        let name = set.name();
        match token {
            Some(token) => match ledger.record_as(tool, token, GenerationAfter::Build, mark) {
                Ok(()) => LoadRecord::Recorded,
                Err(error) => match ledger.forget() {
                    Ok(_) => LoadRecord::Erased(Some(format!(
                        "the configuration generation of source-set '{name}' was not recorded: {error}; its previous record is erased, so the next push does not check whether the infobase moved ahead"
                    ))),
                    Err(forget) => LoadRecord::NotErased(format!(
                        "the configuration generation of source-set '{name}' was not recorded: {error}; its previous record was not erased either ({forget}), so the next push may take this load for a change made elsewhere"
                    )),
                },
            },
            None => match ledger.forget() {
                Ok(false) => LoadRecord::Erased(None),
                Ok(true) => LoadRecord::Erased(Some(format!(
                    "the configuration generation of source-set '{name}' is not known after the load: its previous record is erased, so the next push does not check whether the infobase moved ahead"
                ))),
                Err(error) => LoadRecord::NotErased(format!(
                    "the configuration generation of source-set '{name}' is not known after the load, and its previous record was not erased: {error}; the next push may take this load for a change made elsewhere"
                )),
            },
        }
    }

    /// После неудачной загрузки набора: поколение не записывается — неизвестно, что
    /// неудачная загрузка успела сделать с базой. Запись того же инструмента помечается как
    /// сделанная перед неудачной загрузкой: если поколение с ней разойдётся, следующая
    /// отправка откажет `non_fast_forward` и скажет, что базу изменила либо эта загрузка,
    /// либо другая копия, а не выдаст своё за чужое; совпадёт — загрузка базу не тронула.
    /// Строку для шага неудачной загрузки отдаёт [`Self::failed_load_note`].
    pub(crate) fn after_failed_load(&self, set: &SourceSetContext, error: &AppError) {
        // A refused invocation has no partial load to reconcile.
        if matches!(error, AppError::SourceLoadNotStarted(_)) || error.file_access_was_refused() {
            return;
        }
        let name = set.name();
        let not_recorded = format!(
            "the configuration generation of source-set '{name}' is not recorded after the failed load"
        );
        // Запись помечается с её инструментом: токен записи — его, а не загрузчика.
        let marked = GenerationLedger::of(set).and_then(|ledger| {
            recorded_generation(set).map(|record| {
                ledger.record_as(
                    record.tool,
                    &record.token,
                    GenerationAfter::FailedBuild,
                    record.mark(),
                )
            })
        });
        let note = match marked {
            None => not_recorded,
            Some(Ok(())) => format!(
                "{not_recorded}: if the infobase no longer has the generation recorded before it, the next push is refused until the infobase is pulled or overwritten"
            ),
            Some(Err(error)) => format!(
                "{not_recorded}, and the record made before it was not marked as preceding a failed load: {error}"
            ),
        };
        *self.failed_load.borrow_mut() = Some(note);
    }

    /// Что ответ неудачной загрузки говорит о поколении: строка [`Self::after_failed_load`].
    pub(crate) fn failed_load_note(&self) -> Vec<String> {
        self.failed_load.borrow_mut().take().into_iter().collect()
    }

    /// Решает ли что-нибудь поколение после удачной загрузки набора: его ответ нужен записи
    /// поколения, если у набора есть журнал. Иначе второй запрос не уходит (#637). Файла версий
    /// загрузка не касается (#646), и ради него поколение не спрашивается.
    pub(crate) fn generation_after_load_decides(&self, set: &SourceSetContext) -> bool {
        GenerationLedger::of(set).is_some()
    }
}

/// Отказ `apply` набора, чья запись помечена как сделанная перед неудачной загрузкой, — при
/// любом поколении базы: разошедшемся с записью, равном ей (Конфигуратор читает поколение
/// применённого расширения, и загрузка его не сдвигает) или без ответа (`base: None`).
/// Применение перестроило бы базу данных по наполовину загруженной основной конфигурации.
/// Первый выход — повторить загрузку перезаписью
/// (`INV.USE-CASES.AN-APPLY-AFTER-A-FAILED-LOAD-IS-REFUSED`).
pub(crate) fn apply_after_failed_load(
    context: &ExecutionContext,
    config: &AppConfig,
    set: &str,
    base: Option<&str>,
    record: &GenerationRecord,
) -> AppError {
    let target = config.v8_connection().describe_target();
    let push_force = context.advised_command(&format!("push {} --force", shell_word(set)));
    let pull = context.advised_command(&format!("pull {}", shell_word(set)));
    let (token, recorded_at) = (&record.token, &record.recorded_at);
    let generation = match base {
        Some(base) if base == token => format!(
            "the configuration generation of {target} matches the record {token}, but the record was made before the last push of this working copy failed ({recorded_at}), and an equal generation does not prove that the failed load left the infobase untouched"
        ),
        Some(base) => format!(
            "the configuration generation of {target} is {base}, not {token} that was recorded before the last push of this working copy failed ({recorded_at})"
        ),
        None => format!(
            "{} gives no configuration generation of {target} to compare with {token} that was recorded before the last push of this working copy failed ({recorded_at})",
            record.tool
        ),
    };
    let message = format!(
        "cannot apply source-set '{set}': {generation}; the main configuration may hold a half-finished load, and applying it would rebuild the database configuration from it. Load the directory again with {push_force}; if someone else changed the infobase, take their changes first with {pull}.{}",
        Standing::of(config).caveats()
    );
    let refusal = UseCaseError::new(UseCaseErrorKind::NonFastForward, message)
        .with_next(WayOut::PushForce.step(set, Some(set)));
    AppError::Refused(Box::new(match base {
        Some(base) => refusal.with_generations(Generations {
            base: base.to_owned(),
            local: record.token.clone(),
        }),
        None => refusal,
    }))
}

/// Пропуск выгрузки по изменившемуся: поколение до неё совпало с записанным сравнимым
/// инструментом ([`token_scope`]) — в базе нечего брать с прошлого обмена. Строка — ответ
/// «всё актуально»; `None` — выгружать (`INV.USE-CASES.AN-UNCHANGED-GENERATION-IS-NOT-DUMPED`).
pub(crate) fn unchanged_since_the_record(
    config: &AppConfig,
    set: &SourceSetContext,
    tool: Provider,
    token: &str,
) -> Option<String> {
    let Recorded::Ours(record) = GenerationLedger::of(set)?.read() else {
        return None;
    };
    (!record.merge_pending()
        && record.compare(tool, token, token_scope(config, set)) == GenerationComparison::Unchanged
        && !crate::use_cases::version_file::RunnerVersionFile::of(set)
            .is_some_and(|copy| copy.removals_unknown()))
    .then(|| {
        format!(
            "configuration generation {token} is unchanged since the last {} ({}); nothing to dump",
            record.after, record.recorded_at
        )
    })
}

/// Решает ли что-нибудь поколение после выгрузки набора `set`: его ответ нужен только записи
/// поколения ([`record_after_dump`]) и хеш-памяти записанного (`watched` — выгрузку
/// стерегут). У набора без журнала поколений и без сторожа второй запрос не уходит (#637).
pub(crate) fn generation_after_dump_decides(set: &SourceSetContext, watched: bool) -> bool {
    watched || GenerationLedger::of(set).is_some()
}

/// Поколение у выгрузки: до и после. Совпало — запись после выгрузки. Изменилось — базу
/// правили во время выгрузки: ответ это называет, а записывается поколение, которое было
/// до выгрузки, — и следующая отправка, увидев другое, откажет `non_fast_forward`, даже
/// если памяти о базе до этой выгрузки не было. Без ответа до или после запись не меняется.
/// Выгрузка уже прошла, поэтому сбой записи — строка для ответа, а не отказ.
pub(crate) fn record_after_dump(
    config: &AppConfig,
    set: &SourceSetContext,
    tool: Provider,
    before: Option<&str>,
    after: Option<&str>,
) -> Option<String> {
    let (Some(before), Some(after)) = (before, after) else {
        return None;
    };
    let ledger = GenerationLedger::of(set)?;
    // Выгрузка берёт основную конфигурацию и непринятого не снимает: запись сравнимого
    // инструмента ([`token_scope`]) и того же поколения, загруженная без применения, остаётся
    // непринятой — и тогда, когда выгружает другой инструмент, чем загружал.
    let mark = dump_apply_mark(config, set, &ledger, tool, before);
    if let Err(error) = ledger.record_as(tool, before, GenerationAfter::Dump, mark) {
        return Some(format!(
            "the configuration generation of source-set '{}' was not recorded: {error}",
            set.name()
        ));
    }
    if before == after {
        return None;
    }
    Some(format!(
        "the infobase was changed while source-set '{}' was being dumped: its configuration generation was {before} before the dump and {after} after it; the generation from before the dump is remembered, so the next push is refused as non-fast-forward — pull again",
        set.name()
    ))
}

pub(super) fn dump_apply_mark(
    config: &AppConfig,
    set: &SourceSetContext,
    ledger: &GenerationLedger,
    tool: Provider,
    before: &str,
) -> ApplyMark {
    match ledger.read() {
        Recorded::Ours(record)
            if record.compare(tool, before, token_scope(config, set))
                == GenerationComparison::Unchanged =>
        {
            record.mark()
        }
        Recorded::Ours(_) | Recorded::Nothing | Recorded::Foreign { .. } => ApplyMark::Applied,
    }
}

/// Память о наборе, из которого раннер собирает созданную базу: дерево набора в формате
/// Конфигуратора, а у формата EDT ещё и дерево его исходников EDT. Дерево исходников
/// снимается до сборки: правка, сделанная во время неё, остаётся изменением для первой
/// отправки.
pub(crate) struct AssembledMemory {
    source_set: String,
    designer: analyzer::FullSnapshot,
    edt: Option<analyzer::FullSnapshot>,
}

/// Дерево исходников EDT набора, снятое до их перевода в XML.
pub(crate) struct EdtSourceMemory(analyzer::FullSnapshot);

impl EdtSourceMemory {
    /// Снимает дерево исходников EDT набора `source_set` по его контексту памяти.
    pub(crate) fn prepare(
        config: &AppConfig,
        source_set: &crate::config::model::SourceSetConfig,
    ) -> Result<Self, AppError> {
        let contexts = SourceSetsService::new(config).edt_contexts();
        snapshot_of(&contexts, &source_set.name, &config.work_path).map(Self)
    }
}

impl AssembledMemory {
    /// Снимает дерево набора `source_set` в формате Конфигуратора по его контексту памяти: у
    /// формата Конфигуратора — сами исходники, у формата EDT — их перевод в XML.
    pub(crate) fn prepare(
        config: &AppConfig,
        source_set: &crate::config::model::SourceSetConfig,
    ) -> Result<Self, AppError> {
        let contexts = SourceSetsService::new(config).designer_contexts();
        Ok(Self {
            source_set: source_set.name.clone(),
            designer: snapshot_of(&contexts, &source_set.name, &config.work_path)?,
            edt: None,
        })
    }

    /// Дерево исходников EDT, из которых переведён набор.
    pub(crate) fn with_edt_source(mut self, edt: EdtSourceMemory) -> Self {
        self.edt = Some(edt.0);
        self
    }
}

fn snapshot_of(
    contexts: &[SourceSetContext],
    source_set: &str,
    work_path: &Path,
) -> Result<analyzer::FullSnapshot, AppError> {
    let context = contexts
        .iter()
        .find(|context| context.name() == source_set)
        .ok_or_else(|| {
            AppError::Runtime(format!(
                "missing change-detection context for source-set '{source_set}'"
            ))
        })?;
    crate::change_detection::analyzer::prepare_source_snapshot(context, work_path)
        .map_err(|error| AppError::Runtime(error.to_string()))
}

/// Память о базе, которую раннер только что создал: у набора, из которого база собрана
/// (`assembled`), — его дерево, снятое до сборки, у каждого другого набора, который в неё
/// пойдёт, — пустая хеш-память этой пары, и первая отправка грузит его целиком без отказа
/// первого знакомства. Признак нового владельца снимается: база своя с рождения. Сбой —
/// строка для ответа: база создана, а первая отправка без памяти откажет и назовёт выходы.
pub(crate) fn remember_created_base(
    config: &AppConfig,
    assembled: Option<&AssembledMemory>,
) -> Option<String> {
    let failures: Vec<String> = SourceSetsService::new(config)
        .designer_contexts()
        .iter()
        .filter(|set| set.storage_identity().is_some())
        .filter_map(|set| {
            let committed = match assembled {
                Some(memory) if memory.source_set == set.name() => {
                    analyzer::commit_full_snapshot(set, &config.work_path, &memory.designer)
                }
                _ => analyzer::commit_empty_snapshot(set, &config.work_path),
            };
            committed
                .err()
                .map(|error| format!("source-set '{}': {error}", set.name()))
        })
        .chain(assembled.and_then(|memory| remember_edt_source(config, memory)))
        .chain(forget_new_owner(config))
        .chain(forget_copied_base(config))
        .collect();
    (!failures.is_empty()).then(|| {
        format!(
            "the memory of the created infobase was not written ({}); the first push names the ways out",
            failures.join("; ")
        )
    })
}

/// Хеш-память набора перед откатом непринятого (`reset`): своя непустая хеш-память этой
/// пары заменяется пустой, и следующая отправка грузит отброшенное заново. Хеш-памяти нет,
/// она пуста, чужая или нечитаемая — ничего не пишется: откат памяти о базе не создаёт и
/// чужую пару не трогает (`INV.CLI.RESET-DISCARDS-THE-UNAPPLIED`,
/// `INV.USE-CASES.WHAT-COUNTS-AS-MEMORY-OF-THE-BASE`). Память набора о базе — его контекст
/// Конфигуратора; у формата EDT это копия под памятью базы, а контекст `edt-` помнит перевод
/// исходников в эту копию, а не базу, и остаётся.
pub(crate) fn empty_hash_memory_before_reset(
    set: &SourceSetContext,
    work_path: &Path,
) -> Result<HashMemoryFate, AppError> {
    match analyzer::snapshot_memory(set, work_path) {
        SnapshotMemory::Own => analyzer::commit_empty_snapshot(set, work_path)
            .map(|()| HashMemoryFate::Replaced)
            .map_err(|error| {
                AppError::Runtime(format!(
                    "the hash memory of source-set '{}' was not replaced with an empty one before the reset: {error}",
                    set.name()
                ))
            }),
        SnapshotMemory::Nothing | SnapshotMemory::Foreign | SnapshotMemory::Unreadable => {
            Ok(HashMemoryFate::Absent)
        }
    }
}

/// Память об исходниках EDT собранного набора: первая отправка не переводит его заново.
fn remember_edt_source(config: &AppConfig, memory: &AssembledMemory) -> Option<String> {
    let edt = memory.edt.as_ref()?;
    let contexts = SourceSetsService::new(config).edt_contexts();
    let context = contexts
        .iter()
        .find(|context| context.name() == memory.source_set)?;
    analyzer::commit_full_snapshot(context, &config.work_path, edt)
        .err()
        .map(|error| format!("EDT sources of source-set '{}': {error}", memory.source_set))
}

/// Для тестов сценариев: память о базе у каждого набора, о котором её ещё нет, — запись
/// журнала поколений, которую поддельный исполнитель не подтвердит и не опровергнет. Хеш-память
/// теста она не трогает. Запись делает `ibcmd-rs`: поколения он не отдаёт, и с ним не сравнивает
/// ни один исполнитель — иначе расширение спросило бы инструмент записи, которого у теста нет.
#[cfg(test)]
pub(crate) fn remember_unknown_sets(config: &AppConfig) {
    for set in SourceSetsService::new(config).designer_contexts() {
        if let Some(ledger) = GenerationLedger::of(&set) {
            if !remembers(&set, &config.work_path) {
                ledger
                    .record(Provider::IbcmdRs, &"0".repeat(40), GenerationAfter::Build)
                    .expect("generation record");
            }
        }
    }
}

/// Каталог памяти о базах `localPath/infobases`, в котором нет ничего, кроме признаков нового
/// владельца и файлов замка памяти. Так его оставляет граница `clone` до записи проекта:
/// проверка пустоты каталога клона его не считает.
pub(crate) fn holds_only_new_owner_marks(infobases: &Path) -> bool {
    let Ok(bases) = std::fs::read_dir(infobases) else {
        return false;
    };
    bases.flatten().all(|base| {
        std::fs::read_dir(base.path()).is_ok_and(|entries| {
            entries.flatten().all(|entry| {
                let name = entry.file_name();
                name == NEW_OWNER_FILE_NAME
                    || (name != crate::support::local_dir::LOCAL_DIR_GITIGNORE
                        && crate::support::local_dir::is_own_file(&name))
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::model::{
        InfobaseConfig, SourceFormat, SourceSetConfig, SourceSetPurpose, TestsConfig, ToolsConfig,
    };
    use crate::use_cases::context::CommandName;

    fn project(root: &Path) -> AppConfig {
        std::fs::create_dir_all(root.join("main")).expect("sources");
        AppConfig {
            local_path: root.join(".local"),
            base_path: root.to_path_buf(),
            work_path: root.join("work"),
            format: SourceFormat::Designer,
            providers: Default::default(),
            provider_origins: Default::default(),
            infobase: InfobaseConfig::file(format!("File={}", root.join("ib").display())),
            infobases: Default::default(),
            infobase_name: Some("origin".to_owned()),
            working_copy: None,
            project_file: crate::config::model::default_project_file(),
            source_sets: vec![SourceSetConfig {
                depends_on: Vec::new(),
                name: "main".to_owned(),
                purpose: SourceSetPurpose::Configuration,
                path: PathBuf::from("main"),
            }],
            tools: ToolsConfig::default(),
            mcp: Default::default(),
            tests: TestsConfig::default(),
        }
    }

    fn require(config: &AppConfig) -> Result<(), UseCaseError> {
        require_memory(
            &ExecutionContext::cli(CommandName::Build),
            config,
            &SourceSetsService::new(config).designer_contexts(),
            None,
        )
    }

    #[test]
    fn an_unchanged_generation_cannot_hide_unresolved_removals() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let main = &SourceSetsService::new(&config).designer_contexts()[0];
        let ledger = GenerationLedger::of(main).expect("ledger");
        let version = crate::use_cases::version_file::RunnerVersionFile::of(main).expect("copy");
        let token = "1".repeat(40);
        for tool in [Provider::Designer, Provider::Ibcmd, Provider::Agent] {
            ledger
                .record(tool, &token, GenerationAfter::Dump)
                .expect("generation");
            let skip = || unchanged_since_the_record(&config, main, tool, &token).is_some();
            assert!(skip());
            assert_eq!(version.mark_removals_unknown(), None);
            assert!(!skip(), "retry with the previous description for {tool:?}");
            let staged = root.path().join("ConfigDumpInfo.xml");
            std::fs::write(&staged, "<ConfigDumpInfo/>").expect("new description");
            assert_eq!(version.record_from(&staged), None);
            assert!(skip(), "a successful retry cleared the marker");
        }
    }

    /// Второй запрос поколения после выгрузки уходит, только когда ответ что-то решает
    /// (#637): у набора с журналом поколений — всегда
    /// (`INV.USE-CASES.A-BASE-CHANGED-DURING-A-DUMP-IS-NAMED-AND-NOT-REMEMBERED`); у набора без
    /// журнала — только ради хеш-памяти стерегомой выгрузки.
    #[test]
    fn the_generation_after_a_dump_is_asked_only_when_it_decides_something() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let remembered = &SourceSetsService::new(&config).designer_contexts()[0];
        let unremembered = remembered.clone().without_memory();
        assert!(GenerationLedger::of(&unremembered).is_none());

        assert!(generation_after_dump_decides(remembered, false));
        assert!(generation_after_dump_decides(remembered, true));
        assert!(generation_after_dump_decides(&unremembered, true));
        assert!(!generation_after_dump_decides(&unremembered, false));
    }

    /// Второй запрос поколения после загрузки уходит, только когда ответ что-то решает (#637):
    /// у набора с журналом — всегда, его ответ записывается
    /// (`INV.USE-CASES.A-LOAD-RECORDS-ITS-GENERATION-OR-ERASES-THE-RECORD`); у набора без журнала
    /// — никогда: файла версий загрузка не касается (#646).
    #[test]
    fn the_generation_after_a_load_is_asked_only_when_it_decides_something() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let context = ExecutionContext::cli(CommandName::Build);
        let gate = GenerationGate::new(&context, &config, PushMode::Changes);
        let remembered = &SourceSetsService::new(&config).designer_contexts()[0];
        let unremembered = remembered.clone().without_memory();

        assert!(gate.generation_after_load_decides(remembered));
        assert!(!gate.generation_after_load_decides(&unremembered));
    }

    #[test]
    fn test_preparation_requires_a_confirmed_generation_even_for_one_load() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let contexts = SourceSetsService::new(&config).designer_contexts();
        let main = &contexts[0];
        let ledger = GenerationLedger::of(main).expect("ledger");
        let token = "1".repeat(40);
        ledger
            .record(Provider::Ibcmd, &token, GenerationAfter::Dump)
            .expect("record generation baseline");
        let context = ExecutionContext::cli(CommandName::Build);
        let ordinary = GenerationGate::new(&context, &config, PushMode::Changes);
        let strict =
            GenerationGate::new(&context, &config, PushMode::Changes).require_confirmed_match();

        assert_eq!(
            ordinary
                .before_load(main, Provider::Ibcmd, || Ok(None))
                .expect("legacy push tolerates no answer on main"),
            BeforeLoad::Unchecked
        );
        let (name, refusal) = strict
            .check_early(&[main], Provider::Ibcmd, |_| Ok(None))
            .expect_err("test preparation must preflight even one write");
        assert_eq!(name, "main");
        assert_eq!(
            UseCaseError::from(refusal).kind(),
            UseCaseErrorKind::NonFastForward
        );
        strict
            .check_early(&[main], Provider::Ibcmd, |_| Ok(Some(token.clone())))
            .expect("live generation matches");
        assert_eq!(
            strict
                .before_load(main, Provider::Ibcmd, || panic!(
                    "generation already checked"
                ))
                .expect("cached confirmation"),
            BeforeLoad::Matched
        );
    }

    /// Поколение расширения, записанное `ibcmd`, у отправки агентом спрашивает `ibcmd` своим
    /// процессом, и об этом известно до разбора: по этому ответу `push` не подключает к базе
    /// агента, поднятого заранее, пока сверка не прошла (#653). Запись самого агента, запись
    /// основной конфигурации файловой базы (токены сравнимы) и `push --force` сверки не дают.
    #[test]
    fn a_push_knows_before_the_analysis_that_the_record_tool_will_be_asked() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut config = project(root.path());
        std::fs::create_dir_all(root.path().join("ext")).expect("extension sources");
        config.source_sets.push(SourceSetConfig {
            depends_on: Vec::new(),
            name: "ext".to_owned(),
            purpose: SourceSetPurpose::Extension,
            path: PathBuf::from("ext"),
        });
        let contexts = SourceSetsService::new(&config).designer_contexts();
        let (main, ext) = (&contexts[0], &contexts[1]);
        let context = ExecutionContext::cli(CommandName::Build);
        let gate = GenerationGate::new(&context, &config, PushMode::Changes);
        let token = "1".repeat(40);
        let record = |set: &SourceSetContext, tool: Provider| {
            GenerationLedger::of(set)
                .expect("ledger")
                .record(tool, &token, GenerationAfter::Build)
                .expect("generation record");
        };

        assert!(
            !gate.asks_the_record_tool(&[main, ext], Provider::Agent),
            "nothing recorded"
        );

        record(main, Provider::Ibcmd);
        assert!(
            !gate.asks_the_record_tool(&[main, ext], Provider::Agent),
            "the main configuration of a file base compares tokens of any tool"
        );

        record(ext, Provider::Agent);
        assert!(!gate.asks_the_record_tool(&[main, ext], Provider::Agent));

        record(ext, Provider::Ibcmd);
        assert!(gate.asks_the_record_tool(&[main, ext], Provider::Agent));
        assert!(gate.asks_the_record_tool(&[ext], Provider::Agent));
        assert!(!gate.asks_the_record_tool(&[main], Provider::Agent));
        assert!(
            !gate.asks_the_record_tool(&[ext], Provider::Ibcmd),
            "the record tool loads the set itself"
        );
        assert!(
            !GenerationGate::new(&context, &config, PushMode::Force)
                .asks_the_record_tool(&[ext], Provider::Agent),
            "push --force checks no generation"
        );
    }

    #[test]
    fn a_load_refused_before_dispatch_keeps_the_previous_unapplied_generation() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let contexts = SourceSetsService::new(&config).designer_contexts();
        let main = &contexts[0];
        let ledger = GenerationLedger::of(main).expect("ledger");
        let token = "1".repeat(40);
        let context = ExecutionContext::cli(CommandName::Build);
        let gate = GenerationGate::new(&context, &config, PushMode::Changes);
        let errors = [
            (
                Provider::Ibcmd,
                AppError::from(
                    crate::platform::ibcmd::IbcmdError::PartialImportCommandLineTooLong {
                        file_count: 1000,
                    },
                ),
            ),
            (
                Provider::Agent,
                AppError::SourceLoadNotStarted("missing staged dependency".to_owned()),
            ),
            (
                Provider::Ibcmd,
                AppError::from(crate::platform::ibcmd::IbcmdError::FileServerUnverified {
                    path: root.path().join("base"),
                    reason: "process inventory unavailable".to_owned(),
                })
                .with_context("configuration load"),
            ),
        ];

        for (tool, error) in errors {
            ledger
                .record_as(tool, &token, GenerationAfter::Build, ApplyMark::Unapplied)
                .expect("record prior successful load");

            gate.after_failed_load(main, &error);

            let Recorded::Ours(record) = ledger.read() else {
                panic!("the previous load must stay recorded");
            };
            assert_eq!(record.after, GenerationAfter::Build);
            assert_eq!(record.token, token);
            assert_eq!(record.mark(), ApplyMark::Unapplied);
            assert!(gate.failed_load_note().is_empty());
        }
    }

    /// Базу, созданную раннером, он помнит: первая отправка в неё без отказа первого
    /// знакомства, а признак нового владельца снят.
    #[test]
    fn a_base_created_by_the_runner_is_remembered() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        remember_new_owner(&config).expect("new owner mark");
        assert_eq!(
            require(&config).expect_err("no memory yet").kind(),
            UseCaseErrorKind::UntrackedBase
        );

        assert_eq!(remember_created_base(&config, None), None);

        require(&config).expect("the created base is remembered");
        assert_eq!(new_owner_since(&config), None);
    }

    /// Набор, из которого раннер собрал созданную базу, память помнит его деревом, снятым
    /// до сборки: неизменный набор первая отправка не грузит, а правка, сделанная после
    /// снятия, остаётся изменением.
    #[test]
    fn a_created_base_remembers_the_set_it_was_assembled_from() {
        use crate::change_detection::analyzer::{analyze_context, AnalysisOutcome};
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let main = config.source_sets[0].clone();
        std::fs::write(
            main.root_in(&config.base_path).join("Configuration.xml"),
            "<Configuration/>",
        )
        .expect("source");
        let memory = AssembledMemory::prepare(&config, &main).expect("assembled memory");

        assert_eq!(remember_created_base(&config, Some(&memory)), None);

        let contexts = SourceSetsService::new(&config).designer_contexts();
        let analysis = analyze_context(&contexts[0], &config.work_path, &mut || false);
        assert!(
            matches!(analysis.outcome, Ok(AnalysisOutcome::NoChanges)),
            "{:?}",
            analysis.outcome
        );
        std::fs::write(
            main.root_in(&config.base_path).join("Module.bsl"),
            "changed",
        )
        .expect("edit");
        let analysis = analyze_context(&contexts[0], &config.work_path, &mut || false);
        assert!(
            matches!(analysis.outcome, Ok(AnalysisOutcome::Changes { .. })),
            "{:?}",
            analysis.outcome
        );
    }

    /// `workPath` внутри набора не попадает в память созданной базы: первая отправка не видит
    /// служебных файлов правкой.
    #[test]
    fn a_created_base_does_not_remember_a_work_path_inside_its_set() {
        use crate::change_detection::analyzer::{analyze_context, AnalysisOutcome};
        let root = tempfile::tempdir().expect("tempdir");
        let mut config = project(root.path());
        let main = config.source_sets[0].clone();
        let set_root = main.root_in(&config.base_path);
        std::fs::write(set_root.join("Configuration.xml"), "<Configuration/>").expect("source");
        config.work_path = set_root.join("service-area");
        std::fs::create_dir_all(&config.work_path).expect("work");
        std::fs::write(config.work_path.join("state.txt"), "before").expect("state");
        let memory = AssembledMemory::prepare(&config, &main).expect("assembled memory");
        assert_eq!(remember_created_base(&config, Some(&memory)), None);

        std::fs::write(config.work_path.join("state.txt"), "after").expect("state");

        let contexts = SourceSetsService::new(&config).designer_contexts();
        let analysis = analyze_context(&contexts[0], &config.work_path, &mut || false);
        assert!(
            matches!(analysis.outcome, Ok(AnalysisOutcome::NoChanges)),
            "{:?}",
            analysis.outcome
        );
    }

    /// Признак нового владельца, который не прочесть, стоит: выгрузку отказ не предлагает.
    #[test]
    fn an_unreadable_new_owner_mark_stands() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let file = new_owner_file(&config).expect("remembered base");
        // Каталог на месте файла: прочесть его как файл нельзя и под root.
        std::fs::create_dir_all(&file).expect("unreadable mark");

        assert!(new_owner_since(&config).is_some());
        assert!(!Standing::of(&config).offers_pull());
        let refused = require(&config).expect_err("no memory");
        assert_eq!(
            refused.next().map(|next| next.command.as_str()),
            Some("push")
        );
    }

    /// Признак копии — память каждого набора: отказа первого знакомства нет. Признак, который
    /// не прочесть, стоит так же, и выгрузку не предлагают; созданная из исходников база его
    /// снимает.
    #[test]
    fn a_copy_mark_is_memory_and_offers_no_pull() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        let file = copied_from_file(&config).expect("remembered base");
        assert_eq!(require(&config).map_err(|_| ()), Err(()));
        let copied = CopiedFrom {
            source: "upstream".to_owned(),
            snapshot: root.path().join("work/copies/upstream.dt"),
            since: chrono::Utc::now(),
        };

        assert_eq!(remember_copied_base(&config, &copied), None);
        require(&config).expect("the copy mark is memory");
        assert!(!Standing::of(&config).offers_pull());
        assert!(Standing::of(&config).caveats().contains("'upstream'"));

        std::fs::remove_file(&file).expect("mark");
        std::fs::create_dir_all(&file).expect("unreadable mark");
        require(&config).expect("an unreadable mark stands");
        assert!(!Standing::of(&config).offers_pull());

        std::fs::remove_dir(&file).expect("mark");
        assert_eq!(remember_copied_base(&config, &copied), None);
        assert_eq!(remember_created_base(&config, None), None);
        assert!(!file.exists(), "a base assembled anew is no copy");
    }

    /// Признак нового владельца не считается содержимым каталога клона.
    #[test]
    fn a_new_owner_mark_alone_leaves_the_memory_empty_for_a_clone() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = project(root.path());
        remember_new_owner(&config).expect("new owner mark");

        assert!(holds_only_new_owner_marks(
            &root.path().join(".local/infobases")
        ));
        remember_created_base(&config, None);
        assert!(!holds_only_new_owner_marks(
            &root.path().join(".local/infobases")
        ));
    }
}
