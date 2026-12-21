---
id: INV.USE-CASES.A-PULL-BY-CHANGES-RECORDS-WHAT-IT-WROTE
check:
  - tests/cli_pull_memory.rs::an_object_pull_without_memory_does_not_establish_a_baseline
  - tests/cli_pull_memory.rs::object_pull_stages_only_the_selection_and_remembers_only_the_files_it_published
  - tests/cli_pull_memory.rs::an_agent_object_pull_remembers_the_selected_bytes_without_confirming_the_set
  - tests/cli_pull_memory.rs::an_object_pull_does_not_remember_a_changed_or_unknown_generation
  - tests/cli_pull_memory.rs::a_push_after_a_pull_by_changes_loads_nothing
  - tests/cli_pull_memory.rs::a_user_edit_after_a_pull_by_changes_is_still_loaded
  - tests/cli_pull_memory.rs::a_file_removed_by_a_pull_by_changes_is_forgotten
  - tests/cli_pull_memory.rs::a_failed_pull_by_changes_leaves_the_memory
  - src/change_detection/analyzer.rs::a_dump_remembers_what_it_wrote_and_keeps_an_earlier_user_edit
  - src/change_detection/analyzer.rs::an_edit_after_the_dump_ended_stays_a_change
  - src/change_detection/analyzer.rs::a_commit_after_one_changed_file_touches_only_its_rows
  - src/change_detection/scanner.rs::a_file_whose_time_moved_while_it_was_read_is_left_out
  - src/use_cases/dump_config.rs::the_command_keeps_an_edit_after_the_dump_as_a_change
  - src/change_detection/analyzer.rs::a_set_without_memory_of_the_base_is_not_watched
  - tests/cli_agent_standalone.rs::the_memory_forgets_the_files_an_sftp_dump_removed
  - src/change_detection/analyzer.rs::partial_pull_preserves_incompatible_memory_and_local_edits
---

# Выгрузка по изменившемуся запоминает то, что записала

`pull` по изменившемуся в формате `DESIGNER` — у Конфигуратора, `ibcmd` и агента — после
удачной выгрузки над базой, которую во время неё не правили (поколение до и после одно),
записывает в память набора хеши файлов, которые выгрузка записала, и забывает файлы, которые
она удалила. Остальная память не меняется. Поэтому `push` сразу после такого `pull` ничего не
грузит, а правка человека, сделанная до выгрузки, остаётся изменением.

Записывается RawBlob фактически переданных файлов. Непустая память GitBlob
сохраняется до полного обмена. Перенос части дерева не подтверждает байты остальных файлов.

Для защищённой выгрузки DESIGNER по описи учитываются
[фактически перенесённые файлы и удаления](an-incremental-pull-accounts-for-transfers.md).
При старом способе наблюдения за остальными каталогами
записанным считается файл, время изменения которого не раньше начала выгрузки и не позже её
конца; начало и конец берутся по часам файловой системы набора. Файл, изменённый после конца
выгрузки, и файл, время которого сдвинулось, пока его хешировали, остаются изменением: их правили
уже после платформы. Правка в тот же тик часов файловой системы, что и отметка конца, считается
записью платформы: на Windows этот тик около 15 мс. Правку, сделанную во время выгрузки, от записи платформы так не отличить, и
она запоминается; файл, удалённый после конца выгрузки, тоже забывается как удалённый ею.
Для [выборки объектов](a-pull-protects-the-paths-it-changes.md) Конфигуратора и агента
наблюдение по времени не применяется. При известном неизменном поколении базы
выборка обновляет только хеши перенесённых файлов в существующей памяти набора.
Не меняются опись, запись поколения набора и общая отметка времени обхода.

Отказ или отмена выгрузки, правка базы во время неё, неизвестное поколение и отсутствие памяти
о базе память не меняют: следующий `push` грузит записанное выгрузкой. Память полной выгрузки
описывает `INV.USE-CASES.FULL-PULL-RECORDS-THE-PUBLISHED-TREE`, содержимое как основание
решения — `INV.USE-CASES.CHANGES-ARE-DETECTED-ON-DEMAND`.
