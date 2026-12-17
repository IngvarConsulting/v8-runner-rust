---
id: CTR.WIRE.SESSIONS-ALLOW-DATA
version: 1
artifact: docs/schemas/command-data/sessions-allow.schema.json
check:
  - src/use_cases/sessions/maintenance.rs::legacy_readers_cannot_open_a_transfer_window
  - src/use_cases/sessions/maintenance.rs::losing_the_transfer_guard_keeps_restore_recovery_blocked
  - tests/cli_sessions.rs::maintenance_checks_jobs_and_keeps_unconfirmed_restore_closed
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_sessions.rs::a_maintenance_window_restores_only_its_own_jobs_change
---

# `data` команды `sessions allow`

Ответ сообщает `infobase`, `managed_ras`, `sessions_denied`, `jobs_denied` и `changed`. Разрешение снимает свою блокировку и восстанавливает состояние заданий, если блокировка его меняла. Чужая блокировка даёт отказ.

`managed_ras` показывает, поднял ли раннер RAS на время команды.

Для автоматического окна CLI проверяет тот же `V8TR_MAINTENANCE_CODE`
и фактическое состояние сеансов и регламентных заданий. Старый читатель
отвергает новую запись. При неподтверждённом восстановлении DT вход остаётся
закрыт до ручной сверки. Код не возвращается клиенту.

## Пример

```json
{
  "infobase": "origin",
  "managed_ras": false,
  "sessions_denied": false,
  "jobs_denied": true,
  "changed": true
}
```
