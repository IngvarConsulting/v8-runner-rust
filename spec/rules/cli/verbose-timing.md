---
id: INV.CLI.VERBOSE-TIMING
check:
  - tests/cli_help.rs::verbose_is_opt_in_and_summarizes_early_refusals
  - tests/cli_external_full_pull.rs::verbose_snapshot_times_platform_and_client_without_polluting_protocol
  - tests/cli_progress_events.rs::verbose_agent_timing_keeps_events_parseable_and_secrets_private
  - src/support/timing.rs::parallel_calls_are_counted_once_and_platform_takes_priority
  - src/platform/ibcmd.rs::verbose_labels_ignore_connection_values
  - src/platform/agent.rs::verbose_agent_inventory_is_not_export_progress
  - src/platform/designer.rs::verbose_designer_distinguishes_inventory_forecast_and_export
  - tests/cli_external_full_pull.rs::verbose_designer_times_the_selected_executor
---

# Время команды и этапов

Глобальный ключ `--verbose` (`-v`) включает строки `[verbose]` только в stderr.
Метки команд и операций берутся из закрытого перечня. В них нет значений
аргументов, путей, текста ответов и секретов. Диагностика не меняет stdout,
поток событий, протокол снимка, код завершения и решения о публикации.
Без ключа этих строк нет. Сервер MCP и фоновый процесс агента исключены.

После разбора команды измерение идёт по монотонным часам до возврата из команды,
включая отказы. Для обмена показываются начало и конец измеряемых этапов.
Чтение описи и прогноз не обозначаются как выгрузка исходников.
Итог разделяет прошедшее время между вызовами процессов `ibcmd` и пакетного
Конфигуратора или запросами агента, ожиданием решения клиента снимка
и остатком. Пересечение относится к вызовам платформы однократно.
Остаток включает прочие ожидания и непокрытые операции.
Детализация этапов может перекрываться и повторно к итогу не прибавляется.
