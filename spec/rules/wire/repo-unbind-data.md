---
id: CTR.WIRE.REPO-UNBIND-DATA
version: 1
artifact: docs/schemas/command-data/repo-unbind.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_repo_operations.rs::binding_only_forces_the_requested_transition
  - tests/cli_repo_operations.rs::preview_needs_no_repository_password_and_writes_nothing
---

# `data` команды `repo unbind`

[Операции хранилища](../cli/explicit-repository-operations.md) показывают
запрошенные флаги и объекты, факт передачи работы и код Конфигуратора.
Без кода завершения `exit_code` равен `null`.
Состояние привязки отдельно не проверяется. Список `locks` равен `null`.

## Пример

```json
{"dry_run": true, "provider_dispatched": false, "duration_ms": 0, "objects": [], "replace": false, "rebind": false, "force": false, "exit_code": null, "locks": null}
```
