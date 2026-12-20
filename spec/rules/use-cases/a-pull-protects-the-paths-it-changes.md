---
id: INV.USE-CASES.A-PULL-PROTECTS-THE-PATHS-IT-CHANGES
check:
  - tests/cli_pull_memory.rs::object_pull_protects_a_concurrent_edit_and_keeps_neighbor_changes_visible
  - tests/cli_agent_standalone.rs::a_selected_agent_dump_preserves_an_edit_during_the_command
  - src/use_cases/dump_config.rs::a_partial_dump_refuses_a_file_created_during_the_designer_call
  - src/use_cases/dump_config/overlay.rs::preparation_opens_each_original_once_before_git_and_rechecks_it_afterwards
  - src/change_detection/scanner.rs::retrying_a_hash_by_name_keeps_the_first_original_stamp
  - src/use_cases/dump_config/overlay.rs::a_kept_file_replaced_with_equal_bytes_after_moves_is_a_conflict
  - src/use_cases/dump_config/overlay.rs::moving_another_link_preserves_a_matching_original
  - src/use_cases/dump_config/overlay.rs::a_matching_file_is_checked_again_after_its_neighbour_is_published
  - src/use_cases/dump_config/overlay.rs::identical_git_ids_do_not_hide_different_line_endings
  - src/use_cases/dump_config/overlay.rs::matching_files_still_reject_conflicts_before_publish
  - src/use_cases/dump_config/overlay.rs::matching_files_keep_their_identity_and_update_the_snapshot
  - src/use_cases/dump_config/overlay.rs::overlay_keeps_the_tracked_spelling_on_a_case_insensitive_volume
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_local_changes_and_collisions_under_another_case
  - src/use_cases/dump_config/overlay.rs::overlay_refuses_a_replacement_while_git_checks_the_original
  - src/use_cases/dump_config/overlay.rs::overlay_does_not_replace_a_locally_deleted_link_or_guess_with_a_broken_index
  - tests/cli_pull_all.rs::an_unrelated_file_does_not_stop_pull_all
  - tests/cli_pull_memory.rs::a_concurrent_edit_with_the_platform_timestamp_survives_the_pull
  - src/use_cases/dump_config/overlay.rs::overlay_protects_ignored_files_only_at_publication_destinations
  - src/use_cases/dump_config/overlay.rs::overlay_preserves_late_writes_after_work_path_cleanup
  - src/use_cases/dump_config/overlay.rs::overlay_requires_the_local_volume_only_for_originals
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_an_ambiguous_path_before_publication
  - src/use_cases/dump_config/overlay.rs::overlay_does_not_restore_an_unstaged_deletion
  - src/use_cases/dump_config/overlay.rs::overlay_checks_only_destinations_and_uses_the_index
  - src/use_cases/dump_config/overlay.rs::overlay_refuses_a_known_conflict_before_removals
  - src/use_cases/dump_config/overlay.rs::overlay_restores_a_late_edit_before_replacing_or_deleting
  - src/use_cases/dump_config/overlay.rs::overlay_preserves_both_versions_when_the_destination_reappears
  - src/use_cases/dump_config/overlay.rs::overlay_names_a_partial_publication_without_discarding_new_files
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_a_root_replaced_during_the_platform_call
  - src/use_cases/dump_config/overlay.rs::overlay_refuses_a_replaced_root_and_leaves_both_trees_alone
  - tests/cli_pull_memory.rs::a_pull_keeps_an_unrelated_edit_and_the_next_push_sees_it
---

# Обычный pull сохраняет правки на затронутых путях

При обычной выгрузке DESIGNER по описи в рабочей копии Git через промежуточный каталог локальная правка за пределами
фактических записей и удалений не мешает переносу. Раннер проверяет всю область переноса
до изменения исходников. Конфликт, известный до переноса, оставляет исходники, опись
и память прежними. Правка во время выгрузки, включая промежуток между сверкой
и заменой либо удалением, должна сохраниться.
Нельзя записать её в память как результат платформы.

При `pull --object` в формате DESIGNER раннер проверяет весь каталог до запуска.
Конфигуратор и агент пишут выборку в промежуточный каталог. До первого переноса
раннер проверяет все фактические назначения по тем же правилам, что при выгрузке
по описи. Отсутствие файла в выборке не означает удаления. Выборка не обновляет
опись и память обмена. Соседняя правка остаётся видна следующему `push`.
У `ibcmd` сохраняется переход к выгрузке по изменившемуся или полной поверх каталога.

При полной замене без `--force` под защитой весь каталог. Согласие `--force`
и замена проекта EDT сохраняют свои границы. Вне Git [проверка](replacing-a-user-directory-asks-first.md) охватывает весь каталог до выгрузки.

До первой сверки Git раннер получает идентичность, время изменения записи и байты
оригинала при одном открытии. Если длина меняется при чтении, повторное открытие
для хеширования не заменяет исходные признаки. После Git раннер снова проверяет
их по имени до первого перемещения. Проверки корня и предков каждого пути сохраняются.

При совпадении исходных байтов с файлом стадии раннер оставляет файл на месте,
сохраняет его время и проверяет назначение, индекс Git и итоговые байты на общих
основаниях. Такому файлу резерв не нужен. После перемещения соседних файлов
раннер сверяет идентичность оставленного оригинала. Полученные при этом признаки
служат началом итоговой проверки Git. После чтения Git и сверки байтов раннер
снова проверяет идентичность и время изменения записи файла.

Резерв заменяемых и удаляемых файлов живёт в `localPath/pull-recovery-*` и переживает
удаление `workPath`. Если нужен резерв, его каталог и набор должны находиться на одном
томе. Разные тома означают отказ до первого изменения исходников. При одних добавлениях
резерв не нужен. Восстановление не заменяет занятые пути.
При частичном сбое ответ называет опубликованное и место оставшегося резерва.
В Unix старый дескриптор допускает запись после переименования, поэтому резерв
заменённых и удалённых файлов остаётся до ручной очистки. В Windows удаление
резерва требует последней сверки при запрете записи.

## Проверка сценария

Измените независимый, заменяемый и удаляемый файлы во время выгрузки. При известном конфликте нет частичной публикации. При поздней правке проверьте сохранность данных и восстановление.
