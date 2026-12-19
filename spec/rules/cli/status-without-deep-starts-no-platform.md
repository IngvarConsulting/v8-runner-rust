---
id: INV.CLI.STATUS-WITHOUT-DEEP-STARTS-NO-PLATFORM
check:
  - tests/cli_project_exchange.rs::only_local_status_without_source_history_skips_the_workspace_lock
  - tests/cli_source_history.rs::status_with_source_history_refuses_a_busy_workspace_before_requesting_sources
  - tests/cli_status.rs::status_without_deep_starts_no_platform
  - tests/cli_status.rs::status_deep_preserves_memory_and_omits_ownership
---

# `status` без `--deep` не запускает платформу

Команды `status` и `status --all` сверяют исходники с локальной памятью ИБ без запуска платформы. Отсутствие платформы не мешает проверке.

Без канала истории `status` и `status --all` не берут замок `workPath`.
При параллельном обмене ответ может отражать промежуточное состояние исходников или памяти ИБ.
С `--deep` или `--source-history-stdio` команда берёт замок до обращения к платформе
или запроса истории. При занятом каталоге она возвращает `workspace_busy`.
