---
id: INV.USE-CASES.A-KILLED-COMMAND-LEAVES-NO-LOCK-IN-THE-WAY
check:
  - tests/cli_pull_memory.rs::a_pull_after_a_killed_pull_succeeds_and_removes_the_left_lock_files
  - src/support/fs.rs::files_left_by_a_killed_owner_do_not_block_and_are_removed
  - src/support/fs.rs::stale_records_never_decide_lock_admission
  - src/support/fs.rs::concurrent_acquisition_cannot_enter_during_metadata_write
  - src/support/fs.rs::a_lock_cannot_truncate_a_hard_link_target
  - tests/cli_infobase_cross_platform.rs::a_killed_runner_leaves_one_reusable_file_per_lock
  - tests/cli_infobase_cross_platform.rs::stale_workspace_and_base_records_do_not_block_a_cli_dump
---

# После аварийного завершения замок можно занять снова

Для каждого ресурса раннер держит один файл `.lock`. После завершения процесса ОС
освобождает блокировку. Следующий держатель очищает прежнюю запись в том же файле
без проверки PID, машины и версии. Он не изменяет данные по жёсткой ссылке.

Все участники используют тот же файл на файловой системе с действующими блокировками ОС.
Удалять или заменять файл работающей команды нельзя. Одновременная работа с версиями,
которые берут замок на другом файле или проверяют только его наличие, не поддерживается.
