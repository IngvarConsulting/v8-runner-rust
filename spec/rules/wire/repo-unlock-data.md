---
id: CTR.WIRE.REPO-UNLOCK-DATA
version: 1
artifact: docs/schemas/command-data/repo-unlock.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_repo_operations.rs::each_object_operation_passes_the_exact_selection_without_children
  - tests/cli_repo_operations.rs::preview_needs_no_repository_password_and_writes_nothing
---

# `data` команды `repo unlock`

[Операции хранилища](../cli/explicit-repository-operations.md) показывают
запрошенные флаги и объекты, факт передачи работы и код Конфигуратора.
Без кода завершения `exit_code` равен `null`.
При отказе `locks` содержит текущие захваты, если их удалось прочитать.
Без снимка значение равно `null`. Пустой массив подтверждает отсутствие захватов.

## Пример

```json
{"dry_run": true, "provider_dispatched": false, "duration_ms": 0, "objects": ["Справочник.Товары"], "replace": false, "rebind": false, "force": false, "exit_code": null, "locks": null}
```
