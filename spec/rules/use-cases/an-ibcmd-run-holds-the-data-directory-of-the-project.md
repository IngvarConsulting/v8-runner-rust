---
id: INV.USE-CASES.AN-IBCMD-RUN-HOLDS-THE-DATA-DIRECTORY-OF-THE-PROJECT
check:
  - tests/cli_live_agent_portable.rs::extension_reads_isolate_ibcmd_and_keep_the_file_and_shared_agent_locks
  - tests/architecture_guardrails.rs::an_ibcmd_process_is_built_only_by_those_who_give_it_a_data_directory
  - src/use_cases/apply/act.rs::an_ibcmd_apply_holds_the_data_directory_of_the_project_as_a_critical_phase
  - src/use_cases/reset/act.rs::an_ibcmd_rollback_holds_the_data_directory_of_the_project_as_a_critical_phase
  - tests/cli_init.rs::an_ibcmd_create_of_a_file_base_holds_the_data_directory_of_the_project
  - tests/cli_status.rs::an_ibcmd_status_uses_private_data_for_the_query
  - tests/cli_project_exchange.rs::status_uses_private_data_for_each_query_in_a_busy_workspace
---

# `ibcmd` к базе проекта держит каталог данных проекта

По умолчанию `ibcmd` блокирует один каталог данных на пользователя. Чтобы разные проекты
могли работать одновременно, раннер передаёт `--data <workPath>/ibcmd-data` под замком `workPath`.

На каждый опрос одной ИБ в `status` и каждый прямой вызов `extensions list` или
`extensions info` раннер выделяет отдельный каталог `--data` внутри `workPath/temp`.
Все шаги чтения этой ИБ используют один каталог. После чтения раннер убирает его.
В `status` ошибка уборки не меняет результат опроса (`INV.CLI.STATUS-QUERIES-EACH-INFOBASE`).
