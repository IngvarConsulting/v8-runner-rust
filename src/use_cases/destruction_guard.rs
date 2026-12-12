//! Сторож: не дать замене или перезаписи каталога уничтожить работу, которую не вернуть.
//!
//! Платформа не знает о том, что человек держит в каталоге исходников: замена каталога
//! стирает оттуда всё лишнее, а выгрузка поверх него переписывает файлы на месте.
//!
//! Спрашивают об этом систему контроля версий, и ответов у неё три: терять нечего, есть
//! безвозвратное, ответа нет. Третий ответ — гита нет, каталог вне рабочей копии, вызов не
//! удался — приравнен ко второму: потерять можно всё, что в каталоге лежит, и отказ идёт
//! на тех же правах: потеря — каждый файл, отказ называет их счёт и первые имена. Пустой
//! каталог терять нечего ни в каком случае.
//!
//! Согласие (`--force`) пропускает работу и называет уничтоженное: то, что нашла система
//! контроля версий, или весь каталог, когда ответа нет.

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::domain::dump::{DumpLosses, NAMED_LOSS_LIMIT};
use crate::platform::git::{
    uncommitted_work_in, uncommitted_work_until, NoAnswer, UncommittedWork,
};
use crate::support::error::AppError;
use crate::use_cases::context::{ExecutionContext, ExecutionTransport};

/// Чьё содержимое лежит в каталоге и разрешено ли его уничтожить.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DestructionConsent {
    /// Каталог раннер завёл для себя: кеш инструментов и тому подобное. Спрашивать
    /// систему контроля версий не о чем.
    RunnerOwned,
    /// Каталог назвал человек. Безвозвратное останавливает работу, и отказ называет
    /// выходы, которые у вызывающего есть.
    AskFirst(WaysOut),
    /// Человек попросил уничтожить явно.
    Granted,
}

/// Выходы из отказа, кроме общего для всех «сохранить работу и повторить». Их называет
/// вызывающий: только он знает, есть ли у его цели замена в командной строке и какая.
///
/// Это не повтор [`ForceWayOut`](crate::use_cases::request::ForceWayOut). Тот — поле
/// запроса `pull`, которое транспорт заполняет, не зная, какой набор разрешится: он
/// говорит только, можно ли слать вызывающего к замене. Здесь выход уже собран сценарием
/// для своей цели: с разрешённым набором для `pull` и с вариантом `convert`, у которого
/// запроса `pull` нет вовсе.
///
/// Совет, выполненный буквально, обязан бить в ту же цель и не упираться во второй отказ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WaysOut {
    /// Только сохранить работу: заменить каталог вызывающему нечем (`clone`).
    SaveWork,
    /// Ещё повторить тот же вызов с добавленным `--force`. Годится, где `--force` ни с чем
    /// в вызове не спорит (`convert`).
    SameCallWithForce,
    /// Ещё полностью заменить каталог набора точной командой `pull <SET> --force` с
    /// глобальными ключами запуска. Не «тот же вызов с `--force`»: рядом с `--object` и
    /// прежним `--mode` ключ отказывает, и буквальный повтор упёрся бы во второй отказ.
    PullForce {
        /// Набор так, как его принимает позиционный аргумент командной строки.
        source_set: String,
    },
    /// Набор объявляет `pull --all`, и в проектном файле его ещё нет: `pull <SET> --force` в
    /// него не попадёт. Выходы — унести каталог, объявить набор руками или
    /// `pull --all --force`, который заменяет и каталоги всех прочих наборов.
    Undeclared {
        /// Имя набора, который команда объявила бы.
        source_set: String,
        /// Путь набора так, как он лёг бы в `source-set:`.
        path: String,
    },
}

/// Что работа делает с каталогом — так её и называет отказ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Destruction {
    /// Каталог заменяется целиком.
    Replace,
    /// Выгрузка ложится поверх каталога и переписывает файлы в нём.
    Overwrite,
}

impl Destruction {
    fn verb(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Overwrite => "overwrite",
        }
    }
}

/// Что в каталоге пропадёт безвозвратно.
///
/// Пути — такими, какими их называет ответ: от корня рабочей копии, когда гит ответил
/// (так их не спутать между наборами), и полными, когда ответа нет и корня тоже.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Losses {
    paths: Vec<PathBuf>,
    /// Без ответа Git сохраняем только первые имена, остальные учитываем в счёте.
    unnamed: usize,
    /// Почему система контроля версий не ответила. Тогда потеря — каждый файл каталога.
    unanswered: Option<NoAnswer>,
}

impl Losses {
    fn count(&self) -> usize {
        self.paths.len() + self.unnamed
    }

    pub(super) fn is_empty(&self) -> bool {
        self.count() == 0
    }

    #[cfg(test)]
    pub(super) fn into_paths(self) -> Vec<PathBuf> {
        self.paths
    }

    /// Поле ответа: счёт и первые имена; `None`, если терять нечего.
    pub(super) fn report(&self) -> Option<DumpLosses> {
        (!self.is_empty()).then(|| DumpLosses {
            count: self.count(),
            named: self.paths.iter().take(NAMED_LOSS_LIMIT).cloned().collect(),
        })
    }

    /// Перечень для текста: первые имена и счёт остальных.
    fn named(&self) -> String {
        let named: Vec<String> = self
            .paths
            .iter()
            .take(NAMED_LOSS_LIMIT)
            .map(|path| path.display().to_string())
            .collect();
        let rest = self.count() - named.len();
        let tail = if rest > 0 {
            format!(", and {rest} more")
        } else {
            String::new()
        };
        format!("{}{tail}", named.join(", "))
    }

    /// Что потеряется в каталоге, названном рядом, — одной фразой.
    fn describe(&self, tense: Tense) -> String {
        let count = self.count();
        let (exist, gives) = match tense {
            Tense::Present => ("exist", "gives"),
            Tense::Past => ("existed", "gave"),
        };
        match &self.unanswered {
            None => format!(
                "{count} file(s) there {exist} nowhere else ({})",
                self.named()
            ),
            Some(no_answer) => {
                // Один файл — без множественного числа: «all 1 file(s)» читается сбоем.
                let every_file = match (count, tense) {
                    (1, Tense::Present) => "the only file in it exists".to_owned(),
                    (1, Tense::Past) => "the only file in it existed".to_owned(),
                    (_, _) => format!("all {count} files in it {exist}"),
                };
                format!(
                    "version control {gives} no answer there ({}), so {every_file} nowhere else ({})",
                    no_answer.reason(),
                    self.named()
                )
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Tense {
    Present,
    Past,
}

/// Спрашивает, что в `target` не восстановить. Ничего не пишет и согласия не учитывает.
///
/// `regenerated` — имена файлов в корне `target`, которые работа пишет заново; их
/// называет вызывающий, потому что только он знает, что пишет. Выгрузка в формате
/// Конфигуратора передаёт опись версий: платформа пишет её в каждую выгрузку, а штатно
/// опись лежит в игноре, и без исключения отказ стоял бы на каждой выгрузке.
/// Преобразование и замена проекта EDT описи не пишут — у них исключений нет.
pub(super) fn losses_in(target: &Path, regenerated: &[&str]) -> Losses {
    checked_losses(target, regenerated, None)
        .expect("an unbounded loss check cannot be interrupted")
}

/// Превью и перенос проверяют отмену и в Git, и при обходе без него.
/// Сохраняем саму причину остановки, не выдавая частичный счёт.
pub(super) fn pull_losses(
    context: &ExecutionContext,
    target: &Path,
    regenerated: &[&str],
) -> Result<Losses, AppError> {
    let mut cancelled = None;
    let losses = checked_losses(
        target,
        regenerated,
        Some(&mut || {
            cancelled = crate::use_cases::interruption::pending_interruption_error(
                context,
                "while checking pull destinations",
            );
            cancelled.is_some()
        }),
    );
    losses.ok_or_else(|| {
        cancelled.unwrap_or_else(|| AppError::Runtime("pull loss check stopped".into()))
    })
}

/// Статус нужен и при совпадении хешей: например, незавершённое слияние
/// и намерение добавить файл нельзя считать сохранённой работой.
pub(super) fn guard_overlay(
    context: &ExecutionContext,
    target: &Path,
    consent: &DestructionConsent,
    affected: impl Fn(&Path) -> bool,
) -> Result<(), AppError> {
    let DestructionConsent::AskFirst(ways) = consent else {
        return Ok(());
    };
    let mut losses = pull_losses(
        context,
        target,
        &[crate::use_cases::version_file::VERSION_FILE_NAME],
    )?;
    if losses.unanswered.is_none() {
        losses.paths.retain(|path| affected(path));
    }
    if !losses.is_empty() {
        return Err(AppError::Validation(refusal(
            target,
            &losses,
            ways,
            context,
            Destruction::Overwrite,
        )));
    }
    Ok(())
}

fn checked_losses(
    target: &Path,
    regenerated: &[&str],
    mut interrupted: Option<&mut dyn FnMut() -> bool>,
) -> Option<Losses> {
    let work = match interrupted.as_mut() {
        Some(check) => uncommitted_work_until(target, regenerated, Some(check))?,
        None => uncommitted_work_in(target, regenerated),
    };
    let mut stopped = || interrupted.as_mut().is_some_and(|check| check());
    let losses = match work {
        // Терять нечего: прежнее содержимое система контроля версий вернёт сама.
        UncommittedWork::Nothing => Losses::default(),
        UncommittedWork::AtRisk(paths) => Losses {
            paths,
            ..Losses::default()
        },
        // Ответа нет — потерять можно всё, что лежит в каталоге.
        UncommittedWork::Unknown(no_answer) => {
            let mut losses = every_file_in(target, regenerated, &mut stopped)?;
            losses.unanswered = (!losses.is_empty()).then_some(no_answer);
            losses
        }
    };
    (!stopped()).then_some(losses)
}

/// Каждый файл под `target`, кроме названных в `regenerated` в его корне. Каталоги сами по
/// себе потерей не считаются; по ссылкам обход не идёт. То, что прочесть не удалось,
/// называется своим путём: о его содержимом ответа нет, а терять его так же можно.
fn every_file_in(
    target: &Path,
    regenerated: &[&str],
    interrupted: &mut dyn FnMut() -> bool,
) -> Option<Losses> {
    let mut losses = Losses::default();
    for entry in WalkDir::new(target)
        .min_depth(1)
        .follow_links(false)
        .sort_by_file_name()
    {
        if interrupted() {
            return None;
        }
        match entry {
            Ok(entry) if entry.file_type().is_dir() => continue,
            Ok(entry)
                if entry.depth() == 1
                    && regenerated
                        .iter()
                        .any(|name| entry.file_name() == std::ffi::OsStr::new(name)) =>
            {
                continue;
            }
            _ if losses.paths.len() == NAMED_LOSS_LIMIT => losses.unnamed += 1,
            Ok(entry) => losses.paths.push(entry.into_path()),
            Err(error) => {
                let path = error.path().unwrap_or(target);
                losses.paths.push(path.to_path_buf());
            }
        }
    }
    Some(losses)
}

/// Отказывает до того, как что-либо стёрто, либо пропускает работу дальше и отдаёт, что
/// она уничтожит по согласию; без согласия отдаёт пустое.
///
/// `context` называет транспорт и глобальные ключи запуска: повторить вызов человек
/// командной строки и клиент MCP могут по-разному, а команда в совете должна попасть в ту
/// же цель.
pub(super) fn guard_replacement(
    context: &ExecutionContext,
    target: &Path,
    consent: &DestructionConsent,
    regenerated: &[&str],
    how: Destruction,
) -> Result<Losses, AppError> {
    guard_replacement_until(context, target, consent, regenerated, how, None)
        .map(|losses| losses.expect("an unbounded guard cannot be interrupted"))
}

pub(super) fn guard_replacement_until(
    context: &ExecutionContext,
    target: &Path,
    consent: &DestructionConsent,
    regenerated: &[&str],
    how: Destruction,
    interrupted: Option<&mut dyn FnMut() -> bool>,
) -> Result<Option<Losses>, AppError> {
    let ways_out = match consent {
        DestructionConsent::RunnerOwned => return Ok(Some(Losses::default())),
        // Попросили уничтожить — уничтожаем, как и обещает имя ключа, и называем что.
        DestructionConsent::Granted => None,
        DestructionConsent::AskFirst(ways_out) => Some(ways_out),
    };
    let Some(losses) = checked_losses(target, regenerated, interrupted) else {
        return Ok(None);
    };
    match ways_out {
        Some(ways_out) if !losses.is_empty() => Err(AppError::Validation(refusal(
            target, &losses, ways_out, context, how,
        ))),
        Some(_) | None => Ok(Some(losses)),
    }
}

/// Строка ответа о том, что работа уничтожила по согласию; `None`, если ничего.
pub(super) fn discard_note(target: &Path, losses: &Losses) -> Option<String> {
    (!losses.is_empty()).then(|| {
        format!(
            "discarded on request in '{}': {}",
            target.display(),
            losses.describe(Tense::Past)
        )
    })
}

/// Когда работа без согласия остановится на стороже.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GuardStop {
    /// Точный состав переноса станет известен только после выгрузки в стадию.
    BeforeOverlay,
    /// До запуска платформы.
    BeforeThePlatform,
    /// После вопроса о поколении и до выгрузки: неизменившееся поколение отвечает
    /// «всё актуально», и сторож не спрашивается (#683).
    AfterTheGeneration,
}

/// Строка превью о потерях: на чём работа остановится без согласия или что она уничтожит
/// с ним; `None`, если терять нечего.
pub(super) fn preview_note(
    context: &ExecutionContext,
    target: &Path,
    consent: &DestructionConsent,
    losses: &Losses,
    how: Destruction,
    stop: GuardStop,
) -> Option<String> {
    if losses.is_empty() {
        return None;
    }
    match consent {
        DestructionConsent::AskFirst(ways_out) => Some(format!(
            "{}: {}",
            match stop {
                GuardStop::BeforeOverlay if losses.unanswered.is_none() =>
                    "potential losses in the directory; a staged Git pull refuses only if a destination conflicts",
                GuardStop::BeforeThePlatform => "it would stop before the platform starts",
                GuardStop::BeforeOverlay | GuardStop::AfterTheGeneration =>
                    "unless the configuration generation is unchanged, it would stop before the dump",
            },
            refusal(target, losses, ways_out, context, how)
        )),
        DestructionConsent::Granted => Some(format!(
            "it would discard in '{}': {}",
            target.display(),
            losses.describe(Tense::Present)
        )),
        DestructionConsent::RunnerOwned => None,
    }
}

fn refusal(
    target: &Path,
    losses: &Losses,
    ways_out: &WaysOut,
    context: &ExecutionContext,
    how: Destruction,
) -> String {
    // Одной строкой: человеческий вывод — закреплённая форма, и многострочная
    // подробность в нём рассыпается по разным видам строк.
    format!(
        "refusing to {} '{}': {}; {}",
        how.verb(),
        target.display(),
        losses.describe(Tense::Present),
        remedy(ways_out, context, losses)
    )
}

/// Выход из отказа, который у вызывающего есть.
///
/// Готовой команды, урезанной до имени команды, отказ не собирает: без набора, каталога
/// вывода и глобальных ключей буквальный повтор бьёт в чужой каталог или чужую базу.
/// Точная команда `pull` несёт набор и глобальные ключи запуска; у MCP по HTTP она
/// исполнима только там, где работает сервер.
///
/// Без ответа системы контроля версий «закоммитить» нечем: работу сохраняют, взяв каталог
/// под контроль версий или унеся файлы.
fn remedy(ways_out: &WaysOut, context: &ExecutionContext, losses: &Losses) -> String {
    const DISCARDS: &str = "which replaces the directory and discards them";
    let transport = context.transport();
    let keep = match losses.unanswered {
        Some(NoAnswer::OutsideRepository(_)) => {
            "put them under version control and commit them, or move them away,"
        }
        // Каталог, может быть, и в рабочей копии, но гит не ответил: брать его под
        // контроль версий нечего, а чинить надо то, что гит назвал.
        Some(NoAnswer::Failed(_)) => {
            "fix what keeps `git status` from answering there and commit them, or move them away,"
        }
        None => "commit or stash them",
    };
    let again = match transport {
        ExecutionTransport::Cli => "run the same command again",
        ExecutionTransport::McpStdio | ExecutionTransport::McpHttp => "call the tool again",
    };
    let save = format!("{keep} and {again}");
    match ways_out {
        WaysOut::SaveWork => save,
        WaysOut::SameCallWithForce => match transport {
            ExecutionTransport::Cli => {
                format!("{save}, or repeat the same command with `--force` added, {DISCARDS}")
            }
            // Преобразования у MCP нет; если появится, точной команды здесь собрать не из
            // чего, и совет не подставляет урезанную.
            ExecutionTransport::McpStdio | ExecutionTransport::McpHttp => format!(
                "{save}, or run the matching `v8-runner` command with `--force` for the same target from the command line, {DISCARDS}"
            ),
        },
        WaysOut::PullForce { source_set } => {
            let command = context.advised_pull_force(source_set);
            format!(
                "{save}, or run {command}: a full dump of source-set '{source_set}' that replaces its whole directory and discards them"
            )
        }
        // Набора в проекте нет: `pull <SET>` в него не попадёт, а единственная замена
        // командой затронула бы весь проект — это сказано прямо.
        WaysOut::Undeclared { source_set, path } => {
            let all_force = context.advised_command("pull --all --force");
            format!(
                "{save}; source-set '{source_set}' is not declared in the project file yet (a run stopped between its dump and its declaration leaves exactly this), so no `pull {source_set}` reaches it: move the directory away and run the same command again, or declare it by hand in the project file (name '{source_set}', type EXTENSION, path '{path}') and pull it as that set; {all_force} replaces it too, but it also replaces the directory of every other set of the project and discards uncommitted work there"
            )
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::test_git::init_git_repo;
    use crate::use_cases::version_file::VERSION_FILE_NAME;
    use std::fs;
    use tempfile::tempdir;

    use crate::use_cases::context::{AdvisedInfobase, CommandLineTarget, CommandName};

    fn cli() -> ExecutionContext {
        ExecutionContext::cli(CommandName::Dump)
    }

    fn pull_force(source_set: &str) -> WaysOut {
        WaysOut::PullForce {
            source_set: source_set.to_owned(),
        }
    }

    fn ask_first() -> DestructionConsent {
        DestructionConsent::AskFirst(pull_force("main"))
    }

    /// Потери, которые нашёл гит.
    fn answered(paths: &[PathBuf]) -> Losses {
        Losses {
            paths: paths.to_vec(),
            ..Losses::default()
        }
    }

    fn cli_refusal(target: &Path, paths: &[PathBuf]) -> String {
        refusal(
            target,
            &answered(paths),
            &WaysOut::SameCallWithForce,
            &cli(),
            Destruction::Replace,
        )
    }

    /// Сервер, запущенный с конфигом в другом каталоге, с невыбранной по умолчанию базой
    /// и переопределённым рабочим каталогом.
    fn started_elsewhere() -> CommandLineTarget {
        CommandLineTarget {
            config: Some(PathBuf::from("/srv/my project/v8project.yaml")),
            infobase: Some(AdvisedInfobase::Name("staging".to_owned())),
            workdir: Some(PathBuf::from("/var/tmp/v8w")),
        }
    }

    #[test]
    fn a_runner_owned_directory_is_never_questioned() {
        let dir = tempdir().expect("tempdir");
        assert!(guard_replacement(
            &cli(),
            dir.path(),
            &DestructionConsent::RunnerOwned,
            &[],
            Destruction::Replace
        )
        .is_ok());
    }

    /// Вне репозитория ответа нет: потерять можно всё. Отказ идёт на тех же правах, что
    /// найденное безвозвратное, и называет каждый файл, кроме того, что работа пишет заново.
    #[test]
    fn without_an_answer_every_file_is_a_loss_and_the_work_is_refused() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("hand-written.xml"), "mine\n").expect("write");
        fs::create_dir_all(dir.path().join("Catalogs").join("Empty")).expect("dirs");
        fs::write(dir.path().join("Catalogs").join("Item.xml"), "mine\n").expect("write");
        fs::write(dir.path().join(VERSION_FILE_NAME), "<info/>\n").expect("version file");

        let Err(AppError::Validation(message)) = guard_replacement(
            &cli(),
            dir.path(),
            &ask_first(),
            &[VERSION_FILE_NAME],
            Destruction::Overwrite,
        ) else {
            panic!("a directory without an answer must be refused");
        };
        assert!(message.contains("refusing to overwrite"), "{message}");
        assert!(
            message.contains("version control gives no answer"),
            "{message}"
        );
        assert!(message.contains("all 2 files"), "{message}");
        assert!(message.contains("hand-written.xml"), "{message}");
        assert!(message.contains("Item.xml"), "{message}");
        assert!(!message.contains(VERSION_FILE_NAME), "{message}");
        assert!(
            message.contains("put them under version control and commit them"),
            "{message}"
        );
    }

    /// Гит упал внутри рабочей копии: отказ тот же, но взять каталог под контроль версий
    /// не советует — он уже там; совет — устранить то, что гит назвал.
    #[test]
    fn a_failing_git_inside_a_worktree_is_not_advised_to_be_put_under_version_control() {
        let repo = tempdir().expect("tempdir");
        init_git_repo(repo.path());
        let source = repo.path().join("src");
        fs::create_dir_all(&source).expect("source dir");
        fs::write(source.join("hand-written.xml"), "mine\n").expect("write");
        fs::write(repo.path().join(".git").join("index"), "x").expect("break the index");

        let Err(AppError::Validation(message)) =
            guard_replacement(&cli(), &source, &ask_first(), &[], Destruction::Replace)
        else {
            panic!("a failing git must be refused");
        };
        assert!(
            message.contains("version control gives no answer"),
            "{message}"
        );
        assert!(message.contains("exited with"), "{message}");
        assert!(message.contains("the only file in it exists"), "{message}");
        assert!(
            !message.contains("put them under version control"),
            "{message}"
        );
        assert!(message.contains("fix what keeps `git status`"), "{message}");
    }

    /// Пустой каталог терять нечего, есть у него ответ или нет.
    #[test]
    fn an_empty_directory_without_an_answer_has_nothing_to_lose() {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("nested")).expect("nested");
        fs::write(dir.path().join(VERSION_FILE_NAME), "<info/>\n").expect("version file");
        let losses = guard_replacement(
            &cli(),
            dir.path(),
            &ask_first(),
            &[VERSION_FILE_NAME],
            Destruction::Replace,
        )
        .expect("nothing to lose");
        assert!(losses.is_empty(), "{losses:?}");
    }

    /// Согласие называет уничтоженное: найденное гитом и весь каталог без ответа.
    #[test]
    fn consent_names_what_it_destroys() {
        let outside = tempdir().expect("tempdir");
        fs::write(outside.path().join("hand-written.xml"), "mine\n").expect("write");
        let losses = guard_replacement(
            &cli(),
            outside.path(),
            &DestructionConsent::Granted,
            &[],
            Destruction::Replace,
        )
        .expect("consent proceeds");
        assert_eq!(
            losses.clone().into_paths(),
            vec![outside.path().join("hand-written.xml")]
        );
        let note = discard_note(outside.path(), &losses).expect("a note");
        assert!(note.contains("version control gave no answer"), "{note}");
        assert!(note.contains("hand-written.xml"), "{note}");

        let repo = tempdir().expect("tempdir");
        init_git_repo(repo.path());
        fs::write(repo.path().join("hand-written.xml"), "mine\n").expect("write");
        let losses = guard_replacement(
            &cli(),
            repo.path(),
            &DestructionConsent::Granted,
            &[],
            Destruction::Replace,
        )
        .expect("consent proceeds");
        assert_eq!(
            losses.clone().into_paths(),
            vec![PathBuf::from("hand-written.xml")]
        );
        let note = discard_note(repo.path(), &losses).expect("a note");
        assert!(!note.contains("no answer"), "{note}");
    }

    /// Превью называет потери, ничего не трогая: без согласия — отказ, который случится, с
    /// согласием — уничтожение.
    #[test]
    fn a_preview_names_the_losses_for_either_consent() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("hand-written.xml"), "mine\n").expect("write");
        let losses = losses_in(dir.path(), &[]);

        let refused = preview_note(
            &cli(),
            dir.path(),
            &ask_first(),
            &losses,
            Destruction::Overwrite,
            GuardStop::BeforeThePlatform,
        )
        .expect("a note");
        assert!(refused.contains("would stop"), "{refused}");
        assert!(refused.contains("refusing to overwrite"), "{refused}");
        let granted = preview_note(
            &cli(),
            dir.path(),
            &DestructionConsent::Granted,
            &losses,
            Destruction::Replace,
            GuardStop::BeforeThePlatform,
        )
        .expect("a note");
        assert!(granted.contains("would discard"), "{granted}");
        assert!(granted.contains("hand-written.xml"), "{granted}");
        assert!(dir.path().join("hand-written.xml").is_file());
        assert_eq!(
            preview_note(
                &cli(),
                dir.path(),
                &ask_first(),
                &Losses::default(),
                Destruction::Replace,
                GuardStop::BeforeThePlatform,
            ),
            None
        );
    }

    #[test]
    fn the_refusal_names_what_would_be_lost() {
        let message = cli_refusal(
            Path::new("/project/src/cf"),
            &[PathBuf::from("src/cf/hand-written.xml")],
        );
        assert!(message.contains("src/cf/hand-written.xml"), "{message}");
    }

    /// Отказ называет выходы, которые у вызывающего есть: сохранить работу и повторить —
    /// всегда, а заменить каталог — только тому, кому это доступно.
    #[test]
    fn the_refusal_names_the_ways_out_the_caller_has() {
        let lost = [PathBuf::from("src/cf/hand-written.xml")];
        let target = Path::new("/project/src/cf");

        let same_call = refusal(
            target,
            &answered(&lost),
            &WaysOut::SameCallWithForce,
            &cli(),
            Destruction::Replace,
        );
        assert!(
            same_call.contains("commit or stash them and run the same command again"),
            "{same_call}"
        );
        assert!(
            same_call.contains("repeat the same command with `--force` added"),
            "{same_call}"
        );

        let pull = refusal(
            target,
            &answered(&lost),
            &pull_force("ext"),
            &cli(),
            Destruction::Replace,
        );
        assert!(
            pull.contains("commit or stash them and run the same command again"),
            "{pull}"
        );
        assert!(pull.contains("pull ext --force`"), "{pull}");

        for context in [
            cli(),
            ExecutionContext::mcp_stdio(CommandName::Dump),
            ExecutionContext::mcp_http(CommandName::Dump),
        ] {
            let save_only = refusal(
                target,
                &answered(&lost),
                &WaysOut::SaveWork,
                &context,
                Destruction::Replace,
            );
            assert!(save_only.contains("commit or stash them"), "{save_only}");
            assert!(!save_only.contains("--force"), "{save_only}");
        }

        for context in [
            ExecutionContext::mcp_stdio(CommandName::Dump),
            ExecutionContext::mcp_http(CommandName::Dump),
        ] {
            let mcp = refusal(
                target,
                &answered(&lost),
                &pull_force("ext"),
                &context,
                Destruction::Replace,
            );
            assert!(
                mcp.contains("commit or stash them and call the tool again"),
                "{mcp}"
            );
            assert!(
                mcp.contains("pull ext --force` from the command line"),
                "{mcp}"
            );
            assert!(!mcp.contains("pass --force"), "{mcp}");
        }
    }

    /// Совет повторяет исходную цель: набор и глобальные ключи запуска. Буквально
    /// выполненный из другого каталога, он бьёт в тот же проект, ту же базу и тот же
    /// рабочий каталог, а не в базу по умолчанию соседнего проекта.
    #[test]
    fn the_pull_advice_repeats_the_target_with_the_global_keys_of_the_run() {
        let lost = [PathBuf::from("src/cf/hand-written.xml")];
        let target = Path::new("/project/src/cf");
        let expected = "`v8-runner --config '/srv/my project/v8project.yaml' --infobase staging --workdir /var/tmp/v8w pull ext --force`";

        for context in [
            ExecutionContext::cli(CommandName::Dump),
            ExecutionContext::mcp_stdio(CommandName::Dump),
            ExecutionContext::mcp_http(CommandName::Dump),
        ] {
            let transport = context.transport();
            let context = context.with_command_line(started_elsewhere());
            let message = refusal(
                target,
                &answered(&lost),
                &pull_force("ext"),
                &context,
                Destruction::Replace,
            );
            assert!(message.contains(expected), "{transport:?}: {message}");
            assert!(
                message
                    .contains("a full dump of source-set 'ext' that replaces its whole directory and discards them"),
                "{transport:?}: {message}"
            );
            assert_eq!(
                message.contains("on the machine where the MCP server runs"),
                transport == ExecutionTransport::McpHttp,
                "{transport:?}: {message}"
            );
        }
    }

    /// Попросили явно — уничтожаем, как и обещает имя ключа.
    #[test]
    fn an_explicit_request_discards_instead_of_hoarding() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        init_git_repo(root);
        fs::write(root.join("hand-written.xml"), "mine\n").expect("write");

        assert!(guard_replacement(
            &cli(),
            root,
            &DestructionConsent::Granted,
            &[],
            Destruction::Replace
        )
        .is_ok());
        assert!(matches!(
            guard_replacement(&cli(), root, &ask_first(), &[], Destruction::Replace),
            Err(AppError::Validation(_))
        ));
    }

    /// Опись версий в корне замена пишет заново: в игноре она не повод отказать.
    #[test]
    fn an_ignored_version_file_at_the_root_is_not_a_loss() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        init_git_repo(root);
        fs::write(root.join(".gitignore"), format!("{VERSION_FILE_NAME}\n")).expect("ignore");

        let asked = root.join("cf");
        fs::create_dir_all(&asked).expect("cf");
        fs::write(asked.join(VERSION_FILE_NAME), "<info/>\n").expect("version file");
        assert!(guard_replacement(
            &cli(),
            &asked,
            &ask_first(),
            &[VERSION_FILE_NAME],
            Destruction::Replace
        )
        .is_ok());
    }

    /// Замена, которая опись не пишет (преобразование, проект EDT), не вправе
    /// считать её восстановимой: файл в игноре — потеря, как любой другой.
    #[test]
    fn a_replacement_that_does_not_regenerate_the_version_file_protects_it() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        init_git_repo(root);
        fs::write(root.join(".gitignore"), format!("{VERSION_FILE_NAME}\n")).expect("ignore");

        let asked = root.join("cf");
        fs::create_dir_all(&asked).expect("cf");
        fs::write(asked.join(VERSION_FILE_NAME), "<info/>\n").expect("version file");
        assert!(matches!(
            guard_replacement(&cli(), &asked, &ask_first(), &[], Destruction::Replace),
            Err(AppError::Validation(_))
        ));
    }

    #[test]
    fn the_refusal_is_one_line() {
        let message = cli_refusal(
            Path::new("/project/src/cf"),
            &[PathBuf::from("a.xml"), PathBuf::from("b.xml")],
        );
        assert_eq!(message.lines().count(), 1, "{message}");
    }

    #[test]
    fn without_git_only_the_first_names_are_kept_but_every_loss_is_counted() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path();
        fs::write(target.join(VERSION_FILE_NAME), "regenerated").expect("version file");
        let nested = target.join("Catalogs");
        fs::create_dir(&nested).expect("nested");
        fs::write(nested.join(VERSION_FILE_NAME), "mine").expect("nested version file");
        let mut expected = vec![nested.join(VERSION_FILE_NAME)];
        for i in (0..22).rev() {
            fs::write(target.join(format!("Module{i:02}.bsl")), "mine").expect("module");
        }
        expected.extend((0..19).map(|i| target.join(format!("Module{i:02}.bsl"))));

        let losses = losses_in(target, &[VERSION_FILE_NAME]);
        let report = losses.report().expect("losses");
        assert_eq!(report.count, 23);
        assert_eq!(report.named, expected);
        let note = discard_note(target, &losses).expect("discard note");
        assert!(note.contains("all 23 files"), "{note}");
        assert!(note.contains("and 3 more"), "{note}");
        assert_eq!(losses.into_paths(), expected);
    }

    #[test]
    fn cancelled_pull_loss_check_returns_no_report() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("mine.xml"), "mine").unwrap();
        let context = ExecutionContext::cli(CommandName::Dump);
        context.cancellation().cancel();
        assert!(pull_losses(&context, dir.path(), &[])
            .unwrap_err()
            .cancellation()
            .is_some());
    }

    #[test]
    fn cancellation_after_the_last_named_loss_discards_the_partial_count() {
        let dir = tempdir().expect("tempdir");
        for i in 0..=NAMED_LOSS_LIMIT {
            fs::write(dir.path().join(format!("{i}.xml")), "mine").expect("write");
        }
        let mut seen = 0;
        let losses = every_file_in(dir.path(), &[], &mut || {
            seen += 1;
            seen > NAMED_LOSS_LIMIT
        });
        assert!(losses.is_none());
        assert_eq!(seen, NAMED_LOSS_LIMIT + 1);
    }

    #[test]
    fn a_long_list_is_cut_and_counted() {
        let paths: Vec<PathBuf> = (0..NAMED_LOSS_LIMIT + 5)
            .map(|i| PathBuf::from(format!("src/cf/file{i}.xml")))
            .collect();
        let message = cli_refusal(Path::new("/project/src/cf"), &paths);
        assert!(message.contains("and 5 more"), "{message}");
        assert!(message.contains("file19.xml"), "{message}");
        assert!(!message.contains("file20.xml"), "{message}");
    }

    /// Ответ называет счёт и первые имена, а не каждый путь: его размер не растёт с числом
    /// файлов в каталоге.
    #[test]
    fn the_answer_names_the_count_and_a_bounded_part() {
        let paths: Vec<PathBuf> = (0..NAMED_LOSS_LIMIT * 100)
            .map(|i| PathBuf::from(format!("src/cf/Каталог с пробелом/file{i}.xml")))
            .collect();
        let report = answered(&paths).report().expect("a report");

        assert_eq!(report.count, paths.len());
        assert_eq!(report.named, paths[..NAMED_LOSS_LIMIT].to_vec());
        let rendered = serde_json::to_string(&report).expect("json");
        assert!(rendered.len() < 4096, "{} bytes", rendered.len());
        assert!(Losses::default().report().is_none());
    }
}
