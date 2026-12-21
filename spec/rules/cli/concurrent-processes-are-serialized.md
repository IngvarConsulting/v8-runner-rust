---
id: INV.CLI.CONCURRENT-PROCESSES-ARE-SERIALIZED
check:
  - src/use_cases/workspace_lock.rs::one_file_holds_the_lock_and_current_command
  - tests/cli_infobase_cross_platform.rs::concurrent_native_cli_processes_observe_the_workspace_lock
  - src/use_cases/workspace_lock.rs::conflicts_use_canonical_workspace_path_and_command_metadata
  - src/use_cases/workspace_lock.rs::incomplete_diagnostics_fall_back_to_generic_busy_message
  - tests/cli_infobase.rs::ready_provider_reports_workspace_busy_without_dispatch
---

# Команды с замком рабочего каталога исключают одновременный доступ

Команды, которым нужен замок `workPath` (`INV.CLI.LOCK-BOUNDARY-IS-THE-ADAPTER`),
не работают с одним каталогом параллельно. Блокировка стоит на каноническом пути
`workPath`. Путь через символическую ссылку упирается в ту же блокировку.
Отказ называет канонический путь и последнюю
записанную команду, если сведения доступны. После аварии до очистки файла новым
держателем запись может относиться к предыдущей команде. Занятость определяет
блокировка ОС. Второй процесс отказывает сразу, исполнителя не запускает и цели не создаёт.
