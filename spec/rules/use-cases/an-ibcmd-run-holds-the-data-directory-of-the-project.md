---
id: INV.USE-CASES.AN-IBCMD-RUN-HOLDS-THE-DATA-DIRECTORY-OF-THE-PROJECT
check:
  - tests/cli_live_agent_portable.rs::extension_reads_isolate_ibcmd_and_keep_the_file_and_shared_agent_locks
  - tests/architecture_guardrails.rs::an_ibcmd_process_is_built_only_by_those_who_give_it_a_data_directory
  - src/use_cases/apply/act.rs::an_ibcmd_apply_holds_the_data_directory_of_the_project_as_a_critical_phase
  - src/use_cases/reset/act.rs::an_ibcmd_rollback_holds_the_data_directory_of_the_project_as_a_critical_phase
  - tests/cli_init.rs::an_ibcmd_create_of_a_file_base_holds_the_data_directory_of_the_project
  - tests/cli_status.rs::an_ibcmd_status_holds_the_data_directory_of_the_project
---

# `ibcmd` к базе проекта держит каталог данных проекта

По умолчанию `ibcmd` блокирует один каталог данных на пользователя. Чтобы разные проекты
могли работать одновременно, раннер передаёт `--data <workPath>/ibcmd-data` под замком `workPath`.

Прямые вызовы `extensions list` и `extensions info` работают без этого замка.
Каждый вызов получает свой каталог `--data` внутри `workPath/temp`. Все его шаги
используют один каталог, который раннер удаляет после чтения.
