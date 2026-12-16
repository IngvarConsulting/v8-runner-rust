---
id: CTR.WIRE.STANDALONE-RESTART-DATA
version: 4
artifact: docs/schemas/command-data/standalone-restart.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - src/use_cases/managed_stand/standalone.rs::the_ports_and_the_key_stay_from_start_to_start
---

# `data` команды `standalone restart`

Форма та же, что у `standalone start`. Состояние `state`: `not_running`, `starting`, `started_by_this_copy`, `foreign` — порт записи слушает чужой
процесс, его pid в `occupant_pid`. `connection` — строка прямого шлюза, `gate` — адрес SSH-шлюза, `http` — адрес HTTP.
`stale_record` говорит, что запись была, а процесса из неё уже нет.

**Что изменила версия 4.** `ready` по-прежнему описывает прямой шлюз.
`http_ready` подтверждает страницу веб-клиента на порту своего процесса. Адрес `http` указывает
корень публикации `/`. У предпросмотра и после остановки `http_ready` ложно.

**Что изменила версия 3.** Появились `debug_url` и `stopped_debug_pid`.

## Пример

```json
{
  "ok": true,
  "infobase": "origin",
  "state": "started_by_this_copy",
  "action": "started",
  "pid": 48213,
  "connection": "Srvr=127.0.0.1:24641;Ref=demo",
  "gate": "127.0.0.1:24642",
  "http": "http://127.0.0.1:24643/",
  "ready": true,
  "http_ready": true,
  "duration_ms": 14200
}
```
