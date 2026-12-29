---
id: INV.CLI.LOCK-BOUNDARY-IS-THE-ADAPTER
check:
  - src/use_cases/transport.rs::extension_reads_only_lock_the_workspace_for_a_shared_agent_endpoint
  - tests/cli_live_agent_portable.rs::extension_reads_isolate_ibcmd_and_keep_the_file_and_shared_agent_locks
  - tests/cli_diff.rs::against_keeps_opaque_report_and_uses_typed_designer_arguments
  - tests/cli_diff.rs::concurrent_comparisons_keep_separate_reports_logs_and_file_locks
  - tests/cli_cluster_managed.rs::cluster_commands_skip_a_busy_workspace_but_refuse_a_busy_stand
  - tests/cli_standalone_managed.rs::standalone_commands_skip_a_busy_workdir_but_refuse_a_busy_stand
  - tests/cli_standalone_managed.rs::start_without_an_infobase_names_infobase_create
  - tests/cli_web.rs::web_and_forced_file_updates_share_the_stand_lock
  - tests/cli_web.rs::only_managed_web_publish_skips_the_workspace_and_takes_the_stand_lock
  - tests/cli_infobase_cross_platform.rs::designer_check_skips_workspace_and_memory_but_keeps_the_file_base_lock
  - tests/cli_infobase_cross_platform.rs::edt_check_still_requires_the_workspace_lock
  - tests/cli_infobase_cross_platform.rs::test_skips_workspace_and_memory_but_keeps_the_file_base_lock
  - tests/cli_project_exchange.rs::launch_skips_workspace_and_memory_but_keeps_the_file_base_lock
  - tests/cli_project_exchange.rs::launch_including_thin_with_wait_skips_workspace_and_server_memory
  - tests/cli_launch.rs::launch_mcp_va_wait_ready_returns_registered_vanessa_tools
  - tests/cli_live_agent_portable.rs::refused_analysis_does_not_wait_for_an_early_attach
  - tests/cli_live_agent_portable.rs::only_a_designer_launch_disconnects_the_idle_agent
  - tests/cli_sessions.rs::session_changes_skip_the_workspace_but_keep_the_memory_lock
  - tests/cli_sessions.rs::sessions_list_skips_the_workspace_lock
  - tests/architecture_guardrails.rs::every_scenario_is_dispatched_under_the_workspace_lock
  - tests/cli_bootstrap.rs::clone_refuses_a_busy_workspace_before_writing_the_project
---

# Блокировку берёт адаптер команды, а не сценарий

Публичная команда, работающая с состоянием проекта под `workPath`, захватывает блокировку на границе адаптера; вложенные шаги идут под ней.

`start`, `stop` и `restart` у `dbms`, `cluster`, `standalone` и `web`,
`web publish` управляемого Apache, `agent hold|release`, все варианты `launch`
и все команды `sessions` обходятся без замка `workPath`.
`check` через Конфигуратор и `test` тоже обходятся без замка
`workPath`. Как и `launch`, они проверяют занятость агента и берут замок файловой ИБ.
Для проверки проекта EDT нужен замок `workPath`.
`diff --against` работает без замка `workPath`. Каждое сравнение получает
отдельный отчёт и журнал Конфигуратора. Проверка занятости агента и замок
файловой ИБ сохраняются. Обычный `diff` берёт замок `workPath`.
`extensions list` и `extensions info` берут замок `workPath` только если первым
в плане стоит агент с общей точкой подключения (внешний агент, шлюз автономного сервера
или заданный порт). Решение принимается до проверки доступности исполнителей. Каждый вызов получает свои журналы исполнителя и временные
файлы. Замок файловой базы и проверка занятости агента сохраняются.
Изменения расширений и чтение в составе других команд идут под замками этих команд.
У `status` отдельный захват для канала истории исходников. Опрос ИБ требует замка
`workPath` только при общей точке агента в начале плана `push` или `extensions`
(`INV.CLI.STATUS-QUERIES-EACH-INFOBASE`).
Команды управления СУБД, Apache, кластером и автономным сервером берут замок стенда (`INV.CLI.THE-LOCAL-LOCK-FOLLOWS-THE-WORKPATH-LOCK`).

`quality export` и `quality verify` работают с указанными каталогами без
загрузки проекта и блокировки `workPath`. Первая команда создаёт новый пакет,
вторая только читает его.

`infobase check` использует только приватный каталог пробы.
Команда не работает с общим состоянием под `workPath` и не берёт замок.

`tools download --cache-only` работает с внешним кэшем без загрузки проекта.
Проверка и публикация записи идут под замком её пина, поэтому загрузки разных пинов
не требуют общего замка проекта.
