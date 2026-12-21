---
id: INV.USE-CASES.A-PULL-PROTECTS-THE-PATHS-IT-CHANGES
check:
  - src/use_cases/dump_config.rs::a_partial_dump_replaces_only_the_staged_file_after_the_designer_call
  - tests/cli_pull_memory.rs::a_failed_object_pull_leaves_the_files_and_memory_alone
  - tests/cli_pull_memory.rs::an_interrupted_object_pull_discards_the_platform_output
  - tests/cli_agent_standalone.rs::a_selected_agent_dump_stages_both_channels_and_replaces_only_its_output
  - src/use_cases/dump_config/overlay.rs::preparation_opens_each_original_once
  - src/change_detection/scanner.rs::retrying_a_hash_by_name_keeps_the_first_original_stamp
  - src/use_cases/dump_config/overlay.rs::a_kept_file_replaced_with_equal_bytes_after_moves_is_a_conflict
  - src/use_cases/dump_config/overlay.rs::moving_another_link_preserves_a_matching_original
  - src/use_cases/dump_config/overlay.rs::a_matching_file_is_checked_again_after_its_neighbour_is_published
  - src/use_cases/dump_config/overlay.rs::overlay_distinguishes_different_line_endings
  - src/use_cases/dump_config/overlay.rs::matching_files_still_reject_conflicts_before_publish
  - src/use_cases/dump_config/overlay.rs::matching_files_keep_their_identity_and_update_the_snapshot
  - src/use_cases/dump_config/overlay.rs::overlay_keeps_the_existing_spelling_on_a_case_insensitive_volume
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_collisions_under_another_case
  - src/use_cases/dump_config/overlay.rs::overlay_refuses_an_equal_replacement_before_moving_any_original
  - src/use_cases/dump_config/overlay.rs::overlay_does_not_replace_a_destination_symlink
  - tests/cli_pull_all.rs::an_unrelated_file_does_not_stop_pull_all
  - tests/cli_pull_memory.rs::a_concurrent_edit_with_the_platform_timestamp_survives_the_pull
  - src/use_cases/dump_config/overlay.rs::overlay_ignores_repository_state_but_rejects_control_directory_writes
  - src/use_cases/dump_config/overlay.rs::overlay_preserves_late_writes_after_work_path_cleanup
  - src/use_cases/dump_config/overlay.rs::overlay_requires_the_local_volume_only_for_originals
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_an_ambiguous_path_before_publication
  - src/use_cases/dump_config/overlay.rs::overlay_restores_a_missing_destination_from_the_stage
  - src/use_cases/dump_config/overlay.rs::overlay_replaces_only_the_staged_edit_without_a_repository
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_an_unsafe_destination_before_removals
  - src/use_cases/dump_config/overlay.rs::overlay_restores_a_late_edit_before_replacing_or_deleting
  - src/use_cases/dump_config/overlay.rs::overlay_preserves_both_versions_when_the_destination_reappears
  - src/use_cases/dump_config/overlay.rs::overlay_names_a_partial_publication_without_discarding_new_files
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_a_root_replaced_during_the_platform_call
  - src/use_cases/dump_config/overlay.rs::overlay_refuses_a_replaced_root_and_leaves_both_trees_alone
  - tests/cli_pull_memory.rs::a_pull_keeps_an_unrelated_edit_and_the_next_push_sees_it
---

# Перенос по описи и выборке объектов проверяет затронутые пути

При выгрузке DESIGNER по описи раннер переносит из промежуточного каталога
только подготовленные записи и удаления. Локальные изменения этих файлов
не препятствуют переносу. Сохранять их до команды должен пользователь.

При `pull --object` в формате DESIGNER Конфигуратор и агент выгружают в
промежуточный каталог. До успешного завершения выгрузки перенос не начинается.
Выборка переносит только полученные файлы, без удалений и изменения описи.
Правка выбранного файла до подготовки переноса может быть перезаписана.
Порядок работы `ibcmd` и замена проекта EDT сохраняются.

Перед первым перемещением раннер проверяет корень, предков и все назначения.
Для каждого оригинала он получает идентичность, время изменения записи и байты
при одном открытии. Повтор хеширования по имени сохраняет исходные признаки.
Подмена после подготовки останавливает перенос. При позднем изменении
раннер восстанавливает оригинал или оставляет его в резерве. Нельзя записать
чужое изменение в память как результат платформы.

Совпадающий по байтам файл остаётся на месте с прежним временем. Если штамп
слишком свежий или грубый, до перемещения соседей раннер сверяет байты
оставляемого файла, поскольку две записи могут иметь одинаковый штамп. После
перемещения соседних файлов раннер сверяет оставленный оригинал и его байты.

Резерв заменяемых и удаляемых файлов живёт в `localPath/pull-recovery-*` и переживает
удаление `workPath`. Если нужен резерв, его каталог и набор должны находиться на одном
томе. Разные тома означают отказ до первого изменения исходников. При одних добавлениях
резерв не нужен. Восстановление не заменяет занятые пути.
При частичном сбое ответ называет опубликованное и место оставшегося резерва.
В Unix старый дескриптор допускает запись после переименования, поэтому резерв
заменённых и удалённых файлов остаётся до ручной очистки. В Windows удаление
резерва требует последней сверки при запрете записи.

## Проверка сценария

Проверьте перезапись изменённого файла и сохранность соседнего. Подмените
назначение после подготовки переноса и проверьте остановку до публикации.
Повторите подмену после первого перемещения и проверьте восстановление.
