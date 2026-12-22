---
id: CTR.WIRE.UPLOAD-DATA
version: 8
artifact: docs/schemas/command-data/upload.schema.json
check:
  - src/cli/execute.rs::upload_json_distinguishes_deferred_success_from_cancellation_after_load
  - src/command_data.rs::generated_command_data_schemas_are_current
  - src/use_cases/load_artifact.rs::execute_reports_cancelled_status_before_load_probe
  - src/use_cases/load_artifact.rs::execute_reports_cancelled_status_at_update_db_cfg_safe_point
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - tests/cli_load.rs::upload_defers_only_the_database_update_for_cf_and_cfe
  - src/use_cases/load_artifact.rs::deferred_upload_reports_cancellation_after_loading_the_package
  - tests/cli_load.rs::upload_update_failure_preserves_the_completed_load_receipt
  - tests/cli_load.rs::upload_ref_names_an_extension_set_by_the_set_name_like_push
  - tests/cli_load.rs::upload_rejects_a_cfe_name_mismatch_before_loading_the_target
  - tests/cli_load.rs::upload_refuses_a_cfe_when_designer_did_not_export_its_descriptor
  - tests/cli_load.rs::first_extension_load_json_reports_absent_and_applies_in_order
  - tests/cli_load.rs::vendor_update_requires_a_version_change_before_updating_the_database
  - src/use_cases/load_artifact.rs::a_configuration_probe_cancelled_after_its_start_reports_the_work
  - src/use_cases/load_artifact.rs::an_extension_probe_cancelled_after_its_start_reports_the_work
  - src/use_cases/load_artifact.rs::a_failed_load_after_a_deferred_cancellation_still_names_it
---

# `data` команды `upload`

Применение готового артефакта к базе отчитывается тремя разными вещами сразу: что
применяли (`artifact_type`, `target_kind`), чем кончилась проба совместимости
(`compatibility_state`) и получил ли исполнитель работу (`provider_dispatched`,
[общее правило](provider-dispatched-says-whether-an-executor-got-work.md)).
Разделять их обязательно: непроверенная совместимость и проверенная несовместимость —
разные состояния, и вызывающий обязан их различать.

Поле `extension` называет расширение в базе. Набор `EXTENSION`, имя которого совпало с
`--ref`, называет расширение своим именем, как у `push`; `Name` из его `Configuration.xml`
не читается. Без такого набора значение `--ref` используется как имя расширения.
В режиме `load` Конфигуратор читает внутреннее имя из приватной копии CFE в
одноразовой файловой ИБ. Несовпадение, в том числе в регистре, и невозможность
прочитать имя останавливают загрузку до записи в целевую ИБ. При совпадении
Конфигуратор загружает ту же копию. Проба состава целевой ИБ по-прежнему определяет
`compatibility_state`, а отказ проверки имени оставляет `applied: false` и
`update_db_cfg_ran: false`.

Вложенный `execution` несёт машинную часть исхода: статус, ошибки с кодами и полезную
нагрузку сценария.

Успешный `upload --no-apply` в режиме `load` возвращает `ok: true` и
`execution.status: succeeded`. В `execution.payload` поле `applied: true` подтверждает
загрузку пакета в рабочую конфигурацию, а `update_db_cfg_ran: false` означает, что
обновление пропущено. В превью оба поля равны `false`. Отмена после загрузки
сохраняет сведения о загрузке, но даёт `ok: false` и `execution.status: cancelled`.

После успешной загрузки `.cf` или `.cfe` отказ `/UpdateDBCfg` оставляет общий
`ok: false`, но `execution.payload.applied: true`: рабочая конфигурация уже
изменилась. Если платформа вернула ошибку обновления, `update_db_cfg_ran: true`;
отказ до подтверждённого результата этого вызова оставляет `false`. Эти поля
не утверждают, что конфигурация базы данных успешно обновлена.

Остановка на безопасной точке — перед пробой или после загрузки пакета — называется
`command_boundary`. Если отмену до этого отложила загрузка, её запись `apply` с
`deferred: true` идёт перед `command_boundary`.

Отмена отвечает `status: cancelled`, записью о прерывании и ошибкой `cancelled` в
`execution.errors[]` с тем же текстом. Проба совместимости, снятая отменой после запуска,
даёт запись фазы `provider_command` и `compatibility_state: not_established`: вопрос задан,
ответа нет; `not_established` и у всякой другой пробы, которая запустилась и ответа не дала.
Загрузка или `/UpdateDBCfg`, пережившие отложенную отмену и потом не удавшиеся, остаются
отказом, но отложенную отмену называют: её запись с `deferred: true` и предупреждение идут
первыми.

**Что изменила версия 8.** У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)).

Та же версия 8 добавила обновление поставщика (`upload --mode update`). Для файла
обновления `.cfu` поле `artifact_type` принимает значение `vendor_update_cfu`. Файл поставки `.cf`
по-прежнему имеет тип `configuration_cf`. Режим `update` оставляет
`compatibility_state: not_probed`: версию читают для подтверждения результата.
Нулевой код `/UpdateCfg` сам по себе оставляет `applied: false`. Если версию после
запуска не удалось прочитать или она прежняя, `/UpdateDBCfg` пропускается.

**Что изменила версия 7.** Общая квитанция `provider` получила необязательное поле `reason` (`whole` или `by_changes`) — почему цепочка умолчаний стоит в этом порядке. У этой команды поле допускается схемой, но не пишется: объём упорядочивает цепочку только у `push` и `pull` файловой базы ([правило](../use-cases/the-agent-leads-a-default-chain.md)).

**Что изменила версия 6.** Схема квитанции `provider` допускает необязательное поле
`endpoint` — точку входа сессии агента ([правило](a-session-receipt-names-its-endpoint.md)): тип квитанции
общий у всех команд. Загрузку исполняет Конфигуратор. Если для проверки наличия расширения
у серверной базы исполнитель `extensions list` открыл сессию агента, квитанция называет её
`endpoint`, в том числе при последующем отказе загрузки. Без открытой сессии поля нет.

## Пример

```json
{
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "ok": false,
  "provider_dispatched": false,
  "mode": "load",
  "artifact_path": "build/main.cf",
  "artifact_type": "configuration_cf",
  "target_kind": "configuration",
  "compatibility_state": "not_probed",
  "duration_ms": 0,
  "message": "validation error: --path file does not exist: build/main.cf",
  "execution": {
    "status": "failed",
    "errors": [
      {
        "code": "artifact_load_failed",
        "message": "validation error: --path file does not exist: build/main.cf"
      }
    ],
    "payload": {
      "applied": false,
      "target_kind": "configuration",
      "compatibility_state": "not_probed",
      "update_db_cfg_ran": false
    }
  }
}
```
