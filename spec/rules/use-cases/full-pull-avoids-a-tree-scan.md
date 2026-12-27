---
id: INV.USE-CASES.FULL-PULL-AVOIDS-A-TREE-SCAN
check:
  - src/use_cases/dump_config.rs::full_pull_with_history_publishes_without_listing_or_hashing_files
  - tests/cli_source_history.rs::staged_history_confirms_the_dump_before_replacement_and_preserves_late_edits
  - tests/cli_source_history.rs::unconfirmed_stage_never_replaces_sources_or_memory
  - tests/cli_source_history.rs::watch_requires_the_history_channel_for_an_ordinary_push
  - tests/cli_source_history.rs::watch_edit_while_platform_applies_the_import_remains_pending
  - tests/cli_source_history.rs::watch_only_advances_after_import_and_keeps_an_edit_for_retry
  - tests/cli_source_history.rs::watch_rejects_missing_discontinuous_and_invalid_history_before_import
  - tests/cli_source_history.rs::watch_new_descriptor_alone_requires_full_import_of_an_existing_subtree
  - tests/cli_source_history.rs::watch_full_push_counts_only_reused_rows_from_the_current_scan
  - tests/cli_source_history.rs::watch_eof_does_not_advance_a_pending_edit
  - src/change_detection/hash_storage.rs::only_a_current_observation_can_advance_the_position
---

# Полная выгрузка из Юники использует историю подготовленных исходников

Юника подтверждает через [канал истории](../wire/source-history.md) начало наблюдения за каталогом закрытой
стадии встроенного `pull --force` DESIGNER до замены каталога. Для этой операции
раннер не обходит и не хеширует исходники ни до замены, ни после неё, в том числе
в фоне. Юника не перечисляет файлы и не вычисляет хеши для создания или восстановления этой опоры.
Если версии нет, команда останавливается до замены. Проверка служебных путей,
перенос описи, сама выгрузка платформой и уборка старого каталога сохраняются.

Сквозная проверка с Юникой должна подтвердить запрос для физической стадии,
сохранение старых исходников при потере истории и первый `push` без аргументов
для той же ИБ. Без правок он пропускает загрузку, немедленная правка модуля
попадает в частичную загрузку, удаление обрабатывается по
[правилам частичной загрузки](a-load-is-partial-unless-nothing-to-compare.md).
Изменённое описание объекта верхнего уровня может оказаться новым. Если исходного
состава нет, нужна полная загрузка, чтобы передать и ранее существовавшие дочерние файлы.
Фактическая полная загрузка читает все входы. Анализ чистого набора их не читает.
Непрерывность подтверждается до ответа по путям. При потере наблюдения обычная
отправка останавливается. Нельзя считать первую версию после замены исходной.

[Проверки раннера](full-pull-records-the-published-tree.md) используют тестового
поставщика. Правило не меняет самостоятельный CLI, внешнюю публикацию, слияние,
превью, обновление по описи, пообъектную выгрузку и обмен EDT.
