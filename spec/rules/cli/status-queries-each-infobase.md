---
id: INV.CLI.STATUS-QUERIES-EACH-INFOBASE
check:
  - src/use_cases/context.rs::status_keeps_the_query_result_if_the_agent_directory_is_still_busy
  - tests/cli_project_exchange.rs::status_checks_provider_support_per_base
  - tests/cli_project_exchange.rs::status_uses_private_data_for_each_query_in_a_busy_workspace
  - tests/cli_project_exchange.rs::status_returns_local_memory_when_a_shared_agent_needs_the_busy_workspace
  - tests/cli_live_agent_portable.rs::status_lists_the_extensions_in_the_generation_agent_session
  - src/use_cases/transport.rs::extension_reads_only_lock_the_workspace_for_a_shared_agent_endpoint
  - tests/cli_project_exchange.rs::status_skips_a_busy_file_base_and_queries_the_next_one
  - tests/cli_project_exchange.rs::status_limits_the_query_to_an_explicit_name_or_connection
  - tests/cli_source_history.rs::status_with_source_history_refuses_a_busy_workspace_before_requesting_sources
  - tests/cli_status.rs::status_queries_every_declared_base_and_keeps_local_changes_without_a_platform
  - tests/cli_status.rs::status_preserves_memory_and_omits_ownership
  - tests/cli_status.rs::status_reads_generations_without_saving_configurations
  - tests/cli_status.rs::status_rejects_retired_options
  - tests/cli_standalone_managed.rs::status_reports_an_unavailable_managed_server_per_base
---

# `status` опрашивает каждую ИБ отдельно

Без явного выбора команда показывает все объявленные ИБ, в том числе в проекте без
`origin`. Явный `--infobase` ограничивает ответ одной базой по имени или строке соединения.

Сначала команда сверяет исходники с локальной памятью. Во время обмена она может
увидеть промежуточное состояние. Только `--source-history-stdio` требует замка
`workPath` на этом шаге. Занятый каталог прерывает запрос истории до первого сообщения.

Для каждой ИБ команда отдельно спрашивает поколение и состав расширений. До проверки
доступности исполнителей она смотрит, кто первый в исходных планах `push` и `extensions`,
до учёта приоритета `ibcmd` для поколений расширений.
Если хотя бы в одном первым стоит внешний агент, шлюз автономного сервера или
управляемый агент с заданным портом, на время опроса этой базы нужен замок `workPath`.
В остальных случаях опрос проходит и при занятом `workPath`.

У каждого опроса свои журналы исполнителей, каталог данных `ibcmd` и файлы разового
агента. Проверка занятости агента и замок файловой ИБ сохраняются. Перед переходом
к следующей базе команда освобождает замки и убирает временный каталог. Если удалить
каталог не удалось, `status` сохраняет результат опроса и пишет предупреждение в журнал.
Занятость и недоступность оставляют в ответе локальные данные и причину
отсутствия сведений из базы. Команда не сохраняет конфигурации для сравнения и не
изменяет память обмена.
