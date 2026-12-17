---
id: INV.CLI.STATUS-WITHOUT-DEEP-STARTS-NO-PLATFORM
check:
  - tests/cli_status.rs::status_without_deep_starts_no_platform
  - tests/cli_status.rs::status_deep_preserves_memory_and_omits_ownership
---

# `status` без `--deep` не запускает платформу

Команды `status` и `status --all` сверяют исходники с локальной памятью ИБ без запуска платформы. Отсутствие платформы не мешает проверке.
