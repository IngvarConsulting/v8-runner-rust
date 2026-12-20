---
id: INV.USE-CASES.FULL-PULL-RECORDS-THE-PUBLISHED-TREE
check:
  - tests/cli_pull_memory.rs::a_repeated_full_pull_keeps_the_files_and_reports_no_losses
  - src/use_cases/dump_config.rs::an_identical_full_dump_keeps_the_tree_and_records_its_actual_files
  - src/use_cases/dump_config.rs::a_full_dump_replaces_different_bytes_even_at_the_same_size_and_time
  - src/use_cases/dump_config.rs::a_full_dump_never_keeps_a_tree_with_unrepresented_entries
  - src/use_cases/dump_config.rs::a_full_dump_breaks_a_hard_link_even_when_the_bytes_match
  - src/use_cases/dump_config.rs::a_full_dump_does_not_keep_a_directory_link_among_matching_files
  - tests/cli_pull_memory.rs::first_full_pull_establishes_the_baseline_for_all_exporters
  - tests/cli_pull_memory.rs::full_pull_replacing_a_source_symlink_records_the_published_directory_identity
  - tests/cli_pull_memory.rs::full_pull_replaces_a_previous_push_baseline
  - tests/cli_pull_memory.rs::full_pull_repairs_corrupt_hash_memory
  - tests/cli_pull_memory.rs::git_refusal_preserves_memory_and_a_retry_can_publish
  - src/use_cases/dump_config.rs::cancelled_full_publication_leaves_source_and_memory_unchanged_and_can_retry
  - src/use_cases/dump_config.rs::full_publication_reports_memory_write_failure_after_publishing
  - src/use_cases/dump_config.rs::a_staging_scan_failure_does_not_discard_the_successful_full_dump
  - src/use_cases/dump_config.rs::full_publication_rechecks_that_the_target_does_not_contain_work_path
  - src/change_detection/analyzer.rs::publishing_a_prepared_snapshot_does_not_absorb_a_later_user_edit
  - tests/architecture_guardrails.rs::a_full_pull_records_the_staged_tree_it_publishes
  - src/use_cases/source_changes.rs::an_edit_after_a_full_pull_was_published_stays_a_change
---

# Полная выгрузка записывает опубликованное дерево

Успешный полный `pull` со ступенчатой публикацией (`pull --force`) в формате `DESIGNER`
через Конфигуратор, `ibcmd` или агент записывает хеши выгруженного дерева для выбранной базы
и набора. Полная выгрузка поверх каталога вместо выгрузки по изменившемуся хешей не пишет
(`INV.USE-CASES.A-MISSING-VERSION-FILE-IS-KNOWN-BEFORE-THE-PLATFORM-STARTS`). Следующий
`push` без правок пропускает загрузку. Полная выгрузка агента не пропускается по
журналу поколений: она восстанавливает и дерево, и хеш-память.

Хеши RawBlob готовятся по промежуточному дереву до публикации и сохраняются после успеха.
Изменение после публикации останется изменением. Обновление индекса Git
[оставлено Git](a-full-pull-can-defer-git-refresh.md).

При встроенной полной выгрузке `pull --force` с памятью набора раннер может оставить
обычный каталог на месте. Для этого оба обхода должны охватывать всё дерево, кроме
отдельно обрабатываемой корневой описи, а пути и хеши исходных байтов всех файлов
должны совпадать. Время и размер файла совпадения не доказывают. Ссылки,
неоднозначные имена, пропущенные файлы и пустые подкаталоги мешают подтвердить совпадение.
В этом случае и при отличиях остаётся прежняя замена с проверкой потерь.
После сравнения раннер перепроверяет цель и отмену. При совпадении без замены нет
потерь и запроса к Git. В память идут хеши стадии с временами оставленных файлов.
Свежая опись и поколение базы записываются как при замене.

Превью ничего не публикует и индекса не трогает. Привязка соответствует получившемуся
каталогу, в том числе когда публикация заменяет символическую ссылку каталогом; сам раннер
опубликованное дерево заново не обходит. Отказ публикации
не меняет память. Ошибка обхода staging или записи памяти не отбрасывает успешную
выгрузку: ответ называет опубликованные исходники, несохранённую память и повторный
полный `pull` как следующий шаг. Загрузка старых исходников не является восстановлением
неудавшейся выгрузки. Правка дерева после публикации остаётся изменением.

Защита от возврата: причина #53 — выгрузка меняла дерево, сохраняя прежний снимок.
Владелец подготовки и записи снимка — `change_detection::analyzer`, область памяти —
`SourceSetContext`, общая публикация полной выгрузки — `dump_config::publish_full_dump`.
Сквозная проверка держит всех исполнителей. Страж кода держит, что выгрузку исходников
публикует только `publish_full_dump` (и EDT-выгрузка со своим путём), что он хеширует
staging до публикации и пишет память после неё и что опубликованное дерево он заново не
обходит.
