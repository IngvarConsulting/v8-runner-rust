---
id: INV.USE-CASES.A-KILLED-COMMAND-LEAVES-NO-LOCK-IN-THE-WAY
check:
  - tests/cli_pull_memory.rs::a_pull_after_a_killed_pull_succeeds_and_removes_the_left_lock_files
  - src/support/fs.rs::files_left_by_a_killed_owner_do_not_block_and_are_removed
  - src/support/fs.rs::stale_records_never_decide_lock_admission
  - src/support/fs.rs::removing_the_record_does_not_release_the_system_lock
  - tests/cli_infobase_cross_platform.rs::stale_workspace_and_base_records_do_not_block_a_cli_dump
---

# Файлы замка убитой команды следующей не мешают

Доступ определяет блокировка ОС на текущем файле `.lock.system`. Получив её, раннер
заменяет оставшуюся запись независимо от её формата, PID и имени машины. Удаление
записи не освобождает занятую блокировку.

Все участники должны использовать системные блокировки на файловой системе,
которая обеспечивает взаимное исключение. Совместная работа с версиями,
которые полагаются только на наличие файла, не поддерживается.
