---
id: INV.CLI.SIDECAR-FAILURE-DOES-NOT-RELEASE-THE-LOCK
check: [src/use_cases/workspace_lock.rs::diagnostics_failure_does_not_release_the_lock]
---

# Ошибка записи метаданных не снимает блокировку

Ошибка записи диагностики в уже захваченном файле не снимает замок. Если описание
отсутствует или записано не полностью, вторая команда получает отказ без имени держателя.
