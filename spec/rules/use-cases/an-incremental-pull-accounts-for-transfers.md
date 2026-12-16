---
id: INV.USE-CASES.AN-INCREMENTAL-PULL-ACCOUNTS-FOR-TRANSFERS
check:
  - src/change_detection/analyzer.rs::a_staged_file_keeps_its_first_time_and_read_errors_leave_no_record
  - src/use_cases/dump_config/overlay.rs::matching_files_keep_their_identity_and_update_the_snapshot
  - src/change_detection/analyzer.rs::restoring_the_staged_bytes_after_git_read_an_edit_rejects_the_id
  - tests/cli_pull_memory.rs::counting_transfers_needs_no_complete_source_listing
  - src/change_detection/analyzer.rs::a_git_id_from_a_transient_replacement_is_rejected
  - src/change_detection/analyzer.rs::a_kept_file_replaced_before_git_cannot_reset_the_checked_stamp
  - src/use_cases/dump_config.rs::a_transfer_records_only_the_staged_bytes_and_confirmed_deletions
  - src/use_cases/source_changes.rs::reverting_a_transferred_file_to_the_previous_bytes_stays_a_change
  - src/use_cases/dump_config.rs::only_a_dump_without_a_memory_watch_stops_at_the_first_old_file
  - tests/cli_pull_memory.rs::a_push_after_a_pull_by_changes_loads_nothing
  - tests/cli_pull_memory.rs::a_file_removed_by_a_pull_by_changes_is_forgotten
---

# Инкрементальная выгрузка учитывает фактический перенос

При защищённой выгрузке DESIGNER по описи в каталог пользователя через стадию раннер определяет записанное
по успешно перенесённым и удалённым путям. Файл стадии с подтверждённым совпадением
байтов учитывается и при сохранении оригинала. Память хешей байтов получает время
оригинала, память Git по-прежнему хранит только идентификатор Git. Полные перечни рабочего дерева до и после
ради [записи памяти](a-pull-by-changes-records-what-it-wrote.md) не требуются.
Время файла стадии берётся из метаданных первого открытия для хеширования.
При успешном чтении отдельного запроса времени по имени нет.
Сохранённый хеш соответствует перенесённому содержимому. Чужая правка с той же
отметкой времени не становится записью платформы.

Для агента и Конфигуратора достаточно обнаружить в области проверки файл старше
начала выгрузки (для подтверждённого совпадения учитывается время стадии), чтобы установить `INCREMENTAL`. Для подтверждения `FULL` допустима
полная проверка. Для `ibcmd` действуют [выгрузка по описи без предварительного прогноза и поиск удалений по описям](the-dump-mode-is-forecast-in-the-same-command.md).
Защищённый перенос в пользовательский каталог передаёт точный состав. Отдельный
полный обход для поиска файлов удалённых элементов допустим при расхождении описей.

**Проверка сценария.** При изменении одного модуля без удалений с доступным старым файлом учёт переноса не требует полного перечня. После чистой выгрузки следующая отправка не загружает файлы повторно.
