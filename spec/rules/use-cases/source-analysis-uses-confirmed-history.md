---
id: INV.USE-CASES.SOURCE-ANALYSIS-USES-CONFIRMED-HISTORY
check:
  - tests/cli_source_history.rs::project_history_shares_a_cursor_across_bases_with_independent_memory
  - tests/cli_source_history.rs::project_history_observes_late_edits_only_in_the_next_publication
  - tests/cli_source_history.rs::project_accepts_empty_snapshot_zero_length_and_eviction
  - tests/cli_source_history.rs::explicit_unavailable_forces_independent_detection
  - tests/cli_source_history.rs::repeated_push_preview_checks_the_event_without_advancing_the_index
  - tests/cli_source_history.rs::cold_preview_leaves_no_index_for_the_next_process
  - tests/cli_source_history.rs::push_confirms_the_infobase_only_after_a_successful_import
  - tests/cli_source_history.rs::root_replaced_during_request_cannot_reuse_the_previous_cursor
  - src/use_cases/build_project.rs::selected_full_and_partial_imports_survive_a_late_edit_and_remember_only_the_import
  - src/use_cases/build_project.rs::root_dependencies_and_sftp_descriptors_are_taken_from_the_selected_version
  - src/change_detection/hash_storage.rs::anchored_memory_reads_only_named_rows_and_rejects_mismatches
---

# Анализ использует проверенную версию проекта

Поставщика выбирает владелец локального запуска.
Для [наблюдаемой выгрузки](full-pull-avoids-a-tree-scan.md) позиция принадлежит
одной ИБ и физическому корню. После контрольной метки поставщик сообщает пути,
затронутые с запрошенной позиции. Обычная загрузка без подтверждения запрещена.
Изменение позиции допустимо только после успешного импорта проверенных входов.
Последующие правки остаются в журнале. Ниже описан обмен полными составами.

Привязка [истории](../wire/source-history.md) зависит от рабочей копии, физического корня,
`workPath`, набора, назначения, формата и отбора. Память ИБ в неё не входит.
`status` использует общий состав, сохраняя различия каждой ИБ. Без пригодной
опоры запрашивается полный состав. Для разницы требуются точная основа, та же эпоха
и отсутствие уменьшения номера. При равных номерах разница пуста.
Полный состав может сменить эпоху, уменьшать номер в пределах эпохи нельзя.

После проверки имён, хешей, количества и корреляции раннер сравнивает принятый
состав с памятью ИБ без обхода дерева. Изменения до подтверждения загрузки остаются
различиями. Позиция и строки публикуются вместе при совпадении прежней опоры.
Просмотр ничего не публикует. Самостоятельное чтение при выбранном канале допустимо
только по явному `unavailable`.

Исполнителю передают проверенные входы выбранной версии, включая нужные описания и
зависимости. Для прямого чтения готовится отдельный каталог. При SFTP проверяются
отправляемые байты до команды импорта. Поздняя правка рабочего дерева не меняет
память уже выполненной загрузки. При расхождении до импорта загрузка прекращается.
Повторный запуск для восстановления запрещён.
